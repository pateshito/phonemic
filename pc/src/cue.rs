//! Sonido corto al silenciar y otro distinto al reactivar, para saberlo sin mirar.
//!
//! Suena en los parlantes o auriculares del PC, nunca por el micrófono virtual:
//! quien te escucha no lo oye. Da igual desde dónde se silenció (botón, tecla o
//! celular): avisa cuando el estado cambia de verdad.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use log::warn;

use crate::meter::StreamStats;

/// Dos notas que bajan = silenciado; las mismas subiendo = reactivado.
const LOW_HZ: f32 = 440.0;
const HIGH_HZ: f32 = 660.0;
const NOTE_SECS: f32 = 0.08;
const VOLUME: f32 = 0.2;

/// Muestras mono del aviso, a `rate` Hz.
pub fn samples(muted: bool, rate: u32) -> Vec<f32> {
    let notes = if muted { [HIGH_HZ, LOW_HZ] } else { [LOW_HZ, HIGH_HZ] };
    let len = (rate as f32 * NOTE_SECS) as usize;
    let mut out = Vec::with_capacity(len * 2);
    for hz in notes {
        for i in 0..len {
            let phase = std::f32::consts::TAU * hz * i as f32 / rate as f32;
            // Entra y sale en cero: sin chasquidos.
            let envelope = (std::f32::consts::PI * i as f32 / len as f32).sin();
            out.push(phase.sin() * envelope * VOLUME);
        }
    }
    out
}

/// Toca el aviso en cada cambio mientras `enabled` sea verdadero. El hilo termina
/// con el proceso.
pub fn spawn(stats: &StreamStats, enabled: Arc<AtomicBool>) {
    let Some(changes) = stats.mute.watch() else { return };
    let spawned = thread::Builder::new().name("phonemic-cue".into()).spawn(move || {
        while let Ok(mut muted) = changes.recv() {
            // Si se tocó varias veces mientras sonaba el anterior, solo importa el último.
            while let Ok(m) = changes.try_recv() {
                muted = m;
            }
            if enabled.load(Ordering::Relaxed)
                && let Err(e) = play(muted)
            {
                warn!("no se pudo tocar el aviso de silencio: {e:#}");
            }
        }
    });
    if let Err(e) = spawned {
        warn!("sin aviso sonoro al silenciar: {e}");
    }
}

/// Por la salida predeterminada de PipeWire. Vuelve cuando terminó de sonar.
#[cfg(target_os = "linux")]
fn play(muted: bool) -> anyhow::Result<()> {
    use std::time::Duration;

    use anyhow::Context as _;
    use pipewire as pw;
    use pw::properties::properties;
    use pw::spa::pod::Pod;
    use pw::stream::{StreamFlags, StreamState};

    use crate::virtual_mic::{SAMPLE_RATE, format_pod_bytes};

    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;

    // Por si no hay ninguna salida de audio: no esperar para siempre.
    let ml = mainloop.clone();
    let timeout = mainloop.loop_().add_timer(move |_| ml.quit());
    let _ = timeout.update_timer(Some(Duration::from_secs(3)), None);

    let props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Playback",
        *pw::keys::MEDIA_ROLE => "Notification",
        *pw::keys::NODE_NAME => "phonemic-aviso",
        *pw::keys::NODE_DESCRIPTION => "PhoneMic (aviso)",
        *pw::keys::NODE_LATENCY => "480/48000",
        *pw::keys::APP_NAME => "PhoneMic",
    };
    let stream = pw::stream::StreamBox::new(&core, "phonemic-aviso", props)?;
    let (on_error, on_end) = (mainloop.clone(), mainloop.clone());
    let _listener = stream
        .add_local_listener_with_user_data((samples(muted, SAMPLE_RATE), 0usize))
        .state_changed(move |_, _, _, new| {
            if matches!(new, StreamState::Error(_)) {
                on_error.quit();
            }
        })
        .process(|stream, (samples, pos)| {
            if *pos >= samples.len() {
                // Todo entregado: `drained` avisa cuando terminó de sonar.
                let _ = stream.flush(true);
                return;
            }
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            let requested = buffer.requested() as usize;
            let data = &mut buffer.datas_mut()[0];
            let Some(slice) = data.data() else { return };
            let max = slice.len() / 4;
            let frames = if requested > 0 { requested.min(max) } else { max }.min(samples.len() - *pos);
            for (dst, s) in slice.chunks_exact_mut(4).zip(&samples[*pos..*pos + frames]) {
                dst.copy_from_slice(&s.to_le_bytes());
            }
            *pos += frames;
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = 4;
            *chunk.size_mut() = (frames * 4) as u32;
        })
        .drained(move |_, _| on_end.quit())
        .register()?;

    let pod_bytes = format_pod_bytes()?;
    let mut params = [Pod::from_bytes(&pod_bytes).context("POD de formato inválido")?];
    stream.connect(
        pw::spa::utils::Direction::Output,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;
    mainloop.run();
    let _ = stream.disconnect();
    Ok(())
}

