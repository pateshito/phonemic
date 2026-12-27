//! Tecla global para silenciar: funciona aunque PhoneMic no tenga el foco.
//!
//! * **Windows y X11:** PhoneMic registra la combinación en el sistema
//!   (`global-hotkey`) y el usuario la elige en la ventana.
//! * **Wayland:** una app no puede escuchar el teclado de las demás; el atajo lo
//!   registra el escritorio (portal `GlobalShortcuts`: KDE Plasma, GNOME 48+,
//!   Hyprland…), que muestra su propio diálogo para elegir la tecla y la recuerda.

use std::sync::{Arc, Mutex};

use eframe::egui::{Event, InputState, Key, Modifiers};
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use log::{info, warn};

/// Lo que la interfaz muestra sobre el atajo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyStatus {
    Off,
    /// El diálogo del escritorio está abierto.
    Waiting,
    /// Funcionando; el texto es la combinación, p. ej. "Ctrl+Alt+M".
    Active(String),
    /// El escritorio registró el atajo pero no tiene ninguna tecla asignada.
    Unassigned,
    Error(String),
}

type SharedStatus = Arc<Mutex<HotkeyStatus>>;
/// Lo que se ejecuta al pulsar la tecla. Corre en un hilo cualquiera.
pub type OnPress = Arc<dyn Fn() + Send + Sync>;

fn set(status: &SharedStatus, s: HotkeyStatus) {
    *status.lock().unwrap_or_else(|e| e.into_inner()) = s;
}

/// Atajo elegido en la ventana (Windows y X11).
struct Local {
    manager: GlobalHotKeyManager,
    current: Option<HotKey>,
}

enum Backend {
    Local(Local),
    #[cfg(target_os = "linux")]
    Portal(tokio::sync::mpsc::UnboundedSender<portal::Command>),
    Unavailable,
}

pub struct Hotkeys {
    backend: Backend,
    status: SharedStatus,
}

