//! Lista de dispositivos de confianza (emparejados), guardada en JSON.
//!
//! PC: `~/.config/phonemic/trusted.json`. Android: carpeta privada de la app.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::{CryptoError, fingerprint, hex_encode};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedDevice {
    pub name: String,
    /// Clave pública X25519 en hex.
    pub public_key: String,
    pub fingerprint: String,
    /// Segundos Unix.
    pub paired_at: u64,
    pub last_seen: u64,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustStore {
    devices: Vec<TrustedDevice>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl TrustStore {
    /// Carga desde disco; si el archivo no existe, devuelve una lista vacía.
    pub fn load(path: &Path) -> Result<Self, CryptoError> {
        match std::fs::read(path) {
            Ok(data) => serde_json::from_slice(&data).map_err(|e| CryptoError::Format(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), CryptoError> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| CryptoError::Format(e.to_string()))?;
        crate::write_private_file(path, &json)?;
        Ok(())
    }

    pub fn get(&self, public_key: &[u8]) -> Option<&TrustedDevice> {
        let hex = hex_encode(public_key);
        self.devices.iter().find(|d| d.public_key == hex)
    }

    pub fn is_trusted(&self, public_key: &[u8]) -> bool {
        self.get(public_key).is_some()
    }

    /// Agrega (o renombra, si ya estaba) un dispositivo tras confirmar el código.
    pub fn add(&mut self, name: &str, public_key: &[u8]) {
        let hex = hex_encode(public_key);
        let t = now();
        if let Some(d) = self.devices.iter_mut().find(|d| d.public_key == hex) {
            d.name = name.to_string();
            d.last_seen = t;
        } else {
            self.devices.push(TrustedDevice {
                name: name.to_string(),
                fingerprint: fingerprint(public_key),
                public_key: hex,
                paired_at: t,
                last_seen: t,
            });
        }
    }

    /// Actualiza `last_seen` al reconectar.
    pub fn touch(&mut self, public_key: &[u8]) {
        let hex = hex_encode(public_key);
        if let Some(d) = self.devices.iter_mut().find(|d| d.public_key == hex) {
            d.last_seen = now();
        }
    }

    /// Olvida un dispositivo por su huella. Devuelve si existía.
    pub fn remove(&mut self, fingerprint: &str) -> bool {
        let before = self.devices.len();
        self.devices.retain(|d| d.fingerprint != fingerprint);
        self.devices.len() != before
    }

    pub fn devices(&self) -> &[TrustedDevice] {
        &self.devices
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_touch_remove() {
        let mut ts = TrustStore::default();
        let key = [7u8; 32];
        assert!(!ts.is_trusted(&key));
        ts.add("Galaxy A50", &key);
        ts.add("Galaxy A50 (renombrado)", &key);
        assert_eq!(ts.devices().len(), 1);
        assert_eq!(ts.get(&key).unwrap().name, "Galaxy A50 (renombrado)");
        ts.touch(&key);
        let fp = fingerprint(&key);
        assert!(ts.remove(&fp));
        assert!(!ts.remove(&fp));
        assert!(!ts.is_trusted(&key));
    }

    #[test]
    fn persists_to_disk() {
        let dir = std::env::temp_dir().join(format!("phonemic-trust-{}", std::process::id()));
        let path = dir.join("trusted.json");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(TrustStore::load(&path).unwrap(), TrustStore::default());
        let mut ts = TrustStore::default();
        ts.add("tel", &[1u8; 32]);
        ts.save(&path).unwrap();
        let loaded = TrustStore::load(&path).unwrap();
        assert_eq!(loaded, ts);
        assert!(loaded.is_trusted(&[1u8; 32]));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
