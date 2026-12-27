//! Motor de la app, independiente de Android: se prueba en el PC.
//!
//! Une tres piezas: una fuente de audio (AAudio o un tono), el hilo emisor de
//! `phonemic-net` (Opus, cifrado, envío) y el cliente con reconexión. La capa
//! Kotlin solo llama a `start`, `stop`, `status`, `reply_pairing` y `set_gain_db`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use log::{info, warn};
use phonemic_crypto::{Identity, format_sas};
use phonemic_net::client::{self, ClientConfig, ClientEvent, SenderShared, spawn_sender_thread};
use phonemic_protocol::{Codec, DEFAULT_PORT, InputPreset, SAMPLE_RATE, StreamConfig, Transport};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, watch};

/// Capacidad del ring entre la captura y el emisor: 1 s.
const RING_CAPACITY: usize = SAMPLE_RATE as usize;

/// Configuración que manda la app (como JSON).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct EngineConfig {
    /// `host` o `host:puerto`. En modo USB es `127.0.0.1`.
    pub server: String,
    /// `"usb"` (túnel TCP) o `"wifi"` (UDP).
    pub mode: String,
    /// `"opus"` o `"pcm"`.
    pub codec: String,
    pub bitrate_bps: u32,
    pub fec: Option<bool>,
    pub device_name: String,
    /// Carpeta privada de la app (identidad y dispositivos de confianza).
    pub files_dir: PathBuf,
    /// Si es `Some`, manda un tono de esa frecuencia en vez del micrófono.
    pub test_tone_hz: Option<f32>,
    pub gain_db: f32,
    /// `"voice_communication"`, `"voice_recognition"`, `"camcorder"`, `"generic"`, `"unprocessed"`.
    pub input_preset: String,
    /// Huella del PC leída del QR o del anuncio mDNS. Si coincide, no hace falta
    /// confirmar el código; si no, la conexión se rechaza.
    pub expected_fingerprint: Option<String>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            server: "127.0.0.1".into(),
            mode: "usb".into(),
            codec: "opus".into(),
            bitrate_bps: 0,
            fec: None,
            device_name: "Android".into(),
            files_dir: PathBuf::from("."),
            test_tone_hz: None,
            gain_db: 0.0,
            input_preset: "voice_communication".into(),
            expected_fingerprint: None,
        }
    }
}

impl EngineConfig {
    /// Traduce las opciones de la app a la configuración del protocolo.
    pub fn stream_config(&self) -> Result<StreamConfig> {
        let usb = match self.mode.as_str() {
            "usb" => true,
            "wifi" => false,
            m => anyhow::bail!("modo desconocido: {m}"),
        };
        let mut cfg = if usb { StreamConfig::usb_default() } else { StreamConfig::lan_default() };
        cfg.transport = if usb { Transport::TcpTunnel } else { Transport::Udp };
        cfg.codec = match self.codec.as_str() {
            "opus" => Codec::Opus,
            "pcm" => Codec::Pcm16,
            c => anyhow::bail!("códec desconocido: {c}"),
        };
        if self.bitrate_bps > 0 {
            cfg.bitrate_bps = self.bitrate_bps;
        }
        if let Some(fec) = self.fec {
            cfg.fec = fec;
        }
        cfg.input_preset = parse_preset(&self.input_preset)?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// `host:puerto`, agregando el puerto por defecto si falta.
    pub fn server_addr(&self) -> String {
        let s = self.server.trim();
        let has_port = match s.rsplit_once(':') {
            // IPv6 sin corchetes tiene varios ':' y no lleva puerto.
            Some((host, port)) => !host.contains(':') || host.ends_with(']') && port.parse::<u16>().is_ok(),
            None => false,
        };
        if has_port {
            s.to_string()
        } else if s.contains(':') && !s.starts_with('[') {
            format!("[{s}]:{DEFAULT_PORT}")
        } else {
            format!("{s}:{DEFAULT_PORT}")
        }
    }
}

pub fn parse_preset(s: &str) -> Result<InputPreset> {
    Ok(match s {
        "voice_communication" | "" => InputPreset::VoiceCommunication,
        "voice_recognition" => InputPreset::VoiceRecognition,
        "camcorder" => InputPreset::Camcorder,
        "generic" => InputPreset::Generic,
        "unprocessed" => InputPreset::Unprocessed,
        p => anyhow::bail!("preset desconocido: {p}"),
    })
}

/// Una captura en marcha. Al soltarla (o con `stop`) se detiene.
pub trait Capture: Send {
    /// Descripción para mostrar (dispositivo, frecuencia, modo).
    fn describe(&self) -> String;
}

/// Estado que lee la interfaz varias veces por segundo.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Status {
    /// `idle`, `connecting`, `pairing`, `streaming`, `error`.
    pub state: &'static str,
    pub message: String,
    pub server_name: String,
    /// Código de 6 dígitos ("123 456") mientras se espera confirmación.
    pub sas: Option<String>,
    /// `true` si el usuario tiene que responder "sí/no"; `false` si el celular ya
    /// verificó al PC (QR) y el código solo se muestra para compararlo en el PC.
    pub sas_needs_answer: bool,
    pub peer_fingerprint: String,
    pub capture: String,
    pub level_db: f32,
    pub muted: bool,
    pub packets_sent: u64,
    pub rtt_ms: f32,
    pub pc_buffer_ms: u16,
    pub pc_jitter_ms: f32,
    pub lost_pct: f32,
}

