//! Protocolo de red de PhoneMic.
//!
//! No depende de ninguna plataforma ni hace E/S: solo define formatos y
//! los codifica/decodifica ("sans-IO"). Lo usan el PC y Android por igual.
//!
//! # Visión general
//!
//! ```text
//! TCP (control, puerto DEFAULT_PORT)       UDP (audio, mismo puerto; solo LAN)
//! ┌──────────────────────────────┐        ┌───────────────────────────────┐
//! │ [len u32][kind u8][cuerpo]   │        │ OuterHeader (9 B, en claro)   │
//! │  kind=Handshake: Noise XX    │        │ + cifrado(InnerHeader+payload)│
//! │  kind=Control:   cifrado(    │        └───────────────────────────────┘
//! │      ControlMessage postcard)│
//! │  kind=Audio: datagrama igual │  ← en USB (adb reverse solo reenvía TCP)
//! │      al de UDP               │    el audio viaja por el mismo TCP.
//! └──────────────────────────────┘
//! ```
//!
//! El cifrado lo hace el crate `phonemic-crypto`; aquí solo están los bytes.

pub mod audio;
pub mod control;
pub mod frame;
pub mod uri;

pub use audio::{AudioHeader, Codec, OuterHeader, PacketKind};
pub use control::{ByeReason, ControlMessage, InputPreset, PairingDecision, StreamConfig, Transport};
pub use frame::{FrameDecoder, FrameKind};
pub use uri::ConnectInfo;

/// Versión del protocolo. Cambia cuando hay incompatibilidades.
pub const PROTOCOL_VERSION: u16 = 1;

/// Puerto por defecto (TCP para control y UDP para audio).
pub const DEFAULT_PORT: u16 = 47_820;

/// Tipo de servicio mDNS que anuncia el PC.
pub const MDNS_SERVICE_TYPE: &str = "_phonemic._udp.local.";

/// Frecuencia de muestreo del stream.
pub const SAMPLE_RATE: u32 = 48_000;

/// Duración de cada frame de audio.
pub const FRAME_MS: u32 = 10;

/// Muestras por frame (mono): 480 a 48 kHz y 10 ms.
pub const FRAME_SAMPLES: usize = (SAMPLE_RATE * FRAME_MS / 1000) as usize;

/// Tamaño máximo de un datagrama UDP. Menor que la MTU típica para no fragmentar.
pub const MAX_DATAGRAM: usize = 1400;

/// Errores al decodificar datos del protocolo.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("paquete demasiado corto ({0} bytes)")]
    TooShort(usize),
    #[error("tipo de paquete desconocido: {0}")]
    UnknownKind(u8),
    #[error("códec desconocido: {0}")]
    UnknownCodec(u8),
    #[error("tipo de frame desconocido: {0}")]
    UnknownFrameKind(u8),
    #[error("frame demasiado grande: {0} bytes")]
    FrameTooLarge(usize),
    #[error("buffer de salida insuficiente")]
    BufferTooSmall,
    #[error("mensaje de control inválido: {0}")]
    InvalidMessage(String),
    #[error("URI de conexión inválida: {0}")]
    InvalidUri(String),
}
