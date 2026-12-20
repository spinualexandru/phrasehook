//! Where phrasehook keeps its config, data and runtime files.
//!
//! Linux follows the XDG base directories. Windows keeps the config in `%APPDATA%` (it roams with
//! the profile) and the models, sounds and logs in `%LOCALAPPDATA%`; the XDG variables still win
//! there when they are set.

use std::path::PathBuf;

use crate::util::home_dir;

const APP_NAME: &str = "phrasehook";

/// `$var`, if set and not empty.
fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// `$var`, else the home directory joined with `fallback`.
#[cfg(unix)]
fn base_dir(var: &str, fallback: &[&str]) -> PathBuf {
    env_dir(var).unwrap_or_else(|| fallback.iter().fold(home_dir(), |acc, part| acc.join(part)))
}

/// `$var`, else the Windows known folder in `%windows_var%`, else the home directory joined with
/// `fallback`.
#[cfg(windows)]
fn base_dir(var: &str, windows_var: &str, fallback: &[&str]) -> PathBuf {
    env_dir(var)
        .or_else(|| env_dir(windows_var))
        .unwrap_or_else(|| fallback.iter().fold(home_dir(), |acc, part| acc.join(part)))
}

/// `$XDG_CONFIG_HOME/phrasehook` (`%APPDATA%\phrasehook` on Windows).
pub fn config_dir() -> PathBuf {
    #[cfg(unix)]
    let base = base_dir("XDG_CONFIG_HOME", &[".config"]);
    #[cfg(windows)]
    let base = base_dir("XDG_CONFIG_HOME", "APPDATA", &["AppData", "Roaming"]);
    base.join(APP_NAME)
}

/// `$XDG_DATA_HOME/phrasehook` (`%LOCALAPPDATA%\phrasehook` on Windows).
pub fn data_dir() -> PathBuf {
    #[cfg(unix)]
    let base = base_dir("XDG_DATA_HOME", &[".local", "share"]);
    #[cfg(windows)]
    let base = base_dir("XDG_DATA_HOME", "LOCALAPPDATA", &["AppData", "Local"]);
    base.join(APP_NAME)
}

/// Where downloaded models are stored.
pub fn models_dir() -> PathBuf {
    data_dir().join("models")
}

/// Where the background daemon writes its log on Windows, which has no journal to keep it.
pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}

/// `$XDG_RUNTIME_DIR/phrasehook` (holds the control socket).
#[cfg(unix)]
pub fn runtime_dir() -> PathBuf {
    match env_dir("XDG_RUNTIME_DIR") {
        Some(base) => base.join(APP_NAME),
        // SAFETY: getuid has no preconditions and cannot fail.
        None => PathBuf::from(format!("/tmp/{APP_NAME}-{}", unsafe { libc::getuid() })),
    }
}
