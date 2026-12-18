//! Handshake Noise XX y código de verificación (SAS) de 6 dígitos.
//!
//! El celular es el iniciador y el PC el respondedor:
//!
//! ```text
//! → e
//! ← e, ee, s, es
//! → s, se
//! ```
//!
//! Son tres mensajes (32, 96 y 64 bytes) que viajan como `FrameKind::Handshake`.

use crate::transport::SecureTransport;
use crate::{CryptoError, Identity, KEY_LEN, NOISE_PARAMS, PROLOGUE, blake2s, fingerprint};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Celular (abre la conexión).
    Initiator,
    /// PC (escucha).
    Responder,
}

/// Handshake en curso. Es "sans-IO": produce y consume bytes, no toca sockets.
pub struct Handshake {
    state: snow::HandshakeState,
}

impl Handshake {
    pub fn new(role: Role, identity: &Identity) -> Result<Self, CryptoError> {
        let builder = snow::Builder::new(NOISE_PARAMS.parse()?)
            .local_private_key(identity.private_key())?
            .prologue(PROLOGUE)?;
        let state = match role {
            Role::Initiator => builder.build_initiator()?,
            Role::Responder => builder.build_responder()?,
        };
        Ok(Self { state })
    }

    /// ¿Me toca escribir el próximo mensaje?
    pub fn is_my_turn(&self) -> bool {
        self.state.is_my_turn()
    }

    pub fn is_finished(&self) -> bool {
        self.state.is_handshake_finished()
    }

    /// Genera el próximo mensaje del handshake.
    pub fn write_message(&mut self) -> Result<Vec<u8>, CryptoError> {
        let mut buf = [0u8; 256];
        let n = self.state.write_message(&[], &mut buf)?;
        Ok(buf[..n].to_vec())
    }

    /// Procesa un mensaje del otro lado.
    pub fn read_message(&mut self, msg: &[u8]) -> Result<(), CryptoError> {
        let mut buf = [0u8; 256];
        self.state.read_message(msg, &mut buf)?;
        Ok(())
    }

    /// Termina el handshake y devuelve la sesión cifrada.
    pub fn finish(self) -> Result<Session, CryptoError> {
        if !self.state.is_handshake_finished() {
            return Err(CryptoError::HandshakeIncomplete);
        }
        let remote_public: [u8; KEY_LEN] = self
            .state
            .get_remote_static()
            .ok_or(CryptoError::HandshakeIncomplete)?
            .try_into()
            .map_err(|_| CryptoError::BadKey)?;
        let handshake_hash: [u8; 32] = self
            .state
            .get_handshake_hash()
            .try_into()
            .map_err(|_| CryptoError::BadKey)?;
        let transport = SecureTransport::new(self.state.into_stateless_transport_mode()?);
        Ok(Session {
            remote_public,
            handshake_hash,
            transport,
        })
    }
}

/// Resultado de un handshake exitoso.
pub struct Session {
    /// Clave pública permanente del otro dispositivo.
    pub remote_public: [u8; KEY_LEN],
    /// Hash del handshake: único por conexión y ligado a ambas claves.
    pub handshake_hash: [u8; 32],
    pub transport: SecureTransport,
}

impl Session {
    /// Código de 6 dígitos que ambos lados deben mostrar igual.
    pub fn sas(&self) -> u32 {
        sas_code(&self.handshake_hash)
    }

    pub fn remote_fingerprint(&self) -> String {
        fingerprint(&self.remote_public)
    }
}

/// Deriva el código de verificación (0–999 999) del hash del handshake.
///
/// Usa 32 bits del hash, así que el sesgo del módulo es despreciable (< 0,03 %).
pub fn sas_code(handshake_hash: &[u8]) -> u32 {
    let h = blake2s(&[b"phonemic-sas", handshake_hash]);
    u32::from_be_bytes([h[0], h[1], h[2], h[3]]) % 1_000_000
}

/// Formatea el código como `123 456` para leerlo fácil.
pub fn format_sas(code: u32) -> String {
    let s = format!("{:06}", code % 1_000_000);
    format!("{} {}", &s[..3], &s[3..])
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Ejecuta un handshake completo en memoria.
    pub(crate) fn pair(phone: &Identity, pc: &Identity) -> (Session, Session) {
        let mut i = Handshake::new(Role::Initiator, phone).unwrap();
        let mut r = Handshake::new(Role::Responder, pc).unwrap();
        let m1 = i.write_message().unwrap();
        r.read_message(&m1).unwrap();
        let m2 = r.write_message().unwrap();
        i.read_message(&m2).unwrap();
        let m3 = i.write_message().unwrap();
        r.read_message(&m3).unwrap();
        assert!(i.is_finished() && r.is_finished());
        assert_eq!((m1.len(), m2.len(), m3.len()), (32, 96, 64));
        (i.finish().unwrap(), r.finish().unwrap())
    }

    #[test]
    fn both_sides_learn_each_other_and_agree_on_sas() {
        let phone = Identity::generate().unwrap();
        let pc = Identity::generate().unwrap();
        let (sp, sc) = pair(&phone, &pc);
        assert_eq!(&sp.remote_public, pc.public_key());
        assert_eq!(&sc.remote_public, phone.public_key());
        assert_eq!(sp.sas(), sc.sas());
        assert_eq!(sp.remote_fingerprint(), pc.fingerprint());
        assert!(sp.sas() < 1_000_000);
    }

    #[test]
    fn sas_changes_every_connection() {
        let phone = Identity::generate().unwrap();
        let pc = Identity::generate().unwrap();
        let (a, _) = pair(&phone, &pc);
        let (b, _) = pair(&phone, &pc);
        // Claves efímeras nuevas → hash distinto (colisión 1 en 10⁶).
        assert_ne!(a.handshake_hash, b.handshake_hash);
    }

    #[test]
    fn man_in_the_middle_gets_different_codes() {
        // Mallory hace un handshake con cada lado por separado.
        let phone = Identity::generate().unwrap();
        let pc = Identity::generate().unwrap();
        let mallory = Identity::generate().unwrap();
        let (phone_side, _) = pair(&phone, &mallory);
        let (_, pc_side) = pair(&mallory, &pc);
        assert_ne!(phone_side.sas(), pc_side.sas());
        assert_ne!(phone_side.remote_public, *pc.public_key());
    }

    #[test]
    fn tampered_handshake_fails() {
        let phone = Identity::generate().unwrap();
        let pc = Identity::generate().unwrap();
        let mut i = Handshake::new(Role::Initiator, &phone).unwrap();
        let mut r = Handshake::new(Role::Responder, &pc).unwrap();
        let m1 = i.write_message().unwrap();
        r.read_message(&m1).unwrap();
        let mut m2 = r.write_message().unwrap();
        m2[50] ^= 1;
        assert!(i.read_message(&m2).is_err());
    }

    #[test]
    fn unfinished_handshake_cannot_finish() {
        let id = Identity::generate().unwrap();
        let h = Handshake::new(Role::Initiator, &id).unwrap();
        assert!(h.is_my_turn());
        assert!(matches!(h.finish(), Err(CryptoError::HandshakeIncomplete)));
    }

    #[test]
    fn sas_formatting() {
        assert_eq!(format_sas(42), "000 042");
        assert_eq!(format_sas(987_654), "987 654");
    }
}
