//! PhoneMic: receptor para Linux.
//!
//! Por defecto escucha conexiones del celular (TCP+UDP, puerto 47820) y expone
//! el audio como el micrófono "PhoneMic" de PipeWire. Con `--test-tone` solo
//! genera un tono (la prueba de la Fase 1, sin red).
//!
//! ```text
//!  red (tokio) → jitter buffer → hilo de reproducción ─(rtrb)─▶ callback RT ─▶ nodo "PhoneMic"
//! ```

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result};
use clap::Parser;
use log::{info, warn};
use phonemic::meter::{StreamStats, db_to_gain, to_dbfs, vu_bar};
use phonemic::receiver::{RING_CAPACITY, Receiver, spawn_playout};
use phonemic::tone::ToneGenerator;
use phonemic::virtual_mic::{self, SAMPLE_RATE, VirtualMicConfig};
use phonemic::{adb, discovery, paths, terminal};
use phonemic_crypto::Identity;
use phonemic_net::{Server, ServerConfig, ServerEvent};
use phonemic_protocol::{Codec, DEFAULT_PORT, Transport};
use tokio::sync::{mpsc, watch};

/// Usa el micrófono de tu celular Android como micrófono del PC (PipeWire).
#[derive(Debug, Parser)]
#[command(name = "phonemic", version, about)]
struct Args {
    /// Puerto TCP y UDP donde escuchar al celular.
    #[arg(long, default_value_t = DEFAULT_PORT)]
    port: u16,

    /// Aceptar sin preguntar a los celulares nuevos (inseguro: solo para pruebas).
    #[arg(long)]
    accept_new: bool,

    /// Solo generar un tono de prueba, sin red (prueba de la Fase 1).
    #[arg(long)]
    test_tone: bool,

    /// Frecuencia del tono de prueba en Hz.
    #[arg(long, default_value_t = 440.0)]
    freq: f64,

    /// Amplitud del tono (0.0–1.0).
    #[arg(long, default_value_t = 0.3)]
    amplitude: f32,

    /// Ganancia de salida en dB.
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    gain_db: f32,

    /// Nombre legible del dispositivo (node.description).
    #[arg(long, default_value = "PhoneMic")]
    name: String,

    /// media.class del nodo. "Audio/Source/Virtual" no recibe puertos con WirePlumber 0.5.
    #[arg(long, default_value = "Audio/Source")]
    media_class: String,

    /// Cuántum pedido al grafo, en frames a 48 kHz (480 = 10 ms).
    #[arg(long, default_value_t = 480)]
    latency_frames: u32,

    /// Sin interfaz gráfica (hasta la Fase 6 siempre es así).
    #[arg(long)]
    headless: bool,

    /// No imprimir el estado cada segundo.
    #[arg(long)]
    quiet: bool,

    /// No crear el túnel USB (`adb reverse`) automáticamente.
    #[arg(long)]
    no_adb: bool,

    /// No anunciarse en la red por mDNS (la app no lo encontrará sola).
    #[arg(long)]
    no_mdns: bool,

    /// No mostrar el código QR al arrancar.
    #[arg(long)]
    no_qr: bool,
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();

    let config = VirtualMicConfig {
        description: args.name.clone(),
        media_class: args.media_class.clone(),
        latency_frames: args.latency_frames.max(32),
        gain: db_to_gain(args.gain_db),
        ..VirtualMicConfig::default()
    };
    let (producer, consumer) = rtrb::RingBuffer::<f32>::new(RING_CAPACITY);
    let stats = Arc::new(StreamStats::default());
    let running = Arc::new(AtomicBool::new(true));

    if args.test_tone {
        return run_test_tone(&args, &config, producer, consumer, stats, running);
    }

    let identity = Identity::load_or_generate(&paths::identity_path())
        .with_context(|| format!("no se pudo leer {}", paths::identity_path().display()))?;
    info!("huella de este PC: {}", identity.fingerprint());

