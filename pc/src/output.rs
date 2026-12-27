//! Salida de audio de la interfaz gráfica, en su propio hilo.
//!
//! * **Linux:** el micrófono virtual "PhoneMic" de PipeWire ([`crate::virtual_mic`]).
//! * **Windows:** no se puede crear un micrófono sin un driver de kernel firmado,
//!   así que el audio va a **VB-CABLE** ("CABLE Input"), un driver gratuito que
//!   expone lo que recibe como el micrófono "CABLE Output". El hilo busca el
//!   dispositivo cada 2 s: si el usuario instala VB-CABLE con PhoneMic abierto,
//!   lo toma solo.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use phonemic_protocol::SAMPLE_RATE;

use crate::meter::StreamStats;

/// Lo que la interfaz muestra sobre la salida.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputStatus {
    Starting,
    /// Funcionando; el texto es el nombre que hay que elegir en Discord & cía.
    Ready(String),
    /// Windows sin VB-CABLE instalado.
    CableMissing,
    Error(String),
}

pub type SharedStatus = Arc<Mutex<OutputStatus>>;

fn set(status: &SharedStatus, s: OutputStatus) {
    *status.lock().unwrap_or_else(|e| e.into_inner()) = s;
}

pub struct Output {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub status: SharedStatus,
}

impl Output {
    pub fn status(&self) -> OutputStatus {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(target_os = "linux")]
pub fn start(consumer: rtrb::Consumer<f32>, stats: Arc<StreamStats>) -> Output {
    use crate::virtual_mic::{self, VirtualMicConfig};

    let stop = Arc::new(AtomicBool::new(false));
    let status: SharedStatus = Arc::new(Mutex::new(OutputStatus::Starting));
    let (st, sp) = (status.clone(), stop.clone());
    let thread = std::thread::Builder::new()
        .name("phonemic-pipewire".into())
        .spawn(move || {
            let config = VirtualMicConfig::default();
            let name = config.description.clone();
            let ready = st.clone();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                virtual_mic::run(&config, consumer, stats, Some(sp), move || {
                    set(&ready, OutputStatus::Ready(name));
                    Ok(())
                })
            }));
            match result {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    log::error!("micrófono virtual: {e:#}");
                    set(&st, OutputStatus::Error(format!("{e:#}")));
                }
                Err(_) => set(&st, OutputStatus::Error("falló el hilo de PipeWire".into())),
            }
        })
        .ok();
    Output { stop, thread, status }
}

#[cfg(windows)]
pub fn start(consumer: rtrb::Consumer<f32>, stats: Arc<StreamStats>) -> Output {
    let stop = Arc::new(AtomicBool::new(false));
    let status: SharedStatus = Arc::new(Mutex::new(OutputStatus::Starting));
    let (st, sp) = (status.clone(), stop.clone());
    let thread = std::thread::Builder::new()
        .name("phonemic-cable".into())
        .spawn(move || cable::run(consumer, stats, sp, st))
        .ok();
    Output { stop, thread, status }
}

/// Pasa de 48 kHz (el ring) a la frecuencia del dispositivo con interpolación
/// lineal y copia la muestra a todos los canales. Sin asignaciones: apto para
/// el callback de audio.
pub struct RateAdapter {
    consumer: rtrb::Consumer<f32>,
    stats: Arc<StreamStats>,
    /// Muestras de entrada por muestra de salida (48000 / frecuencia del dispositivo).
    step: f64,
    frac: f64,
    prev: f32,
    next: f32,
}

impl RateAdapter {
    pub fn new(consumer: rtrb::Consumer<f32>, stats: Arc<StreamStats>, device_rate: u32) -> Self {
        Self {
            consumer,
            stats,
            step: f64::from(SAMPLE_RATE) / f64::from(device_rate.max(1)),
            frac: 1.0,
            prev: 0.0,
            next: 0.0,
        }
    }

