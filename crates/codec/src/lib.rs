//! Procesamiento de audio de PhoneMic, compartido entre PC y Android.
//!
//! * [`opus`]: codificador y decodificador Opus (48 kHz, mono, 10 ms) con FEC y PLC.
//! * [`pcm`]: PCM 16 bits para el modo USB sin compresión.
//! * [`jitter`]: jitter buffer adaptativo de 20 a 80 ms.
//! * [`decoder`]: une el decodificador con las decisiones del jitter buffer.
//! * [`drift`]: compensación de deriva de reloj con `rubato` y un controlador PI.
//!
//! Cadena del receptor (Fase 3):
//!
//! ```text
//! red → JitterBuffer::push      (hilo de red)
//!       JitterBuffer::pop → AudioDecoder::render → DriftResampler → rtrb → PipeWire
//!       └──────────────── hilo de reproducción, al ritmo que vacía PipeWire ────────┘
//! ```

pub mod decoder;
pub mod drift;
pub mod jitter;
pub mod opus;
pub mod pcm;

pub use decoder::AudioDecoder;
pub use drift::{DriftController, DriftResampler};
pub use jitter::{JitterBuffer, JitterConfig, JitterStats, Playout, PushResult};
pub use opus::{EncoderConfig, OpusDecoder, OpusEncoder};

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("Opus: {0}")]
    Opus(#[from] ::opus::Error),
    #[error("tamaño de frame inválido: {0} muestras (se esperan 480)")]
    BadFrameSize(usize),
    #[error("buffer de salida insuficiente")]
    BufferTooSmall,
    #[error("datos corruptos: {0}")]
    Corrupt(&'static str),
    #[error("remuestreo: {0}")]
    Resample(String),
}

#[cfg(test)]
pub(crate) mod test_util {
    use phonemic_protocol::{FRAME_SAMPLES, SAMPLE_RATE};

    /// Frame `index` de una senoidal continua de amplitud 0,5.
    pub fn sine_frame(freq: f64, index: usize) -> Vec<f32> {
        (0..FRAME_SAMPLES)
            .map(|i| {
                let n = (index * FRAME_SAMPLES + i) as f64;
                (0.5 * (std::f64::consts::TAU * freq * n / f64::from(SAMPLE_RATE)).sin()) as f32
            })
            .collect()
    }

    pub fn zero_crossings(x: &[f32]) -> usize {
        x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count()
    }

    pub fn snr_db(reference: &[f32], test: &[f32]) -> f64 {
        let (mut sig, mut noise) = (0f64, 0f64);
        for (r, t) in reference.iter().zip(test) {
            sig += f64::from(*r).powi(2);
            noise += f64::from(r - t).powi(2);
        }
        10.0 * (sig / noise.max(1e-12)).log10()
    }

    /// PRNG mínimo y determinista para simulaciones.
    pub struct XorShift(pub u64);
    impl XorShift {
        pub fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        pub fn below(&mut self, n: u64) -> u64 {
            self.next() % n.max(1)
        }
    }
}
