//! Where phrasehook keeps its config, data and runtime files.

use std::path::PathBuf;

use crate::util::home_dir;

const APP_NAME: &str = "phrasehook";

fn xdg_dir(var: &str, fallback: &[&str]) -> PathBuf {
    match std::env::var_os(var).filter(|v| !v.is_empty()) {
        Some(base) => PathBuf::from(base),
        None => fallback.iter().fold(home_dir(), |acc, part| acc.join(part)),
    }
}

/// `$XDG_CONFIG_HOME/phrasehook`
pub fn config_dir() -> PathBuf {
    xdg_dir("XDG_CONFIG_HOME", &[".config"]).join(APP_NAME)
}

/// `$XDG_DATA_HOME/phrasehook`
pub fn data_dir() -> PathBuf {
    xdg_dir("XDG_DATA_HOME", &[".local", "share"]).join(APP_NAME)
}

/// Where downloaded models are stored.
pub fn models_dir() -> PathBuf {
    data_dir().join("models")
}

/// `$XDG_RUNTIME_DIR/phrasehook` (holds the control socket).
pub fn runtime_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        Some(base) => PathBuf::from(base).join(APP_NAME),
        // SAFETY: getuid has no preconditions and cannot fail.
        None => PathBuf::from(format!("/tmp/{APP_NAME}-{}", unsafe { libc::getuid() })),
    }
}
