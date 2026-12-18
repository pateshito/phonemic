//! Jitter buffer adaptativo (20–80 ms) con detección de pérdidas.
//!
//! * Guarda los paquetes en un arreglo circular preasignado: en régimen no
//!   asigna memoria.
//! * Estima el jitter de red con el método de RFC 3550 y ajusta el retardo
//!   objetivo: sube rápido (ante un pico o un underrun) y baja despacio
//!   (constante de tiempo de ~10 s), para no oscilar.
//! * `pop` se llama una vez por frame de 10 ms al ritmo del reloj del PC y
//!   dice qué hacer: reproducir el paquete, reconstruirlo con el FEC del
//!   siguiente, ocultarlo con PLC o emitir silencio mientras se rellena.
//!
//! No mide el tiempo por sí mismo: recibe la hora de llegada en `push`, así es
//! determinista y se puede probar con simulaciones.

use phonemic_protocol::{FRAME_MS, FRAME_SAMPLES, SAMPLE_RATE};

/// Tamaño máximo de payload que se guarda (Opus ≤ 1275 B, PCM16 10 ms = 960 B).
pub const MAX_PAYLOAD: usize = 1500;

/// Pérdidas consecutivas sin datos posteriores antes de volver a rellenar.
const MAX_PLC_RUN: u32 = 6;

/// Ventana (en paquetes, ~2 s) para medir cuánto se atrasan los paquetes.
const TRANSIT_WINDOW: usize = 200;

/// Margen sobre el atraso máximo observado: un frame (el que se está
/// reproduciendo) más un poco por la planificación de hilos.
const SAFETY_MS: f64 = FRAME_MS as f64 + 2.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JitterConfig {
    pub min_delay_ms: u32,
    pub max_delay_ms: u32,
    /// Capacidad en frames. Debe superar max_delay con holgura.
    pub capacity: usize,
}

impl Default for JitterConfig {
    fn default() -> Self {
        Self {
            min_delay_ms: 20,
            max_delay_ms: 80,
            capacity: 64,
        }
    }
}

/// Resultado de `push`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushResult {
    Accepted,
    /// Ya teníamos ese número de secuencia.
    Duplicate,
    /// Llegó después de que ya pasó su turno.
    Late,
    /// Salto enorme de secuencia (el emisor se reinició): se vació el buffer.
    Rebased,
    /// Payload más grande que `MAX_PAYLOAD`.
    TooLarge,
}

/// Qué hacer con el siguiente frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playout {
    /// Paquete normal, copiado en `out[..len]`.
    Packet(usize),
    /// El frame se perdió pero el siguiente está: decodificar su FEC (copiado en `out[..len]`).
    LostWithFec(usize),
    /// El frame se perdió y no hay FEC: usar PLC.
    Lost,
    /// Rellenando el buffer (inicio o tras un corte largo): emitir silencio.
    Silence,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct JitterStats {
    pub received: u64,
    pub duplicates: u64,
    pub late: u64,
    /// Frames faltantes con datos posteriores (se reconstruyen con FEC o PLC).
    pub lost: u64,
    /// De los perdidos, cuántos tenían FEC disponible.
    pub fec_available: u64,
    /// Frames de PLC insertados por falta momentánea de datos (estiran el retardo).
    pub stretched: u64,
    /// Frames descartados porque el buffer creció demasiado.
    pub dropped: u64,
    /// Veces que se quedó sin datos y tuvo que volver a rellenar.
    pub underruns: u64,
    pub rebased: u64,
}

#[derive(Clone, Copy)]
struct Slot {
    seq: u32,
    len: u16,
    filled: bool,
    data: [u8; MAX_PAYLOAD],
}

impl Slot {
    const EMPTY: Slot = Slot {
        seq: 0,
        len: 0,
        filled: false,
        data: [0; MAX_PAYLOAD],
    };
}