struct Inner {
    status: Mutex<Status>,
    pairing: Mutex<Option<oneshot::Sender<bool>>>,
    usb: bool,
    server: String,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// El motor en marcha. `stop` (o soltarlo) libera todo.
pub struct Engine {
    inner: Arc<Inner>,
    shared: Arc<SenderShared>,
    running: Arc<AtomicBool>,
    shutdown: watch::Sender<bool>,
    runtime: Option<tokio::runtime::Runtime>,
    capture: Option<Box<dyn Capture>>,
    threads: Vec<JoinHandle<()>>,
}

impl Engine {
    /// Arranca todo. `open_mic` abre el micrófono real (AAudio en Android) y se
    /// usa solo si no se pidió el tono de prueba.
    pub fn start(
        cfg: EngineConfig,
        open_mic: impl FnOnce(rtrb::Producer<f32>, InputPreset) -> Result<Box<dyn Capture>>,
    ) -> Result<Self> {
        let stream = cfg.stream_config()?;
        std::fs::create_dir_all(&cfg.files_dir)
            .with_context(|| format!("no se pudo crear {}", cfg.files_dir.display()))?;
        let identity = Identity::load_or_generate(&cfg.files_dir.join("identity.json"))?;
        let client_cfg = ClientConfig {
            server: cfg.server_addr(),
            device_name: cfg.device_name.clone(),
            identity,
            trust_path: Some(cfg.files_dir.join("trusted.json")),
            stream,
            expected_fingerprint: cfg.expected_fingerprint.clone().filter(|f| !f.is_empty()),
        };

        let shared = SenderShared::new();
        shared.set_gain_db(cfg.gain_db);
        let running = Arc::new(AtomicBool::new(true));
        let (producer, consumer) = rtrb::RingBuffer::<f32>::new(RING_CAPACITY);

        let capture: Box<dyn Capture> = match cfg.test_tone_hz {
            Some(hz) => Box::new(ToneCapture::start(producer, hz, running.clone())),
            None => open_mic(producer, stream.input_preset)?,
        };
        info!("captura: {}", capture.describe());

        let inner = Arc::new(Inner {
            status: Mutex::new(Status {
                state: "connecting",
                capture: capture.describe(),
                ..Status::default()
            }),
            pairing: Mutex::new(None),
            usb: stream.transport == Transport::TcpTunnel,
            server: cfg.server_addr(),
        });

        let threads = vec![spawn_sender_thread(consumer, shared.clone(), running.clone())];
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("phonemic-net")
            .enable_all()
            .build()?;
        let (shutdown, sd_rx) = watch::channel(false);
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        runtime.spawn(handle_events(ev_rx, inner.clone()));
        let inner2 = inner.clone();
        let shared2 = shared.clone();
        runtime.spawn(async move {
            let result = client::run(client_cfg, shared2, ev_tx, sd_rx).await;
            let mut st = lock(&inner2.status);
            st.sas = None;
            match result {
                Ok(()) => {
                    st.state = "idle";
                    st.message = "detenido".into();
                }
                Err(e) => {
                    warn!("el cliente terminó: {e}");
                    st.state = "error";
                    st.message = friendly_error(&e.to_string(), inner2.usb, &inner2.server);
                }
            }
        });

        Ok(Self {
            inner,
            shared,
            running,
            shutdown,
            runtime: Some(runtime),
            capture: Some(capture),
            threads,
        })
    }

