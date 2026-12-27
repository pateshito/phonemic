//! Micrófono virtual nativo de PipeWire.
//!
//! Crea un `pw_stream` de salida cuyo nodo se anuncia con
//! `media.class = Audio/Source`. Para WirePlumber y pipewire-pulse eso es una
//! *fuente* (micrófono), no un stream de reproducción, así que:
//!
//! * aparece en `pactl list sources`, en el mezclador de KDE y en Discord;
//! * no se autoconecta a los altavoces;
//! * su ciclo de vida está atado al proceso: cuando el cliente se desconecta
//!   (salida normal, Ctrl+C o incluso `kill -9`) el servidor destruye el nodo,
//!   por lo que nunca quedan nodos huérfanos. No usamos `module-null-sink`
//!   ni ningún módulo de PulseAudio.
//!
//! ¿Por qué no `Audio/Source/Virtual`? Probado en CachyOS con WirePlumber
//! 0.5.19: a un *stream* con esa clase WirePlumber le configura el adaptador
//! en modo DSP pero sin formato, así que el nodo se queda con 0 puertos y
//! nadie puede grabar de él (le pasa igual a `pw-cat` y `pw-loopback`).
//! Con `Audio/Source` los puertos se crean bien. La clase sigue siendo
//! configurable con `--media-class`.
//!
//! El callback `process` corre en el hilo de tiempo real de PipeWire
//! (`RT_PROCESS`): solo copia muestras desde un ring buffer lock-free (`rtrb`),
//! aplica ganancia y actualiza contadores atómicos. No asigna memoria,
//! no toma locks y no hace E/S.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result};
use log::{error, info, warn};
use pipewire as pw;
use pw::loop_::Signal;
use pw::properties::properties;
use pw::spa;
use pw::spa::pod::Pod;
use pw::stream::{StreamFlags, StreamState};

use crate::meter::StreamStats;

/// Frecuencia de muestreo fija del micrófono virtual (la del protocolo).
pub use phonemic_protocol::SAMPLE_RATE;
/// Canales: mono.
pub const CHANNELS: u32 = 1;
const SAMPLE_BYTES: usize = std::mem::size_of::<f32>();
const STRIDE: usize = SAMPLE_BYTES * CHANNELS as usize;

/// Configuración del nodo.
#[derive(Debug, Clone)]
pub struct VirtualMicConfig {
    /// `node.name`: identificador estable (sin espacios), p. ej. `phonemic`.
    pub node_name: String,
    /// `node.description`: nombre legible que ven Discord y KDE, p. ej. `PhoneMic`.
    pub description: String,
    /// `media.class`: `Audio/Source` (por defecto) o `Audio/Source/Virtual`.
    pub media_class: String,
    /// Latencia/cuántum pedido al grafo, en frames a 48 kHz (480 = 10 ms).
    pub latency_frames: u32,
}

impl Default for VirtualMicConfig {
    fn default() -> Self {
        Self {
            node_name: "phonemic".into(),
            description: "PhoneMic".into(),
            media_class: "Audio/Source".into(),
            latency_frames: 480,
        }
    }
}

/// Estado que vive dentro del callback de tiempo real.
struct RtState {
    consumer: rtrb::Consumer<f32>,
    stats: Arc<StreamStats>,
}

impl RtState {
    /// Llena `out` (bytes de f32 LE intercalados) desde el ring buffer.
    /// Devuelve la cantidad de frames escritos. Seguro para tiempo real.
    fn render(&mut self, out: &mut [u8], frames: usize) -> usize {
        let out = &mut out[..frames * STRIDE];
        let available = self.consumer.slots().min(frames);
        let mut peak = 0.0f32;
        let mut samples = out.chunks_exact_mut(SAMPLE_BYTES);
        let gain = self.stats.gain();

        if let Ok(chunk) = self.consumer.read_chunk(available) {
            let (a, b) = chunk.as_slices();
            for (&s, dst) in a.iter().chain(b.iter()).zip(&mut samples) {
                let v = s * gain;
                peak = peak.max(v.abs());
                dst.copy_from_slice(&v.to_le_bytes());
            }
            chunk.commit_all();
        }
        // Lo que falte se rellena con silencio (underrun).
        let missing = frames - available;
        for dst in samples {
            dst.copy_from_slice(&0f32.to_le_bytes());
        }
        self.stats.record(peak, frames, missing);
        frames
    }
}

