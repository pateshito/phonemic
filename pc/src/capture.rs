//! Captura de un micrófono del PC con PipeWire (para el cliente de prueba de la Fase 3).
//!
//! Crea un stream de entrada 48 kHz mono F32 que WirePlumber conecta a la fuente
//! por defecto (o a `target`). El callback de tiempo real solo copia al ring.

use anyhow::{Context as _, Result};
use log::{info, warn};
use pipewire as pw;
use pw::loop_::Signal;
use pw::properties::properties;
use pw::spa;
use pw::spa::pod::Pod;
use pw::stream::{StreamFlags, StreamState};

use crate::virtual_mic::{SAMPLE_RATE, format_pod_bytes};

const SAMPLE_BYTES: usize = 4;

/// Captura hasta SIGINT/SIGTERM. `target` es el `node.name` de la fuente (o `None`
/// para la predeterminada). `on_ready` se llama antes de entrar al loop: crear ahí
/// los hilos (ver la nota de señales en `virtual_mic::run`).
pub fn run(
    target: Option<&str>,
    mut producer: rtrb::Producer<f32>,
    on_ready: impl FnOnce() -> Result<()>,
) -> Result<()> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).context("main loop de PipeWire")?;
    let context = pw::context::ContextRc::new(&mainloop, None).context("contexto de PipeWire")?;
    let core = context
        .connect_rc(None)
        .context("no se pudo conectar con PipeWire")?;

    let _sigint = {
        let ml = mainloop.clone();
        mainloop.loop_().add_signal_local(Signal::INT, move || ml.quit())
    };
    let _sigterm = {
        let ml = mainloop.clone();
        mainloop.loop_().add_signal_local(Signal::TERM, move || ml.quit())
    };

    let mut props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Communication",
        *pw::keys::NODE_NAME => "phonemic-test-sender",
        *pw::keys::NODE_DESCRIPTION => "PhoneMic (cliente de prueba)",
        *pw::keys::APP_NAME => "PhoneMic cliente de prueba",
        *pw::keys::NODE_LATENCY => "480/48000",
        *pw::keys::AUDIO_CHANNELS => "1",
        "audio.position" => "MONO",
    };
    if let Some(t) = target {
        props.insert("target.object", t);
    }

    let stream = pw::stream::StreamBox::new(&core, "phonemic-capture", props)?;
    let ml = mainloop.clone();
    let _listener = stream
        .add_local_listener_with_user_data(())
        .state_changed(move |_, _, old, new| {
            info!("captura: {old:?} → {new:?}");
            if let StreamState::Error(e) = new {
                warn!("error de captura: {e}");
                ml.quit();
            }
        })
        // Tiempo real: sin asignaciones ni locks.
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let data = &mut buffer.datas_mut()[0];
            let (offset, size) = {
                let c = data.chunk();
                (c.offset() as usize, c.size() as usize)
            };
            let Some(bytes) = data.data() else {
                return;
            };
            let end = (offset + size).min(bytes.len());
            let valid = &bytes[offset.min(end)..end];
            let n = (valid.len() / SAMPLE_BYTES).min(producer.slots());
            if let Ok(mut chunk) = producer.write_chunk(n) {
                let (a, b) = chunk.as_mut_slices();
                let mut src = valid.chunks_exact(SAMPLE_BYTES);
                for dst in a.iter_mut().chain(b.iter_mut()) {
                    if let Some(c) = src.next() {
                        *dst = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                    }
                }
                chunk.commit_all();
            }
        })
        .register()?;

    let pod_bytes = format_pod_bytes()?;
    let mut params = [Pod::from_bytes(&pod_bytes).context("POD inválido")?];
    stream.connect(
        spa::utils::Direction::Input,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
        &mut params,
    )?;
    info!(
        "capturando de {} a {SAMPLE_RATE} Hz mono",
        target.unwrap_or("la fuente predeterminada")
    );

    let ready = on_ready();
    if ready.is_ok() {
        mainloop.run();
    }
    let _ = stream.disconnect();
    ready
}