/// Diferencia con signo entre números de secuencia (soporta la vuelta de u32).
#[inline]
fn seq_diff(a: u32, b: u32) -> i32 {
    a.wrapping_sub(b) as i32
}

pub struct JitterBuffer {
    cfg: JitterConfig,
    slots: Vec<Slot>,
    /// Próximo número de secuencia a reproducir.
    next: Option<u32>,
    /// Mayor número de secuencia recibido.
    highest: Option<u32>,
    playing: bool,
    missing_run: u32,
    /// (hora de llegada en µs, timestamp en muestras) del último paquete.
    last_arrival: Option<(u64, u32)>,
    jitter_us: f64,
    target_ms: f64,
    /// Tránsito relativo (llegada − timestamp, en µs) de los últimos paquetes.
    transit: Vec<f64>,
    transit_pos: usize,
    /// Timestamp acumulado en µs (sin la vuelta de u32).
    ts_ext_us: f64,
    stats: JitterStats,
}

impl JitterBuffer {
    pub fn new(cfg: JitterConfig) -> Self {
        let max_frames = cfg.max_delay_ms.div_ceil(FRAME_MS) as usize;
        assert!(
            cfg.capacity > max_frames + 8,
            "capacidad insuficiente para max_delay_ms"
        );
        assert!(cfg.min_delay_ms <= cfg.max_delay_ms);
        Self {
            cfg,
            slots: vec![Slot::EMPTY; cfg.capacity],
            next: None,
            highest: None,
            playing: false,
            missing_run: 0,
            last_arrival: None,
            jitter_us: 0.0,
            target_ms: f64::from(cfg.min_delay_ms),
            transit: Vec::with_capacity(TRANSIT_WINDOW),
            transit_pos: 0,
            ts_ext_us: 0.0,
            stats: JitterStats::default(),
        }
    }

    /// Inserta un paquete. `arrival_us` es un reloj monotónico local en µs.
    pub fn push(&mut self, seq: u32, timestamp: u32, arrival_us: u64, payload: &[u8]) -> PushResult {
        if payload.len() > MAX_PAYLOAD {
            return PushResult::TooLarge;
        }
        let cap = self.cfg.capacity as i32;
        let result = match self.next {
            None => {
                self.next = Some(seq);
                self.highest = Some(seq);
                PushResult::Accepted
            }
            Some(next) => {
                let d = seq_diff(seq, next);
                if d < 0 {
                    let highest = self.highest.unwrap_or(next);
                    // Antes de empezar a reproducir aceptamos paquetes reordenados
                    // que llegan "antes" del primero que vimos.
                    if !self.playing && seq_diff(highest, seq) < cap {
                        self.next = Some(seq);
                        PushResult::Accepted
                    } else {
                        self.stats.late += 1;
                        return PushResult::Late;
                    }
                } else if d >= cap {
                    self.clear_slots();
                    self.next = Some(seq);
                    self.highest = Some(seq);
                    self.playing = false;
                    self.last_arrival = None;
                    self.transit.clear();
                    self.transit_pos = 0;
                    self.stats.rebased += 1;
                    PushResult::Rebased
                } else {
                    let slot = &self.slots[seq as usize % self.cfg.capacity];
                    if slot.filled && slot.seq == seq {
                        self.stats.duplicates += 1;
                        return PushResult::Duplicate;
                    }
                    if self.highest.is_none_or(|h| seq_diff(seq, h) > 0) {
                        self.highest = Some(seq);
                    }
                    PushResult::Accepted
                }
            }
        };

        let slot = &mut self.slots[seq as usize % self.cfg.capacity];
        slot.seq = seq;
        slot.len = payload.len() as u16;
        slot.filled = true;
        slot.data[..payload.len()].copy_from_slice(payload);
        self.stats.received += 1;
        self.update_jitter(timestamp, arrival_us);
        result
    }

