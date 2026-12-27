//! Mensajes del canal de control (TCP, cifrados tras el handshake Noise).
//!
//! Se serializan con `postcard` (compacto, estable, sin asignación extra).
//!
//! # Flujo de una conexión
//!
//! ```text
//! Celular (iniciador)                         PC (respondedor)
//!   ── Noise XX: 3 mensajes (FrameKind::Handshake) ──▶◀──
//!   Hello { versión, nombre }               ─▶
//!                                           ◀─ HelloAck { session_id, udp_port, … }
//!   Pairing(Trusted | NeedsConfirmation)    ─▶
//!                                           ◀─ Pairing(Trusted | NeedsConfirmation)
//!   Si alguno mandó NeedsConfirmation, AMBOS muestran el código de 6 dígitos
//!   y mandan la decisión del usuario:
//!   Pairing(Accepted | Rejected)            ─▶
//!                                           ◀─ Pairing(Accepted | Rejected)
//!   Configure(StreamConfig)                 ─▶
//!   Start                                   ─▶   …audio por UDP o por TCP…
//!   Ping                                    ─▶ ◀─ Pong          (cada 1 s)
//!                                           ◀─ ReceiverReport  (cada 1 s)
//!                                           ◀─ RequestConfig   (cambios desde la UI del PC)
//!   SetMuted                                ─▶ ◀─               (al silenciar)
//!   Bye                                     ─▶ (o ◀─)
//! ```

use serde::{Deserialize, Serialize};

use crate::{Codec, ProtocolError};

/// Por dónde viaja el audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Transport {
    /// Datagramas UDP (LAN/Wi-Fi).
    Udp,
    /// Dentro del mismo TCP de control (USB con `adb reverse`, que solo reenvía TCP).
    TcpTunnel,
}

/// Preset de captura de Android (`AAUDIO_INPUT_PRESET_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputPreset {
    Generic,
    Camcorder,
    VoiceRecognition,
    /// Activa la cancelación de eco y ruido del hardware. Por defecto.
    VoiceCommunication,
    /// Sin procesamiento (API 29+).
    Unprocessed,
}

/// Configuración del stream de audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamConfig {
    pub codec: Codec,
    /// Bitrate de Opus en bits/s (6000–510000). Se ignora con PCM.
    pub bitrate_bps: u32,
    /// FEC in-band de Opus (recomendado en Wi-Fi).
    pub fec: bool,
    pub transport: Transport,
    pub input_preset: InputPreset,
}

impl StreamConfig {
    /// Valores por defecto para Wi-Fi: Opus 96 kbps por UDP, con FEC solo si
    /// hay pérdidas.
    pub fn lan_default() -> Self {
        Self {
            codec: Codec::Opus,
            bitrate_bps: 96_000,
            fec: true,
            transport: Transport::Udp,
            input_preset: InputPreset::VoiceCommunication,
        }
    }

    /// Valores por defecto para USB: Opus 96 kbps sin FEC por el túnel TCP
    /// (no hay pérdidas por cable).
    pub fn usb_default() -> Self {
        Self {
            codec: Codec::Opus,
            bitrate_bps: 96_000,
            fec: false,
            transport: Transport::TcpTunnel,
            input_preset: InputPreset::VoiceCommunication,
        }
    }

    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.codec == Codec::Opus && !(6_000..=510_000).contains(&self.bitrate_bps) {
            return Err(ProtocolError::InvalidMessage(format!(
                "bitrate fuera de rango: {}",
                self.bitrate_bps
            )));
        }
        if self.codec == Codec::Pcm16 && self.transport == Transport::Udp {
            // PCM son 960 B cada 10 ms (~770 kbit/s): posible, pero sin FEC ni PLC útil.
            // Se permite; la UI lo desaconseja.
        }
        Ok(())
    }
}

/// Estado o decisión de emparejamiento de cada lado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PairingDecision {
    /// El otro dispositivo ya estaba en mi lista de confianza.
    Trusted,
    /// No lo conozco: hay que comparar el código de 6 dígitos en ambas pantallas.
    NeedsConfirmation,
    /// El usuario confirmó que el código de 6 dígitos coincide.
    Accepted,
    /// El usuario rechazó o el código no coincidía.
    Rejected,
}

/// Motivo de cierre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ByeReason {
    UserStopped,
    PairingRejected,
    VersionMismatch,
    ShuttingDown,
    /// Una conexión nueva del mismo celular reemplazó a esta (p. ej. de Wi-Fi a USB).
    Replaced,
    /// No llegó nada en varios segundos.
    Timeout,
    Error,
}

