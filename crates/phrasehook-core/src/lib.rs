//! phrasehook - Seamless local open-vocabulary wake word engine for Linux and Windows.

pub mod actions;
pub mod audio;
#[cfg(windows)]
pub mod autostart;
pub mod config;
pub mod control;
pub mod daemon;
pub mod engine;
pub mod models;
pub mod paths;
pub mod sentencepiece;
pub mod service;
pub mod signals;
#[cfg(unix)]
pub mod systemd;
pub mod tokenizer;
pub mod util;
