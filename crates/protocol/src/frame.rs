//! Framing del canal TCP: `[longitud u32 BE][kind u8][cuerpo]`.
//!
//! `longitud` cuenta `kind + cuerpo`. El decodificador es incremental: se le
//! entregan bytes a medida que llegan del socket y devuelve frames completos.

use crate::ProtocolError;

/// Tamaño máximo de un frame (kind + cuerpo). Noise limita los mensajes a 65535.
pub const MAX_FRAME_LEN: usize = 65_536;
const LEN_PREFIX: usize = 4;

/// Qué contiene el frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameKind {
    /// Mensaje del handshake Noise XX (en claro, es parte del protocolo Noise).
    Handshake = 0,
    /// `ControlMessage` cifrado.
    Control = 1,
    /// Datagrama de audio (mismo formato que en UDP). Se usa en modo USB.
    Audio = 2,
}

impl TryFrom<u8> for FrameKind {
    type Error = ProtocolError;
    fn try_from(v: u8) -> Result<Self, Self::Error> {
        match v {
            0 => Ok(Self::Handshake),
            1 => Ok(Self::Control),
            2 => Ok(Self::Audio),
            other => Err(ProtocolError::UnknownFrameKind(other)),
        }
    }
}

/// Agrega un frame a `out`.
pub fn encode_frame(kind: FrameKind, body: &[u8], out: &mut Vec<u8>) -> Result<(), ProtocolError> {
    let len = body.len() + 1;
    if len > MAX_FRAME_LEN {
        return Err(ProtocolError::FrameTooLarge(len));
    }
    out.reserve(LEN_PREFIX + len);
    out.extend_from_slice(&(len as u32).to_be_bytes());
    out.push(kind as u8);
    out.extend_from_slice(body);
    Ok(())
}

/// Decodificador incremental de frames.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
    /// Bytes ya consumidos al inicio de `buf` (se compacta de a ratos).
    start: usize,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Agrega bytes recibidos.
    pub fn push(&mut self, data: &[u8]) {
        if self.start > 0 && self.start >= self.buf.len() / 2 {
            self.buf.drain(..self.start);
            self.start = 0;
        }
        self.buf.extend_from_slice(data);
    }

    /// Devuelve el siguiente frame completo, si lo hay.
    ///
    /// Un error es fatal para la conexión (el stream quedó desincronizado).
    pub fn next_frame(&mut self) -> Result<Option<(FrameKind, Vec<u8>)>, ProtocolError> {
        let pending = &self.buf[self.start..];
        if pending.len() < LEN_PREFIX {
            return Ok(None);
        }
        let len = u32::from_be_bytes([pending[0], pending[1], pending[2], pending[3]]) as usize;
        if len == 0 {
            return Err(ProtocolError::TooShort(0));
        }
        if len > MAX_FRAME_LEN {
            return Err(ProtocolError::FrameTooLarge(len));
        }
        if pending.len() < LEN_PREFIX + len {
            return Ok(None);
        }
        let kind = FrameKind::try_from(pending[LEN_PREFIX])?;
        let body = pending[LEN_PREFIX + 1..LEN_PREFIX + len].to_vec();
        self.start += LEN_PREFIX + len;
        Ok(Some((kind, body)))
    }

    /// Bytes recibidos que todavía no forman un frame completo.
    pub fn buffered(&self) -> usize {
        self.buf.len() - self.start
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_byte_by_byte() {
        let mut wire = Vec::new();
        encode_frame(FrameKind::Handshake, b"hola", &mut wire).unwrap();
        encode_frame(FrameKind::Control, b"", &mut wire).unwrap();
        encode_frame(FrameKind::Audio, &[9u8; 300], &mut wire).unwrap();

        let mut dec = FrameDecoder::new();
        let mut got = Vec::new();
        for b in &wire {
            dec.push(std::slice::from_ref(b));
            while let Some(f) = dec.next_frame().unwrap() {
                got.push(f);
            }
        }
        assert_eq!(got.len(), 3);
        assert_eq!(got[0], (FrameKind::Handshake, b"hola".to_vec()));
        assert_eq!(got[1], (FrameKind::Control, vec![]));
        assert_eq!(got[2], (FrameKind::Audio, vec![9u8; 300]));
        assert_eq!(dec.buffered(), 0);
    }

    #[test]
    fn many_frames_in_one_push() {
        let mut wire = Vec::new();
        for i in 0..1000u32 {
            encode_frame(FrameKind::Audio, &i.to_be_bytes(), &mut wire).unwrap();
        }
        let mut dec = FrameDecoder::new();
        dec.push(&wire);
        for i in 0..1000u32 {
            let (_, body) = dec.next_frame().unwrap().unwrap();
            assert_eq!(body, i.to_be_bytes());
        }
        assert!(dec.next_frame().unwrap().is_none());
    }

    #[test]
    fn rejects_oversized_and_unknown() {
        let mut dec = FrameDecoder::new();
        dec.push(&(MAX_FRAME_LEN as u32 + 1).to_be_bytes());
        assert!(matches!(dec.next_frame(), Err(ProtocolError::FrameTooLarge(_))));

        let mut dec = FrameDecoder::new();
        dec.push(&[0, 0, 0, 1, 77]);
        assert_eq!(dec.next_frame(), Err(ProtocolError::UnknownFrameKind(77)));

        let mut out = Vec::new();
        assert!(encode_frame(FrameKind::Audio, &vec![0; MAX_FRAME_LEN], &mut out).is_err());
    }
}
