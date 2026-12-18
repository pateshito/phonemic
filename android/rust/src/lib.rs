//! Motor nativo de la app Android de PhoneMic.
//!
//! - [`engine`]: lógica independiente de la plataforma (se prueba en el PC).
//! - `aaudio`: bindings mínimos de AAudio (solo Android).
//! - `jni_api`: las funciones que llama Kotlin (solo Android).

pub mod engine;

#[cfg(target_os = "android")]
mod aaudio;
#[cfg(target_os = "android")]
mod jni_api;

#[cfg(test)]
mod tests;
