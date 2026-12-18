//! Generador de tono senoidal para la prueba de concepto (Fase 1).
//!
//! Usa un acumulador de fase en `f64` para que no haya deriva de frecuencia
//! ni pérdida de precisión aunque corra durante horas.

use std::f64::consts::TAU;

/// Oscilador senoidal mono que produce muestras `f32` en el rango [-amplitud, amplitud].
#[derive(Debug, Clone)]
pub struct ToneGenerator {
    phase: f64,
    step: f64,
    amplitude: f32,
}

impl ToneGenerator {
    /// Crea un oscilador de `freq_hz` a `sample_rate` Hz con la amplitud dada (0.0–1.0).
    pub fn new(freq_hz: f64, sample_rate: u32, amplitude: f32) -> Self {
        assert!(sample_rate > 0, "sample_rate debe ser > 0");
        Self {
            phase: 0.0,
            step: TAU * freq_hz / f64::from(sample_rate),
            amplitude: amplitude.clamp(0.0, 1.0),
        }
    }

    /// Devuelve la siguiente muestra.
    #[inline]
    pub fn next_sample(&mut self) -> f32 {
        let s = self.phase.sin() as f32 * self.amplitude;
        self.phase += self.step;
        if self.phase >= TAU {
            self.phase -= TAU;
        }
        s
    }

    /// Llena `out` con muestras consecutivas.
    pub fn fill(&mut self, out: &mut [f32]) {
        for s in out {
            *s = self.next_sample();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amplitude_is_respected() {
        let mut g = ToneGenerator::new(440.0, 48_000, 0.5);
        let mut buf = vec![0.0f32; 48_000];
        g.fill(&mut buf);
        let peak = buf.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((peak - 0.5).abs() < 1e-3, "pico = {peak}");
    }

    #[test]
    fn frequency_is_correct() {
        // Cuenta cruces por cero ascendentes en 1 s: deben ser ~440.
        let mut g = ToneGenerator::new(440.0, 48_000, 1.0);
        let mut buf = vec![0.0f32; 48_000];
        g.fill(&mut buf);
        let crossings = buf.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        assert!((439..=441).contains(&crossings), "cruces = {crossings}");
    }

    #[test]
    fn phase_stays_bounded() {
        let mut g = ToneGenerator::new(997.0, 48_000, 1.0);
        for _ in 0..10_000_000 {
            g.next_sample();
        }
        assert!((0.0..TAU).contains(&g.phase));
    }

    #[test]
    fn amplitude_is_clamped() {
        let g = ToneGenerator::new(440.0, 48_000, 3.0);
        assert_eq!(g.amplitude, 1.0);
    }
}
