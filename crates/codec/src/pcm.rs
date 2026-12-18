//! PCM lineal de 16 bits little-endian (modo sin compresión, pensado para USB).

use phonemic_protocol::FRAME_SAMPLES;

use crate::CodecError;

/// Bytes de un frame PCM16 de 10 ms.
pub const PCM_FRAME_BYTES: usize = FRAME_SAMPLES * 2;

/// Convierte f32 [-1, 1] a i16 LE. Satura en vez de dar la vuelta.
pub fn encode(frame: &[f32], out: &mut [u8]) -> Result<usize, CodecError> {
    let needed = frame.len() * 2;
    let out = out.get_mut(..needed).ok_or(CodecError::BufferTooSmall)?;
    for (s, dst) in frame.iter().zip(out.chunks_exact_mut(2)) {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        dst.copy_from_slice(&v.to_le_bytes());
    }
    Ok(needed)
}

/// Convierte i16 LE a f32.
pub fn decode(data: &[u8], out: &mut [f32]) -> Result<usize, CodecError> {
    if data.len() % 2 != 0 {
        return Err(CodecError::Corrupt("PCM con cantidad impar de bytes"));
    }
    let n = data.len() / 2;
    let out = out.get_mut(..n).ok_or(CodecError::BufferTooSmall)?;
    for (dst, b) in out.iter_mut().zip(data.chunks_exact(2)) {
        *dst = f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0;
    }
    Ok(n)
}

/// PLC simple para PCM: repite el último frame atenuándolo a la mitad cada vez.
#[derive(Debug, Clone)]
pub struct PcmConcealer {
    last: [f32; FRAME_SAMPLES],
    gain: f32,
}

impl Default for PcmConcealer {
    fn default() -> Self {
        Self {
            last: [0.0; FRAME_SAMPLES],
            gain: 0.0,
        }
    }
}

impl PcmConcealer {
    /// Guarda el último frame bueno.
    pub fn remember(&mut self, frame: &[f32]) {
        let n = frame.len().min(FRAME_SAMPLES);
        self.last[..n].copy_from_slice(&frame[..n]);
        self.last[n..].fill(0.0);
        self.gain = 1.0;
    }

    /// Genera un frame de reemplazo con fundido.
    pub fn conceal(&mut self, out: &mut [f32]) -> usize {
        let start = self.gain;
        self.gain *= 0.5;
        let end = self.gain;
        for (i, (dst, s)) in out.iter_mut().zip(self.last.iter()).enumerate() {
            let g = start + (end - start) * (i as f32 / FRAME_SAMPLES as f32);
            *dst = s * g;
        }
        FRAME_SAMPLES.min(out.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_is_close() {
        let frame: Vec<f32> = (0..FRAME_SAMPLES).map(|i| (i as f32 / 240.0) - 1.0).collect();
        let mut bytes = [0u8; PCM_FRAME_BYTES];
        assert_eq!(encode(&frame, &mut bytes).unwrap(), PCM_FRAME_BYTES);
        let mut back = [0f32; FRAME_SAMPLES];
        assert_eq!(decode(&bytes, &mut back).unwrap(), FRAME_SAMPLES);
        for (a, b) in frame.iter().zip(back.iter()) {
            assert!((a - b).abs() < 1.0 / 16_000.0);
        }
    }

    #[test]
    fn clips_instead_of_wrapping() {
        let mut bytes = [0u8; 4];
        encode(&[2.0, -2.0], &mut bytes).unwrap();
        assert_eq!(i16::from_le_bytes([bytes[0], bytes[1]]), i16::MAX);
        assert_eq!(i16::from_le_bytes([bytes[2], bytes[3]]), -i16::MAX);
    }

    #[test]
    fn rejects_bad_input() {
        let mut out = [0f32; 4];
        assert!(decode(&[1, 2, 3], &mut out).is_err());
        assert!(decode(&[0; 10], &mut out).is_err());
    }

    #[test]
    fn concealer_fades_out() {
        let mut c = PcmConcealer::default();
        c.remember(&[1.0; FRAME_SAMPLES]);
        let mut out = [0f32; FRAME_SAMPLES];
        c.conceal(&mut out);
        assert!(out[0] > 0.99 && out[FRAME_SAMPLES - 1] < 0.51);
        for _ in 0..20 {
            c.conceal(&mut out);
        }
        assert!(out.iter().all(|s| s.abs() < 1e-5));
    }
}
