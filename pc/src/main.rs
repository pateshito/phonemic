//! PhoneMic — receptor de PC (Fase 1: prueba de concepto).
//!
//! Crea el micrófono virtual "PhoneMic" en PipeWire y lo alimenta con un tono
//! senoidal. La arquitectura ya es la definitiva:
//!
//! ```text
//!  hilo productor ──(rtrb lock-free)──▶ callback RT de PipeWire ──▶ nodo Audio/Source "PhoneMic"
//!  (tono; luego red+Opus+jitter)            (sin alloc ni locks)
//! ```

mod meter;
mod tone;
mod virtual_mic;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use clap::Parser;
use log::info;

use meter::{StreamStats, db_to_gain, to_dbfs, vu_bar};
use tone::ToneGenerator;
use virtual_mic::{SAMPLE_RATE, VirtualMicConfig};

/// Usa el micrófono de tu celular Android como micrófono del PC (PipeWire).
#[derive(Debug, Parser)]
#[command(name = "phonemic", version, about)]
struct Args {
    /// No generar el tono de prueba (el micrófono emitirá silencio).
    #[arg(long)]
    no_tone: bool,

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

    /// Sin interfaz gráfica (en la Fase 1 siempre es así).
    #[arg(long)]
    headless: bool,

    /// No imprimir el medidor de nivel.
    #[arg(long)]
    quiet: bool,
}

/// Muestras que el productor mantiene en el ring buffer (40 ms).
/// Debe ser > cuántum del grafo para no tener underruns.
const TARGET_FILL: usize = (SAMPLE_RATE as usize) * 40 / 1000;
/// Capacidad total del ring buffer (200 ms).
const RING_CAPACITY: usize = (SAMPLE_RATE as usize) / 5;

/// Hilo productor del tono. Mantiene el ring "lleno hasta TARGET_FILL":
/// así el ritmo lo impone el reloj del grafo de PipeWire y no hay deriva.
fn spawn_tone_producer(
    mut producer: rtrb::Producer<f32>,
    mut tone: ToneGenerator,
    running: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("phonemic-tone".into())
        .spawn(move || {
            let occupied = |p: &rtrb::Producer<f32>| RING_CAPACITY - p.slots();
            while running.load(Ordering::Relaxed) {
                let need = TARGET_FILL.saturating_sub(occupied(&producer));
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

/// Hilo que imprime el VU y los underruns una vez por segundo.
fn spawn_meter_printer(
    stats: Arc<StreamStats>,
    running: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("phonemic-meter".into())
        .spawn(move || {
            let mut last = Instant::now();
            while running.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(100));
                if last.elapsed() < Duration::from_secs(1) {
                    continue;
                }
                last = Instant::now();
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

    let mut handles = Vec::new();
    let mut producer = Some(producer);
    let result = virtual_mic::run(&config, consumer, stats.clone(), || {
        // En la Fase 1 la única fuente es el tono; con --no-tone el micrófono emite silencio.
        if let (false, Some(producer)) = (args.no_tone, producer.take()) {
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
    });

    running.store(false, Ordering::Relaxed);
    for h in handles {
        let _ = h.join();
    }
    result
}
