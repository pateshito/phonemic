//! Modo USB automático: vigila los celulares conectados por `adb` y crea el
//! túnel `adb reverse tcp:47820 tcp:47820` en cuanto aparece uno.
//!
//! Así el usuario solo enchufa el cable y toca "Conectar": no hay que repetir
//! el comando cada vez que se desconecta el cable o se reinicia adb.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use log::{debug, info, warn};

/// Cada cuánto se miran los dispositivos.
const POLL: Duration = Duration::from_secs(2);
/// Cada cuánto se rehace el túnel en los ya conocidos (por si adb se reinició).
const REFRESH: Duration = Duration::from_secs(15);
const CMD_TIMEOUT: Duration = Duration::from_secs(5);

const ADB_EXE: &str = if cfg!(windows) { "adb.exe" } else { "adb" };

/// Busca `adb`: `$ADB`, junto a PhoneMic, el PATH, y el SDK de Android
/// (`$ANDROID_HOME`, `~/Android/Sdk`, `%LOCALAPPDATA%\Android\Sdk`).
pub fn find_adb() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ADB").map(PathBuf::from)
        && p.is_file()
    {
        return Some(p);
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    // En Windows se pueden descomprimir las platform-tools al lado de PhoneMic.
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        dirs.push(dir.join("platform-tools"));
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    let mut sdks: Vec<PathBuf> = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .iter()
        .filter_map(|v| std::env::var_os(v).map(PathBuf::from))
        .collect();
    if let Some(home) = std::env::var_os("HOME") {
        sdks.push(Path::new(&home).join("Android/Sdk"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        sdks.push(Path::new(&local).join("Android").join("Sdk"));
    }
    dirs.extend(sdks.into_iter().map(|s| s.join("platform-tools")));
    dirs.into_iter().map(|d| d.join(ADB_EXE)).find(|p| p.is_file())
}

/// Estado de un celular conectado por USB, para mostrarlo en la interfaz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsbState {
    /// Túnel creado: basta con tocar Conectar en modo USB.
    Ready,
    /// Falta aceptar "¿Permitir depuración USB?" en el celular.
    Unauthorized,
    /// adb lo ve pero no se pudo crear el túnel.
    Failed(String),
    /// `offline`, `recovery`…: nada que hacer por ahora.
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbPhone {
    pub serial: String,
    pub model: String,
    pub state: UsbState,
}

/// Lo que ve el vigilante de USB. `adb == None`: no está instalado.
#[derive(Debug, Clone, Default)]
pub struct UsbSnapshot {
    pub adb: Option<PathBuf>,
    pub adb_failed: bool,
    pub phones: Vec<UsbPhone>,
}

pub type UsbWatch = Arc<Mutex<UsbSnapshot>>;

/// Un dispositivo de `adb devices -l`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub serial: String,
    /// `device`, `unauthorized`, `offline`…
    pub state: String,
    pub model: String,
}

/// Interpreta la salida de `adb devices -l`.
pub fn parse_devices(out: &str) -> Vec<Device> {
    out.lines()
        .filter(|l| !l.starts_with("List of devices") && !l.starts_with('*'))
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            let serial = parts.next()?.to_string();
            let state = parts.next()?.to_string();
            let model = parts
                .find_map(|p| p.strip_prefix("model:"))
                .map(|m| m.replace('_', " "))
                .unwrap_or_else(|| serial.clone());
            Some(Device { serial, state, model })
        })
        .collect()
}

/// Corre adb con un tiempo máximo (un dispositivo trabado no debe colgar el hilo).
fn run(adb: &Path, args: &[&str]) -> Option<Output> {
    let mut cmd = Command::new(adb);
    #[cfg(windows)]
    {
        // Sin ventana de consola parpadeando cada 2 s.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().ok(),
            Ok(None) if start.elapsed() < CMD_TIMEOUT => thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                debug!("adb {args:?}: sin respuesta, cancelado");
                return None;
            }
        }
    }
}

fn reverse(adb: &Path, serial: &str, port: u16) -> Result<(), String> {
    let spec = format!("tcp:{port}");
    match run(adb, &["-s", serial, "reverse", &spec, &spec]) {
        Some(o) if o.status.success() => Ok(()),
        Some(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
        None => Err("adb no respondió".into()),
    }
}

fn set_state(watch: &UsbWatch, f: impl FnOnce(&mut UsbSnapshot)) {
    f(&mut watch.lock().unwrap_or_else(|e| e.into_inner()));
}

/// Espera hasta `d` o hasta que `running` pase a `false`.
fn nap(running: &AtomicBool, d: Duration) {
    let deadline = Instant::now() + d;
    while running.load(Ordering::Relaxed) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(100));
    }
}

