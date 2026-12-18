//! Formato binario de los paquetes de audio.
//!
//! Se escribe a mano (no con serde) porque es el camino caliente: 100 paquetes
//! por segundo, sin asignaciones de memoria.
//!
//! ```text
//! Datagrama = OuterHeader (en claro) + cifrado(InnerHeader + payload)
//!
//! OuterHeader (9 bytes, big-endian)
//!   0      kind        u8   (1 = audio)
//!   1..5   session_id  u32  sesión asignada por el PC en HelloAck
//!   5..9   seq         u32  número de secuencia; también es el nonce del cifrado
//!
//! InnerHeader (6 bytes, big-endian, va cifrado y autenticado)
//!   0      codec       u8   (1 = Opus, 2 = PCM 16 bits)
//!   1      flags       u8   (bit 0 = el emisor tiene FEC activado)
//!   2..6   timestamp   u32  posición en muestras a 48 kHz del primer sample
//! ```
//!
//! El número de secuencia va en claro porque el receptor lo necesita para
//! descifrar (es el nonce). Igual queda autenticado: si alguien lo cambia,
//! falla el descifrado.

use crate::ProtocolError;

pub const OUTER_HEADER_LEN: usize = 9;
pub const INNER_HEADER_LEN: usize = 6;

/// Bit de `flags`: el emisor está mandando FEC in-band de Opus.
pub const FLAG_FEC: u8 = 0b0000_0001;

/// Tipo de datagrama (primer byte del OuterHeader).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PacketKind {
    Audio = 1,
}

impl TryFrom<u8> for PacketKind {
    type Error = ProtocolError;
    fn try_from(v: u8) -> Result<Self, Self::Error> {
        match v {
            1 => Ok(Self::Audio),
            other => Err(ProtocolError::UnknownKind(other)),
        }
    }
}

/// Códec del payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum Codec {
    /// Opus 48 kHz mono, frames de 10 ms.
    Opus = 1,
    /// PCM lineal 16 bits little-endian, mono (solo recomendable por USB).
    Pcm16 = 2,
}

impl TryFrom<u8> for Codec {
    type Error = ProtocolError;
    fn try_from(v: u8) -> Result<Self, Self::Error> {
        match v {
            1 => Ok(Self::Opus),
            2 => Ok(Self::Pcm16),
            other => Err(ProtocolError::UnknownCodec(other)),
        }
    }
}

/// Encabezado en claro del datagrama.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OuterHeader {
    pub kind: PacketKind,
    pub session_id: u32,
    pub seq: u32,
}

impl OuterHeader {
    /// Escribe el encabezado al inicio de `out`. Devuelve los bytes escritos.
    pub fn write(&self, out: &mut [u8]) -> Result<usize, ProtocolError> {
        let out = out
            .get_mut(..OUTER_HEADER_LEN)
            .ok_or(ProtocolError::BufferTooSmall)?;
        out[0] = self.kind as u8;
        out[1..5].copy_from_slice(&self.session_id.to_be_bytes());
        out[5..9].copy_from_slice(&self.seq.to_be_bytes());
        Ok(OUTER_HEADER_LEN)
    }

    /// Lee el encabezado y devuelve el resto del datagrama (la parte cifrada).
    pub fn parse(data: &[u8]) -> Result<(Self, &[u8]), ProtocolError> {
        if data.len() < OUTER_HEADER_LEN {
            return Err(ProtocolError::TooShort(data.len()));
        }
        let kind = PacketKind::try_from(data[0])?;
        let session_id = u32::from_be_bytes([data[1], data[2], data[3], data[4]]);
        let seq = u32::from_be_bytes([data[5], data[6], data[7], data[8]]);
        Ok((
            Self {
                kind,
                session_id,
                seq,
            },
            &data[OUTER_HEADER_LEN..],
        ))
    }
}

/// Encabezado cifrado del audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioHeader {
    pub codec: Codec,
    pub flags: u8,
    /// Posición en muestras (48 kHz) del primer sample del frame.
    pub timestamp: u32,
}

impl AudioHeader {
    /// Escribe encabezado + payload en `out` (texto plano antes de cifrar).
    pub fn encode(&self, payload: &[u8], out: &mut [u8]) -> Result<usize, ProtocolError> {
        let total = INNER_HEADER_LEN + payload.len();
        let out = out.get_mut(..total).ok_or(ProtocolError::BufferTooSmall)?;
        out[0] = self.codec as u8;
        out[1] = self.flags;
        out[2..6].copy_from_slice(&self.timestamp.to_be_bytes());
        out[INNER_HEADER_LEN..].copy_from_slice(payload);
        Ok(total)
    }

    /// Separa encabezado y payload (texto plano ya descifrado).
    pub fn decode(data: &[u8]) -> Result<(Self, &[u8]), ProtocolError> {
        if data.len() < INNER_HEADER_LEN {
            return Err(ProtocolError::TooShort(data.len()));
        }
        let codec = Codec::try_from(data[0])?;
        let flags = data[1];
        let timestamp = u32::from_be_bytes([data[2], data[3], data[4], data[5]]);
        Ok((
            Self {
                codec,
                flags,
                timestamp,
            },
            &data[INNER_HEADER_LEN..],
        ))
    }

    pub fn has_fec(&self) -> bool {
        self.flags & FLAG_FEC != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outer_roundtrip() {
        let h = OuterHeader {
            kind: PacketKind::Audio,
            session_id: 0xDEAD_BEEF,
            seq: 0x0102_0304,
        };
        let mut buf = [0u8; 32];
        let n = h.write(&mut buf).unwrap();
        buf[n..n + 3].copy_from_slice(b"abc");
        let (parsed, rest) = OuterHeader::parse(&buf[..n + 3]).unwrap();
        assert_eq!(parsed, h);
        assert_eq!(rest, b"abc");
        // Formato fijo en la red (big-endian).
        assert_eq!(&buf[..9], &[1, 0xDE, 0xAD, 0xBE, 0xEF, 1, 2, 3, 4]);
    }

    #[test]
    fn inner_roundtrip() {
        let h = AudioHeader {
            codec: Codec::Opus,
            flags: FLAG_FEC,
            timestamp: 480 * 1000,
        };
        let payload = [7u8; 80];
        let mut buf = [0u8; 128];
        let n = h.encode(&payload, &mut buf).unwrap();
        assert_eq!(n, INNER_HEADER_LEN + 80);
        let (parsed, p) = AudioHeader::decode(&buf[..n]).unwrap();
        assert_eq!(parsed, h);
        assert!(parsed.has_fec());
        assert_eq!(p, &payload);
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(
            OuterHeader::parse(&[1, 2, 3]),
            Err(ProtocolError::TooShort(3))
        );
        assert_eq!(
            OuterHeader::parse(&[9; 9]),
            Err(ProtocolError::UnknownKind(9))
        );
        assert_eq!(
            AudioHeader::decode(&[5, 0, 0, 0, 0, 0]),
            Err(ProtocolError::UnknownCodec(5))
        );
    }

    #[test]
    fn buffer_too_small() {
        let h = AudioHeader {
            codec: Codec::Pcm16,
            flags: 0,
            timestamp: 0,
        };
        let mut small = [0u8; 8];
        assert_eq!(
            h.encode(&[0u8; 10], &mut small),
            Err(ProtocolError::BufferTooSmall)
        );
    }
}
