//! Red de PhoneMic.
//!
//! * [`server`]: lo usa el PC. Escucha TCP (control y túnel USB) y UDP (audio por
//!   Wi-Fi) en el mismo puerto, autentica, empareja y entrega los paquetes a un
//!   [`AudioSink`](server::AudioSink).
//! * [`client`]: lo usa el celular (y el cliente de prueba del PC). Conecta, empareja,
//!   reconecta solo si se cae la red, y un hilo dedicado codifica y envía el audio.
//!
//! Todo lo que no es E/S (formato, cifrado, jitter) vive en los crates
//! `protocol`, `crypto` y `codec`.

pub mod channel;
pub mod client;
pub mod mute;
pub mod pairing;
pub mod server;

use std::time::Duration;

pub use client::{ClientConfig, ClientEvent, SenderShared, spawn_sender_thread};
pub use mute::MuteSwitch;
pub use pairing::PairingPrompt;
pub use server::{AudioSink, ReceiverStats, Server, ServerConfig, ServerEvent, ServerHandle};

/// Tiempo máximo para completar el handshake Noise.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Tiempo máximo para que el usuario confirme el código de emparejamiento.
pub const PAIRING_TIMEOUT: Duration = Duration::from_secs(120);
/// Cada cuánto manda Ping el celular y ReceiverReport el PC.
pub const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(1);
/// Sin recibir nada en este tiempo, la sesión se da por muerta.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(5);
/// Tiempo para cada mensaje durante la configuración inicial.
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("E/S: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocolo: {0}")]
    Protocol(#[from] phonemic_protocol::ProtocolError),
    #[error("cifrado: {0}")]
    Crypto(#[from] phonemic_crypto::CryptoError),
    #[error("códec: {0}")]
    Codec(#[from] phonemic_codec::CodecError),
    #[error("se agotó el tiempo de espera ({0})")]
    Timeout(&'static str),
    #[error("la conexión se cerró")]
    Closed,
    #[error("el otro lado cerró la sesión: {0:?}")]
    Bye(phonemic_protocol::ByeReason),
    #[error("emparejamiento rechazado")]
    PairingRejected,
    #[error("versión de protocolo incompatible (local {local}, remota {remote})")]
    VersionMismatch { local: u16, remote: u16 },
    #[error("la huella del PC no coincide con la del código QR")]
    FingerprintMismatch,
    #[error("mensaje inesperado: {0}")]
    Unexpected(String),
}

impl NetError {
    /// ¿Tiene sentido reintentar la conexión después de este error?
    pub fn is_retryable(&self) -> bool {
        use phonemic_protocol::ByeReason;
        !matches!(
            self,
            NetError::PairingRejected
                | NetError::VersionMismatch { .. }
                | NetError::FingerprintMismatch
                | NetError::Bye(ByeReason::PairingRejected | ByeReason::VersionMismatch | ByeReason::Replaced)
        )
    }
}

/// Identificador de sesión para los datagramas UDP. Ambos lados lo derivan del
/// hash del handshake, así que no hace falta generarlo al azar.
pub fn session_id_from_hash(handshake_hash: &[u8; 32]) -> u32 {
    u32::from_be_bytes([
        handshake_hash[28],
        handshake_hash[29],
        handshake_hash[30],
        handshake_hash[31],
    ])
}

/// Microsegundos desde `start` (reloj monotónico).
pub(crate) fn micros_since(start: std::time::Instant) -> u64 {
    start.elapsed().as_micros() as u64
}