    pub fn set_device_rate(&mut self, device_rate: u32) {
        self.step = f64::from(SAMPLE_RATE) / f64::from(device_rate.max(1));
    }

    /// Llena `out` (intercalado, `channels` canales) y devuelve las muestras de
    /// entrada consumidas.
    pub fn render(&mut self, out: &mut [f32], channels: usize) -> usize {
        let channels = channels.max(1);
        let gain = self.stats.gain();
        let mut peak = 0f32;
        let (mut used, mut missing) = (0usize, 0usize);
        for frame in out.chunks_mut(channels) {
            while self.frac >= 1.0 {
                self.prev = self.next;
                self.next = match self.consumer.pop() {
                    Ok(s) => s,
                    Err(_) => {
                        missing += 1;
                        0.0
                    }
                };
                used += 1;
                self.frac -= 1.0;
            }
            let v = (self.prev + (self.next - self.prev) * self.frac as f32) * gain;
            self.frac += self.step;
            peak = peak.max(v.abs());
            frame.fill(v);
        }
        self.stats.record_quantum(used);
        self.stats.record(peak, used, missing);
        used
    }
}

#[cfg(windows)]
mod cable {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, SampleFormat, SizedSample};
    use log::{info, warn};

    use super::{OutputStatus, RateAdapter, SharedStatus, set};
    use crate::meter::StreamStats;

    /// Nombre del lado "parlante" de VB-CABLE.
    const CABLE: &str = "cable input";
    const RETRY: Duration = Duration::from_secs(2);

    fn find_cable(host: &cpal::Host) -> Option<cpal::Device> {
        host.output_devices()
            .ok()?
            .find(|d| d.to_string().to_lowercase().contains(CABLE))
    }

    fn build<T>(
        device: &cpal::Device,
        config: &cpal::StreamConfig,
        adapter: Arc<Mutex<RateAdapter>>,
        failed: Arc<AtomicBool>,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        T: SizedSample + FromSample<f32>,
    {
        let channels = usize::from(config.channels);
        // Buffer intermedio en f32, reservado una sola vez (8192 muestras sobra
        // para los ~10 ms de WASAPI en modo compartido).
        let mut scratch = vec![0f32; 8192];
        device.build_output_stream::<T, _, _>(
            *config,
            move |data: &mut [T], _| {
                let n = data.len().min(scratch.len());
                match adapter.try_lock() {
                    Ok(mut a) => {
                        a.render(&mut scratch[..n], channels);
                    }
                    Err(_) => scratch[..n].fill(0.0),
                }
                for (d, s) in data.iter_mut().zip(&scratch[..n]) {
                    *d = T::from_sample(*s);
                }
                for d in data.iter_mut().skip(n) {
                    *d = T::from_sample(0.0f32);
                }
            },
            move |e| {
                warn!("VB-CABLE: {e}");
                failed.store(true, Ordering::Relaxed);
            },
            None,
        )
    }

    pub fn run(consumer: rtrb::Consumer<f32>, stats: Arc<StreamStats>, stop: Arc<AtomicBool>, status: SharedStatus) {
        let host = cpal::default_host();
        let adapter = Arc::new(Mutex::new(RateAdapter::new(consumer, stats, 48_000)));
        let mut warned_missing = false;
        while !stop.load(Ordering::Relaxed) {
            let Some(device) = find_cable(&host) else {
                if !warned_missing {
                    info!("VB-CABLE no está instalado; esperando a que aparezca \"CABLE Input\"");
                    warned_missing = true;
                }
                set(&status, OutputStatus::CableMissing);
                std::thread::sleep(RETRY);
                continue;
            };
            warned_missing = false;
            let supported = match device.default_output_config() {
                Ok(c) => c,
                Err(e) => {
                    set(&status, OutputStatus::Error(format!("CABLE Input: {e}")));
                    std::thread::sleep(RETRY);
                    continue;
                }
            };
            let config = supported.config();
            adapter
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_device_rate(config.sample_rate);
            let failed = Arc::new(AtomicBool::new(false));
            let (a, f) = (adapter.clone(), failed.clone());
            let stream = match supported.sample_format() {
                SampleFormat::F32 => build::<f32>(&device, &config, a, f),
                SampleFormat::I16 => build::<i16>(&device, &config, a, f),
                SampleFormat::I32 => build::<i32>(&device, &config, a, f),
                SampleFormat::U16 => build::<u16>(&device, &config, a, f),
                other => {
                    set(&status, OutputStatus::Error(format!("formato de CABLE Input no soportado: {other:?}")));
                    std::thread::sleep(RETRY);
                    continue;
                }
            };
            let stream = match stream.and_then(|s| s.play().map(|()| s)) {
                Ok(s) => s,
                Err(e) => {
                    set(&status, OutputStatus::Error(format!("no se pudo abrir CABLE Input: {e}")));
                    std::thread::sleep(RETRY);
                    continue;
                }
            };
            info!(
                "enviando a \"{device}\" ({} Hz, {} canales)",
                config.sample_rate, config.channels
            );
            set(&status, OutputStatus::Ready("CABLE Output (VB-Audio Virtual Cable)".into()));
            while !stop.load(Ordering::Relaxed) && !failed.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(200));
            }
            drop(stream);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(samples: &[f32], rate: u32) -> (RateAdapter, Arc<StreamStats>) {
        let (mut p, c) = rtrb::RingBuffer::new(4096);
        for &s in samples {
            p.push(s).unwrap();
        }
        let stats = Arc::new(StreamStats::default());
        (RateAdapter::new(c, stats.clone(), rate), stats)
    }

    #[test]
    fn same_rate_copies_to_all_channels() {
        let (mut a, stats) = adapter(&[0.1, 0.2, 0.3], 48_000);
        let mut out = [9.0f32; 6];
        assert_eq!(a.render(&mut out, 2), 3);
        // Una muestra de retardo por la interpolación (arranca desde 0).
        assert_eq!(out, [0.0, 0.0, 0.1, 0.1, 0.2, 0.2]);
        assert_eq!(stats.underrun_samples(), 0);
    }

    #[test]
    fn resamples_44100_and_counts_underruns() {
        let input: Vec<f32> = (0..480).map(|i| i as f32 / 480.0).collect();
        let (mut a, stats) = adapter(&input, 44_100);
        let mut out = vec![0f32; 441];
        let used = a.render(&mut out, 1);
        assert!((479..=481).contains(&used), "{used}");
        // Rampa: la salida también sube, sin saltos.
        assert!(out.windows(2).all(|w| w[1] >= w[0]));
        assert!(stats.underrun_samples() <= 1);
        // Sin datos: silencio y underruns contados.
        let mut out = vec![1f32; 100];
        a.render(&mut out, 1);
        assert!(stats.underrun_samples() > 50);
    }

    #[test]
    fn gain_is_applied() {
        let (mut a, stats) = adapter(&[0.5, 0.5, 0.5], 48_000);
        stats.set_gain(2.0);
        let mut out = [0f32; 3];
        a.render(&mut out, 1);
        assert_eq!(out[2], 1.0);
    }

    #[test]
    fn muted_is_silent_but_keeps_consuming() {
        let (mut a, stats) = adapter(&[0.5; 6], 48_000);
        stats.set_muted(true);
        let mut out = [9f32; 3];
        assert_eq!(a.render(&mut out, 1), 3);
        assert_eq!(out, [0.0; 3]);
        assert_eq!(stats.take_peak(), 0.0);
        // Al reactivar sigue con el audio actual, no con el de antes.
        stats.set_muted(false);
        assert_eq!(a.render(&mut out, 1), 3);
        assert_eq!(out, [0.5; 3]);
        assert_eq!(stats.underrun_samples(), 0);
    }
}
