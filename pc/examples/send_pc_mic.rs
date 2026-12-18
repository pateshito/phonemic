//! Cliente de prueba de la Fase 3: hace de "celular" desde el propio PC.
//!
//! Captura un micrófono del PC con PipeWire (o genera un tono con `--tone`), lo
//! codifica, lo cifra y lo manda a `phonemic` por UDP o por TCP, exactamente como
//! lo hará la app de Android. Sirve para probar todo sin el celular.
//!
//! ```bash
//! # Terminal 1: el receptor
//! cargo run --release
//! # Terminal 2: este cliente (micrófono predeterminado, Opus por UDP)
//! cargo run --release --example send_pc_mic
//! # Tono de 440 Hz por el túnel TCP (como en modo USB) y en PCM
//! cargo run --release --example send_pc_mic -- --tone 440 --transport tcp --codec pcm
//! ```

// Usa la captura de PipeWire: solo existe en Linux.
#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("send_pc_mic solo funciona en Linux (usa PipeWire)");
}

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use anyhow::{Result, bail};
    use clap::{Parser, ValueEnum};
    use log::{info, warn};
    use phonemic::meter::{to_dbfs, vu_bar};
    use phonemic::{capture, paths, terminal};
    use phonemic_crypto::Identity;
    use phonemic_net::client::{self, ClientConfig, ClientEvent, SenderShared, spawn_sender_thread};
    use phonemic_protocol::{Codec, DEFAULT_PORT, InputPreset, StreamConfig, Transport};
    use tokio::sync::{mpsc, watch};

    #[derive(Debug, Clone, Copy, ValueEnum)]
    enum TransportArg {
        /// UDP, como en Wi-Fi.
        Udp,
        /// Dentro del TCP de control, como en USB.
        Tcp,
    }

    #[derive(Debug, Clone, Copy, ValueEnum)]
    enum CodecArg {
        Opus,
        Pcm,
    }

    /// Envía el micrófono del PC (o un tono) a un receptor PhoneMic.
    #[derive(Debug, Parser)]
    struct Args {
        /// Dirección del receptor (host:puerto).
        #[arg(long, default_value_t = format!("127.0.0.1:{DEFAULT_PORT}"))]
        server: String,

        #[arg(long, value_enum, default_value_t = TransportArg::Udp)]
        transport: TransportArg,

        #[arg(long, value_enum, default_value_t = CodecArg::Opus)]
        codec: CodecArg,

        /// Bitrate de Opus en bits/s.
        #[arg(long, default_value_t = 64_000)]
        bitrate: u32,

        /// Desactivar el FEC de Opus.
        #[arg(long)]
        no_fec: bool,

        /// En vez de capturar, mandar un tono de esta frecuencia (Hz).
        #[arg(long)]
        tone: Option<f32>,

        /// node.name de la fuente a capturar (por defecto, la predeterminada).
        #[arg(long)]
        target: Option<String>,

        /// Nombre con el que se presenta al receptor.
        #[arg(long, default_value = "Cliente de prueba (PC)")]
        name: String,

        /// Aceptar el emparejamiento sin preguntar (inseguro: solo para pruebas).
        #[arg(long)]
        accept: bool,

        /// Ganancia en dB aplicada antes de codificar.
        #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
        gain_db: f32,
    }

    pub fn main() -> Result<()> {
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
        let args = Args::parse();

        let dir = paths::test_client_dir();
        let identity = Identity::load_or_generate(&dir.join("identity.json"))?;
        let stream = StreamConfig {
            codec: match args.codec {
                CodecArg::Opus => Codec::Opus,
                CodecArg::Pcm => Codec::Pcm16,
            },
            bitrate_bps: args.bitrate,
            fec: !args.no_fec,
            transport: match args.transport {
                TransportArg::Udp => Transport::Udp,
                TransportArg::Tcp => Transport::TcpTunnel,
            },
            input_preset: InputPreset::VoiceCommunication,
        };
        stream.validate()?;
        let cfg = ClientConfig {
            server: args.server.clone(),
            device_name: args.name.clone(),
            identity,
            trust_path: Some(dir.join("trusted.json")),
            stream,
            expected_fingerprint: None,
        };

        let shared = SenderShared::new();
        shared.set_gain_db(args.gain_db);
        let running = Arc::new(AtomicBool::new(true));
        let (producer, consumer) = rtrb::RingBuffer::<f32>::new(48_000);

        if let Some(freq) = args.tone {
            // Sin PipeWire: el tono se genera a ritmo real en un hilo.
            let rt = tokio::runtime::Runtime::new()?;
            let tone = spawn_tone(producer, freq, running.clone());
            let sender = spawn_sender_thread(consumer, shared.clone(), running.clone());
            let r = rt.block_on(async {
                let (sd_tx, sd_rx) = watch::channel(false);
                let mut client = tokio::spawn(start_client(cfg, shared.clone(), sd_rx, args.accept));
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {
                        let _ = sd_tx.send(true);
                        let _ = tokio::time::timeout(Duration::from_secs(2), &mut client).await;
                        Ok(())
                    }
                    r = &mut client => r.unwrap_or(Ok(())),
                }
            });
            running.store(false, Ordering::Relaxed);
            let _ = tone.join();
            let _ = sender.join();
            return r;
        }

        if args.target.is_none() && default_source_is_phonemic() {
            bail!(
                "la fuente predeterminada es PhoneMic: capturarla crearía un bucle. \
                 Usa --target <node.name> (lista: pactl list sources short) o --tone 440"
            );
        }

        let mut runtime: Option<(tokio::runtime::Runtime, watch::Sender<bool>)> = None;
        let mut threads = Vec::new();
        let mut consumer = Some(consumer);
        let result = capture::run(args.target.as_deref(), producer, || {
            let rt = tokio::runtime::Runtime::new()?;
            let (sd_tx, sd_rx) = watch::channel(false);
            if let Some(c) = consumer.take() {
                threads.push(spawn_sender_thread(c, shared.clone(), running.clone()));
            }
            let shared = shared.clone();
            let accept = args.accept;
            rt.spawn(async move {
                if let Err(e) = start_client(cfg, shared, sd_rx, accept).await {
                    eprintln!("error: {e}");
                    // El loop de PipeWire corre en el hilo principal; salimos del todo.
                    std::process::exit(1);
                }
            });
            runtime = Some((rt, sd_tx));
            Ok(())
        });
        if let Some((rt, sd_tx)) = runtime {
            let _ = sd_tx.send(true);
            rt.shutdown_timeout(Duration::from_secs(2));
        }
        running.store(false, Ordering::Relaxed);
        for t in threads {
            let _ = t.join();
        }
        result
    }

    async fn start_client(
        cfg: ClientConfig,
        shared: Arc<SenderShared>,
        shutdown: watch::Receiver<bool>,
        accept: bool,
    ) -> Result<()> {
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let s = shared.clone();
        tokio::spawn(async move {
            while let Some(ev) = ev_rx.recv().await {
                match ev {
                    ClientEvent::Connecting { server } => info!("conectando a {server}…"),
                    ClientEvent::PairingRequest(p) => {
                        tokio::spawn(terminal::handle_pairing(p, accept));
                    }
                    ClientEvent::Paired { server_name, fingerprint } => {
                        info!("emparejado con \"{server_name}\" ({fingerprint})");
                    }
                    ClientEvent::Streaming { server_name, config } => {
                        info!("transmitiendo a \"{server_name}\": {config:?}");
                    }
                    ClientEvent::Report { stats, rtt_ms } => {
                        let db = to_dbfs(s.take_peak());
                        eprintln!(
                            "enviado {} | nivel {} {:>6.1} dBFS | PC: buffer {} ms, jitter {:.1} ms, perdidos {}/{} | RTT {:.1} ms",
                            s.packets_sent(),
                            vu_bar(db, 16),
                            db,
                            stats.buffer_ms,
                            f64::from(stats.jitter_us) / 1000.0,
                            stats.lost,
                            stats.received + stats.lost,
                            rtt_ms
                        );
                    }
                    ClientEvent::Disconnected { reason, retry_in } => match retry_in {
                        Some(d) => warn!("desconectado ({reason}); reintento en {d:?}"),
                        None => warn!("desconectado ({reason})"),
                    },
                }
            }
        });
        client::run(cfg, shared, ev_tx, shutdown).await?;
        Ok(())
    }

    fn spawn_tone(mut producer: rtrb::Producer<f32>, freq: f32, running: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let start = std::time::Instant::now();
            let mut n: u64 = 0;
            let step = std::f64::consts::TAU * f64::from(freq) / 48_000.0;
            while running.load(Ordering::Relaxed) {
                // Genera lo que corresponde al tiempo transcurrido (reloj real, sin deriva).
                let due = (start.elapsed().as_secs_f64() * 48_000.0) as u64;
                while n < due {
                    let _ = producer.push((0.3 * (step * n as f64).sin()) as f32);
                    n += 1;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        })
    }

    fn default_source_is_phonemic() -> bool {
        std::process::Command::new("pactl")
            .arg("get-default-source")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "phonemic")
            .unwrap_or(false)
    }
}