    let receiver = Receiver::new();
    let mut threads = Vec::new();
    let mut net: Option<(tokio::runtime::Runtime, watch::Sender<bool>, tokio::task::JoinHandle<()>)> = None;
    let mut producer = Some(producer);
    let mut advertiser: Option<discovery::Advertiser> = None;

    let result = virtual_mic::run(&config, consumer, stats.clone(), || {
        // Todo hilo se crea aquí, después de que PipeWire bloqueó las señales.
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("phonemic-net")
            .enable_all()
            .build()
            .context("no se pudo crear el runtime de red")?;
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let server = rt
            .block_on(Server::bind(
                ServerConfig {
                    bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), args.port),
                    server_name: paths::hostname(),
                    identity: identity.clone(),
                    trust_path: Some(paths::trust_path()),
                },
                receiver.clone(),
                ev_tx,
            ))
            .with_context(|| format!("no se pudo abrir el puerto {} (¿ya hay otro PhoneMic corriendo?)", args.port))?;
        let (sd_tx, sd_rx) = watch::channel(false);
        let handle = rt.spawn(async move {
            if let Err(e) = server.run(sd_rx).await {
                warn!("servidor: {e}");
            }
        });
        rt.spawn(handle_events(ev_rx, args.accept_new));
        net = Some((rt, sd_tx, handle));

        let server_name = paths::hostname();
        if !args.no_mdns {
            match discovery::Advertiser::start(&server_name, args.port, &identity.fingerprint()) {
                Ok(a) => advertiser = Some(a),
                Err(e) => warn!("mDNS: {e:#} (la app no encontrará el PC sola; usa el QR o la IP)"),
            }
        }
        if !args.no_qr {
            discovery::print_qr(&server_name, args.port, &identity.fingerprint());
        }
        if !args.no_adb
            && let Some(t) = adb::spawn_watcher(args.port, running.clone())
        {
            threads.push(t);
        }

        if let Some(p) = producer.take() {
            threads.push(spawn_playout(receiver.clone(), p, stats.clone(), running.clone()));
        }
        if !args.quiet {
            threads.push(spawn_status_printer(receiver.clone(), stats.clone(), running.clone()));
        }
        Ok(())
    });

    drop(advertiser);
    if let Some((rt, sd_tx, handle)) = net {
        let _ = sd_tx.send(true);
        let _ = rt.block_on(async { tokio::time::timeout(Duration::from_secs(3), handle).await });
        rt.shutdown_timeout(Duration::from_secs(1));
    }
    running.store(false, Ordering::Relaxed);
    for h in threads {
        let _ = h.join();
    }
    result
}

async fn handle_events(mut rx: mpsc::UnboundedReceiver<ServerEvent>, accept_new: bool) {
    while let Some(ev) = rx.recv().await {
        match ev {
            ServerEvent::Listening { addr } => {
                info!("esperando al celular en el puerto {} (TCP y UDP)", addr.port());
            }
            ServerEvent::Connecting { peer } => info!("conexión entrante de {peer}"),
            ServerEvent::PairingRequest(prompt) => {
                // En su propia tarea: no frena otros eventos mientras el usuario decide.
                tokio::spawn(terminal::handle_pairing(prompt, accept_new));
            }
            ServerEvent::Paired { name, fingerprint } => {
                info!("emparejado con \"{name}\" ({fingerprint}); la próxima vez conecta solo");
            }
            ServerEvent::Streaming { name, peer, config } => {
                let codec = match config.codec {
                    Codec::Opus => format!(
                        "Opus {} kbps, FEC {}",
                        config.bitrate_bps / 1000,
                        if config.fec { "sí" } else { "no" }
                    ),
                    Codec::Pcm16 => "PCM 16 bits".to_string(),
                };
                let via = match config.transport {
                    Transport::Udp => "UDP (Wi-Fi)",
                    Transport::TcpTunnel => "túnel TCP (USB)",
                };
                info!("recibiendo de \"{name}\" ({peer}): {codec}, por {via}");
            }
            ServerEvent::Disconnected { name, reason } => info!("\"{name}\" se desconectó: {reason}"),
        }
    }
}

