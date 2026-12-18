//! Bindings mínimos de AAudio (API 26+) para capturar el micrófono.
//!
//! Se declaran a mano solo las ~20 funciones que usamos, en vez de depender de
//! un crate grande. Las funciones de API 28+ (preset de entrada) se buscan con
//! `dlsym` en tiempo de ejecución: si se enlazaran directo, la app no cargaría
//! en Android 8.0/8.1.
//!
//! El callback de datos corre en un hilo de tiempo real de AAudio: solo copia
//! las muestras a un ring lock-free (`rtrb`), sin bloquear ni pedir memoria.
//!
//! Si el dispositivo se desconecta (auriculares, cambio de ruta), AAudio llama al
//! callback de error. Allí no se puede cerrar el stream, así que un hilo
//! supervisor lo reabre.

#![allow(unsafe_code)]

use std::ffi::{CStr, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Result, bail};
use log::{info, warn};
use phonemic_protocol::{InputPreset, SAMPLE_RATE};

use crate::engine::Capture;

type AaudioResult = i32;

#[repr(C)]
struct AAudioStreamBuilder {
    _private: [u8; 0],
}
#[repr(C)]
struct AAudioStream {
    _private: [u8; 0],
}

type DataCallback =
    unsafe extern "C" fn(stream: *mut AAudioStream, user: *mut c_void, data: *mut c_void, frames: i32) -> i32;
type ErrorCallback = unsafe extern "C" fn(stream: *mut AAudioStream, user: *mut c_void, error: AaudioResult);

const AAUDIO_OK: AaudioResult = 0;
const AAUDIO_DIRECTION_INPUT: i32 = 1;
const AAUDIO_FORMAT_PCM_FLOAT: i32 = 2;
const AAUDIO_SHARING_MODE_EXCLUSIVE: i32 = 0;
const AAUDIO_SHARING_MODE_SHARED: i32 = 1;
const AAUDIO_PERFORMANCE_MODE_LOW_LATENCY: i32 = 12;
const AAUDIO_CALLBACK_RESULT_CONTINUE: i32 = 0;

// Presets de entrada (aaudio_input_preset_t, API 28; UNPROCESSED es API 29).
const AAUDIO_INPUT_PRESET_GENERIC: i32 = 1;
const AAUDIO_INPUT_PRESET_CAMCORDER: i32 = 5;
const AAUDIO_INPUT_PRESET_VOICE_RECOGNITION: i32 = 6;
const AAUDIO_INPUT_PRESET_VOICE_COMMUNICATION: i32 = 7;
const AAUDIO_INPUT_PRESET_UNPROCESSED: i32 = 9;

// SAFETY: declaraciones de la API C de AAudio (libaaudio.so, NDK, API 26). Las
// firmas siguen <aaudio/AAudio.h>; los punteros opacos se modelan como structs
// de tamaño cero y nunca se desreferencian del lado de Rust.
#[link(name = "aaudio")]
unsafe extern "C" {
    fn AAudio_createStreamBuilder(builder: *mut *mut AAudioStreamBuilder) -> AaudioResult;
    fn AAudio_convertResultToText(result: AaudioResult) -> *const std::ffi::c_char;
    fn AAudioStreamBuilder_setDirection(b: *mut AAudioStreamBuilder, direction: i32);
    fn AAudioStreamBuilder_setSampleRate(b: *mut AAudioStreamBuilder, rate: i32);
    fn AAudioStreamBuilder_setChannelCount(b: *mut AAudioStreamBuilder, channels: i32);
    fn AAudioStreamBuilder_setFormat(b: *mut AAudioStreamBuilder, format: i32);
    fn AAudioStreamBuilder_setSharingMode(b: *mut AAudioStreamBuilder, mode: i32);
    fn AAudioStreamBuilder_setPerformanceMode(b: *mut AAudioStreamBuilder, mode: i32);
    fn AAudioStreamBuilder_setDataCallback(b: *mut AAudioStreamBuilder, cb: DataCallback, user: *mut c_void);
    fn AAudioStreamBuilder_setErrorCallback(b: *mut AAudioStreamBuilder, cb: ErrorCallback, user: *mut c_void);
    fn AAudioStreamBuilder_openStream(b: *mut AAudioStreamBuilder, stream: *mut *mut AAudioStream) -> AaudioResult;
    fn AAudioStreamBuilder_delete(b: *mut AAudioStreamBuilder) -> AaudioResult;
    fn AAudioStream_requestStart(s: *mut AAudioStream) -> AaudioResult;
    fn AAudioStream_requestStop(s: *mut AAudioStream) -> AaudioResult;
    fn AAudioStream_close(s: *mut AAudioStream) -> AaudioResult;
    fn AAudioStream_getSampleRate(s: *mut AAudioStream) -> i32;
    fn AAudioStream_getChannelCount(s: *mut AAudioStream) -> i32;
    fn AAudioStream_getFormat(s: *mut AAudioStream) -> i32;
    fn AAudioStream_getSharingMode(s: *mut AAudioStream) -> i32;
    fn AAudioStream_getFramesPerBurst(s: *mut AAudioStream) -> i32;
}

