//! Actualizar con un botón: descarga la versión nueva y la instala mientras
//! PhoneMic sigue funcionando; al final solo hay que reiniciarlo.
//!
//! - **Windows**: baja el `.exe` de *Releases*, comprueba tamaño y SHA-256 contra lo
//!   que publica GitHub y lo ejecuta con `--update` para que reemplace al instalado.
//! - **Linux**: baja el código de esa versión y corre su `install.sh --update`
//!   (compila, igual que al instalar).

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use log::{info, warn};

use crate::update::{Update, agent};

/// Tope para no llenar el disco si el servidor manda de más.
const MAX_DOWNLOAD: u64 = 200 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    Idle,
    /// 0.0–1.0, o `None` si no se sabe el tamaño.
    Downloading(Option<f32>),
    Installing(Instant),
    /// Instalada: falta reiniciar.
    Ready,
    Failed(String),
}

pub type SharedProgress = Arc<Mutex<Progress>>;

fn set(shared: &SharedProgress, p: Progress) {
    *shared.lock().unwrap_or_else(|e| e.into_inner()) = p;
}

/// Dónde queda PhoneMic instalado.
pub fn installed_exe() -> PathBuf {
    #[cfg(windows)]
    {
        crate::win_install::installed_exe()
    }
    #[cfg(not(windows))]
    {
        home().join(".local/bin/phonemic")
    }
}

#[cfg(not(windows))]
fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

/// Solo se actualiza sola la copia instalada, no una suelta o recién compilada.
/// Hay que mirarlo al abrir: después de actualizar, el archivo ya es otro.
pub fn running_installed() -> bool {
    #[cfg(windows)]
    {
        crate::win_install::running_installed()
    }
    #[cfg(not(windows))]
    {
        match (std::env::current_exe(), installed_exe().canonicalize()) {
            (Ok(me), Ok(installed)) => me == installed,
            _ => false,
        }
    }
}

/// Descarga e instala en un hilo propio; el avance queda en `progress`.
pub fn start(update: Update, progress: SharedProgress) {
    set(&progress, Progress::Downloading(None));
    let shared = progress.clone();
    let spawned = thread::Builder::new().name("phonemic-selfupdate".into()).spawn(move || {
        info!("actualizando a {}", update.version);
        let result = install(&update, &shared).and_then(|()| check_installed(&update.version));
        set(&shared, match result {
            Ok(()) => {
                info!("PhoneMic {} instalado; falta reiniciar", update.version);
                Progress::Ready
            }
            Err(e) => {
                warn!("no se pudo actualizar: {e:#}");
                Progress::Failed(format!("{e:#}"))
            }
        });
    });
    if let Err(e) = spawned {
        set(&progress, Progress::Failed(e.to_string()));
    }
}

/// Abre la versión instalada con las mismas opciones. Quien llama cierra la ventana
/// enseguida; la nueva espera a que se libere el puerto (`--restarted`).
pub fn relaunch() -> Result<()> {
    const FLAG: &str = "--restarted";
    Command::new(installed_exe())
        .args(std::env::args_os().skip(1).filter(|a| a != FLAG))
        .arg(FLAG)
        .spawn()
        .context("no se pudo abrir la versión nueva")?;
    Ok(())
}

/// Con `--restarted`: espera a que el PhoneMic anterior termine de cerrarse.
pub fn wait_for_port(port: u16) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if std::net::TcpListener::bind(("0.0.0.0", port)).is_ok() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Que lo instalado arranque y sea la versión pedida.
fn check_installed(version: &str) -> Result<()> {
    let out = Command::new(installed_exe())
        .arg("--version")
        .output()
        .context("la versión nueva no arranca")?;
    let text = String::from_utf8_lossy(&out.stdout);
    ensure!(
        text.split_whitespace().last() == Some(version),
        "la versión instalada no es la {version} ({})",
        text.trim()
    );
    Ok(())
}

/// Baja `url` a `dest` y, si se conocen, comprueba tamaño y SHA-256.
fn download(url: &str, dest: &Path, size: Option<u64>, sha256: Option<&str>, progress: &SharedProgress) -> Result<()> {
    let mut resp = agent(Duration::from_secs(30 * 60)).get(url).call().context("no se pudo descargar")?;
    let total = size.or(resp.body().content_length()).filter(|t| *t > 0);
    let mut reader = resp.body_mut().with_config().limit(MAX_DOWNLOAD).reader();
    let mut file = File::create(dest).with_context(|| format!("no se pudo escribir {}", dest.display()))?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let n = reader.read(&mut buf).context("se cortó la descarga")?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).context("no se pudo guardar la descarga")?;
        hash.update(&buf[..n]);
        done += n as u64;
        set(progress, Progress::Downloading(total.map(|t| (done as f32 / t as f32).min(1.0))));
    }
    file.sync_all()?;
    if let Some(size) = size {
        ensure!(done == size, "la descarga llegó incompleta ({done} de {size} bytes)");
    }
    if let Some(expected) = sha256 {
        let got: String = hash.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect();
        if got != expected {
            let _ = std::fs::remove_file(dest);
            bail!("la descarga no coincide con la publicada en GitHub");
        }
    }
    Ok(())
}

