//! Aviso de versión nueva: pregunta a GitHub al abrir y cada hora.
//!
//! Es la única conexión de PhoneMic fuera de la red local. No manda ningún dato:
//! es la misma consulta pública que hace un navegador al ver la página de
//! *Releases*. No descarga ni instala nada, solo avisa.
//!
//! Se consulta la lista y no `/releases/latest` porque esta última ignora las
//! versiones marcadas como prueba.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result};
use log::{debug, info};
use serde::Deserialize;

const API: &str = "https://api.github.com/repos/pateshito/phonemic/releases?per_page=10";
const RELEASES: &str = "https://github.com/pateshito/phonemic/releases";
const EVERY: Duration = Duration::from_secs(60 * 60);
/// Solo cuentan las versiones con programa de PC (algunas traen solo la app).
const PC_ASSET: &str = "-windows.exe";

type Version = (u32, u32, u32);

/// Una versión más nueva que la que está corriendo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    /// "0.6.0"
    pub version: String,
    /// Windows: el `.exe`. Linux: la página de la versión.
    pub url: String,
}

pub type SharedUpdate = Arc<Mutex<Option<Update>>>;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

/// "v0.5.0" o "0.5.0" → (0, 5, 0).
fn parse_version(s: &str) -> Option<Version> {
    let mut parts = s.trim().trim_start_matches('v').split('.').map(|p| p.parse().ok());
    let v = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(v)
}

/// La versión más nueva de la respuesta de GitHub, si supera a `current`.
fn newest(json: &str, current: &str) -> Result<Option<Update>> {
    let releases: Vec<Release> = serde_json::from_str(json).context("respuesta de GitHub ilegible")?;
    let current = parse_version(current).context("versión propia ilegible")?;
    Ok(releases
        .iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            let version = parse_version(&r.tag_name)?;
            let asset = r.assets.iter().find(|a| a.name.ends_with(PC_ASSET))?;
            (version > current).then_some((version, r, asset))
        })
        .max_by_key(|(v, _, _)| *v)
        .map(|((a, b, c), r, asset)| Update {
            version: format!("{a}.{b}.{c}"),
            // Nunca un enlace fuera del repositorio.
            url: if cfg!(windows) && asset.browser_download_url.starts_with(RELEASES) {
                asset.browser_download_url.clone()
            } else {
                format!("{RELEASES}/tag/{}", r.tag_name)
            },
        }))
}

fn fetch() -> Result<String> {
    // `ring` está marcado como obsoleto por no tener cifrado poscuántico. Acá solo se
    // lee una página pública, y la alternativa (aws-lc) complica compilar para Windows.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(provider))
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent("PhoneMic")
        .tls_config(tls)
        .build()
        .into();
    Ok(agent
        .get(API)
        .header("Accept", "application/vnd.github+json")
        .call()?
        .body_mut()
        .read_to_string()?)
}

/// Pregunta ahora y después cada hora, en un hilo propio que termina con el
/// proceso. Sin internet no pasa nada: se vuelve a intentar a la hora siguiente.
/// `on_found` avisa a la ventana para que se redibuje.
pub fn spawn_checker(on_found: impl Fn() + Send + 'static) -> SharedUpdate {
    let shared = SharedUpdate::default();
    let out = shared.clone();
    let _ = thread::Builder::new().name("phonemic-update".into()).spawn(move || {
        loop {
            match fetch().and_then(|json| newest(&json, env!("CARGO_PKG_VERSION"))) {
                Ok(Some(u)) => {
                    let mut slot = out.lock().unwrap_or_else(|e| e.into_inner());
                    if slot.as_ref() != Some(&u) {
                        info!("hay una versión nueva: {} ({})", u.version, u.url);
                        *slot = Some(u);
                        drop(slot);
                        on_found();
                    }
                }
                Ok(None) => debug!("PhoneMic está al día"),
                Err(e) => debug!("no se pudo buscar una versión nueva: {e:#}"),
            }
            thread::sleep(EVERY);
        }
    });
    shared
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, asset: &str, draft: bool) -> String {
        format!(
            r#"{{"tag_name":"{tag}","draft":{draft},"prerelease":true,"assets":[{{"name":"{asset}","browser_download_url":"{RELEASES}/download/{tag}/{asset}"}}]}}"#
        )
    }

    #[test]
    fn finds_the_highest_pc_version() {
        let json = format!(
            "[{},{},{},{}]",
            release("v0.9.0", "PhoneMic-0.9.0-windows.exe", false),
            release("v0.10.0", "PhoneMic-0.10.0-windows.exe", false),
            release("v0.11.0", "phonemic-0.11.0.apk", false), // solo la app
            release("v0.12.0", "PhoneMic-0.12.0-windows.exe", true), // borrador
        );
        let u = newest(&json, "0.5.0").unwrap().unwrap();
        assert_eq!(u.version, "0.10.0");
        assert!(u.url.starts_with(RELEASES) && u.url.contains("v0.10.0"), "{}", u.url);
        assert_eq!(newest(&json, "0.10.0").unwrap(), None, "ya está al día");
        assert_eq!(newest(&json, "1.0.0").unwrap(), None, "más nueva que la publicada");
    }

    #[test]
    fn odd_answers_are_not_updates() {
        assert_eq!(newest("[]", "0.5.0").unwrap(), None);
        let odd = format!("[{}]", release("prueba", "x-windows.exe", false));
        assert_eq!(newest(&odd, "0.5.0").unwrap(), None);
        assert!(newest(r#"{"message":"API rate limit exceeded"}"#, "0.5.0").is_err());
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
    }

    /// Contra GitHub de verdad: `cargo test -p phonemic -- --ignored github`.
    #[test]
    #[ignore = "necesita internet"]
    fn github_answers() {
        let u = newest(&fetch().unwrap(), "0.1.0").unwrap();
        assert!(u.is_some());
    }
}