/// Por la salida predeterminada de Windows. Vuelve cuando terminó de sonar.
#[cfg(windows)]
fn play(muted: bool) -> anyhow::Result<()> {
    use std::time::Duration;

    use anyhow::Context as _;
    use cpal::SampleFormat;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    // VB-CABLE suele quedar como salida predeterminada al instalarlo. Ahí el aviso
    // saldría por el micrófono, así que se busca otra.
    let is_cable = |d: &cpal::Device| d.to_string().to_lowercase().contains("cable");
    let host = cpal::default_host();
    let device = match host.default_output_device().filter(|d| !is_cable(d)) {
        Some(d) => d,
        None => host
            .output_devices()?
            .find(|d| !is_cable(d))
            .context("no hay parlantes ni auriculares")?,
    };
    let supported = device.default_output_config()?;
    let config = supported.config();
    let tone = samples(muted, config.sample_rate);
    let secs = tone.len() as f32 / config.sample_rate as f32;
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, &config, tone),
        SampleFormat::I16 => build::<i16>(&device, &config, tone),
        SampleFormat::I32 => build::<i32>(&device, &config, tone),
        SampleFormat::U16 => build::<u16>(&device, &config, tone),
        other => anyhow::bail!("formato no soportado: {other:?}"),
    }?;
    stream.play()?;
    // Lo que dura más lo que queda en el búfer del dispositivo.
    thread::sleep(Duration::from_secs_f32(secs + 0.15));
    Ok(())
}

#[cfg(windows)]
fn build<T>(device: &cpal::Device, config: &cpal::StreamConfig, tone: Vec<f32>) -> Result<cpal::Stream, cpal::Error>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    use cpal::traits::DeviceTrait;

    let channels = usize::from(config.channels).max(1);
    let mut tone = tone.into_iter();
    device.build_output_stream::<T, _, _>(
        *config,
        move |data: &mut [T], _| {
            for frame in data.chunks_mut(channels) {
                frame.fill(T::from_sample(tone.next().unwrap_or(0.0)));
            }
        },
        |e| warn!("aviso de silencio: {e}"),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cruces por cero de subida: aproxima la frecuencia de la nota.
    fn hz(note: &[f32]) -> f32 {
        let ups = note.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        ups as f32 / NOTE_SECS
    }

    #[test]
    fn mute_goes_down_and_unmute_goes_up() {
        for rate in [44_100, 48_000] {
            let (off, on) = (samples(true, rate), samples(false, rate));
            let half = off.len() / 2;
            assert!(hz(&off[..half]) > hz(&off[half..]) + 100.0);
            assert!(hz(&on[..half]) + 100.0 < hz(&on[half..]));
            assert!(off.iter().chain(&on).all(|s| s.abs() <= VOLUME));
            assert!(off[0].abs() < 1e-3 && off[off.len() - 1].abs() < 0.01, "sin chasquidos");
        }
    }
}
