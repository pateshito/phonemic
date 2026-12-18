//! Cifrado del tráfico después del handshake.
//!
//! Se usa el modo *stateless* de snow (nonce explícito) para los dos canales,
//! con espacios de nonce separados para que nunca se repitan bajo la misma clave:
//!
//! * Audio (UDP o túnel TCP): nonce = número de secuencia (0 … 2³²−1).
//!   UDP puede perder y desordenar paquetes, por eso el nonce va explícito en
//!   el OuterHeader. Una ventana anti-repetición de 128 paquetes descarta copias.
//! * Control (TCP, ordenado): nonce = 2⁶³ + contador.
//!
//! Además cada dirección tiene su propia clave (split de Noise).

use snow::StatelessTransportState;

use crate::CryptoError;

/// Bytes que agrega el cifrado (etiqueta Poly1305).
pub const TAG_LEN: usize = 16;

const CONTROL_NONCE_BASE: u64 = 1 << 63;

/// Ventana anti-repetición tipo IPsec/WireGuard de 128 paquetes.
#[derive(Debug, Default, Clone)]
pub struct ReplayWindow {
    highest: Option<u32>,
    bitmap: u128,
}

impl ReplayWindow {
    pub const SIZE: u32 = 128;

    /// ¿Se puede aceptar `seq`? (no lo marca)
    pub fn check(&self, seq: u32) -> bool {
        match self.highest {
            None => true,
            Some(h) if seq > h => true,
            Some(h) => {
                let d = h - seq;
                d < Self::SIZE && self.bitmap & (1u128 << d) == 0
            }
        }
    }

    /// Marca `seq` como recibido. Llamar solo tras autenticarlo.
    pub fn mark(&mut self, seq: u32) {
        match self.highest {
            Some(h) if seq <= h => {
                let d = h - seq;
                if d < Self::SIZE {
                    self.bitmap |= 1u128 << d;
                }
            }
            Some(h) => {
                let shift = seq - h;
                self.bitmap = if shift >= Self::SIZE { 0 } else { self.bitmap << shift };
                self.bitmap |= 1;
                self.highest = Some(seq);
            }
            None => {
                self.bitmap = 1;
                self.highest = Some(seq);
            }
        }
    }
}

/// Canal cifrado de una sesión.
pub struct SecureTransport {
    inner: StatelessTransportState,
    tx_control: u64,
    rx_control: u64,
    tx_audio: u64,
    replay: ReplayWindow,
}

impl SecureTransport {
    pub(crate) fn new(inner: StatelessTransportState) -> Self {
        Self {
            inner,
            tx_control: 0,
            rx_control: 0,
            tx_audio: 0,
            replay: ReplayWindow::default(),
        }
    }

    /// Cifra un mensaje de control.
    pub fn seal_control(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let mut out = vec![0u8; plaintext.len() + TAG_LEN];
        let n = self
            .inner
            .write_message(CONTROL_NONCE_BASE | self.tx_control, plaintext, &mut out)?;
        self.tx_control += 1;
        out.truncate(n);
        Ok(out)
    }

    /// Descifra el siguiente mensaje de control (TCP garantiza el orden).
    pub fn open_control(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let mut out = vec![0u8; ciphertext.len()];
        let n = self
            .inner
            .read_message(CONTROL_NONCE_BASE | self.rx_control, ciphertext, &mut out)?;
        self.rx_control += 1;
        out.truncate(n);
        Ok(out)
    }

    /// Cifra un paquete de audio en `out`. Asigna el número de secuencia (que hay que
    /// poner en el OuterHeader) y devuelve `(seq, bytes escritos)`.
    pub fn seal_audio(&mut self, plaintext: &[u8], out: &mut [u8]) -> Result<(u32, usize), CryptoError> {
        let seq = u32::try_from(self.tx_audio).map_err(|_| CryptoError::NonceExhausted)?;
        let n = self.inner.write_message(u64::from(seq), plaintext, out)?;
        self.tx_audio += 1;
        Ok((seq, n))
    }

    /// Descifra un paquete de audio. Rechaza repeticiones y paquetes muy viejos.
    pub fn open_audio(&mut self, seq: u32, ciphertext: &[u8], out: &mut [u8]) -> Result<usize, CryptoError> {
        if !self.replay.check(seq) {
            return Err(CryptoError::Replay(seq));
        }
        let n = self.inner.read_message(u64::from(seq), ciphertext, out)?;
        self.replay.mark(seq);
        Ok(n)
    }

