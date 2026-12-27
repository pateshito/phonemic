//! Instalación en Windows sin instalador aparte: el mismo `.exe` que se baja de
//! GitHub, la primera vez, se copia a `%LOCALAPPDATA%\Programs\PhoneMic`, crea
//! el acceso en el menú Inicio y se registra en "Aplicaciones instaladas" para
//! poder desinstalarlo desde ahí. Todo por usuario: no pide permisos de
//! administrador.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\PhoneMic";
const EXE_NAME: &str = "PhoneMic.exe";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn env_dir(var: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

pub fn install_dir() -> PathBuf {
    env_dir("LOCALAPPDATA").join("Programs").join("PhoneMic")
}

pub fn installed_exe() -> PathBuf {
    install_dir().join(EXE_NAME)
}

/// La versión anterior, apartada al actualizar con PhoneMic abierto.
fn old_exe() -> PathBuf {
    install_dir().join("PhoneMic-anterior.exe")
}

/// Borra la versión anterior al abrir la nueva. Puede tardar en terminar de cerrarse:
/// se insiste unos segundos en otro hilo.
pub fn remove_old() {
    let old = old_exe();
    if !old.is_file() {
        return;
    }
    std::thread::spawn(move || {
        for _ in 0..20 {
            if std::fs::remove_file(&old).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
}

fn start_menu_link() -> PathBuf {
    env_dir("APPDATA").join(r"Microsoft\Windows\Start Menu\Programs\PhoneMic.lnk")
}

fn desktop_link() -> PathBuf {
    env_dir("USERPROFILE").join("Desktop").join("PhoneMic.lnk")
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().to_lowercase().replace('/', "\\");
    norm(a) == norm(b)
}

/// ¿Este proceso es la copia instalada?
pub fn running_installed() -> bool {
    std::env::current_exe().is_ok_and(|e| same_path(&e, &installed_exe()))
}

pub fn is_installed() -> bool {
    installed_exe().is_file()
}

fn make_link(target: &Path, link: &Path) -> Result<()> {
    let mut l = mslnk::ShellLink::new(target).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    l.set_working_dir(target.parent().map(|p| p.to_string_lossy().into_owned()));
    l.set_name(Some("Usa el micrófono del celular en el PC".into()));
    l.set_icon_location(Some(target.to_string_lossy().into_owned()));
    if let Some(dir) = link.parent() {
        std::fs::create_dir_all(dir)?;
    }
    l.create_lnk(link).map_err(|e| anyhow::anyhow!("{e:?}"))
}

/// Copia este `.exe`, crea los accesos y registra el desinstalador.
pub fn install(desktop_shortcut: bool) -> Result<PathBuf> {
    let src = std::env::current_exe().context("no se pudo ubicar PhoneMic")?;
    let dir = install_dir();
    std::fs::create_dir_all(&dir).with_context(|| format!("no se pudo crear {}", dir.display()))?;
    let exe = installed_exe();
    // Windows no deja sobrescribir un programa abierto, pero sí cambiarle el nombre.
    let old = old_exe();
    let itself = same_path(&src, &exe); // nada que copiar: solo rehacer accesos y registro
    let moved = !itself && {
        let _ = std::fs::remove_file(&old);
        exe.is_file() && std::fs::rename(&exe, &old).is_ok()
    };
    if !itself && let Err(e) = std::fs::copy(&src, &exe) {
        if moved {
            let _ = std::fs::rename(&old, &exe);
        }
        return Err(e).with_context(|| {
            format!(
                "no se pudo copiar a {} (si PhoneMic está abierto, ciérralo y vuelve a intentar)",
                exe.display()
            )
        });
    }

    make_link(&exe, &start_menu_link()).context("no se pudo crear el acceso del menú Inicio")?;
    if desktop_shortcut {
        make_link(&exe, &desktop_link()).context("no se pudo crear el acceso del escritorio")?;
    }

    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(UNINSTALL_KEY)
        .context("no se pudo registrar PhoneMic en Aplicaciones instaladas")?;
    let exe_s = exe.to_string_lossy().into_owned();
    let size_kb = std::fs::metadata(&exe).map(|m| (m.len() / 1024) as u32).unwrap_or(0);
    key.set_value("DisplayName", &"PhoneMic")?;
    key.set_value("DisplayVersion", &env!("CARGO_PKG_VERSION"))?;
    key.set_value("Publisher", &"PhoneMic")?;
    key.set_value("DisplayIcon", &exe_s)?;
    key.set_value("InstallLocation", &dir.to_string_lossy().into_owned())?;
    key.set_value("UninstallString", &format!("\"{exe_s}\" --uninstall"))?;
    key.set_value("URLInfoAbout", &"https://github.com/pateshito/phonemic")?;
    key.set_value("EstimatedSize", &size_kb)?;
    key.set_value("NoModify", &1u32)?;
    key.set_value("NoRepair", &1u32)?;
    Ok(exe)
}

/// Abre la copia instalada (después de instalar).
pub fn launch_installed() -> Result<()> {
    Command::new(installed_exe())
        .spawn()
        .context("no se pudo abrir PhoneMic")?;
    Ok(())
}

/// Quita accesos, registro y archivos. La carpeta se borra unos segundos
/// después de cerrar (Windows no deja borrar un `.exe` en uso). Los
/// emparejamientos (`%APPDATA%\PhoneMic`) se conservan salvo `remove_settings`.
pub fn uninstall(remove_settings: bool) -> Result<()> {
    use std::os::windows::process::CommandExt;

    let _ = std::fs::remove_file(start_menu_link());
    let _ = std::fs::remove_file(desktop_link());
    let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(UNINSTALL_KEY);
    if remove_settings {
        let _ = std::fs::remove_dir_all(crate::paths::config_dir());
    }
    let dir = install_dir();
    if dir.is_dir() {
        // `ping` como espera: `timeout` falla sin consola.
        Command::new("cmd")
            .args([
                "/C",
                &format!("ping -n 3 127.0.0.1 > NUL & rmdir /S /Q \"{}\"", dir.display()),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .context("no se pudo programar el borrado de la carpeta")?;
    }
    Ok(())
}