    /// Estima el jitter y adapta el retardo objetivo.
    ///
    /// El jitter que se muestra es el de RFC 3550 §6.4.1. El objetivo, en cambio,
    /// sale del **atraso máximo** observado en los últimos ~2 s: la diferencia
    /// entre el paquete que llegó más tarde y el que llegó más temprano, respecto
    /// de su timestamp. Así, un celular que entrega el micrófono en ráfagas
    /// regulares de 20 ms (dos paquetes juntos) pide solo ~10 ms de colchón, en
    /// lugar de los ~50 ms que daría multiplicar el jitter promedio.
    fn update_jitter(&mut self, timestamp: u32, arrival_us: u64) {
        match self.last_arrival {
            Some((last_arr, last_ts)) => {
                let arr_delta = arrival_us as f64 - last_arr as f64;
                let ts_delta = f64::from(seq_diff(timestamp, last_ts)) * 1e6 / f64::from(SAMPLE_RATE);
                let d = (arr_delta - ts_delta).abs();
                self.jitter_us += (d - self.jitter_us) / 16.0;
                // Acumulando diferencias, la vuelta del timestamp de u32 no importa.
                self.ts_ext_us += ts_delta;
            }
            None => self.ts_ext_us = 0.0,
        }
        self.last_arrival = Some((arrival_us, timestamp));

        let transit = arrival_us as f64 - self.ts_ext_us;
        if self.transit.len() < TRANSIT_WINDOW {
            self.transit.push(transit);
        } else {
            self.transit[self.transit_pos] = transit;
        }
        self.transit_pos = (self.transit_pos + 1) % TRANSIT_WINDOW;
        let (lo, hi) = self
            .transit
            .iter()
            .fold((f64::MAX, f64::MIN), |(lo, hi), &t| (lo.min(t), hi.max(t)));
        let spread_ms = (hi - lo) / 1000.0;

        let desired = (spread_ms + SAFETY_MS).clamp(
            f64::from(self.cfg.min_delay_ms),
            f64::from(self.cfg.max_delay_ms),
        );
        if desired > self.target_ms {
            self.target_ms = desired;
        } else {
            // ~100 paquetes/s → constante de tiempo de ~10 s al bajar.
            self.target_ms += (desired - self.target_ms) * 0.001;
        }
    }

    /// Frames entre el próximo a reproducir y el más nuevo recibido (huecos incluidos).
    fn span(&self) -> usize {
        match (self.next, self.highest) {
            (Some(n), Some(h)) if seq_diff(h, n) >= 0 => seq_diff(h, n) as usize + 1,
            _ => 0,
        }
    }

    fn target_frames(&self) -> usize {
        (self.target_ms / f64::from(FRAME_MS)).ceil() as usize
    }

    fn clear_slots(&mut self) {
        for s in &mut self.slots {
            s.filled = false;
        }
    }

