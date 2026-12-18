//! Rutas de configuración (`~/.config/phonemic`, respetando `XDG_CONFIG_HOME`).

use std::path::PathBuf;

pub fn config_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("phonemic")
}

/// Clave permanente del PC.
pub fn identity_path() -> PathBuf {
    config_dir().join("identity.json")
}

/// Celulares emparejados.
pub fn trust_path() -> PathBuf {
    config_dir().join("trusted.json")
}

/// Carpeta del cliente de prueba (identidad propia, distinta a la del receptor).
pub fn test_client_dir() -> PathBuf {
    config_dir().join("test-client")
}

/// Nombre del equipo para mostrar en el celular.
pub fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "PC".to_string())
}