fn result_text(r: AaudioResult) -> String {
    // SAFETY: AAudio devuelve un puntero a una cadena estática terminada en NUL
    // (o NULL para códigos desconocidos, caso que se comprueba).
    unsafe {
        let p = AAudio_convertResultToText(r);
        if p.is_null() {
            format!("error {r}")
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

type SetInputPresetFn = unsafe extern "C" fn(b: *mut AAudioStreamBuilder, preset: i32);

/// `AAudioStreamBuilder_setInputPreset` si el sistema lo tiene (API 28+).
fn set_input_preset_fn() -> Option<SetInputPresetFn> {
    // SAFETY: dlsym con RTLD_DEFAULT y un nombre constante terminado en NUL. Si
    // existe, el símbolo es la función de AAudio con exactamente esta firma
    // (void (AAudioStreamBuilder*, aaudio_input_preset_t)), así que convertir el
    // puntero a ese tipo de función es correcto.
    unsafe {
        let sym = libc::dlsym(libc::RTLD_DEFAULT, c"AAudioStreamBuilder_setInputPreset".as_ptr());
        if sym.is_null() {
            None
        } else {
            Some(std::mem::transmute::<*mut c_void, SetInputPresetFn>(sym))
        }
    }
}

/// Lo que comparte el callback de tiempo real con el resto. Vive en un `Box`
/// cuya dirección se le pasa a AAudio como `user data`.
struct CallbackCtx {
    producer: rtrb::Producer<f32>,
    channels: usize,
    failed: Arc<AtomicBool>,
    error: Arc<AtomicI32>,
}

/// Callback de datos (hilo de tiempo real de AAudio).
unsafe extern "C" fn on_data(_s: *mut AAudioStream, user: *mut c_void, data: *mut c_void, frames: i32) -> i32 {
    // SAFETY: `user` es el `Box<CallbackCtx>` que creamos al abrir el stream; vive
    // hasta después de `AAudioStream_close` (tras el cual AAudio no llama más al
    // callback) y solo este hilo lo usa mientras el stream está abierto.
    // `data` apunta a `frames * channels` floats (pedimos PCM_FLOAT y comprobamos
    // el formato y los canales al abrir).
    let ctx = unsafe { &mut *user.cast::<CallbackCtx>() };
    let n = frames.max(0) as usize * ctx.channels;
    let samples = unsafe { std::slice::from_raw_parts(data.cast::<f32>(), n) };
    if ctx.channels == 1 {
        let take = samples.len().min(ctx.producer.slots());
        if let Ok(chunk) = ctx.producer.write_chunk_uninit(take) {
            chunk.fill_from_iter(samples.iter().copied());
        }
    } else {
        // Mezcla a mono si el sistema nos dio estéreo.
        let mono = samples
            .chunks_exact(ctx.channels)
            .map(|f| f.iter().sum::<f32>() / ctx.channels as f32);
        let take = (samples.len() / ctx.channels).min(ctx.producer.slots());
        if let Ok(chunk) = ctx.producer.write_chunk_uninit(take) {
            chunk.fill_from_iter(mono);
        }
    }
    AAUDIO_CALLBACK_RESULT_CONTINUE
}

/// Callback de error: solo avisa; el supervisor reabre el stream.
unsafe extern "C" fn on_error(_s: *mut AAudioStream, user: *mut c_void, error: AaudioResult) {
    // SAFETY: mismo `user` que en `on_data`; solo se leen campos atómicos.
    let ctx = unsafe { &*user.cast::<CallbackCtx>() };
    ctx.error.store(error, Ordering::Relaxed);
    ctx.failed.store(true, Ordering::Release);
}

/// Un stream abierto. Al soltarlo se detiene y cierra, y devuelve el contexto.
struct Stream {
    raw: *mut AAudioStream,
    ctx: *mut CallbackCtx,
    description: String,
}

// SAFETY: el stream de AAudio se puede detener y cerrar desde cualquier hilo; el
// contexto solo lo toca el callback hasta el cierre.
unsafe impl Send for Stream {}

impl Stream {
    fn open(ctx: Box<CallbackCtx>, preset: InputPreset, exclusive: bool) -> Result<Self, Box<CallbackCtx>> {
        let ctx = Box::into_raw(ctx);
        match Self::try_open(ctx, preset, exclusive) {
            Ok(s) => Ok(s),
            Err(e) => {
                warn!("AAudio ({}): {e}", if exclusive { "exclusivo" } else { "compartido" });
                // SAFETY: el stream no se abrió (o ya se cerró en try_open), así que
                // AAudio no guarda el puntero: recuperamos la propiedad del Box.
                Err(unsafe { Box::from_raw(ctx) })
            }
        }
    }

    fn try_open(ctx: *mut CallbackCtx, preset: InputPreset, exclusive: bool) -> Result<Self> {
        let mut builder: *mut AAudioStreamBuilder = std::ptr::null_mut();
        // SAFETY: llamadas a la API de AAudio con un builder recién creado y
        // comprobado; se borra en todos los caminos. Los callbacks reciben `ctx`,
        // que sigue vivo mientras el stream exista (ver `Drop`).
        unsafe {
            let r = AAudio_createStreamBuilder(&mut builder);
            if r != AAUDIO_OK || builder.is_null() {
                bail!("no se pudo crear el builder: {}", result_text(r));
            }
            AAudioStreamBuilder_setDirection(builder, AAUDIO_DIRECTION_INPUT);
            AAudioStreamBuilder_setSampleRate(builder, SAMPLE_RATE as i32);
            AAudioStreamBuilder_setChannelCount(builder, 1);
            AAudioStreamBuilder_setFormat(builder, AAUDIO_FORMAT_PCM_FLOAT);
            AAudioStreamBuilder_setPerformanceMode(builder, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
            AAudioStreamBuilder_setSharingMode(
                builder,
                if exclusive { AAUDIO_SHARING_MODE_EXCLUSIVE } else { AAUDIO_SHARING_MODE_SHARED },
            );
            if let Some(set_preset) = set_input_preset_fn() {
                set_preset(builder, preset_value(preset));
            }
            AAudioStreamBuilder_setDataCallback(builder, on_data, ctx.cast());
            AAudioStreamBuilder_setErrorCallback(builder, on_error, ctx.cast());
            let mut raw: *mut AAudioStream = std::ptr::null_mut();
            let r = AAudioStreamBuilder_openStream(builder, &mut raw);
            AAudioStreamBuilder_delete(builder);
            if r != AAUDIO_OK || raw.is_null() {
                bail!("no se pudo abrir el micrófono: {}", result_text(r));
            }

            let rate = AAudioStream_getSampleRate(raw);
            let channels = AAudioStream_getChannelCount(raw);
            let format = AAudioStream_getFormat(raw);
            if rate != SAMPLE_RATE as i32 || format != AAUDIO_FORMAT_PCM_FLOAT || !(1..=8).contains(&channels) {
                AAudioStream_close(raw);
                bail!("formato no soportado: {rate} Hz, {channels} canales, formato {format}");
            }
            (*ctx).channels = channels as usize;
            let sharing = if AAudioStream_getSharingMode(raw) == AAUDIO_SHARING_MODE_EXCLUSIVE {
                "exclusivo (MMAP)"
            } else {
                "compartido"
            };
            let burst = AAudioStream_getFramesPerBurst(raw);
            let r = AAudioStream_requestStart(raw);
            if r != AAUDIO_OK {
                AAudioStream_close(raw);
                bail!("no se pudo iniciar la captura: {}", result_text(r));
            }
            Ok(Self {
                raw,
                ctx,
                description: format!(
                    "AAudio {rate} Hz, {channels} canal(es), modo {sharing}, ráfaga {burst} muestras, preset {preset:?}"
                ),
            })
        }
    }

    /// Cierra el stream y devuelve el contexto para reusarlo.
    fn close(mut self) -> Box<CallbackCtx> {
        let ctx = self.close_raw();
        std::mem::forget(self);
        ctx
    }

    fn close_raw(&mut self) -> Box<CallbackCtx> {
        // SAFETY: `raw` es un stream abierto por nosotros y se cierra una sola vez
        // (después se olvida `self` o se está en `Drop`). Tras `close`, AAudio no
        // vuelve a llamar a los callbacks, así que recuperar el Box es seguro.
        unsafe {
            AAudioStream_requestStop(self.raw);
            AAudioStream_close(self.raw);
            Box::from_raw(self.ctx)
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        drop(self.close_raw());
    }
}

fn preset_value(p: InputPreset) -> i32 {
    match p {
        InputPreset::Generic => AAUDIO_INPUT_PRESET_GENERIC,
        InputPreset::Camcorder => AAUDIO_INPUT_PRESET_CAMCORDER,
        InputPreset::VoiceRecognition => AAUDIO_INPUT_PRESET_VOICE_RECOGNITION,
        InputPreset::VoiceCommunication => AAUDIO_INPUT_PRESET_VOICE_COMMUNICATION,
        InputPreset::Unprocessed => AAUDIO_INPUT_PRESET_UNPROCESSED,
    }
}

/// Abre en modo exclusivo (menor latencia) y, si no se puede, en compartido.
fn open_any(mut ctx: Box<CallbackCtx>, preset: InputPreset) -> Result<Stream, Box<CallbackCtx>> {
    for exclusive in [true, false] {
        ctx.failed.store(false, Ordering::Relaxed);
        match Stream::open(ctx, preset, exclusive) {
            Ok(s) => return Ok(s),
            Err(c) => ctx = c,
        }
    }
    Err(ctx)
}

/// Captura AAudio con reapertura automática.
pub struct AaudioCapture {
    running: Arc<AtomicBool>,
    supervisor: Option<JoinHandle<()>>,
    description: String,
}

impl AaudioCapture {
    pub fn start(producer: rtrb::Producer<f32>, preset: InputPreset) -> Result<Self> {
        let failed = Arc::new(AtomicBool::new(false));
        let error = Arc::new(AtomicI32::new(0));
        let ctx = Box::new(CallbackCtx {
            producer,
            channels: 1,
            failed: failed.clone(),
            error: error.clone(),
        });
        let Ok(stream) = open_any(ctx, preset) else {
            bail!("no se pudo abrir el micrófono con AAudio (¿falta el permiso de micrófono?)");
        };
        let description = stream.description.clone();
        info!("micrófono: {description}");

        let running = Arc::new(AtomicBool::new(true));
        let r = running.clone();
        let supervisor = thread::Builder::new()
            .name("phonemic-aaudio".into())
            .spawn(move || {
                let mut stream = Some(stream);
                while r.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(100));
                    if !failed.load(Ordering::Acquire) {
                        continue;
                    }
                    let code = error.load(Ordering::Relaxed);
                    warn!("el micrófono falló ({}); reabriendo", result_text(code));
                    let mut ctx = match stream.take() {
                        Some(s) => s.close(),
                        None => continue,
                    };
                    // Reintenta hasta que vuelva (p. ej. tras una llamada telefónica).
                    while r.load(Ordering::Relaxed) {
                        match open_any(ctx, preset) {
                            Ok(s) => {
                                info!("micrófono reabierto: {}", s.description);
                                stream = Some(s);
                                break;
                            }
                            Err(c) => {
                                ctx = c;
                                thread::sleep(Duration::from_millis(500));
                            }
                        }
                    }
                }
                drop(stream);
            })?;
        Ok(Self {
            running,
            supervisor: Some(supervisor),
            description,
        })
    }
}

impl Capture for AaudioCapture {
    fn describe(&self) -> String {
        self.description.clone()
    }
}

impl Drop for AaudioCapture {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(t) = self.supervisor.take() {
            let _ = t.join();
        }
    }
}
