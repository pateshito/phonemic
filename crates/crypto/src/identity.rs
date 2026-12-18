//! Identidad permanente del dispositivo (par de claves X25519).

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{CryptoError, KEY_LEN, NOISE_PARAMS, blake2s, hex_decode, hex_encode};

/// Par de claves estático. La privada nunca sale del dispositivo.
#[derive(Clone)]
pub struct Identity {
    private: [u8; KEY_LEN],
    public: [u8; KEY_LEN],
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Nunca imprimir la clave privada.
        f.debug_struct("Identity")
            .field("fingerprint", &self.fingerprint())
            .finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
struct IdentityFile {
    private_key: String,
    public_key: String,
}

impl Identity {
    /// Genera una identidad nueva con el generador aleatorio del sistema.
    pub fn generate() -> Result<Self, CryptoError> {
        let builder = snow::Builder::new(NOISE_PARAMS.parse()?);
        let kp = builder.generate_keypair()?;
        Self::from_parts(&kp.private, &kp.public)
    }

    fn from_parts(private: &[u8], public: &[u8]) -> Result<Self, CryptoError> {
        Ok(Self {
            private: private.try_into().map_err(|_| CryptoError::BadKey)?,
            public: public.try_into().map_err(|_| CryptoError::BadKey)?,
        })
    }

    pub fn public_key(&self) -> &[u8; KEY_LEN] {
        &self.public
    }

    pub(crate) fn private_key(&self) -> &[u8; KEY_LEN] {
        &self.private
    }

    /// Huella legible de la clave pública (se muestra en la UI y va en el QR).
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.public)
    }

    /// Carga la identidad desde `path` o crea una nueva (archivo 0600) si no existe.
    pub fn load_or_generate(path: &Path) -> Result<Self, CryptoError> {
        match std::fs::read(path) {
            Ok(data) => Self::from_json(&data),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let id = Self::generate()?;
                id.save(path)?;
                Ok(id)
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), CryptoError> {
        let file = IdentityFile {
            private_key: hex_encode(&self.private),
            public_key: hex_encode(&self.public),
        };
        let json = serde_json::to_vec_pretty(&file).map_err(|e| CryptoError::Format(e.to_string()))?;
        crate::write_private_file(path, &json)?;
        Ok(())
    }

    fn from_json(data: &[u8]) -> Result<Self, CryptoError> {
        let f: IdentityFile =
            serde_json::from_slice(data).map_err(|e| CryptoError::Format(e.to_string()))?;
        let private = hex_decode(&f.private_key).ok_or(CryptoError::BadKey)?;
        let public = hex_decode(&f.public_key).ok_or(CryptoError::BadKey)?;
        Self::from_parts(&private, &public)
    }
}

/// Huella de una clave pública: 64 bits de BLAKE2s en 4 grupos hex (`a1b2-c3d4-e5f6-0718`).
pub fn fingerprint(public_key: &[u8]) -> String {
    let h = blake2s(&[b"phonemic-fp", public_key]);
    h[..8]
        .chunks(2)
        .map(hex_encode)
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_is_random_and_fingerprint_stable() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        assert_ne!(a.public_key(), b.public_key());
        assert_eq!(a.fingerprint(), fingerprint(a.public_key()));
        assert_eq!(a.fingerprint().len(), 19);
        assert!(!format!("{a:?}").contains(&hex_encode(a.private_key())));
    }

    #[test]
    fn persists_with_private_permissions() {
        let dir = std::env::temp_dir().join(format!("phonemic-id-{}", std::process::id()));
        let path = dir.join("identity.json");
        let _ = std::fs::remove_dir_all(&dir);
        let a = Identity::load_or_generate(&path).unwrap();
        let b = Identity::load_or_generate(&path).unwrap();
        assert_eq!(a.public_key(), b.public_key());
        assert_eq!(a.private_key(), b.private_key());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(&path, b"{no es json").unwrap();
        assert!(Identity::load_or_generate(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
