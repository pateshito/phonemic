//! Medidor de nivel (VU) y contadores compartidos entre el callback de audio y la UI.
//!
//! Todo es atómico y sin bloqueos para que el hilo de tiempo real de PipeWire
//! pueda actualizarlo sin asignar memoria ni tomar mutex.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use phonemic_net::MuteSwitch;

/// Estadísticas del stream, escritas por el callback y leídas por la UI/log.
#[derive(Debug)]
pub struct StreamStats {
    /// Ganancia lineal que aplica el callback, como bits de `f32` (la UI la cambia en vivo).
    gain_bits: AtomicU32,
    /// Silenciado: sale silencio, pero la sesión y el micrófono virtual siguen vivos.
    /// Compartido con la red, que lo mantiene igual al del celular.
    pub mute: Arc<MuteSwitch>,
    /// Pico desde la última lectura, como bits de `f32` (lineal, 0.0–1.0+).
    peak_bits: AtomicU32,
    /// Muestras rellenadas con silencio porque el ring buffer estaba vacío.
    underrun_samples: AtomicU64,
    /// Muestras entregadas a PipeWire en total.
    delivered_samples: AtomicU64,
    /// Último cuántum (frames por ciclo) que pidió el grafo.
    quantum: AtomicU32,
}

impl Default for StreamStats {
    fn default() -> Self {
        Self {
            gain_bits: AtomicU32::new(1f32.to_bits()),
            mute: Arc::default(),
            peak_bits: AtomicU32::new(0),
            underrun_samples: AtomicU64::new(0),
            delivered_samples: AtomicU64::new(0),
            quantum: AtomicU32::new(0),
        }
    }
}

impl StreamStats {
    /// Ganancia lineal que hay que aplicar (0 si está silenciado). Seguro para tiempo real.
    #[inline]
    pub fn gain(&self) -> f32 {
        if self.is_muted() {
            return 0.0;
        }
        f32::from_bits(self.gain_bits.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn is_muted(&self) -> bool {
        self.mute.is_muted()
    }

    /// Silencia sin tocar la ganancia elegida: al reactivar vuelve a la misma.
    pub fn set_muted(&self, muted: bool) {
        self.mute.set(muted);
    }

    pub fn set_gain(&self, linear: f32) {
        self.gain_bits.store(linear.max(0.0).to_bits(), Ordering::Relaxed);
    }

    /// Alterna y devuelve el estado nuevo.
    pub fn toggle_muted(&self) -> bool {
        self.mute.toggle()
    }

    /// Registra un bloque procesado. Seguro para tiempo real.
    #[inline]
    pub fn record(&self, block_peak: f32, delivered: usize, underrun: usize) {
        // Guardamos el máximo entre el pico acumulado y el del bloque.
        let mut cur = self.peak_bits.load(Ordering::Relaxed);
        while block_peak > f32::from_bits(cur) {
            match self.peak_bits.compare_exchange_weak(
                cur,
                block_peak.to_bits(),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
        self.delivered_samples
            .fetch_add(delivered as u64, Ordering::Relaxed);
        if underrun > 0 {
            self.underrun_samples
                .fetch_add(underrun as u64, Ordering::Relaxed);
        }
    }

    /// Registra el cuántum pedido por el grafo. Seguro para tiempo real.
    #[inline]
    pub fn record_quantum(&self, frames: usize) {
        if frames > 0 {
            self.quantum.store(frames as u32, Ordering::Relaxed);
        }
    }

    /// Último cuántum conocido (0 si todavía no corrió el grafo).
    pub fn quantum(&self) -> usize {
        self.quantum.load(Ordering::Relaxed) as usize
    }

    /// Lee y reinicia el pico (para un VU que decae entre lecturas).
    pub fn take_peak(&self) -> f32 {
        f32::from_bits(self.peak_bits.swap(0f32.to_bits(), Ordering::Relaxed))
    }

    pub fn underrun_samples(&self) -> u64 {
        self.underrun_samples.load(Ordering::Relaxed)
    }

    pub fn delivered_samples(&self) -> u64 {
        self.delivered_samples.load(Ordering::Relaxed)
    }
}

/// Convierte un nivel lineal a dBFS (con piso en -96 dB).
pub fn to_dbfs(linear: f32) -> f32 {
    if linear <= 1e-5 {
        -96.0
    } else {
        20.0 * linear.log10()
    }
}

/// Convierte dB a factor lineal.
pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Barra de VU en texto para el modo sin interfaz.
pub fn vu_bar(dbfs: f32, width: usize) -> String {
    let frac = ((dbfs + 60.0) / 60.0).clamp(0.0, 1.0);
    let filled = (frac * width as f32).round() as usize;
    format!("{}{}", "█".repeat(filled), "·".repeat(width - filled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peak_keeps_max_and_resets() {
        let s = StreamStats::default();
        s.record(0.2, 10, 0);
        s.record(0.7, 10, 0);
        s.record(0.1, 10, 3);
        assert_eq!(s.take_peak(), 0.7);
        assert_eq!(s.take_peak(), 0.0);
        assert_eq!(s.delivered_samples(), 30);
        assert_eq!(s.underrun_samples(), 3);
        assert_eq!(s.gain(), 1.0);
        s.set_gain(0.5);
        assert_eq!(s.gain(), 0.5);
        s.set_muted(true);
        assert_eq!(s.gain(), 0.0);
        s.set_gain(2.0);
        assert_eq!(s.gain(), 0.0, "mover la ganancia no reactiva el micrófono");
        s.set_muted(false);
        assert_eq!(s.gain(), 2.0);
        assert!(s.toggle_muted() && s.is_muted());
        assert!(!s.toggle_muted() && !s.is_muted());
    }

    #[test]
    fn db_conversions() {
        assert!((to_dbfs(1.0)).abs() < 1e-6);
        assert!((to_dbfs(0.5) + 6.0206).abs() < 1e-3);
        assert_eq!(to_dbfs(0.0), -96.0);
        assert!((db_to_gain(0.0) - 1.0).abs() < 1e-6);
        assert!((db_to_gain(-6.0206) - 0.5).abs() < 1e-3);
    }

    #[test]
    fn vu_bar_width() {
        assert_eq!(vu_bar(0.0, 10).chars().count(), 10);
        assert_eq!(vu_bar(-100.0, 10), "··········");
        assert_eq!(vu_bar(0.0, 10), "██████████");
    }
}
