//! Decodificador unificado (Opus o PCM) que traduce las decisiones del jitter buffer
//! en muestras listas para reproducir.
//!
//! El códec es fijo por sesión (se elige en `Configure`). Para cambiarlo se crea
//! un decodificador nuevo y se reinicia el jitter buffer.

use phonemic_protocol::{Codec, FRAME_SAMPLES};

use crate::jitter::Playout;
use crate::opus::OpusDecoder;
use crate::pcm::{self, PcmConcealer};
use crate::CodecError;

pub enum AudioDecoder {
    Opus(OpusDecoder),
    /// En caja: guarda un frame entero (1,9 KB) para el PLC.
    Pcm(Box<PcmConcealer>),
}

impl AudioDecoder {
    pub fn new(codec: Codec) -> Result<Self, CodecError> {
        Ok(match codec {
            Codec::Opus => Self::Opus(OpusDecoder::new()?),
            Codec::Pcm16 => Self::Pcm(Box::default()),
        })
    }

    pub fn codec(&self) -> Codec {
        match self {
            Self::Opus(_) => Codec::Opus,
            Self::Pcm(_) => Codec::Pcm16,
        }
    }

    /// Produce un frame de 10 ms en `out` según lo que decidió el jitter buffer.
    /// `payload` es el buffer que se le pasó a `JitterBuffer::pop`.
    pub fn render(
        &mut self,
        playout: Playout,
        payload: &[u8],
        out: &mut [f32],
    ) -> Result<usize, CodecError> {
        if out.len() < FRAME_SAMPLES {
            return Err(CodecError::BadFrameSize(out.len()));
        }
        let out = &mut out[..FRAME_SAMPLES];
        let n = match (self, playout) {
            (_, Playout::Silence) => {
                out.fill(0.0);
                FRAME_SAMPLES
            }
            (Self::Opus(d), Playout::Packet(len)) => d.decode(&payload[..len], out)?,
            (Self::Opus(d), Playout::LostWithFec(len)) => d.decode_fec(&payload[..len], out)?,
            (Self::Opus(d), Playout::Lost) => d.conceal(out)?,
            (Self::Pcm(c), Playout::Packet(len)) => {
                let n = pcm::decode(&payload[..len], out)?;
                out[n..].fill(0.0);
                c.remember(out);
                FRAME_SAMPLES
            }
            (Self::Pcm(c), Playout::LostWithFec(_) | Playout::Lost) => c.conceal(out),
        };
        // Un paquete corto (no debería pasar) se completa con silencio.
        if n < FRAME_SAMPLES {
            out[n..].fill(0.0);
        }
        Ok(FRAME_SAMPLES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opus::{EncoderConfig, OpusEncoder};
    use crate::test_util::sine_frame;

    #[test]
    fn opus_render_paths() {
        let mut enc = OpusEncoder::new(EncoderConfig::default()).unwrap();
        let mut dec = AudioDecoder::new(Codec::Opus).unwrap();
        assert_eq!(dec.codec(), Codec::Opus);
        let mut out = [1f32; FRAME_SAMPLES];
        dec.render(Playout::Silence, &[], &mut out).unwrap();
        assert!(out.iter().all(|&s| s == 0.0));
        for i in 0..5 {
            let p = enc.encode(&sine_frame(440.0, i)).unwrap().to_vec();
            dec.render(Playout::Packet(p.len()), &p, &mut out).unwrap();
        }
        let p = enc.encode(&sine_frame(440.0, 6)).unwrap().to_vec();
        assert_eq!(dec.render(Playout::LostWithFec(p.len()), &p, &mut out).unwrap(), FRAME_SAMPLES);
        assert_eq!(dec.render(Playout::Lost, &[], &mut out).unwrap(), FRAME_SAMPLES);
    }

    #[test]
    fn pcm_render_paths() {
        let mut dec = AudioDecoder::new(Codec::Pcm16).unwrap();
        let frame = sine_frame(440.0, 0);
        let mut bytes = [0u8; pcm::PCM_FRAME_BYTES];
        pcm::encode(&frame, &mut bytes).unwrap();
        let mut out = [0f32; FRAME_SAMPLES];
        dec.render(Playout::Packet(bytes.len()), &bytes, &mut out).unwrap();
        assert!((out[100] - frame[100]).abs() < 1e-3);
        dec.render(Playout::Lost, &[], &mut out).unwrap();
        assert!(out[0].abs() <= frame[0].abs() + 1e-3);
    }
}
