//! Biblioteca del receptor de PhoneMic para Linux (la usan el binario `phonemic`
//! y el cliente de prueba `examples/send_pc_mic.rs`).

pub mod adb;
pub mod capture;
pub mod discovery;
pub mod meter;
pub mod paths;
pub mod receiver;
pub mod terminal;
pub mod tone;
pub mod virtual_mic;