impl Hotkeys {
    /// En Windows hay que llamarla en el hilo de la ventana (el que procesa los
    /// mensajes de Win32). Se llama una sola vez por proceso.
    pub fn new(on_press: OnPress) -> Self {
        let status: SharedStatus = Arc::new(Mutex::new(HotkeyStatus::Off));
        #[cfg(target_os = "linux")]
        if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
            let backend = Backend::Portal(portal::spawn(status.clone(), on_press));
            return Self { backend, status };
        }
        GlobalHotKeyEvent::set_event_handler(Some(move |ev: GlobalHotKeyEvent| {
            if ev.state == HotKeyState::Pressed {
                on_press();
            }
        }));
        let backend = match GlobalHotKeyManager::new() {
            Ok(manager) => Backend::Local(Local { manager, current: None }),
            Err(e) => {
                warn!("atajo global: {e}");
                set(&status, HotkeyStatus::Error(e.to_string()));
                Backend::Unavailable
            }
        };
        Self { backend, status }
    }

    /// `true` si la tecla la elige el escritorio y no la ventana de PhoneMic.
    pub fn system_managed(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            matches!(self.backend, Backend::Portal(_))
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    pub fn status(&self) -> HotkeyStatus {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Windows y X11: cambia la combinación (`None` la quita). Si no se puede
    /// registrar, queda la anterior y devuelve el motivo.
    pub fn set_local(&mut self, accel: Option<&str>) -> Result<(), String> {
        let Backend::Local(l) = &mut self.backend else { return Ok(()) };
        let new = match accel {
            Some(a) => Some((a, a.parse::<HotKey>().map_err(|e| e.to_string())?)),
            None => None,
        };
        if let Some((_, key)) = new
            && l.current != Some(key)
        {
            l.manager.register(key).map_err(|e| match e {
                global_hotkey::Error::AlreadyRegistered(_) => "otro programa ya usa esa combinación".to_string(),
                e => e.to_string(),
            })?;
        }
        if let Some(old) = l.current
            && new.map(|(_, k)| k) != Some(old)
        {
            let _ = l.manager.unregister(old);
        }
        l.current = new.map(|(_, k)| k);
        set(&self.status, match new {
            Some((a, _)) => {
                info!("tecla para silenciar: {a}");
                HotkeyStatus::Active(a.to_string())
            }
            None => HotkeyStatus::Off,
        });
        Ok(())
    }

    /// Wayland: pide el atajo al escritorio. La primera vez abre su diálogo;
    /// después lo restaura sin preguntar.
    pub fn enable_system(&self) {
        #[cfg(target_os = "linux")]
        self.send(portal::Command::Enable);
    }

    /// Wayland: abre el diálogo del escritorio para cambiar la tecla.
    pub fn configure_system(&self) {
        #[cfg(target_os = "linux")]
        self.send(portal::Command::Configure);
    }

    /// Wayland: deja de escuchar el atajo.
    pub fn disable_system(&self) {
        #[cfg(target_os = "linux")]
        self.send(portal::Command::Disable);
    }

    #[cfg(target_os = "linux")]
    fn send(&self, cmd: portal::Command) {
        if let Backend::Portal(tx) = &self.backend {
            let _ = tx.send(cmd);
        }
    }
}

/// Tecla recién pulsada en la ventana, con los modificadores que la acompañan. Ctrl,
/// Alt y Shift solos no cuentan (egui también los informa como teclas).
pub fn pressed_combination(i: &InputState) -> Option<(Key, Option<Key>, Modifiers)> {
    use Key::{AltLeft, AltRight, ControlLeft, ControlRight, ShiftLeft, ShiftRight, SuperLeft, SuperRight};
    const MODIFIERS: [Key; 8] =
        [AltLeft, AltRight, ControlLeft, ControlRight, ShiftLeft, ShiftRight, SuperLeft, SuperRight];
    let (key, physical, mut mods) = i.events.iter().find_map(|e| match e {
        Event::Key { key, physical_key, pressed: true, repeat: false, modifiers } if !MODIFIERS.contains(key) => {
            Some((*key, *physical_key, *modifiers))
        }
        _ => None,
    })?;
    // No en todos los sistemas llegan los modificadores en el evento.
    let down = |a, b| i.key_down(a) || i.key_down(b);
    mods.ctrl |= down(ControlLeft, ControlRight);
    mods.alt |= down(AltLeft, AltRight);
    mods.shift |= down(ShiftLeft, ShiftRight);
    Some((key, physical, mods))
}

/// Combinación pulsada en la ventana → texto que se guarda y se muestra
/// ("Ctrl+Alt+M"). Rechaza lo que rompería la escritura normal: al registrarla,
/// la tecla deja de llegar a los demás programas.
pub fn accelerator(key: Key, physical: Option<Key>, mods: Modifiers) -> Result<String, &'static str> {
    // Con Shift, el "1" llega como "!": en ese caso vale la tecla física.
    let Some(name) = [Some(key), physical]
        .into_iter()
        .flatten()
        .map(|k| k.name())
        .find(|n| n.parse::<HotKey>().is_ok())
    else {
        return Err("Esa tecla no se puede usar.");
    };
    let is_function = name.len() > 1 && name.starts_with('F') && name[1..].bytes().all(|b| b.is_ascii_digit());
    if !(is_function || name == "Insert" || mods.ctrl || mods.alt) {
        return Err("Esa tecla dejaría de funcionar al escribir: combínala con Ctrl o Alt, o usa F1–F24.");
    }
    let mut out = String::new();
    for (on, label) in [(mods.ctrl, "Ctrl+"), (mods.alt, "Alt+"), (mods.shift, "Shift+")] {
        if on {
            out.push_str(label);
        }
    }
    out.push_str(name);
    Ok(out)
}

#[cfg(target_os = "linux")]
mod portal {
    use std::collections::HashMap;
    use std::thread;

