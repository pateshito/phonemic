//! Receptor de PhoneMic para el PC (Linux con PipeWire, Windows con VB-CABLE).

pub mod adb;
#[cfg(target_os = "linux")]
pub mod capture;
pub mod discovery;
pub mod engine;
pub mod gui;
pub mod meter;
pub mod output;
pub mod paths;
pub mod receiver;
pub mod terminal;
pub mod tone;
#[cfg(target_os = "linux")]
pub mod virtual_mic;
#[cfg(windows)]
pub mod win_install;