/// Construye el POD `EnumFormat`: F32LE, 48 kHz, mono (MONO).
pub fn format_pod_bytes() -> Result<Vec<u8>> {
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_rate(SAMPLE_RATE);
    info.set_channels(CHANNELS);
    let mut position = [0; spa::param::audio::MAX_CHANNELS];
    position[0] = spa::sys::SPA_AUDIO_CHANNEL_MONO;
    info.set_position(position);

    let obj = spa::pod::Value::Object(spa::pod::Object {
        type_: spa::sys::SPA_TYPE_OBJECT_Format,
        id: spa::sys::SPA_PARAM_EnumFormat,
        properties: info.into(),
    });
    let (cursor, _) =
        spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &obj)
            .map_err(|e| anyhow::anyhow!("no se pudo serializar el formato: {e:?}"))?;
    Ok(cursor.into_inner())
}

/// Crea el micrófono virtual y bloquea el hilo actual ejecutando el main loop
/// de PipeWire hasta recibir SIGINT/SIGTERM, un error del stream, o hasta que
/// `stop` pase a `true` (así lo cierra la interfaz gráfica desde otro hilo).
///
/// `on_ready` se invoca justo antes de entrar al loop. Los hilos auxiliares
/// deben crearse ahí: PipeWire recibe SIGINT/SIGTERM por `signalfd`, que solo
/// funciona si la señal está bloqueada en *todos* los hilos, y los hilos
/// heredan la máscara de señales del hilo que los crea.
///
/// Al volver, el stream se desconecta y el nodo desaparece del grafo.
pub fn run(
    config: &VirtualMicConfig,
    consumer: rtrb::Consumer<f32>,
    stats: Arc<StreamStats>,
    stop: Option<Arc<AtomicBool>>,
    on_ready: impl FnOnce() -> Result<()>,
) -> Result<()> {
    pw::init();

    let mainloop = pw::main_loop::MainLoopRc::new(None)
        .context("no se pudo crear el main loop de PipeWire")?;
    let context = pw::context::ContextRc::new(&mainloop, None)
        .context("no se pudo crear el contexto de PipeWire")?;
    let core = context.connect_rc(None).context(
        "no se pudo conectar con PipeWire. ¿Está corriendo? Prueba: systemctl --user status pipewire",
    )?;

    // Ctrl+C / systemctl stop → salir limpio del loop. Solo en el hilo principal
    // (pipewire-rs lo exige); en la interfaz gráfica se cierra con `stop`.
    let on_main = std::thread::current().name() == Some("main");
    let _sigint = on_main.then(|| {
        let ml = mainloop.clone();
        mainloop.loop_().add_signal_local(Signal::INT, move || {
            info!("SIGINT recibido, cerrando…");
            ml.quit();
        })
    });
    let _sigterm = on_main.then(|| {
        let ml = mainloop.clone();
        mainloop.loop_().add_signal_local(Signal::TERM, move || {
            info!("SIGTERM recibido, cerrando…");
            ml.quit();
        })
    });

    // Desde otro hilo no se puede tocar el loop: lo miramos cada 100 ms.
    let _stop_timer = stop.map(|stop| {
        let ml = mainloop.clone();
        let timer = mainloop.loop_().add_timer(move |_| {
            if stop.load(Ordering::Relaxed) {
                ml.quit();
            }
        });
        let every = Some(Duration::from_millis(100));
        let _ = timer.update_timer(every, every);
        timer
    });

    let latency = format!("{}/{}", config.latency_frames, SAMPLE_RATE);
    let props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Communication",
        *pw::keys::MEDIA_CLASS => config.media_class.as_str(),
        *pw::keys::NODE_NAME => config.node_name.as_str(),
        *pw::keys::NODE_DESCRIPTION => config.description.as_str(),
        "node.nick" => config.description.as_str(),
        *pw::keys::NODE_LATENCY => latency.as_str(),
        *pw::keys::MEDIA_ICON_NAME => "audio-input-microphone",
        *pw::keys::APP_NAME => "PhoneMic",
        *pw::keys::AUDIO_CHANNELS => "1",
        "audio.position" => "MONO",
    };

    let stream = pw::stream::StreamBox::new(&core, "phonemic-source", props)
        .context("no se pudo crear el stream de PipeWire")?;

    let rt = RtState { consumer, stats };

    let ml_for_state = mainloop.clone();
    let _listener = stream
        .add_local_listener_with_user_data(rt)
        // Corre en el hilo del main loop; NO toca el estado de tiempo real.
        .state_changed(move |_stream, _rt, old, new| {
            info!("estado del stream: {old:?} → {new:?}");
            match new {
                StreamState::Error(msg) => {
                    error!("error del stream: {msg}");
                    ml_for_state.quit();
                }
                StreamState::Unconnected => {
                    // También ocurre en nuestro propio cierre; quit() es idempotente.
                    ml_for_state.quit();
                }
                _ => {}
            }
        })
        // Hilo de tiempo real: sin asignaciones, sin locks, sin logs.
        .process(|stream, rt| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let requested = buffer.requested() as usize;
            let data = &mut buffer.datas_mut()[0];
            let Some(slice) = data.data() else {
                return;
            };
            let max_frames = slice.len() / STRIDE;
            let frames = if requested > 0 {
                requested.min(max_frames)
            } else {
                max_frames
            };
            rt.stats.record_quantum(frames);
            let written = rt.render(slice, frames);
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = STRIDE as i32;
            *chunk.size_mut() = (written * STRIDE) as u32;
        })
        .register()
        .context("no se pudo registrar el listener del stream")?;

    let pod_bytes = format_pod_bytes()?;
    let pod = Pod::from_bytes(&pod_bytes).context("POD de formato inválido")?;
    let mut params = [pod];

    // Sin AUTOCONNECT: una fuente no debe enlazarse sola a ningún lado;
    // son las apps (Discord, OBS…) las que se conectan a ella.
    stream
        .connect(
            spa::utils::Direction::Output,
            None,
            StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
            &mut params,
        )
        .context("no se pudo conectar el stream")?;

    info!(
        "micrófono virtual \"{}\" ({}) listo: {} Hz mono, latencia {}",
        config.description, config.media_class, SAMPLE_RATE, latency
    );

    let ready = on_ready();
    if ready.is_ok() {
        mainloop.run();
    }

    // Desconexión explícita: el nodo desaparece antes de liberar el resto.
    if let Err(e) = stream.disconnect() {
        warn!("error al desconectar el stream: {e}");
    }
    info!("micrófono virtual eliminado");
    ready
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8]) -> Vec<f32> {
        bytes
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect()
    }

    #[test]
    fn render_copies_applies_gain_and_pads_silence() {
        let (mut prod, cons) = rtrb::RingBuffer::<f32>::new(16);
        for v in [0.1, -0.2, 0.3] {
            prod.push(v).unwrap();
        }
        let stats = Arc::new(StreamStats::default());
        stats.set_gain(2.0);
        let mut rt = RtState {
            consumer: cons,
            stats: stats.clone(),
        };
        let mut out = vec![0xAAu8; 5 * STRIDE];
        assert_eq!(rt.render(&mut out, 5), 5);
        let got = decode(&out);
        assert_eq!(got, vec![0.2, -0.4, 0.6, 0.0, 0.0]);
        assert_eq!(stats.underrun_samples(), 2);
        assert!((stats.take_peak() - 0.6).abs() < 1e-6);
    }

    #[test]
    fn render_is_silent_when_muted() {
        let (mut prod, cons) = rtrb::RingBuffer::<f32>::new(16);
        for _ in 0..4 {
            prod.push(0.5).unwrap();
        }
        let stats = Arc::new(StreamStats::default());
        stats.set_muted(true);
        let mut rt = RtState {
            consumer: cons,
            stats: stats.clone(),
        };
        let mut out = vec![0xAAu8; 2 * STRIDE];
        rt.render(&mut out, 2);
        assert_eq!(decode(&out), vec![0.0, 0.0]);
        stats.set_muted(false);
        rt.render(&mut out, 2);
        assert_eq!(decode(&out), vec![0.5, 0.5]);
        assert_eq!(stats.underrun_samples(), 0);
    }

    #[test]
    fn format_pod_is_valid() {
        let bytes = format_pod_bytes().unwrap();
        assert!(Pod::from_bytes(&bytes).is_some());
    }
}