    use ashpd::desktop::ResponseError;
    use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut, Shortcut};
    use ashpd::zbus;
    use futures_util::StreamExt;
    use log::{debug, info, warn};
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

    use super::{HotkeyStatus, OnPress, SharedStatus, set};

    const SHORTCUT_ID: &str = "toggle-mute";
    /// Nombre del `.desktop` que instala `install.sh`.
    const APP_ID: &str = "phonemic";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Command {
        Enable,
        Configure,
        Disable,
    }

    /// Hilo propio con su runtime: vive hasta que se suelta el emisor. No se
    /// espera al salir (podría estar abierto el diálogo del escritorio).
    pub fn spawn(status: SharedStatus, on_press: OnPress) -> UnboundedSender<Command> {
        let (tx, mut rx) = unbounded_channel();
        let spawned = thread::Builder::new().name("phonemic-hotkey".into()).spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => return warn!("atajo global: {e}"),
            };
            rt.block_on(async {
                while let Some(cmd) = rx.recv().await {
                    if cmd == Command::Disable {
                        set(&status, HotkeyStatus::Off);
                        continue;
                    }
                    set(&status, HotkeyStatus::Waiting);
                    let end = match session(&mut rx, &status, &on_press).await {
                        Ok(()) | Err(ashpd::Error::Response(ResponseError::Cancelled)) => HotkeyStatus::Off,
                        Err(e) => {
                            warn!("atajo global: {e}");
                            HotkeyStatus::Error(friendly(&e))
                        }
                    };
                    set(&status, end);
                }
            });
        });
        if let Err(e) = spawned {
            warn!("atajo global: {e}");
        }
        tx
    }

    fn friendly(e: &ashpd::Error) -> String {
        match e {
            ashpd::Error::PortalNotFound(_) => "tu escritorio no permite atajos globales en Wayland".into(),
            e => format!("el escritorio no pudo registrar el atajo ({e})"),
        }
    }

    /// Registra el atajo y lo atiende hasta que se desactiva.
    async fn session(
        rx: &mut UnboundedReceiver<Command>,
        status: &SharedStatus,
        on_press: &OnPress,
    ) -> ashpd::Result<()> {
        let conn = zbus::Connection::session().await?;
        // El portal exige saber qué app pide el atajo. `ashpd` solo acepta nombres
        // con puntos, así que se registra a mano. Si falla (versión vieja del
        // portal, o PhoneMic sin instalar) puede que igual lo deduzca solo.
        let options: HashMap<&str, zbus::wire::OwnedVariant> = HashMap::new();
        if let Err(e) = conn
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.host.portal.Registry"),
                "Register",
                &(APP_ID, options),
            )
            .await
        {
            debug!("registro de la app en el portal: {e}");
        }

        let portal = GlobalShortcuts::with_connection(conn).await?;
        let session = portal.create_session(Default::default()).await?;
        let mut activated = std::pin::pin!(portal.receive_activated().await?);
        let mut changed = std::pin::pin!(portal.receive_shortcuts_changed().await?);
        let shortcut =
            NewShortcut::new(SHORTCUT_ID, "Silenciar o activar el micrófono").preferred_trigger("CTRL+ALT+m");
        let bound = portal
            .bind_shortcuts(&session, &[shortcut], None, Default::default())
            .await?
            .response()?;
        show(status, bound.shortcuts());

        loop {
            tokio::select! {
                Some(ev) = activated.next() => if ev.shortcut_id() == SHORTCUT_ID {
                    on_press();
                },
                Some(ev) = changed.next() => show(status, ev.shortcuts()),
                cmd = rx.recv() => match cmd {
                    Some(Command::Configure) => {
                        if let Err(e) = portal.configure_shortcuts(&session, None, Default::default()).await {
                            warn!("no se pudo abrir la configuración del atajo: {e}");
                        }
                    }
                    Some(Command::Enable) => {}
                    Some(Command::Disable) | None => {
                        let _ = session.close().await;
                        return Ok(());
                    }
                },
            }
        }
    }

    fn show(status: &SharedStatus, shortcuts: &[Shortcut]) {
        let trigger = shortcuts
            .iter()
            .find(|s| s.id() == SHORTCUT_ID)
            .map(|s| s.trigger_description().trim())
            .unwrap_or_default();
        info!("tecla para silenciar: {}", if trigger.is_empty() { "sin asignar" } else { trigger });
        set(status, if trigger.is_empty() {
            HotkeyStatus::Unassigned
        } else {
            HotkeyStatus::Active(trigger.to_string())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Modifiers = Modifiers::NONE;

    #[test]
    fn accelerators_are_readable_and_parse_back() {
        let ctrl_alt = Modifiers { ctrl: true, alt: true, ..NONE };
        assert_eq!(accelerator(Key::M, None, ctrl_alt).unwrap(), "Ctrl+Alt+M");
        assert_eq!(accelerator(Key::F9, None, NONE).unwrap(), "F9");
        let ctrl_shift = Modifiers { ctrl: true, shift: true, ..NONE };
        // Ctrl+Shift+1 llega como "!" con tecla física "1".
        assert_eq!(accelerator(Key::Exclamationmark, Some(Key::Num1), ctrl_shift).unwrap(), "Ctrl+Shift+1");
        for a in ["Ctrl+Alt+M", "F9", "Ctrl+Shift+1", "Insert"] {
            assert!(a.parse::<HotKey>().is_ok(), "{a}");
        }
    }

    #[test]
    fn combination_waits_for_a_real_key() {
        let key = |key, modifiers| Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers };
        let mut i = InputState::default();
        i.events = vec![key(Key::ControlLeft, NONE), key(Key::AltLeft, Modifiers::CTRL)];
        assert_eq!(pressed_combination(&i), None);
        // Sin modificadores en el evento valen las teclas que siguen pulsadas.
        i.keys_down.extend([Key::ControlLeft, Key::AltLeft]);
        i.events.push(key(Key::M, NONE));
        let (k, physical, mods) = pressed_combination(&i).unwrap();
        assert_eq!(accelerator(k, physical, mods).unwrap(), "Ctrl+Alt+M");
    }

    #[test]
    fn typing_keys_need_a_modifier() {
        assert!(accelerator(Key::M, None, NONE).is_err());
        assert!(accelerator(Key::F, None, NONE).is_err());
        assert!(accelerator(Key::M, None, Modifiers::SHIFT).is_err());
        assert!(accelerator(Key::Space, None, NONE).is_err());
    }
}