    /// Devuelve el siguiente frame a reproducir. `out` debe tener `MAX_PAYLOAD` bytes.
    pub fn pop(&mut self, out: &mut [u8]) -> Playout {
        let Some(mut next) = self.next else {
            return Playout::Silence;
        };
        if !self.playing {
            if self.span() >= self.target_frames() {
                self.playing = true;
                self.missing_run = 0;
            } else {
                return Playout::Silence;
            }
        }

        // Si el buffer creció mucho (ráfaga tras un corte), saltamos hacia adelante.
        let max_frames = self.cfg.max_delay_ms.div_ceil(FRAME_MS) as usize;
        let span = self.span();
        if span > max_frames + 4 {
            let skip = span - self.target_frames();
            for _ in 0..skip {
                let s = &mut self.slots[next as usize % self.cfg.capacity];
                if s.filled && s.seq == next {
                    s.filled = false;
                }
                next = next.wrapping_add(1);
            }
            self.stats.dropped += skip as u64;
            self.next = Some(next);
        }

        let cap = self.cfg.capacity;
        let slot = &mut self.slots[next as usize % cap];
        if slot.filled && slot.seq == next {
            let len = slot.len as usize;
            out[..len].copy_from_slice(&slot.data[..len]);
            slot.filled = false;
            self.next = Some(next.wrapping_add(1));
            self.missing_run = 0;
            return Playout::Packet(len);
        }

        // Falta el frame `next`.
        if self.span() > 0 {
            // Hueco con datos posteriores: el paquete se perdió (o llegará tarde).
            self.stats.lost += 1;
            self.missing_run = 0;
            self.next = Some(next.wrapping_add(1));
            let following = next.wrapping_add(1);
            let s = &self.slots[following as usize % cap];
            if s.filled && s.seq == following {
                let len = s.len as usize;
                out[..len].copy_from_slice(&s.data[..len]);
                self.stats.fec_available += 1;
                return Playout::LostWithFec(len);
            }
            return Playout::Lost;
        }

        // No llegó nada nuevo: underrun. Ocultamos con PLC pero *sin* consumir
        // `next`: si el paquete solo venía tarde, se reproduce igual en el próximo
        // turno y el retardo real crece un frame (como el objetivo).
        self.stats.stretched += 1;
        self.missing_run += 1;
        if self.missing_run == 1 {
            // Ataque rápido: si nos quedamos sin datos, el objetivo era corto.
            self.target_ms =
                (self.target_ms + f64::from(FRAME_MS)).min(f64::from(self.cfg.max_delay_ms));
        }
        if self.missing_run > MAX_PLC_RUN {
            self.stats.underruns += 1;
            self.playing = false;
            self.next = None;
            self.highest = None;
            self.last_arrival = None;
            self.transit.clear();
            self.transit_pos = 0;
            self.clear_slots();
            return Playout::Silence;
        }
        Playout::Lost
    }

    /// Muestras encoladas (frames entre el próximo y el más nuevo).
    pub fn buffered_samples(&self) -> usize {
        self.span() * FRAME_SAMPLES
    }

    /// Nivel para el control de deriva. Llamar *antes* de `pop`.
    ///
    /// Justo antes de sacar un frame, el nivel oscila entre el objetivo y un frame
    /// menos, según si el paquete de este ciclo ya llegó. Sumar medio frame da el
    /// nivel promedio real, así el controlador no ve un error sistemático.
    pub fn level_samples(&self) -> f64 {
        (self.span() * FRAME_SAMPLES) as f64 + FRAME_SAMPLES as f64 / 2.0
    }

    /// Retardo objetivo actual en muestras.
    pub fn target_samples(&self) -> f64 {
        self.target_ms * f64::from(SAMPLE_RATE) / 1000.0
    }

    pub fn target_ms(&self) -> f64 {
        self.target_ms
    }

    pub fn delay_ms(&self) -> u32 {
        (self.span() as u32) * FRAME_MS
    }

