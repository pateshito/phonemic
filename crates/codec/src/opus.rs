//! Envoltorio de Opus para PhoneMic: 48 kHz, mono, frames de 10 ms.
//!
//! libopus se compila estática (opusic-sys, feature `bundled`), así que no hace
//! falta `libopus` del sistema ni en el PC ni en Android.

use opus::{Application, Bitrate, Channels};
use phonemic_protocol::{FRAME_SAMPLES, SAMPLE_RATE};

use crate::CodecError;

/// Tamaño máximo de un paquete Opus (RFC 6716).
pub const MAX_OPUS_PACKET: usize = 1275;

/// Parámetros del codificador.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EncoderConfig {
    pub bitrate_bps: u32,
    /// FEC in-band: cada paquete lleva una copia de baja calidad del anterior.
    pub fec: bool,
    /// Pérdida esperada (%); Opus decide cuánta redundancia meter. Solo con FEC.
    pub expected_loss_pct: u8,
    /// 0–10. 10 = mejor calidad. Un celular de gama media aguanta 10 sin problema a 10 ms.
    pub complexity: u8,
}

impl Default for EncoderConfig {
    fn default() -> Self {
        Self {
            bitrate_bps: 64_000,
            fec: true,
            // 0 hasta que el PC informe pérdidas: con pérdida > 0 Opus pasa al
            // modo híbrido para poder meter la redundancia (FEC solo existe en SILK).
            expected_loss_pct: 0,
            complexity: 10,
        }
    }
}

/// Codificador Opus. `encode` no asigna memoria.
pub struct OpusEncoder {
    inner: opus::Encoder,
    out: [u8; MAX_OPUS_PACKET],
    config: EncoderConfig,
}

impl OpusEncoder {
    pub fn new(config: EncoderConfig) -> Result<Self, CodecError> {
        // AUDIO y no VOIP: VOIP filtra y "mejora" la voz y, a 64 kbps, salta entre
        // CELT (banda completa) y el modo híbrido SILK (banda de teléfono) según
        // la señal; esos saltos se oyen metálicos y el fondo aparece y desaparece.
        // Con AUDIO y bitrate ≥ 64 kbps queda siempre en CELT (ver
        // `examples/opus_modes.rs`).
        let inner = opus::Encoder::new(SAMPLE_RATE, Channels::Mono, Application::Audio)?;
        let mut enc = Self {
            inner,
            out: [0; MAX_OPUS_PACKET],
            config,
        };
        enc.apply(config)?;
        Ok(enc)
    }

    /// Cambia la configuración en caliente (bitrate, FEC, pérdida esperada).
    pub fn apply(&mut self, config: EncoderConfig) -> Result<(), CodecError> {
        self.inner
            .set_bitrate(Bitrate::Bits(config.bitrate_bps.clamp(6_000, 510_000) as i32))?;
        self.inner.set_inband_fec(config.fec)?;
        self.inner
            .set_packet_loss_perc(if config.fec { config.expected_loss_pct.min(100) as i32 } else { 0 })?;
        self.inner.set_complexity(config.complexity.min(10) as i32)?;
        self.inner.set_vbr(true)?;
        self.config = config;
        Ok(())
    }

    /// Ajusta solo la pérdida esperada (a partir de los ReceiverReport del PC).
    pub fn set_expected_loss(&mut self, pct: u8) -> Result<(), CodecError> {
        let cfg = EncoderConfig {
            expected_loss_pct: pct,
            ..self.config
        };
        if cfg != self.config {
            self.apply(cfg)?;
        }
        Ok(())
    }

    pub fn config(&self) -> EncoderConfig {
        self.config
    }

    /// Codifica exactamente un frame de 10 ms (480 muestras) y devuelve el paquete.
    pub fn encode(&mut self, frame: &[f32]) -> Result<&[u8], CodecError> {
        if frame.len() != FRAME_SAMPLES {
            return Err(CodecError::BadFrameSize(frame.len()));
        }
        let n = self.inner.encode_float(frame, &mut self.out)?;
        Ok(&self.out[..n])
    }
}

/// Decodificador Opus con ocultamiento de pérdidas (PLC) y recuperación por FEC.
pub struct OpusDecoder {
    inner: opus::Decoder,
}

impl OpusDecoder {
    pub fn new() -> Result<Self, CodecError> {
        Ok(Self {
            inner: opus::Decoder::new(SAMPLE_RATE, Channels::Mono)?,
        })
    }

    /// Decodifica un paquete en `out` (480 muestras).
    pub fn decode(&mut self, packet: &[u8], out: &mut [f32]) -> Result<usize, CodecError> {
        check_out(out)?;
        if packet.is_empty() {
            return self.conceal(out);
        }
        Ok(self.inner.decode_float(packet, &mut out[..FRAME_SAMPLES], false)?)
    }

    /// Reconstruye el frame perdido a partir del FEC que trae el paquete *siguiente*.
    pub fn decode_fec(&mut self, next_packet: &[u8], out: &mut [f32]) -> Result<usize, CodecError> {
        check_out(out)?;
        Ok(self
            .inner
            .decode_float(next_packet, &mut out[..FRAME_SAMPLES], true)?)
    }