fn spawn_status_printer(rx: Arc<Receiver>, stats: Arc<StreamStats>, running: Arc<AtomicBool>) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("phonemic-status".into())
        .spawn(move || {
            let mut ticks = 0u32;
            while running.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(100));
                ticks += 1;
                if ticks % 10 != 0 || terminal::prompt_active() {
                    continue;
                }
                let db = to_dbfs(stats.take_peak());
                let st = rx.status();
                match &st.peer {
                    None => eprintln!("esperando al celular… | nivel {}", vu_bar(db, 16)),
                    Some(peer) => {
                        let total = st.stats.received + st.stats.lost;
                        let loss = if total == 0 { 0.0 } else { st.stats.lost as f64 * 100.0 / total as f64 };
                        eprintln!(
                            "{peer} | nivel {} {:>6.1} dBFS | buffer {:>3}/{:>2.0} ms | jitter {:>4.1} ms | perdidos {:.1}% (FEC {}) | deriva {:+.0} ppm | underruns PW {}",
                            vu_bar(db, 16),
                            db,
                            st.delay_ms,
                            st.target_ms,
                            st.jitter_ms,
                            loss,
                            st.stats.fec_available,
                            st.drift_ppm,
                            stats.underrun_samples()
                        );
                    }
                }
            }
        })
        .expect("no se pudo crear el hilo de estado")
}

/// Fase 1: tono de prueba sin red.
fn run_test_tone(
    args: &Args,
    config: &VirtualMicConfig,
    producer: rtrb::Producer<f32>,
    consumer: rtrb::Consumer<f32>,
    stats: Arc<StreamStats>,
    running: Arc<AtomicBool>,
) -> Result<()> {
    let mut handles = Vec::new();
    let mut producer = Some(producer);
    let result = virtual_mic::run(config, consumer, stats.clone(), || {
        if let Some(producer) = producer.take() {
            info!("tono de prueba: {} Hz, amplitud {}", args.freq, args.amplitude);
            handles.push(spawn_tone_producer(
                producer,
                ToneGenerator::new(args.freq, SAMPLE_RATE, args.amplitude),
                running.clone(),
            ));
        }
        if !args.quiet {
            handles.push(spawn_meter_printer(stats.clone(), running.clone()));
        }
        Ok(())
    });
    running.store(false, Ordering::Relaxed);
    for h in handles {
        let _ = h.join();
    }
    result
}

/// Mantiene el ring con 40 ms de tono: el ritmo lo marca el reloj del grafo.
fn spawn_tone_producer(
    mut producer: rtrb::Producer<f32>,
    mut tone: ToneGenerator,
    running: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    const TARGET_FILL: usize = (SAMPLE_RATE as usize) * 40 / 1000;
    thread::Builder::new()
        .name("phonemic-tone".into())
        .spawn(move || {
            while running.load(Ordering::Relaxed) {
                let occupied = RING_CAPACITY - producer.slots();
                let need = TARGET_FILL.saturating_sub(occupied);
                if need > 0 {
                    if let Ok(mut chunk) = producer.write_chunk(need) {
                        let (a, b) = chunk.as_mut_slices();
                        tone.fill(a);
                        tone.fill(b);
                        chunk.commit_all();
                    }
                }
                thread::sleep(Duration::from_millis(2));
            }
        })
        .expect("no se pudo crear el hilo del tono")
}

fn spawn_meter_printer(stats: Arc<StreamStats>, running: Arc<AtomicBool>) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("phonemic-meter".into())
        .spawn(move || {
            let mut ticks = 0u32;
            while running.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(100));
                ticks += 1;
                if ticks % 10 != 0 || terminal::prompt_active() {
                    continue;
                }
                let db = to_dbfs(stats.take_peak());
                let secs = stats.delivered_samples() as f64 / f64::from(SAMPLE_RATE);
                eprintln!(
                    "nivel {} {:>6.1} dBFS | entregado {:>7.1} s | underruns {} muestras",
                    vu_bar(db, 24),
                    db,
                    secs,
                    stats.underrun_samples()
                );
            }
        })
        .expect("no se pudo crear el hilo del medidor")
}
