//! Receptor del PC: une la red con el micrófono virtual.
//!
//! ```text
//! tareas de red ──push──▶ JitterBuffer ◀──pop── hilo de reproducción
//!   (AudioSink)            (Mutex)              │ AudioDecoder (Opus/PCM, FEC, PLC)
//!                                               │ DriftController + DriftResampler
//!                                               ▼
//!                                          ring rtrb ──▶ callback RT de PipeWire
//! ```
//!
//! El hilo de reproducción mantiene en el ring un cuántum de PipeWire más 5 ms:
//! así el ritmo lo marca el reloj del PC, y el nivel del jitter buffer
//! refleja la diferencia con el reloj del celular, que el controlador PI corrige.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use log::{info, warn};
use phonemic_codec::jitter::MAX_PAYLOAD;
use phonemic_codec::{AudioDecoder, DriftController, DriftResampler, JitterBuffer, JitterConfig, JitterStats, Playout};
use phonemic_net::{AudioSink, ReceiverStats};
use phonemic_protocol::audio::AudioHeader;
use phonemic_protocol::{Codec, FRAME_SAMPLES, StreamConfig};

use crate::meter::StreamStats;

/// Capacidad del ring entre reproducción y PipeWire (200 ms).
pub const RING_CAPACITY: usize = 48_000 / 5;
/// Margen sobre el cuántum que se mantiene en el ring (5 ms).
const RING_MARGIN: usize = 240;

struct RxState {
    jb: JitterBuffer,
    codec: Option<Codec>,
    /// Cambia en cada sesión nueva o reconfiguración: el hilo de reproducción
    /// recrea el decodificador y reinicia la corrección de deriva.
    epoch: u64,
    peer: Option<String>,
    config: Option<StreamConfig>,
    /// Estadísticas en el último ReceiverReport (para mandar diferencias).
    reported: JitterStats,
}

/// Estado visible para la interfaz / el log.
#[derive(Debug, Clone, Default)]
pub struct RxStatus {
    pub peer: Option<String>,
    pub config: Option<StreamConfig>,
    pub playing: bool,
    pub jitter_ms: f64,
    pub delay_ms: u32,
    pub target_ms: f64,
    pub drift_ppm: f64,
    pub stats: JitterStats,
}

pub struct Receiver {
    state: Mutex<RxState>,
    drift_ppm_bits: AtomicU64,
}

impl Receiver {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(RxState {
                jb: JitterBuffer::new(JitterConfig::default()),
                codec: None,
                epoch: 0,
                peer: None,
                config: None,
                reported: JitterStats::default(),
            }),
            drift_ppm_bits: AtomicU64::new(0f64.to_bits()),
        })
    }

    fn lock(&self) -> MutexGuard<'_, RxState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn status(&self) -> RxStatus {
        let st = self.lock();
        RxStatus {
            peer: st.peer.clone(),
            config: st.config,
            playing: st.jb.is_playing(),
            jitter_ms: st.jb.jitter_us() / 1000.0,
            delay_ms: st.jb.delay_ms(),
            target_ms: st.jb.target_ms(),
            drift_ppm: f64::from_bits(self.drift_ppm_bits.load(Ordering::Relaxed)),
            stats: st.jb.stats(),
        }
    }
}

impl AudioSink for Receiver {
    fn session_started(&self, peer_name: &str, config: &StreamConfig) {
        let mut st = self.lock();
        st.jb.reset();
        st.codec = Some(config.codec);
        st.epoch += 1;
        st.peer = Some(peer_name.to_string());
        st.config = Some(*config);
        st.reported = st.jb.stats();
    }

    fn packet(&self, seq: u32, header: &AudioHeader, payload: &[u8], arrival_us: u64) {
        // Diagnóstico de tiempos de llegada: RUST_LOG=phonemic::receiver=trace
        log::trace!("pkt {seq} {} {arrival_us}", header.timestamp);
        let mut st = self.lock();
        if st.codec == Some(header.codec) {
            st.jb.push(seq, header.timestamp, arrival_us, payload);
        }
    }