    /// PLC: inventa un frame plausible cuando no hay nada (paquete vacío a libopus).
    pub fn conceal(&mut self, out: &mut [f32]) -> Result<usize, CodecError> {
        check_out(out)?;
        Ok(self.inner.decode_float(&[], &mut out[..FRAME_SAMPLES], false)?)
    }

    /// Reinicia el estado (tras una reconexión).
    pub fn reset(&mut self) -> Result<(), CodecError> {
        Ok(self.inner.reset_state()?)
    }
}

fn check_out(out: &[f32]) -> Result<(), CodecError> {
    if out.len() < FRAME_SAMPLES {
        Err(CodecError::BadFrameSize(out.len()))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{sine_frame, snr_db, zero_crossings};

    #[test]
    fn encode_decode_sine() {
        let mut enc = OpusEncoder::new(EncoderConfig::default()).unwrap();
        let mut dec = OpusDecoder::new().unwrap();
        let mut decoded = Vec::new();
        let mut original = Vec::new();
        let mut bytes = 0;
        for i in 0..100 {
            let frame = sine_frame(440.0, i);
            let pkt = enc.encode(&frame).unwrap().to_vec();
            bytes += pkt.len();
            let mut out = [0f32; FRAME_SAMPLES];
            assert_eq!(dec.decode(&pkt, &mut out).unwrap(), FRAME_SAMPLES);
            decoded.extend_from_slice(&out);
            original.extend_from_slice(&frame);
        }
        // ~64 kbps → ~80 bytes por paquete de 10 ms.
        let avg = bytes / 100;
        assert!((40..=120).contains(&avg), "promedio {avg} B/paquete");
        // La frecuencia sobrevive al códec (descartamos el arranque).
        let zc = zero_crossings(&decoded[4800..]);
        let hz = zc as f64 / (decoded[4800..].len() as f64 / 48_000.0);
        assert!((hz - 440.0).abs() < 5.0, "frecuencia {hz}");
        // Compensando el retardo del códec, la señal es fiel.
        let delay = best_delay(&original, &decoded);
        let snr = snr_db(&original[..original.len() - delay], &decoded[delay..]);
        assert!(snr > 10.0, "SNR {snr:.1} dB (delay {delay})");
    }

    fn best_delay(a: &[f32], b: &[f32]) -> usize {
        (0..480)
            .max_by(|&x, &y| corr(a, b, x).total_cmp(&corr(a, b, y)))
            .unwrap()
    }

    fn corr(a: &[f32], b: &[f32], d: usize) -> f32 {
        a[4800..9600].iter().zip(&b[4800 + d..9600 + d]).map(|(x, y)| x * y).sum()
    }

    #[test]
    fn plc_and_fec_produce_full_frames() {
        let mut enc = OpusEncoder::new(EncoderConfig::default()).unwrap();
        let mut dec = OpusDecoder::new().unwrap();
        let mut out = [0f32; FRAME_SAMPLES];
        let pkts: Vec<Vec<u8>> = (0..20)
            .map(|i| enc.encode(&sine_frame(300.0, i)).unwrap().to_vec())
            .collect();
        for p in &pkts[..10] {
            dec.decode(p, &mut out).unwrap();
        }
        // Se pierde el 10: lo recuperamos con el FEC del 11.
        assert_eq!(dec.decode_fec(&pkts[11], &mut out).unwrap(), FRAME_SAMPLES);
        let energy: f32 = out.iter().map(|s| s * s).sum();
        assert!(energy > 1.0, "el FEC debería reconstruir señal, energía {energy}");
        dec.decode(&pkts[11], &mut out).unwrap();
        // Se pierden dos seguidos sin FEC disponible: PLC.
        assert_eq!(dec.conceal(&mut out).unwrap(), FRAME_SAMPLES);
        assert_eq!(dec.decode(&[], &mut out).unwrap(), FRAME_SAMPLES);
    }

    #[test]
    fn rejects_wrong_frame_size() {
        let mut enc = OpusEncoder::new(EncoderConfig::default()).unwrap();
        assert!(matches!(
            enc.encode(&[0.0; 100]),
            Err(CodecError::BadFrameSize(100))
        ));
    }

    #[test]
    fn reconfigure_on_the_fly() {
        let mut enc = OpusEncoder::new(EncoderConfig::default()).unwrap();
        enc.set_expected_loss(20).unwrap();
        assert_eq!(enc.config().expected_loss_pct, 20);
        enc.apply(EncoderConfig {
            bitrate_bps: 24_000,
            fec: false,
            ..EncoderConfig::default()
        })
        .unwrap();
        let mut total = 0;
        for i in 0..50 {
            total += enc.encode(&sine_frame(440.0, i)).unwrap().len();
        }
        assert!(total / 50 < 60, "a 24 kbps deberían ser ~30 B/paquete");
    }
}
