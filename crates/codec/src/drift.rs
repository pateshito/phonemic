//! Compensación de deriva de reloj.
//!
//! El celular graba con su reloj y el PC reproduce con el de PipeWire. Nunca
//! coinciden: una diferencia de 100 ppm son 180 ms de desfase por cada 30
//! minutos. Si no se corrige, el jitter buffer se llena (más latencia y saltos)
//! o se vacía (cortes).
//!
//! Solución: un controlador PI mira cuánto audio hay encolado comparado con el
//! objetivo y ajusta suavemente la relación de remuestreo de `rubato`
//! (±0,5 % como máximo, inaudible para voz).

use phonemic_protocol::FRAME_SAMPLES;
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Adjustable, Async, FixedAsync, PolynomialDegree, Resampler};

use crate::CodecError;

/// Controlador PI de la relación de remuestreo.
///
/// `ratio > 1` produce más muestras de salida por cada muestra de entrada
/// (el buffer se consume más lento); `ratio < 1`, menos.
#[derive(Debug, Clone)]
pub struct DriftController {
    kp: f64,
    ki: f64,
    alpha: f64,
    max_dev: f64,
    filtered: Option<f64>,
    integral: f64,
    ratio: f64,
}

impl Default for DriftController {
    fn default() -> Self {
        Self {
            // 10 ms de exceso → −0,1 % de relación.
            // Dinámica: e' = 48000·(deriva − kp·e − ki·∫e), con ∫ sumando cada 10 ms.
            // ωn = √(48000·100·ki) ≈ 0,07 rad/s; ζ = 48000·kp / (2ωn) ≈ 0,7.
            // Error en régimen solo con P: 300 ppm / kp ≈ 150 muestras (3 ms).
            kp: 1e-3 / FRAME_SAMPLES as f64,
            ki: 1e-9,
            // Media móvil de ~1 s (se llama una vez por frame de 10 ms).
            alpha: 0.01,
            max_dev: 0.005,
            filtered: None,
            integral: 0.0,
            ratio: 1.0,
        }
    }
}

impl DriftController {
    pub fn new() -> Self {
        Self::default()
    }

    /// Actualiza con el nivel actual (muestras encoladas) y el objetivo. Devuelve la relación.
    pub fn update(&mut self, buffered: f64, target: f64) -> f64 {
        let err = buffered - target;
        let f = match self.filtered {
            None => err,
            Some(prev) => prev + self.alpha * (err - prev),
        };
        self.filtered = Some(f);
        // Anti-windup: la integral sola no puede pasar de la desviación máxima.
        let imax = self.max_dev / self.ki;
        self.integral = (self.integral + f).clamp(-imax, imax);
        let correction = self.kp * f + self.ki * self.integral;
        self.ratio = (1.0 - correction).clamp(1.0 - self.max_dev, 1.0 + self.max_dev);
        self.ratio
    }

    pub fn ratio(&self) -> f64 {
        self.ratio
    }

    /// Corrección actual en partes por millón.
    pub fn ppm(&self) -> f64 {
        (self.ratio - 1.0) * 1e6
    }

    pub fn reset(&mut self) {
        self.filtered = None;
        self.integral = 0.0;
        self.ratio = 1.0;
    }
}

/// Remuestreador de relación variable (rubato, polinómico de 5.º grado).
///
/// Entra siempre un frame de 480 muestras; sale una cantidad variable (≈ 480 × ratio).
/// No asigna memoria en `process`.
pub struct DriftResampler {
    inner: Async<f32>,
    out: Vec<f32>,
}

impl DriftResampler {
    pub fn new() -> Result<Self, CodecError> {
        let inner = Async::<f32>::new_poly(
            1.0,
            1.01,
            PolynomialDegree::Quintic,
            FRAME_SAMPLES,
            1,
            FixedAsync::Input,
        )
        .map_err(|e| CodecError::Resample(e.to_string()))?;
        let out = vec![0.0; inner.output_frames_max()];
        Ok(Self { inner, out })
    }

    /// Cambia la relación (con rampa suave dentro del próximo bloque).
    pub fn set_ratio(&mut self, ratio: f64) -> Result<(), CodecError> {
        self.inner
            .set_resample_ratio_relative(ratio, true)
            .map_err(|e| CodecError::Resample(e.to_string()))
    }

