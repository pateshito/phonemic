//! PhoneMic: receptor para el PC.
//!
//! Abre la ventana (egui) y expone el audio del celular como micrófono: el
//! nodo "PhoneMic" de PipeWire en Linux, o VB-CABLE en Windows. Con
//! `--headless` (solo Linux) funciona en la terminal; con `--test-tone` solo
//! genera un tono (la prueba de la Fase 1, sin red).
//!
//! ```text
//!  red (tokio) → jitter buffer → hilo de reproducción ─(rtrb)─▶ callback de audio ─▶ micrófono
//! ```

// En Windows, sin ventana de consola detrás de la ventana de la app.
#![cfg_attr(windows, windows_subsystem = "windows")]

use anyhow::Result;
#[cfg(target_os = "linux")]
use anyhow::Context as _;
use clap::Parser;
use log::info;
use phonemic::engine::EngineConfig;
use phonemic::gui::{self, GuiOptions, PhoneMicApp, Screen};
#[cfg(target_os = "linux")]
use phonemic::{discovery, meter::db_to_gain};
use phonemic_protocol::DEFAULT_PORT;

/// Usa el micrófono de tu celular Android como micrófono del PC.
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

    /// Sin ventana: todo en la terminal (solo Linux).
    #[arg(long)]
    headless: bool,

    /// Windows: abrir sin ofrecer instalar.
    #[arg(long)]
    no_install: bool,

    /// Windows: desinstalar (lo usa "Aplicaciones instaladas").
    #[arg(long)]
    uninstall: bool,

    /// Windows: instalar sin preguntar (sin abrir la ventana).
    #[arg(long)]
    install: bool,

    /// Windows: reemplazar la copia instalada por esta (lo usa el botón "Actualizar").
    #[arg(long, hide = true)]
    update: bool,

    /// Recién actualizado: esperar a que se cierre el PhoneMic anterior.
    #[arg(long, hide = true)]
    restarted: bool,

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

    #[cfg(windows)]
    if args.install || args.update {
        // Al actualizar no se vuelve a crear un acceso del escritorio que se borró.
        let exe = phonemic::win_install::install(args.install)?;
        info!("instalado en {}", exe.display());
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    if args.test_tone {
        return linux::run_test_tone(&args);
    }

    if args.restarted {
        phonemic::self_update::wait_for_port(args.port);
    }
    #[cfg(windows)]
    phonemic::win_install::remove_old();

    let engine = EngineConfig {
        port: args.port,
        adb: !args.no_adb,
        mdns: !args.no_mdns,
    };
    if args.headless || !has_display() {
        if !args.headless {
            info!("no hay pantalla gráfica: sigo en modo terminal");
        }
        #[cfg(target_os = "linux")]
        return linux::run_headless(&args, engine);
        #[cfg(not(target_os = "linux"))]
        anyhow::bail!("el modo terminal solo existe en Linux");
    }
    run_gui(&args, engine)
}

fn has_display() -> bool {
    cfg!(windows) || std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some()
}

fn run_gui(args: &Args, engine: EngineConfig) -> Result<()> {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut screen = Screen::Main;
    #[cfg(windows)]
    {
        use phonemic::win_install;
        if args.uninstall {
            screen = Screen::Uninstall;
        } else if !args.no_install && !win_install::running_installed() {
            screen = Screen::Install;
        }
    }
    let _ = args;
    let size = if screen == Screen::Main { [480.0, 720.0] } else { [460.0, 300.0] };
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("PhoneMic")
            .with_app_id("phonemic")
            .with_inner_size(size)
            .with_min_inner_size([380.0, 280.0])
            .with_icon(gui::window_icon()),
        ..Default::default()
    };
    eframe::run_native(
        "PhoneMic",
        options,
        Box::new(move |cc| Ok(Box::new(PhoneMicApp::new(cc, GuiOptions { screen, engine })))),
    )
    .map_err(|e| anyhow::anyhow!("no se pudo abrir la ventana: {e}"))
}

/// Modo terminal y tono de prueba: usan PipeWire directamente.
#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use phonemic::engine::Engine;
    use phonemic::meter::{StreamStats, to_dbfs, vu_bar};
    use phonemic::receiver::{RING_CAPACITY, Receiver};
    use phonemic::tone::ToneGenerator;
    use phonemic::virtual_mic::{self, SAMPLE_RATE, VirtualMicConfig};
    use phonemic::{paths, terminal};
    use phonemic_crypto::Identity;
    use phonemic_net::ServerEvent;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    fn mic_config(args: &Args) -> VirtualMicConfig {
        VirtualMicConfig {
            description: args.name.clone(),
            media_class: args.media_class.clone(),
            latency_frames: args.latency_frames.max(32),
            ..VirtualMicConfig::default()
        }
    }

    /// Sin ventana: estado en la terminal y emparejamiento con `s`/`n`.
    pub fn run_headless(args: &Args, cfg: EngineConfig) -> Result<()> {
        let config = mic_config(args);
        let (producer, consumer) = rtrb::RingBuffer::<f32>::new(RING_CAPACITY);
        let stats = Arc::new(StreamStats::default());
        stats.set_gain(db_to_gain(args.gain_db));
        let running = Arc::new(AtomicBool::new(true));

        let identity = Identity::load_or_generate(&paths::identity_path())
            .with_context(|| format!("no se pudo leer {}", paths::identity_path().display()))?;
        info!("huella de este PC: {}", identity.fingerprint());

        let mut engine: Option<Engine> = None;
        let mut printer = None;
        let mut producer = Some(producer);
        let accept_new = args.accept_new;
        let result = virtual_mic::run(&config, consumer, stats.clone(), None, || {
            // Todo hilo se crea aquí, después de que PipeWire bloqueó las señales.
            let Some(p) = producer.take() else { return Ok(()) };
            let e = Engine::start(&cfg, identity.clone(), p, stats.clone(), move |ev| {
                if let ServerEvent::PairingRequest(prompt) = ev {
                    // En su propia tarea: no frena otros eventos mientras el usuario decide.
                    tokio::spawn(terminal::handle_pairing(prompt, accept_new));
                }
            })?;
            if !args.no_qr {
                discovery::print_qr(&e.server_name, e.port, &e.fingerprint);
            }
            if !args.quiet {
                printer = Some(spawn_status_printer(e.receiver.clone(), stats.clone(), running.clone()));
            }
            engine = Some(e);
            Ok(())
        });
        drop(engine);
        running.store(false, Ordering::Relaxed);
        if let Some(p) = printer {
            let _ = p.join();
        }
        result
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
    pub fn run_test_tone(args: &Args) -> Result<()> {
        let config = &mic_config(args);
        let (producer, consumer) = rtrb::RingBuffer::<f32>::new(RING_CAPACITY);
        let stats = Arc::new(StreamStats::default());
        stats.set_gain(db_to_gain(args.gain_db));
        let running = Arc::new(AtomicBool::new(true));
        let mut handles = Vec::new();
        let mut producer = Some(producer);
        let result = virtual_mic::run(config, consumer, stats.clone(), None, || {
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
}