#[cfg(windows)]
fn install(update: &Update, progress: &SharedProgress) -> Result<()> {
    let sha = update.exe.sha256.as_deref().context("GitHub no publica la suma de comprobación de esta versión")?;
    // Al lado del instalado: es una carpeta del usuario y del mismo disco.
    let exe = crate::win_install::install_dir().join("PhoneMic-nuevo.exe");
    download(&update.exe.url, &exe, Some(update.exe.size), Some(sha), progress)?;
    set(progress, Progress::Installing(Instant::now()));
    let out = Command::new(&exe).arg("--update").output().context("no se pudo ejecutar la descarga");
    let _ = std::fs::remove_file(&exe);
    let out = out?;
    ensure!(
        out.status.success(),
        "no se pudo instalar: {}",
        last_line(&String::from_utf8_lossy(&out.stderr)).unwrap_or("error desconocido")
    );
    Ok(())
}

#[cfg(not(windows))]
fn install(update: &Update, progress: &SharedProgress) -> Result<()> {
    use std::process::Stdio;

    let dir = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".cache"))
        .join("phonemic-update");
    // Una carpeta por versión: si falla, al reintentar sigue donde quedó.
    let src = dir.join(&update.version);
    std::fs::create_dir_all(&src).with_context(|| format!("no se pudo crear {}", src.display()))?;
    let tar = dir.join("codigo.tar.gz");
    download(&source_url(&update.version), &tar, None, None, progress)?;
    let ok = Command::new("tar")
        .arg("-xzf")
        .arg(&tar)
        .arg("-C")
        .arg(&src)
        .arg("--strip-components=1")
        .status()
        .context("no se pudo ejecutar tar")?
        .success();
    let _ = std::fs::remove_file(&tar);
    ensure!(ok, "no se pudo descomprimir el código");

    set(progress, Progress::Installing(Instant::now()));
    let log_path = dir.join("registro.txt");
    let log = File::create(&log_path)?;
    // Con `nice`: compilar no debe cortar el audio de quien está hablando.
    let status = Command::new("nice")
        .args(["-n", "15", "bash"])
        .arg(src.join("install.sh"))
        .arg("--update")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .status()
        .context("no se pudo ejecutar el instalador")?;
    if !status.success() {
        let text = std::fs::read_to_string(&log_path).unwrap_or_default();
        bail!("no se pudo instalar: {} (detalles en {})", why_failed(&text), log_path.display());
    }
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[cfg(not(windows))]
fn source_url(version: &str) -> String {
    // `version` son tres números (ver `update::parse_version`).
    format!("{}/archive/refs/tags/v{version}.tar.gz", crate::update::RELEASES.trim_end_matches("/releases"))
}

/// Lo más útil del registro del instalador para mostrar en la ventana.
#[cfg(not(windows))]
fn why_failed(log: &str) -> &str {
    if log.contains("No space left on device") {
        // El último error solo nombra la librería que se estaba compilando.
        return "no queda espacio en el disco (compilar usa unos 2 GB)";
    }
    last_line(log).unwrap_or("error desconocido")
}

fn last_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).rfind(|l| !l.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Servidor de un solo uso que responde `body`.
    fn serve(body: &'static [u8]) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x", l.local_addr().unwrap());
        thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let _ = s.read(&mut [0u8; 2048]);
            write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            s.write_all(body).unwrap();
        });
        url
    }

    #[test]
    fn download_checks_size_and_hash() {
        const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let dest = std::env::temp_dir().join(format!("phonemic-test-{}", std::process::id()));
        let p: SharedProgress = Arc::new(Mutex::new(Progress::Idle));

        download(&serve(b"abc"), &dest, Some(3), Some(ABC), &p).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"abc");
        assert_eq!(*p.lock().unwrap(), Progress::Downloading(Some(1.0)));

        assert!(download(&serve(b"abd"), &dest, Some(3), Some(ABC), &p).is_err(), "contenido cambiado");
        assert!(!dest.exists(), "lo que no coincide no se guarda");
        assert!(download(&serve(b"ab"), &dest, Some(3), Some(ABC), &p).is_err(), "incompleto");
        let _ = std::fs::remove_file(&dest);
    }

    #[test]
    fn last_line_skips_blanks() {
        assert_eq!(last_line("a\n  b \n\n"), Some("b"));
        assert_eq!(last_line("\n"), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn full_disk_is_explained() {
        let log = "error: failed to write x.bc: No space left on device (os error 28)\nerror: could not compile `zbus`\n";
        assert!(why_failed(log).contains("espacio"));
        assert_eq!(why_failed("a\nerror: could not compile `zbus`\n"), "error: could not compile `zbus`");
    }

    #[cfg(not(windows))]
    #[test]
    fn source_comes_from_the_repository() {
        assert_eq!(source_url("1.2.3"), "https://github.com/pateshito/phonemic/archive/refs/tags/v1.2.3.tar.gz");
    }
}
