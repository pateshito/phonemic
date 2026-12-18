//! Seguridad de PhoneMic: identidad, handshake Noise XX, código de verificación
//! de 6 dígitos, cifrado del stream y lista de dispositivos de confianza.
//!
//! # Modelo
//!
//! * Cada dispositivo tiene una clave X25519 permanente ([`Identity`]).
//! * Al conectar se hace un handshake `Noise_XX_25519_ChaChaPoly_BLAKE2s`: ambos
//!   intercambian sus claves públicas cifradas y quedan con claves de sesión nuevas
//!   (secreto hacia adelante).
//! * La primera vez, los dos lados muestran un código de 6 dígitos derivado del hash
//!   del handshake ([`sas_code`]). Si el usuario ve el mismo número en ambos, no hay
//!   nadie en el medio y la clave pública del otro se guarda en el [`TrustStore`].
//!   Las siguientes conexiones son automáticas.
//!
//! ¿Por qué no usar el PIN como clave compartida (PSK)? Porque 6 dígitos son 10⁶
//! posibilidades: quien grabe un handshake podría probarlas todas sin conexión.
//! Con el código de verificación, un atacante solo tiene un intento por conexión
//! (probabilidad 1 en 10⁶) y el usuario lo ve.

mod handshake;
mod identity;
mod transport;
mod trust;

pub use handshake::{Handshake, Role, Session, format_sas, sas_code};
pub use identity::{Identity, fingerprint};
pub use transport::{ReplayWindow, SecureTransport, TAG_LEN};
pub use trust::{TrustStore, TrustedDevice};

/// Patrón Noise usado.
pub const NOISE_PARAMS: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";

/// Prólogo del handshake: si las versiones no coinciden, el handshake falla.
pub const PROLOGUE: &[u8] = b"phonemic/1";

pub const KEY_LEN: usize = 32;

#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    #[error("Noise: {0}")]
    Noise(#[from] snow::Error),
    #[error("el handshake no terminó")]
    HandshakeIncomplete,
    #[error("clave inválida")]
    BadKey,
    #[error("paquete repetido o demasiado viejo (seq {0})")]
    Replay(u32),
    #[error("se agotaron los números de secuencia; hay que reconectar")]
    NonceExhausted,
    #[error("E/S: {0}")]
    Io(#[from] std::io::Error),
    #[error("archivo inválido: {0}")]
    Format(String),
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// BLAKE2s-256 de la concatenación de las partes.
pub(crate) fn blake2s(parts: &[&[u8]]) -> [u8; 32] {
    use blake2::{Blake2s256, Digest};
    let mut h = Blake2s256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

/// Escribe un archivo de forma atómica (temporal + rename) con permisos 0600 en Unix.
pub(crate) fn write_private_file(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip() {
        let data = [0u8, 1, 0xab, 0xff];
        assert_eq!(hex_encode(&data), "0001abff");
        assert_eq!(hex_decode("0001abff").unwrap(), data);
        assert!(hex_decode("abc").is_none());
        assert!(hex_decode("zz").is_none());
    }
}