/// Mensajes del canal de control.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ControlMessage {
    /// Celular → PC: primer mensaje tras el handshake.
    Hello {
        protocol_version: u16,
        device_name: String,
        app_version: String,
    },
    /// PC → celular.
    HelloAck {
        protocol_version: u16,
        server_name: String,
        /// Identifica los datagramas UDP de esta sesión.
        session_id: u32,
        udp_port: u16,
    },
    Pairing(PairingDecision),
    /// Celular → PC: configuración con la que va a transmitir.
    Configure(StreamConfig),
    /// PC → celular: el usuario cambió algo en la UI del PC.
    RequestConfig(StreamConfig),
    Start,
    Stop,
    Ping {
        nonce: u32,
        sent_micros: u64,
    },
    Pong {
        nonce: u32,
        sent_micros: u64,
    },
    /// PC → celular, cada segundo. El celular ajusta `packet_loss_perc` de Opus con `lost`.
    ReceiverReport {
        received: u32,
        lost: u32,
        /// Jitter estimado (RFC 3550) en microsegundos.
        jitter_us: u32,
        /// Retardo actual del jitter buffer en ms.
        buffer_ms: u16,
    },
    /// Ganancia del lado del celular en dB (controlable desde el PC).
    SetGain {
        db: f32,
    },
    Bye(ByeReason),
    /// En los dos sentidos: el usuario silenció o reactivó el micrófono. El PC lo manda
    /// también al empezar, y solo a apps ≥ 0.5 (una anterior no podría leerlo); el
    /// celular, solo si antes recibió uno. Va al final para no cambiar los números
    /// de los demás mensajes.
    SetMuted {
        muted: bool,
    },
}

impl ControlMessage {
    pub fn to_bytes(&self) -> Vec<u8> {
        // postcard solo falla al serializar si el buffer no alcanza; con Vec no pasa.
        postcard::to_stdvec(self).expect("serializar ControlMessage")
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, ProtocolError> {
        postcard::from_bytes(data).map_err(|e| ProtocolError::InvalidMessage(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_messages() -> Vec<ControlMessage> {
        vec![
            ControlMessage::Hello {
                protocol_version: crate::PROTOCOL_VERSION,
                device_name: "Galaxy A50".into(),
                app_version: "0.1.0".into(),
            },
            ControlMessage::HelloAck {
                protocol_version: 1,
                server_name: "cachyos".into(),
                session_id: 0xABCD_1234,
                udp_port: crate::DEFAULT_PORT,
            },
            ControlMessage::Pairing(PairingDecision::Accepted),
            ControlMessage::Configure(StreamConfig::lan_default()),
            ControlMessage::RequestConfig(StreamConfig::usb_default()),
            ControlMessage::Start,
            ControlMessage::Stop,
            ControlMessage::Ping {
                nonce: 7,
                sent_micros: u64::MAX,
            },
            ControlMessage::Pong {
                nonce: 7,
                sent_micros: 1,
            },
            ControlMessage::ReceiverReport {
                received: 100,
                lost: 2,
                jitter_us: 3500,
                buffer_ms: 30,
            },
            ControlMessage::SetGain { db: -3.5 },
            ControlMessage::Bye(ByeReason::UserStopped),
            ControlMessage::SetMuted { muted: true },
        ]
    }

    #[test]
    fn roundtrip_all() {
        for msg in all_messages() {
            let bytes = msg.to_bytes();
            assert_eq!(ControlMessage::from_bytes(&bytes).unwrap(), msg);
        }
    }

    /// Las versiones publicadas identifican cada mensaje por su posición: no se
    /// pueden reordenar ni insertar en el medio.
    #[test]
    fn message_numbers_are_stable() {
        for (i, msg) in all_messages().iter().enumerate() {
            assert_eq!(usize::from(msg.to_bytes()[0]), i, "{msg:?}");
        }
    }

    #[test]
    fn messages_are_compact() {
        assert!(ControlMessage::Start.to_bytes().len() <= 2);
        let report = ControlMessage::ReceiverReport {
            received: 100,
            lost: 0,
            jitter_us: 2000,
            buffer_ms: 30,
        };
        assert!(report.to_bytes().len() < 12);
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(ControlMessage::from_bytes(&[0xFF, 0xFF, 0xFF]).is_err());
        assert!(ControlMessage::from_bytes(&[]).is_err());
    }

    #[test]
    fn config_validation() {
        assert!(StreamConfig::lan_default().validate().is_ok());
        let mut bad = StreamConfig::lan_default();
        bad.bitrate_bps = 1000;
        assert!(bad.validate().is_err());
        let mut pcm = StreamConfig::usb_default();
        pcm.codec = Codec::Pcm16;
        pcm.bitrate_bps = 0; // ignorado con PCM
        assert!(pcm.validate().is_ok());
    }
}