    /// Foto del estado. Lee (y reinicia) el pico del VU.
    pub fn status(&self) -> Status {
        let mut st = lock(&self.inner.status).clone();
        let peak = self.shared.take_peak();
        st.level_db = if peak > 1e-5 { 20.0 * peak.log10() } else { -100.0 };
        st.packets_sent = self.shared.packets_sent();
        st.muted = self.shared.is_muted();
        st
    }

    /// Respuesta del usuario al código de emparejamiento.
    pub fn reply_pairing(&self, accept: bool) -> bool {
        let tx = lock(&self.inner.pairing).take();
        let mut st = lock(&self.inner.status);
        st.sas = None;
        st.sas_needs_answer = false;
        drop(st);
        match tx {
            Some(tx) => tx.send(accept).is_ok(),
            None => false,
        }
    }

    pub fn set_gain_db(&self, db: f32) {
        self.shared.set_gain_db(db);
    }

    /// Manda silencio sin cortar la sesión.
    pub fn set_muted(&self, muted: bool) {
        self.shared.set_muted(muted);
    }

    /// Cierra la sesión (avisa al PC con `Bye`) y libera la captura y los hilos.
    pub fn stop(mut self) {
        self.shutdown_now();
    }

    fn shutdown_now(&mut self) {
        // Rechaza un emparejamiento pendiente para no dejar al PC esperando.
        if let Some(tx) = lock(&self.inner.pairing).take() {
            let _ = tx.send(false);
        }
        let _ = self.shutdown.send(true);
        if let Some(rt) = self.runtime.take() {
            // Da tiempo a que salga el `Bye`.
            rt.block_on(async { tokio::time::sleep(Duration::from_millis(150)).await });
            rt.shutdown_timeout(Duration::from_secs(2));
        }
        self.capture.take();
        self.running.store(false, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown_now();
    }
}

async fn handle_events(mut rx: mpsc::UnboundedReceiver<ClientEvent>, inner: Arc<Inner>) {
    while let Some(ev) = rx.recv().await {
        match ev {
            ClientEvent::Connecting { server } => {
                let mut st = lock(&inner.status);
                st.state = "connecting";
                st.message = format!("conectando a {server}…");
            }
            ClientEvent::PairingRequest(p) => {
                info!("emparejamiento con \"{}\": código {}", p.peer_name, format_sas(p.sas));
                let needs_answer = p.needs_answer;
                if needs_answer {
                    *lock(&inner.pairing) = Some(p.reply);
                }
                let mut st = lock(&inner.status);
                st.state = "pairing";
                st.server_name = p.peer_name;
                st.peer_fingerprint = p.fingerprint;
                st.sas = Some(format_sas(p.sas));
                st.sas_needs_answer = needs_answer;
                st.message = if needs_answer {
                    "compara el código con el del PC".into()
                } else {
                    format!("En el PC, confirma que aparece el código {}", format_sas(p.sas))
                };
            }
            ClientEvent::Paired { server_name, fingerprint } => {
                let mut st = lock(&inner.status);
                st.sas = None;
                st.server_name = server_name;
                st.peer_fingerprint = fingerprint;
            }
            ClientEvent::Streaming { server_name, config } => {
                let mut st = lock(&inner.status);
                st.state = "streaming";
                st.sas = None;
                st.message = match config.codec {
                    Codec::Opus => format!("Opus {} kbps", config.bitrate_bps / 1000),
                    Codec::Pcm16 => "PCM sin comprimir".into(),
                };
                st.server_name = server_name;
            }
            ClientEvent::Report { stats, rtt_ms } => {
                let mut st = lock(&inner.status);
                st.rtt_ms = rtt_ms as f32;
                st.pc_buffer_ms = stats.buffer_ms;
                st.pc_jitter_ms = stats.jitter_us as f32 / 1000.0;
                let total = stats.received + stats.lost;
                st.lost_pct = if total > 0 { 100.0 * stats.lost as f32 / total as f32 } else { 0.0 };
            }
            ClientEvent::Disconnected { reason, retry_in } => {
                *lock(&inner.pairing) = None;
                let mut st = lock(&inner.status);
                st.sas = None;
                match retry_in {
                    Some(d) => {
                        st.state = "connecting";
                        st.message = format!(
                            "{}\nReintento en {:.0} s.",
                            friendly_error(&reason, inner.usb, &inner.server),
                            d.as_secs_f32().max(1.0)
                        );
                    }
                    // Sin reintento: el cliente terminó (rechazo, versión, reemplazo).
                    None => {
                        st.state = "error";
                        st.message = friendly_error(&reason, inner.usb, &inner.server);
                    }
                }
            }
        }
    }
}

/// Traduce los errores de red a algo que el usuario pueda resolver.
pub fn friendly_error(reason: &str, usb: bool, server: &str) -> String {
    let r = reason.to_lowercase();
    let unreachable = r.contains("refused")
        || r.contains("se cerró")
        || r.contains("tiempo de espera (conectar)")
        || r.contains("no route")
        || r.contains("unreachable");
    if r.contains("huella") {
        "El PC que respondió no es el del código QR (la huella no coincide). Vuelve a escanear el QR del PC.".into()
    } else if r.contains("rechazado") || r.contains("pairingrejected") {
        "Emparejamiento rechazado. Si fue un error, vuelve a conectar y confirma el código en los dos lados.".into()
    } else if r.contains("replaced") {
        "Otro celular (o este mismo por otra vía) se conectó al PC y tomó su lugar.".into()
    } else if r.contains("versión") || r.contains("versionmismatch") {
        "La app y PhoneMic del PC son de versiones incompatibles: actualiza el que sea más viejo.".into()
    } else if r.contains("(handshake)") && usb {
        // El túnel acepta la conexión pero nadie contesta: adb quedó trabado.
        "El túnel USB no responde. Desenchufa el cable y vuelve a conectarlo; si sigue igual, apaga y enciende la depuración USB o reinicia el celular.".into()
    } else if unreachable && usb {
        "No se encontró PhoneMic en el PC por USB. ¿Está abierto PhoneMic en el PC, el cable conectado y la depuración USB activa?".into()
    } else if unreachable {
        format!("No se encontró el PC en {server}. ¿Están en la misma red y el puerto 47820 (TCP y UDP) abierto en el firewall del PC?")
    } else {
        reason.to_string()
    }
}

/// Generador de tono a ritmo real (prueba sin micrófono, p. ej. en el emulador).
struct ToneCapture {
    hz: f32,
    thread: Option<JoinHandle<()>>,
    running: Arc<AtomicBool>,
}

impl ToneCapture {
    fn start(mut producer: rtrb::Producer<f32>, hz: f32, running: Arc<AtomicBool>) -> Self {
        let r = running.clone();
        let thread = thread::Builder::new()
            .name("phonemic-tone".into())
            .spawn(move || {
                let start = Instant::now();
                let mut n: u64 = 0;
                let step = std::f64::consts::TAU * f64::from(hz) / f64::from(SAMPLE_RATE);
                while r.load(Ordering::Relaxed) {
                    let due = (start.elapsed().as_secs_f64() * f64::from(SAMPLE_RATE)) as u64;
                    while n < due {
                        let _ = producer.push((0.3 * (step * n as f64).sin()) as f32);
                        n += 1;
                    }
                    thread::sleep(Duration::from_millis(2));
                }
            })
            .ok();
        Self { hz, thread, running }
    }
}

impl Capture for ToneCapture {
    fn describe(&self) -> String {
        format!("tono de prueba de {} Hz", self.hz)
    }
}

impl Drop for ToneCapture {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