    /// Procesa exactamente `FRAME_SAMPLES` muestras.
    pub fn process(&mut self, input: &[f32]) -> Result<&[f32], CodecError> {
        if input.len() != FRAME_SAMPLES {
            return Err(CodecError::BadFrameSize(input.len()));
        }
        let inp = InterleavedSlice::new(input, 1, input.len())
            .map_err(|e| CodecError::Resample(e.to_string()))?;
        let cap = self.out.len();
        let mut outp = InterleavedSlice::new_mut(&mut self.out, 1, cap)
            .map_err(|e| CodecError::Resample(e.to_string()))?;
        let (_, produced) = self
            .inner
            .process_into_buffer(&inp, &mut outp, None)
            .map_err(|e| CodecError::Resample(e.to_string()))?;
        Ok(&self.out[..produced])
    }

    /// Retardo que introduce el remuestreador, en muestras de salida.
    pub fn delay(&self) -> usize {
        self.inner.output_delay()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jitter::{JitterBuffer, JitterConfig, Playout};
    use crate::test_util::{XorShift, sine_frame, zero_crossings};
    use phonemic_protocol::{FRAME_MS, SAMPLE_RATE};
    use std::collections::VecDeque;

    #[test]
    fn controller_direction() {
        let mut c = DriftController::new();
        assert!(c.update(2000.0, 960.0) < 1.0, "exceso → consumir más rápido");
        c.reset();
        assert!(c.update(0.0, 960.0) > 1.0, "falta → consumir más lento");
        c.reset();
        assert_eq!(c.update(960.0, 960.0), 1.0);
    }

    #[test]
    fn controller_is_bounded() {
        let mut c = DriftController::new();
        for _ in 0..100_000 {
            c.update(1e9, 0.0);
        }
        assert!((c.ratio() - 0.995).abs() < 1e-12);
        assert!((c.ppm() + 5000.0).abs() < 1e-6);
    }

    #[test]
    fn resampler_follows_ratio_and_keeps_pitch() {
        let mut r = DriftResampler::new().unwrap();
        let ratio = 1.002;
        r.set_ratio(ratio).unwrap();
        let mut out = Vec::new();
        let frames = 500;
        for i in 0..frames {
            out.extend_from_slice(r.process(&sine_frame(1000.0, i)).unwrap());
        }
        let expected = (frames * FRAME_SAMPLES) as f64 * ratio;
        let rel = out.len() as f64 / expected;
        assert!((rel - 1.0).abs() < 2e-3, "salida {} vs {expected}", out.len());
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.05));
        // 1000 Hz estirados 0,2 % → 998 Hz al reproducir a 48 kHz.
        let tail = &out[out.len() / 2..];
        let hz = zero_crossings(tail) as f64 / (tail.len() as f64 / f64::from(SAMPLE_RATE));
        assert!((hz - 1000.0 / ratio).abs() < 3.0, "frecuencia {hz}");
    }

    #[test]
    fn rejects_wrong_input_size() {
        let mut r = DriftResampler::new().unwrap();
        assert!(r.process(&[0.0; 10]).is_err());
    }

    /// Resultado de una simulación de llamada.
    struct SimResult {
        final_delay_ms: f64,
        target_ms: f64,
        /// Corrección promedio del último minuto.
        ppm: f64,
        underruns: u64,
        dropped: u64,
        late: u64,
        max_delay_ms: f64,
    }

    /// Simula `minutes` de llamada con relojes desfasados `clock_ppm` y jitter
    /// uniforme de 0..`jitter_ms`, a pasos de 1 ms. El consumidor saca 48 muestras
    /// por ms (reloj del PC) y pide frames al jitter buffer según el ratio del PI.
    fn simulate(minutes: u64, clock_ppm: f64, jitter_ms: u64) -> SimResult {
        let mut jb = JitterBuffer::new(JitterConfig::default());
        let mut ctl = DriftController::new();
        let mut rng = XorShift(0x1234_5678_9abc_def0);
        let mut pending: VecDeque<(u64, u32)> = VecDeque::new(); // (llegada µs, seq)
        let mut next_send_seq = 0u32;
        let frame_us = f64::from(FRAME_MS) * 1000.0 / (1.0 + clock_ppm * 1e-6);
        let mut out_debt = 0.0f64; // muestras de salida que faltan entregar
        let mut buf = [0u8; crate::jitter::MAX_PAYLOAD];
        let mut max_delay = 0.0f64;
        let warmup_ms = 20_000;
        let total_ms = minutes * 60_000;
        let mut underruns_after_warmup = 0;
        let mut dropped_at_warmup = 0;
        let (mut ppm_sum, mut ppm_n) = (0.0, 0u64);

        for now_ms in 0..total_ms {
            let now_us = now_ms * 1000;
            // El celular manda frames con su reloj.
            while (f64::from(next_send_seq) * frame_us) as u64 <= now_us {
                let send = (f64::from(next_send_seq) * frame_us) as u64;
                let arrival = send + rng.below(jitter_ms * 1000 + 1);
                pending.push_back((arrival, next_send_seq));
                next_send_seq += 1;
            }
            // Entrega por la red (pueden llegar desordenados).
            let mut i = 0;
            while i < pending.len().min(32) {
                if pending[i].0 <= now_us {
                    let (arr, s) = pending.remove(i).unwrap();
                    jb.push(s, s * FRAME_SAMPLES as u32, arr, &s.to_be_bytes());
                } else {
                    i += 1;
                }
            }
            // PipeWire consume 48 muestras por ms.
            out_debt += f64::from(SAMPLE_RATE) / 1000.0;
            while out_debt > 0.0 {
                let before = jb.stats().underruns;
                let level = jb.level_samples();
                let p = jb.pop(&mut buf);
                if now_ms > warmup_ms && jb.stats().underruns > before {
                    underruns_after_warmup += 1;
                }
                let ratio = if matches!(p, Playout::Silence) {
                    1.0
                } else {
                    ctl.update(level, jb.target_samples())
                };
                out_debt -= FRAME_SAMPLES as f64 * ratio;
            }
            if now_ms == warmup_ms {
                dropped_at_warmup = jb.stats().dropped;
            }
            if now_ms > warmup_ms {
                max_delay = max_delay.max(f64::from(jb.delay_ms()));
            }
            if now_ms + 60_000 >= total_ms {
                ppm_sum += ctl.ppm();
                ppm_n += 1;
            }
        }
        SimResult {
            final_delay_ms: f64::from(jb.delay_ms()),
            target_ms: jb.target_ms(),
            ppm: ppm_sum / ppm_n as f64,
            underruns: underruns_after_warmup,
            dropped: jb.stats().dropped - dropped_at_warmup,
            late: jb.stats().late,
            max_delay_ms: max_delay,
        }
    }

    fn check(r: &SimResult, clock_ppm: f64) {
        eprintln!(
            "deriva {clock_ppm:+} ppm → corrección {:+.1} ppm, retardo {} ms (objetivo {:.1}), máx {} ms, underruns {}, descartados {}, tardíos {}",
            r.ppm, r.final_delay_ms, r.target_ms, r.max_delay_ms, r.underruns, r.dropped, r.late
        );
        assert_eq!(r.underruns, 0, "underruns tras el arranque");
        assert_eq!(r.dropped, 0, "frames descartados tras el arranque");
        assert!(
            (r.final_delay_ms - r.target_ms).abs() <= 20.0,
            "retardo final {} ms vs objetivo {} ms",
            r.final_delay_ms,
            r.target_ms
        );
        assert!(r.max_delay_ms <= 90.0, "retardo máximo {} ms", r.max_delay_ms);
        // El PI debe haber encontrado la deriva: ratio ≈ 1 − ppm.
        assert!(
            (r.ppm + clock_ppm).abs() < 100.0,
            "corrección {} ppm para deriva {clock_ppm} ppm",
            r.ppm
        );
    }

    /// Criterio de aceptación: 30 minutos sin cortes ni deriva acumulada.
    #[test]
    fn thirty_minutes_phone_clock_fast() {
        let r = simulate(30, 300.0, 4);
        check(&r, 300.0);
    }

    #[test]
    fn thirty_minutes_phone_clock_slow() {
        let r = simulate(30, -300.0, 4);
        check(&r, -300.0);
    }

    #[test]
    fn wifi_like_jitter() {
        let r = simulate(5, 120.0, 25);
        assert_eq!(r.underruns, 0);
        assert!(r.target_ms > 25.0, "con 25 ms de jitter el objetivo debe subir");
        assert!(r.late < 50, "paquetes tardíos: {}", r.late);
    }
}