    #[cfg(test)]
    pub(crate) fn set_next_audio_seq(&mut self, seq: u64) {
        self.tx_audio = seq;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Identity;
    use crate::handshake::tests::pair;

    fn sessions() -> (SecureTransport, SecureTransport) {
        let (a, b) = pair(&Identity::generate().unwrap(), &Identity::generate().unwrap());
        (a.transport, b.transport)
    }

    #[test]
    fn control_roundtrip_both_directions() {
        let (mut phone, mut pc) = sessions();
        for i in 0..10u8 {
            let ct = phone.seal_control(&[i; 20]).unwrap();
            assert_eq!(ct.len(), 20 + TAG_LEN);
            assert_eq!(pc.open_control(&ct).unwrap(), vec![i; 20]);
            let back = pc.seal_control(b"ok").unwrap();
            assert_eq!(phone.open_control(&back).unwrap(), b"ok");
        }
    }

    #[test]
    fn control_rejects_reordering_and_tampering() {
        let (mut phone, mut pc) = sessions();
        let a = phone.seal_control(b"uno").unwrap();
        let b = phone.seal_control(b"dos").unwrap();
        assert!(pc.open_control(&b).is_err(), "fuera de orden");
        let mut tampered = a.clone();
        tampered[0] ^= 0x80;
        assert!(pc.open_control(&tampered).is_err());
    }

    #[test]
    fn audio_survives_loss_and_reordering() {
        let (mut phone, mut pc) = sessions();
        let mut packets = Vec::new();
        for i in 0..10u8 {
            let mut out = [0u8; 64];
            let (seq, n) = phone.seal_audio(&[i; 30], &mut out).unwrap();
            assert_eq!(seq, u32::from(i));
            packets.push((seq, out[..n].to_vec()));
        }
        // Llegan desordenados y faltan el 2 y el 7.
        for idx in [1usize, 0, 3, 5, 4, 6, 9, 8] {
            let (seq, ct) = &packets[idx];
            let mut pt = [0u8; 64];
            let n = pc.open_audio(*seq, ct, &mut pt).unwrap();
            assert_eq!(&pt[..n], &[idx as u8; 30]);
        }
    }

    #[test]
    fn audio_rejects_replay_wrong_seq_and_old_packets() {
        let (mut phone, mut pc) = sessions();
        let mut out = [0u8; 64];
        let (seq, n) = phone.seal_audio(b"hola", &mut out).unwrap();
        let ct = out[..n].to_vec();
        let mut pt = [0u8; 64];
        pc.open_audio(seq, &ct, &mut pt).unwrap();
        assert!(matches!(pc.open_audio(seq, &ct, &mut pt), Err(CryptoError::Replay(0))));
        // Cambiar el seq del OuterHeader rompe la autenticación.
        assert!(pc.open_audio(seq + 1, &ct, &mut pt).is_err());
        // Un paquete fuera de la ventana se descarta aunque sea auténtico.
        phone.set_next_audio_seq(1000);
        let (s2, n2) = phone.seal_audio(b"x", &mut out).unwrap();
        pc.open_audio(s2, &out[..n2], &mut pt).unwrap();
        phone.set_next_audio_seq(500);
        let (s3, n3) = phone.seal_audio(b"y", &mut out).unwrap();
        assert!(matches!(pc.open_audio(s3, &out[..n3], &mut pt), Err(CryptoError::Replay(500))));
    }

    #[test]
    fn audio_and_control_nonces_never_collide() {
        // Mismo contador (0) en ambos canales: los cifrados deben diferir.
        let (mut phone, _) = sessions();
        let ctrl = phone.seal_control(b"igual").unwrap();
        let mut out = [0u8; 64];
        let (_, n) = phone.seal_audio(b"igual", &mut out).unwrap();
        assert_ne!(ctrl, out[..n].to_vec());
    }

    #[test]
    fn sequence_exhaustion_is_an_error() {
        let (mut phone, _) = sessions();
        phone.set_next_audio_seq(u64::from(u32::MAX) + 1);
        let mut out = [0u8; 64];
        assert!(matches!(
            phone.seal_audio(b"x", &mut out),
            Err(CryptoError::NonceExhausted)
        ));
    }

    #[test]
    fn replay_window_logic() {
        let mut w = ReplayWindow::default();
        assert!(w.check(5));
        w.mark(5);
        assert!(!w.check(5));
        assert!(w.check(4));
        w.mark(4);
        assert!(!w.check(4));
        w.mark(200);
        assert!(!w.check(5), "fuera de la ventana");
        assert!(w.check(199));
        assert!(w.check(73));
        assert!(!w.check(72), "200 − 128 = 72 ya queda afuera");
    }
}
