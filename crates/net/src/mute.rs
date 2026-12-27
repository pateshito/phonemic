//! Interruptor de silencio, compartido entre la interfaz, el audio y la red.
//!
//! El PC y el celular tienen uno cada uno y se mantienen iguales con
//! [`ControlMessage::SetMuted`](phonemic_protocol::ControlMessage::SetMuted):
//!
//! 1. Al empezar la sesión, el PC manda su estado (solo si la app es lo bastante
//!    nueva para entenderlo). Recibirlo le dice al celular que el PC sincroniza.
//! 2. Si alguno de los dos estaba silenciado, quedan silenciados los dos: nunca se
//!    abre un micrófono que el usuario había cerrado.
//! 3. Después, cada cambio del usuario se manda al otro lado. El PC repite lo que
//!    recibe: si los dos tocan a la vez, el eco los deja iguales.

use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::watch;

/// Primera versión de la app que entiende `SetMuted`.
const SYNC_SINCE: (u32, u32) = (0, 5);

#[derive(Debug)]
pub struct MuteSwitch {
    muted: AtomicBool,
    /// Avisa a la conexión activa de los cambios hechos por el usuario de este lado.
    changes: watch::Sender<()>,
}

impl Default for MuteSwitch {
    fn default() -> Self {
        Self {
            muted: AtomicBool::new(false),
            changes: watch::Sender::new(()),
        }
    }
}

impl MuteSwitch {
    /// Sin bloqueos: lo puede leer el hilo de audio.
    #[inline]
    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    /// Cambio del usuario de este lado: también se manda al otro.
    pub fn set(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
        self.changes.send_replace(());
    }

    /// Alterna y devuelve el estado nuevo. Atómico: el botón y la tecla global
    /// pueden coincidir.
    pub fn toggle(&self) -> bool {
        let muted = !self.muted.fetch_xor(true, Ordering::Relaxed);
        self.changes.send_replace(());
        muted
    }

    /// Cambio que llegó del otro lado: no se vuelve a mandar.
    pub(crate) fn apply_remote(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<()> {
        self.changes.subscribe()
    }
}

/// ¿La app entiende `SetMuted`? Una anterior cerraría la conexión al no poder leerlo.
pub(crate) fn supports_sync(app_version: &str) -> bool {
    let mut parts = app_version.split('.').map(|p| p.parse::<u32>().ok());
    match (parts.next().flatten(), parts.next().flatten()) {
        (Some(major), Some(minor)) => (major, minor) >= SYNC_SINCE,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_versions_sync() {
        for v in ["0.5.0", "0.6.1", "1.0.0"] {
            assert!(supports_sync(v), "{v}");
        }
        for v in ["0.3.0", "0.4.0", "", "x.y"] {
            assert!(!supports_sync(v), "{v}");
        }
    }

    #[test]
    fn only_local_changes_are_announced() {
        let m = MuteSwitch::default();
        let mut rx = m.subscribe();
        m.apply_remote(true);
        assert!(m.is_muted() && !rx.has_changed().unwrap());
        assert!(!m.toggle());
        assert!(rx.has_changed().unwrap());
        rx.mark_unchanged();
        m.set(true);
        assert!(m.is_muted() && rx.has_changed().unwrap());
    }
}