/// Arranca el hilo vigilante, que va dejando lo que ve en `watch`. Si adb no
/// está instalado lo sigue buscando cada 5 s (se puede instalar con PhoneMic abierto).
pub fn spawn_watcher(port: u16, running: Arc<AtomicBool>, watch: UsbWatch) -> Option<JoinHandle<()>> {
    thread::Builder::new()
        .name("phonemic-adb".into())
        .spawn(move || {
            let mut found: Option<PathBuf> = None;
            let mut said_missing = false;
            // Último túnel creado por dispositivo.
            let mut ready: HashMap<String, Instant> = HashMap::new();
            // Avisos ya mostrados (para no repetirlos cada 2 s).
            let mut warned: HashSet<String> = HashSet::new();
            let mut adb_failed = false;
            while running.load(Ordering::Relaxed) {
                let adb = match &found {
                    Some(p) => p.clone(),
                    None => match find_adb() {
                        Some(p) => {
                            info!("modo USB automático con {}", p.display());
                            set_state(&watch, |w| w.adb = Some(p.clone()));
                            found = Some(p.clone());
                            p
                        }
                        None => {
                            if !said_missing {
                                info!("adb no está instalado: el modo USB no estará disponible hasta instalarlo");
                                said_missing = true;
                            }
                            nap(&running, Duration::from_secs(5));
                            continue;
                        }
                    },
                };
                match run(&adb, &["devices", "-l"]) {
                    Some(o) if o.status.success() => {
                        adb_failed = false;
                        let devices = parse_devices(&String::from_utf8_lossy(&o.stdout));
                        let mut phones = Vec::new();
                        ready.retain(|s, _| devices.iter().any(|d| &d.serial == s && d.state == "device"));
                        warned.retain(|k| devices.iter().any(|d| k.starts_with(&d.serial)));
                        for d in &devices {
                            match d.state.as_str() {
                                "device" => {
                                    let due = ready.get(&d.serial).is_none_or(|t| t.elapsed() >= REFRESH);
                                    let state = if !due {
                                        UsbState::Ready
                                    } else {
                                        let first = !ready.contains_key(&d.serial);
                                        match reverse(&adb, &d.serial, port) {
                                            Ok(()) => {
                                                if first {
                                                    info!("celular por USB: {} → túnel listo (toca Conectar en modo USB)", d.model);
                                                }
                                                ready.insert(d.serial.clone(), Instant::now());
                                                UsbState::Ready
                                            }
                                            Err(e) => {
                                                if warned.insert(format!("{}:err", d.serial)) {
                                                    warn!("no se pudo crear el túnel USB con {}: {e}", d.model);
                                                }
                                                UsbState::Failed(e)
                                            }
                                        }
                                    };
                                    phones.push(UsbPhone { serial: d.serial.clone(), model: d.model.clone(), state });
                                }
                                "unauthorized" => {
                                    if warned.insert(format!("{}:unauth", d.serial)) {
                                        info!(
                                            "celular por USB sin autorizar ({}): desbloquéalo y acepta \"¿Permitir depuración USB?\"",
                                            d.serial
                                        );
                                    }
                                    phones.push(UsbPhone {
                                        serial: d.serial.clone(),
                                        model: d.model.clone(),
                                        state: UsbState::Unauthorized,
                                    });
                                }
                                other => phones.push(UsbPhone {
                                    serial: d.serial.clone(),
                                    model: d.model.clone(),
                                    state: UsbState::Other(other.to_string()),
                                }),
                            }
                        }
                        set_state(&watch, |w| {
                            w.adb_failed = false;
                            w.phones = phones;
                        });
                    }
                    _ => {
                        if !adb_failed {
                            warn!("adb no responde; reintentando");
                            adb_failed = true;
                        }
                        set_state(&watch, |w| {
                            w.adb_failed = true;
                            w.phones.clear();
                        });
                    }
                }
                nap(&running, POLL);
            }
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_adb_devices_output() {
        let out = "List of devices attached\n\
                   70940646               unauthorized usb:5-2 transport_id:5\n\
                   7HKR8PCIYHXGUCY9       device usb:5-1 product:dew_p_global model:25078PC3EG device:dew transport_id:16\n\
                   emulator-5554          device product:sdk_gphone64_x86_64 model:sdk_gphone64_x86_64 device:emu64xa\n\
                   \n";
        let d = parse_devices(out);
        assert_eq!(d.len(), 3);
        assert_eq!(d[0], Device { serial: "70940646".into(), state: "unauthorized".into(), model: "70940646".into() });
        assert_eq!(d[1].state, "device");
        assert_eq!(d[1].model, "25078PC3EG");
        assert_eq!(d[2].model, "sdk gphone64 x86 64");
    }

    #[test]
    fn ignores_daemon_messages() {
        let out = "* daemon not running; starting now at tcp:5037\n* daemon started successfully\nList of devices attached\n";
        assert!(parse_devices(out).is_empty());
    }
}