    fn session_ended(&self) {
        let mut st = self.lock();
        st.jb.reset();
        st.codec = None;
        st.epoch += 1;
        st.peer = None;
        st.config = None;
    }

    fn report(&self) -> ReceiverStats {
        let mut st = self.lock();
        let now = st.jb.stats();
        let prev = st.reported;
        st.reported = now;
        ReceiverStats {
            received: (now.received - prev.received) as u32,
            lost: (now.lost - prev.lost) as u32,
            jitter_us: st.jb.jitter_us() as u32,
            buffer_ms: st.jb.delay_ms() as u16,
        }
    }
}

/// Lanza el hilo de reproducción. No es de tiempo real: puede bloquear brevemente
/// el mutex del jitter buffer; el callback de PipeWire solo lee el ring.
pub fn spawn_playout(
    rx: Arc<Receiver>,
    mut producer: rtrb::Producer<f32>,
    stats: Arc<StreamStats>,
    running: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("phonemic-playout".into())
        .spawn(move || {
            let mut payload = [0u8; MAX_PAYLOAD];
            let mut frame = [0f32; FRAME_SAMPLES];
            let mut decoder: Option<AudioDecoder> = None;
            let mut ctl = DriftController::new();
            let mut resampler = match DriftResampler::new() {
                Ok(r) => r,
                Err(e) => {
                    warn!("no se pudo crear el remuestreador: {e}");
                    return;
                }
            };
            let mut epoch = 0u64;
            // Para detectar que PipeWire suspendió el nodo (nadie está grabando).
            let mut last_delivered = stats.delivered_samples();
            let mut last_progress = std::time::Instant::now();
            let mut idle = false;

            while running.load(Ordering::Relaxed) {
                let delivered = stats.delivered_samples();
                if delivered != last_delivered {
                    last_delivered = delivered;
                    last_progress = std::time::Instant::now();
                    if idle {
                        idle = false;
                        ctl.reset();
                    }
                } else if last_progress.elapsed() > Duration::from_millis(100) {
                    // Nadie consume: descartamos lo que llega para arrancar con audio
                    // fresco (y no con medio segundo de atraso) cuando alguien escuche.
                    if !idle {
                        idle = true;
                        info!("nadie está usando el micrófono; descartando audio hasta que alguna app lo abra");
                    }
                    rx.lock().jb.flush();
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }

                let quantum = match stats.quantum() {
                    0 => FRAME_SAMPLES,
                    q => q,
                };
                let target_fill = (quantum + RING_MARGIN).min(RING_CAPACITY / 2);
                let occupied = RING_CAPACITY - producer.slots();
                if occupied >= target_fill {
                    thread::sleep(Duration::from_millis(1));
                    continue;
                }

                let (playout, cur_epoch, codec, level, target) = {
                    let mut st = rx.lock();
                    let level = st.jb.level_samples();
                    let p = st.jb.pop(&mut payload);
                    (p, st.epoch, st.codec, level, st.jb.target_samples())
                };
                if cur_epoch != epoch {
                    epoch = cur_epoch;
                    decoder = codec.and_then(|c| match AudioDecoder::new(c) {
                        Ok(d) => Some(d),
                        Err(e) => {
                            warn!("no se pudo crear el decodificador: {e}");
                            None
                        }
                    });
                    ctl.reset();
                    if let Some(c) = codec {
                        info!("reproduciendo {c:?}");
                    }
                }

                let rendered = match decoder.as_mut() {
                    Some(d) => d.render(playout, &payload, &mut frame),
                    None => {
                        frame.fill(0.0);
                        Ok(FRAME_SAMPLES)
                    }
                };
                if let Err(e) = rendered {
                    warn!("error al decodificar: {e}");
                    frame.fill(0.0);
                }

                let ratio = if matches!(playout, Playout::Silence) {
                    ctl.ratio()
                } else {
                    ctl.update(level, target)
                };
                rx.drift_ppm_bits.store(ctl.ppm().to_bits(), Ordering::Relaxed);
                let _ = resampler.set_ratio(ratio);
                let out = match resampler.process(&frame) {
                    Ok(o) => o,
                    Err(e) => {
                        warn!("error al remuestrear: {e}");
                        &frame[..]
                    }
                };

                let n = out.len().min(producer.slots());
                if let Ok(mut chunk) = producer.write_chunk(n) {
                    let (a, b) = chunk.as_mut_slices();
                    a.copy_from_slice(&out[..a.len()]);
                    b.copy_from_slice(&out[a.len()..n]);
                    chunk.commit_all();
                }
            }
        })
        .expect("no se pudo crear el hilo de reproducción")
}

