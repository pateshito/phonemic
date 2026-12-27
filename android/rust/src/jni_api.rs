//! Funciones nativas de `dev.phonemic.NativeBridge` (Kotlin).
//!
//! La interfaz es chica a propósito: configuración y estado viajan como JSON,
//! así Kotlin no necesita conocer los tipos de Rust. Hay un solo motor por
//! proceso, guardado en un `Mutex` global.
//!
//! Cada función lleva `#[unsafe(no_mangle)]` (por eso `allow(unsafe_code)`):
//! la JVM la busca por su nombre exacto `Java_<paquete>_<clase>_<método>`. No hay
//! otros bloques `unsafe`: el crate `jni` envuelve los punteros de la JVM.

use std::sync::{Mutex, MutexGuard, Once};

use jni::JNIEnv;
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jfloat, jstring};
use log::{error, info};

use crate::aaudio::AaudioCapture;
use crate::engine::{Capture, Engine, EngineConfig};

static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);
static LOGGER: Once = Once::new();

fn engine() -> MutexGuard<'static, Option<Engine>> {
    ENGINE.lock().unwrap_or_else(|e| e.into_inner())
}

fn init_logging() {
    LOGGER.call_once(|| {
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Info)
                .with_tag("PhoneMic"),
        );
        // Un panic en Rust no debe pasar en silencio.
        std::panic::set_hook(Box::new(|p| error!("panic: {p}")));
    });
}

fn new_string(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s).map(|j| j.into_raw()).unwrap_or(std::ptr::null_mut())
}

/// Arranca el motor. Devuelve `""` si salió bien o el mensaje de error.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_phonemic_NativeBridge_start<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    config_json: JString<'l>,
) -> jstring {
    init_logging();
    let json: String = match env.get_string(&config_json) {
        Ok(s) => s.into(),
        Err(e) => return new_string(&mut env, &format!("configuración ilegible: {e}")),
    };
    // Si había uno, se detiene antes de abrir el nuevo (no pueden compartir el
    // micrófono), y fuera del Mutex para no bloquear `status` mientras tanto.
    let old = engine().take();
    if let Some(old) = old {
        old.stop();
    }
    let result = (|| -> anyhow::Result<Engine> {
        let cfg: EngineConfig = serde_json::from_str(&json)?;
        info!("arrancando: modo {}, servidor {}", cfg.mode, cfg.server_addr());
        Engine::start(cfg, |producer, preset| {
            Ok(Box::new(AaudioCapture::start(producer, preset)?) as Box<dyn Capture>)
        })
    })();
    match result {
        Ok(e) => {
            *engine() = Some(e);
            new_string(&mut env, "")
        }
        Err(e) => {
            error!("no se pudo arrancar: {e:#}");
            new_string(&mut env, &format!("{e:#}"))
        }
    }
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_phonemic_NativeBridge_stop<'l>(_env: JNIEnv<'l>, _class: JClass<'l>) {
    // Se saca del Mutex antes de detenerlo para no bloquear `status` mientras tanto.
    let e = engine().take();
    if let Some(e) = e {
        e.stop();
        info!("detenido");
    }
}

/// Estado como JSON; `{"state":"idle"}` si no hay motor.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_phonemic_NativeBridge_status<'l>(mut env: JNIEnv<'l>, _class: JClass<'l>) -> jstring {
    let json = match engine().as_ref() {
        Some(e) => serde_json::to_string(&e.status()).unwrap_or_default(),
        None => r#"{"state":"idle"}"#.to_string(),
    };
    new_string(&mut env, &json)
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_phonemic_NativeBridge_replyPairing<'l>(
    _env: JNIEnv<'l>,
    _class: JClass<'l>,
    accept: jboolean,
) -> jboolean {
    let ok = engine().as_ref().is_some_and(|e| e.reply_pairing(accept != 0));
    u8::from(ok)
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_phonemic_NativeBridge_setGainDb<'l>(_env: JNIEnv<'l>, _class: JClass<'l>, db: jfloat) {
    if let Some(e) = engine().as_ref() {
        e.set_gain_db(db);
    }
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_phonemic_NativeBridge_setMuted<'l>(
    _env: JNIEnv<'l>,
    _class: JClass<'l>,
    muted: jboolean,
) {
    if let Some(e) = engine().as_ref() {
        e.set_muted(muted != 0);
    }
}

/// Huella de este celular (para mostrarla en la app).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_phonemic_NativeBridge_fingerprint<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    files_dir: JString<'l>,
) -> jstring {
    init_logging();
    let dir: String = match env.get_string(&files_dir) {
        Ok(s) => s.into(),
        Err(_) => return new_string(&mut env, ""),
    };
    let path = std::path::Path::new(&dir).join("identity.json");
    let fp = phonemic_crypto::Identity::load_or_generate(&path)
        .map(|i| i.fingerprint())
        .unwrap_or_default();
    new_string(&mut env, &fp)
}