    pub fn jitter_us(&self) -> f64 {
        self.jitter_us
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn stats(&self) -> JitterStats {
        self.stats
    }

    /// Descarta los paquetes encolados pero conserva lo aprendido sobre la red
    /// (jitter y retardo objetivo). Se usa mientras nadie escucha el micrófono.
    pub fn flush(&mut self) {
        self.clear_slots();
        self.next = None;
        self.highest = None;
        self.playing = false;
        self.missing_run = 0;
        self.last_arrival = None;
        self.transit.clear();
        self.transit_pos = 0;
    }

    /// Vacía todo (reconexión). Conserva las estadísticas.
    pub fn reset(&mut self) {
        self.clear_slots();
        self.next = None;
        self.highest = None;
        self.playing = false;
        self.missing_run = 0;
        self.last_arrival = None;
        self.transit.clear();
        self.transit_pos = 0;
        self.jitter_us = 0.0;
        self.target_ms = f64::from(self.cfg.min_delay_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const F: u64 = 10_000; // µs por frame

    fn pkt(seq: u32) -> [u8; 4] {
        seq.to_be_bytes()
    }

    fn ts(seq: u32) -> u32 {
        seq.wrapping_mul(FRAME_SAMPLES as u32)
    }

    fn pop_seq(jb: &mut JitterBuffer) -> Option<u32> {
        let mut out = [0u8; MAX_PAYLOAD];
        match jb.pop(&mut out) {
            Playout::Packet(4) => Some(u32::from_be_bytes([out[0], out[1], out[2], out[3]])),
            _ => None,
        }
    }

    #[test]
    fn prebuffers_then_plays_in_order() {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        let mut out = [0u8; MAX_PAYLOAD];
        jb.push(100, ts(100), 0, &pkt(100));
        assert_eq!(jb.pop(&mut out), Playout::Silence, "aún no hay 20 ms");
        jb.push(101, ts(101), F, &pkt(101));
        assert_eq!(pop_seq(&mut jb), Some(100));
        assert_eq!(pop_seq(&mut jb), Some(101));
    }

    #[test]
    fn reorders_packets() {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        for (i, s) in [1u32, 0, 3, 2, 5, 4].into_iter().enumerate() {
            jb.push(s, ts(s), i as u64 * F, &pkt(s));
        }
        for s in 0..6 {
            assert_eq!(pop_seq(&mut jb), Some(s));
        }
        assert_eq!(jb.stats().late, 0);
    }

    #[test]
    fn loss_uses_fec_of_next_packet() {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        let mut out = [0u8; MAX_PAYLOAD];
        for s in [0u32, 1, 3, 4] {
            jb.push(s, ts(s), u64::from(s) * F, &pkt(s));
        }
        assert_eq!(pop_seq(&mut jb), Some(0));
        assert_eq!(pop_seq(&mut jb), Some(1));
        // Falta el 2: nos da el 3 para FEC, sin consumirlo.
        assert_eq!(jb.pop(&mut out), Playout::LostWithFec(4));
        assert_eq!(&out[..4], &pkt(3));
        assert_eq!(pop_seq(&mut jb), Some(3));
        assert_eq!(pop_seq(&mut jb), Some(4));
        assert_eq!(jb.stats().lost, 1);
        assert_eq!(jb.stats().fec_available, 1);
    }

    #[test]
    fn double_loss_without_fec_is_plc() {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        let mut out = [0u8; MAX_PAYLOAD];
        for s in [0u32, 1, 4] {
            jb.push(s, ts(s), u64::from(s) * F, &pkt(s));
        }
        pop_seq(&mut jb);
        pop_seq(&mut jb);
        assert_eq!(jb.pop(&mut out), Playout::Lost); // 2: el 3 tampoco está
        assert_eq!(jb.pop(&mut out), Playout::LostWithFec(4)); // 3: FEC del 4
        assert_eq!(pop_seq(&mut jb), Some(4));
    }

    #[test]
    fn slightly_late_packet_is_stretched_not_lost() {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        let mut out = [0u8; MAX_PAYLOAD];
        jb.push(0, ts(0), 0, &pkt(0));
        jb.push(1, ts(1), F, &pkt(1));
        pop_seq(&mut jb);
        pop_seq(&mut jb);
        // El 2 se demora: PLC sin perderlo.
        assert_eq!(jb.pop(&mut out), Playout::Lost);
        assert_eq!(jb.push(2, ts(2), 4 * F, &pkt(2)), PushResult::Accepted);
        assert_eq!(pop_seq(&mut jb), Some(2));
        assert_eq!(jb.stats().lost, 0);
        assert_eq!(jb.stats().stretched, 1);
        assert!(jb.target_ms() > 29.9, "el underrun sube el objetivo a ~30 ms");
    }

    #[test]
    fn duplicates_and_late_packets_are_rejected() {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        jb.push(0, ts(0), 0, &pkt(0));
        jb.push(1, ts(1), F, &pkt(1));
        assert_eq!(jb.push(1, ts(1), F, &pkt(1)), PushResult::Duplicate);
        pop_seq(&mut jb);
        pop_seq(&mut jb);
        assert_eq!(jb.push(0, ts(0), 3 * F, &pkt(0)), PushResult::Late);
        assert_eq!(jb.stats().duplicates, 1);
        assert_eq!(jb.stats().late, 1);
    }

    #[test]
    fn sequence_wraparound() {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        let start = u32::MAX - 2;
        for i in 0..6u32 {
            let s = start.wrapping_add(i);
            assert_eq!(jb.push(s, ts(s), u64::from(i) * F, &pkt(s)), PushResult::Accepted);
        }
        for i in 0..6u32 {
            assert_eq!(pop_seq(&mut jb), Some(start.wrapping_add(i)));
        }
    }

    #[test]
    fn big_forward_jump_rebases() {
        // Pasa si el celular pausa el envío (Stop/Start) sin cerrar la sesión.
        let mut jb = JitterBuffer::new(JitterConfig::default());
        jb.push(5000, ts(5000), 0, &pkt(5000));
        jb.push(5001, ts(5001), F, &pkt(5001));
        assert_eq!(jb.push(9000, ts(9000), 2 * F, &pkt(9000)), PushResult::Rebased);
        jb.push(9001, ts(9001), 3 * F, &pkt(9001));
        assert_eq!(pop_seq(&mut jb), Some(9000));
        assert_eq!(jb.stats().rebased, 1);
    }

    #[test]
    fn very_old_packet_is_late_not_a_restart() {
        // Dentro de una sesión la secuencia nunca retrocede (un reinicio abre sesión
        // nueva y se llama a reset), así que un salto atrás es un paquete viejo.
        let mut jb = JitterBuffer::new(JitterConfig::default());
        jb.push(5000, ts(5000), 0, &pkt(5000));
        jb.push(5001, ts(5001), F, &pkt(5001));
        pop_seq(&mut jb);
        assert_eq!(jb.push(3, ts(3), 2 * F, &pkt(3)), PushResult::Late);
        assert_eq!(pop_seq(&mut jb), Some(5001));
    }

    #[test]
    fn long_outage_goes_back_to_prebuffering() {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        let mut out = [0u8; MAX_PAYLOAD];
        for s in 0..3u32 {
            jb.push(s, ts(s), u64::from(s) * F, &pkt(s));
        }
        for _ in 0..3 {
            pop_seq(&mut jb);
        }
        let mut plc = 0;
        let mut silence = 0;
        for _ in 0..20 {
            match jb.pop(&mut out) {
                Playout::Lost => plc += 1,
                Playout::Silence => silence += 1,
                other => panic!("inesperado {other:?}"),
            }
        }
        assert_eq!(plc, MAX_PLC_RUN as usize);
        assert_eq!(silence, 20 - MAX_PLC_RUN as usize);
        assert_eq!(jb.stats().underruns, 1);
        // Al volver la señal, rellena y reproduce otra vez.
        for s in 100..104u32 {
            jb.push(s, ts(s), 1_000_000 + u64::from(s) * F, &pkt(s));
        }
        assert!(pop_seq(&mut jb).is_some());
    }

    #[test]
    fn target_grows_with_jitter_and_respects_limits() {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        // Red perfecta: se queda en el mínimo.
        for s in 0..500u32 {
            jb.push(s, ts(s), u64::from(s) * F, &pkt(s));
            let mut o = [0u8; MAX_PAYLOAD];
            jb.pop(&mut o);
        }
        assert!((jb.target_ms() - 20.0).abs() < 0.5, "target {}", jb.target_ms());

        // Jitter alterno de ±8 ms: el objetivo sube.
        let mut jb = JitterBuffer::new(JitterConfig::default());
        for s in 0..500u32 {
            let jitter = if s % 2 == 0 { 0 } else { 16_000 };
            jb.push(s, ts(s), u64::from(s) * F + jitter, &pkt(s));
            let mut o = [0u8; MAX_PAYLOAD];
            jb.pop(&mut o);
        }
        assert!((jb.target_ms() - 28.0).abs() < 1.0, "target {}", jb.target_ms());

        // Jitter absurdo (200 ms): se limita a 80.
        let mut jb = JitterBuffer::new(JitterConfig::default());
        for s in 0..200u32 {
            let jitter = if s % 2 == 0 { 0 } else { 200_000 };
            jb.push(s, ts(s), u64::from(s) * F + jitter, &pkt(s));
        }
        assert_eq!(jb.target_ms(), 80.0);
    }

    /// Micrófono que entrega ráfagas de 20 ms (dos frames juntos), como el Poco C85
    /// en modo compartido: basta el mínimo de 20 ms, no 50.
    #[test]
    fn regular_bursts_need_little_buffer() {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        let mut o = [0u8; MAX_PAYLOAD];
        let mut playing_pops = 0;
        for s in 0..1000u32 {
            let burst_end = (u64::from(s) / 2 * 2 + 2) * F; // ambos llegan al cerrar la ráfaga
            let jitter = u64::from(s) * 7919 % 1500; // ±1,5 ms de planificación
            jb.push(s, ts(s), burst_end + jitter, &pkt(s));
            if jb.pop(&mut o) != Playout::Silence {
                playing_pops += 1;
            }
        }
        assert!(jb.target_ms() <= 24.0, "target {}", jb.target_ms());
        assert!(jb.jitter_us() > 4000.0, "el jitter RFC sí lo ve: {}", jb.jitter_us());
        assert_eq!(jb.stats().underruns, 0);
        assert!(playing_pops > 950);
    }

    #[test]
    fn delay_spike_raises_target_then_decays() {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        let mut o = [0u8; MAX_PAYLOAD];
        for s in 0..300u32 {
            let spike = if s == 150 { 45_000 } else { 0 };
            jb.push(s, ts(s), u64::from(s) * F + spike, &pkt(s));
            jb.pop(&mut o);
        }
        assert!(jb.target_ms() > 50.0, "el pico de 45 ms sube el objetivo: {}", jb.target_ms());
        for s in 300..3300u32 {
            jb.push(s, ts(s), u64::from(s) * F, &pkt(s));
            jb.pop(&mut o);
        }
        assert!(jb.target_ms() < 25.0, "y baja cuando la red se calma: {}", jb.target_ms());
    }

    #[test]
    fn burst_after_stall_is_trimmed() {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        let mut out = [0u8; MAX_PAYLOAD];
        jb.push(0, ts(0), 0, &pkt(0));
        jb.push(1, ts(1), F, &pkt(1));
        pop_seq(&mut jb);
        // Llegan 30 paquetes de golpe (300 ms).
        for s in 1..31u32 {
            jb.push(s, ts(s), 2 * F, &pkt(s));
        }
        assert!(matches!(jb.pop(&mut out), Playout::Packet(_)));
        assert!(jb.delay_ms() <= 90, "delay {}", jb.delay_ms());
        assert!(jb.stats().dropped > 0);
    }

    #[test]
    fn flush_keeps_learned_target() {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        for s in 0..200u32 {
            let jitter = if s % 2 == 0 { 0 } else { 16_000 };
            jb.push(s, ts(s), u64::from(s) * F + jitter, &pkt(s));
        }
        let target = jb.target_ms();
        assert!(target > 25.0, "target {target}");
        let rebased_before = jb.stats().rebased;
        jb.flush();
        assert_eq!(jb.delay_ms(), 0);
        assert!(!jb.is_playing());
        assert_eq!(jb.target_ms(), target);
        // Vuelve a arrancar con cualquier secuencia.
        jb.push(9000, ts(9000), 0, &pkt(9000));
        assert_eq!(jb.stats().rebased, rebased_before, "tras flush no cuenta como salto");
    }

    #[test]
    fn rejects_oversized_payload() {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        assert_eq!(jb.push(0, 0, 0, &[0u8; MAX_PAYLOAD + 1]), PushResult::TooLarge);
    }
}
