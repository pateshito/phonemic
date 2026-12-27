//! Motor del receptor: red, jitter buffer, reproducción, túnel USB y anuncio mDNS.
//!
//! Lo usan igual la interfaz gráfica y el modo terminal (`--headless`). No sabe
//! nada de la salida de audio: escribe en un ring `rtrb` que vacía PipeWire
//! (Linux) o VB-CABLE (Windows), ver [`crate::output`].
//!
//! Los eventos del servidor (emparejamiento, conexiones) se entregan a un
//! callback que corre en una tarea de tokio.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result};
use log::{info, warn};
use phonemic_crypto::Identity;
use phonemic_net::{Server, ServerConfig, ServerEvent, ServerHandle};
use phonemic_protocol::{Codec, StreamConfig, Transport};
use tokio::sync::{mpsc, watch};

use crate::adb::{self, UsbWatch};
use crate::discovery;
use crate::meter::StreamStats;
use crate::paths;
use crate::receiver::{Receiver, spawn_playout};

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub port: u16,
    /// Crear el túnel `adb reverse` solo.
    pub adb: bool,
    /// Anunciarse por mDNS.
    pub mdns: bool,
}

pub struct Engine {
    rt: Option<tokio::runtime::Runtime>,
    shutdown: watch::Sender<bool>,
    server_task: Option<tokio::task::JoinHandle<()>>,
    advertiser: Option<discovery::Advertiser>,
    threads: Vec<thread::JoinHandle<()>>,
    running: Arc<AtomicBool>,
    pub receiver: Arc<Receiver>,
    pub server: ServerHandle,
    pub usb: UsbWatch,
    pub server_name: String,
    pub fingerprint: String,
    pub port: u16,
    /// Por qué no se pudo anunciar en la red (la app no lo verá en la lista).
    pub mdns_error: Option<String>,
}

impl Engine {
    /// Arranca todo. `on_event` recibe cada evento del servidor (ya registrado
    /// en el log) y corre dentro del runtime de tokio, así que puede usar
    /// `tokio::spawn`.
    pub fn start(
        cfg: &EngineConfig,
        identity: Identity,
        producer: rtrb::Producer<f32>,
        stats: Arc<StreamStats>,
        mut on_event: impl FnMut(ServerEvent) + Send + 'static,
    ) -> Result<Self> {
        let running = Arc::new(AtomicBool::new(true));
        let receiver = Receiver::new();
        let server_name = paths::hostname();
        let fingerprint = identity.fingerprint();

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("phonemic-net")
            .enable_all()
            .build()
            .context("no se pudo crear el runtime de red")?;
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let server = rt
            .block_on(Server::bind(
                ServerConfig {
                    bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), cfg.port),
                    server_name: server_name.clone(),
                    identity,
                    trust_path: Some(paths::trust_path()),
                    mute: stats.mute.clone(),
                },
                receiver.clone(),
                ev_tx,
            ))
            .with_context(|| format!("no se pudo abrir el puerto {} (¿ya hay otro PhoneMic abierto?)", cfg.port))?;
        let handle = server.handle();
        let (sd_tx, sd_rx) = watch::channel(false);
        let server_task = rt.spawn(async move {
            if let Err(e) = server.run(sd_rx).await {
                warn!("servidor: {e}");
            }
        });
        rt.spawn(async move {
            while let Some(ev) = ev_rx.recv().await {
                log_event(&ev);
                on_event(ev);
            }
        });

        let mut mdns_error = None;
        let advertiser = if cfg.mdns {
            match discovery::Advertiser::start(&server_name, cfg.port, &fingerprint) {
                Ok(a) => Some(a),
                Err(e) => {
                    warn!("mDNS: {e:#} (la app no encontrará el PC sola; usa el QR o la IP)");
                    mdns_error = Some(format!("{e:#}"));
                    None
                }
            }
        } else {
            None
        };

        let usb = UsbWatch::default();
        let mut threads = Vec::new();
        if cfg.adb
            && let Some(t) = adb::spawn_watcher(cfg.port, running.clone(), usb.clone())
        {
            threads.push(t);
        }
        threads.push(spawn_playout(receiver.clone(), producer, stats, running.clone()));

        Ok(Self {
            rt: Some(rt),
            shutdown: sd_tx,
            server_task: Some(server_task),
            advertiser,
            threads,
            running,
            receiver,
            server: handle,
            usb,
            server_name,
            fingerprint,
            port: cfg.port,
            mdns_error,
        })
    }
}

impl Drop for Engine {
    /// Cierre ordenado: retira el anuncio, despide al celular (Bye) y espera los hilos.
    fn drop(&mut self) {
        drop(self.advertiser.take());
        let _ = self.shutdown.send(true);
        if let Some(rt) = self.rt.take() {
            if let Some(task) = self.server_task.take() {
                let _ = rt.block_on(async { tokio::time::timeout(Duration::from_secs(3), task).await });
            }
            rt.shutdown_timeout(Duration::from_secs(1));
        }
        self.running.store(false, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// Descripción corta del formato, p. ej. "Opus 64 kbps por túnel USB".
pub fn describe_stream(config: &StreamConfig) -> String {
    let codec = match config.codec {
        Codec::Opus => format!("Opus {} kbps", config.bitrate_bps / 1000),
        Codec::Pcm16 => "PCM sin compresión".to_string(),
    };
    let via = match config.transport {
        Transport::Udp => "Wi-Fi",
        Transport::TcpTunnel => "USB",
    };
    format!("{codec} por {via}")
}

fn log_event(ev: &ServerEvent) {
    match ev {
        ServerEvent::Listening { addr } => info!("esperando al celular en el puerto {} (TCP y UDP)", addr.port()),
        ServerEvent::Connecting { peer } => info!("conexión entrante de {peer}"),
        ServerEvent::PairingRequest(p) => info!("pedido de emparejamiento de \"{}\" ({})", p.peer_name, p.fingerprint),
        ServerEvent::Paired { name, fingerprint } => {
            info!("emparejado con \"{name}\" ({fingerprint}); la próxima vez conecta solo")
        }
        ServerEvent::Streaming { name, peer, config } => {
            let fec = if config.codec == Codec::Opus && config.fec { ", con FEC" } else { "" };
            info!("recibiendo de \"{name}\" ({peer}): {}{fec}", describe_stream(config));
        }
        ServerEvent::Muted { name, muted } => {
            info!("{} desde \"{name}\"", if *muted { "silenciado" } else { "micrófono reactivado" })
        }
        ServerEvent::Disconnected { name, reason } => info!("\"{name}\" se desconectó: {reason}"),
    }
}