#[cfg(test)]
mod tests {
    use super::*;
    use phonemic_codec::opus::{EncoderConfig, OpusEncoder};

    fn header(seq: u32) -> AudioHeader {
        AudioHeader {
            codec: Codec::Opus,
            flags: 0,
            timestamp: seq * FRAME_SAMPLES as u32,
        }
    }

    #[test]
    fn packets_before_session_or_with_wrong_codec_are_ignored() {
        let rx = Receiver::new();
        rx.packet(0, &header(0), &[1, 2, 3], 0);
        assert_eq!(rx.status().stats.received, 0);
        let mut cfg = StreamConfig::lan_default();
        cfg.codec = Codec::Pcm16;
        rx.session_started("tel", &cfg);
        rx.packet(0, &header(0), &[1, 2, 3], 0);
        assert_eq!(rx.status().stats.received, 0, "códec distinto");
    }

    #[test]
    fn report_sends_differences() {
        let rx = Receiver::new();
        rx.session_started("tel", &StreamConfig::lan_default());
        for s in 0..10 {
            rx.packet(s, &header(s), &[0; 20], u64::from(s) * 10_000);
        }
        assert_eq!(rx.report().received, 10);
        assert_eq!(rx.report().received, 0);
        rx.session_ended();
        assert!(rx.status().peer.is_none());
    }

    /// Cadena completa sin PipeWire: paquetes Opus → playout → ring con 440 Hz.
    #[test]
    fn playout_thread_fills_ring_with_decoded_audio() {
        let rx = Receiver::new();
        let stats = Arc::new(StreamStats::default());
        let running = Arc::new(AtomicBool::new(true));
        let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(RING_CAPACITY);
        let h = spawn_playout(rx.clone(), prod, stats.clone(), running.clone());

        rx.session_started("tel", &StreamConfig::lan_default());
        let mut enc = OpusEncoder::new(EncoderConfig::default()).unwrap();
        let mut out = Vec::new();
        for s in 0..300u32 {
            let frame: Vec<f32> = (0..FRAME_SAMPLES)
                .map(|i| {
                    let n = (s as usize * FRAME_SAMPLES + i) as f32;
                    0.5 * (std::f32::consts::TAU * 440.0 * n / 48_000.0).sin()
                })
                .collect();
            let pkt = enc.encode(&frame).unwrap().to_vec();
            rx.packet(s, &header(s), &pkt, u64::from(s) * 10_000);
            // Simula a PipeWire consumiendo 10 ms (480 muestras) cada 10 ms.
            std::thread::sleep(Duration::from_millis(10));
            for _ in 0..FRAME_SAMPLES {
                if let Ok(v) = cons.pop() {
                    out.push(v);
                }
            }
        }
        running.store(false, Ordering::Relaxed);
        h.join().unwrap();

        let st = rx.status();
        assert!(st.stats.received >= 300);
        let body = &out[out.len() / 3..out.len() * 2 / 3];
        let zc = body.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        let hz = zc as f64 / (body.len() as f64 / 48_000.0);
        assert!((hz - 440.0).abs() < 8.0, "frecuencia {hz}");
        let peak = body.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.3, "pico {peak}");
    }
}
