//! Configuration: file discovery, schema, loading and phrase expansion.

mod action;
mod expand;
mod schema;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use crate::paths;
use crate::util::expand_user;

pub use action::{ActionConfig, ActionType, Urgency};
pub use expand::{CompiledTrigger, CompiledVariant, expand_config_phrases, var_to_string};
pub use schema::{
    AgentConfig, AppConfig, AudioBackendPref, AudioConfig, EngineConfig, FeedbackConfig,
    NameConfig, PhraseRuleConfig, Precision, VadConfig, Vars,
};

/// Starter config written by `phrasehook init`.
#[cfg(unix)]
pub const DEFAULT_TOML_CONFIG: &str = include_str!("default.toml");
/// Starter config written by `phrasehook init`, with a PowerShell example command.
#[cfg(windows)]
pub const DEFAULT_TOML_CONFIG: &str = include_str!("default.windows.toml");
/// JSON flavour of the starter config.
#[cfg(unix)]
pub const DEFAULT_JSON_CONFIG: &str = include_str!("default.json");
/// JSON flavour of the Windows starter config.
#[cfg(windows)]
pub const DEFAULT_JSON_CONFIG: &str = include_str!("default.windows.json");

/// Resolve the active configuration file path.
pub fn find_config_path(explicit: Option<&Path>) -> PathBuf {
    if let Some(path) = explicit {
        return expand_user(path);
    }
    if let Some(env_path) = std::env::var_os("PHRASEHOOK_CONFIG").filter(|v| !v.is_empty()) {
        return expand_user(PathBuf::from(env_path));
    }
    let cfg_dir = paths::config_dir();
    for name in ["config.toml", "config.json"] {
        let candidate = cfg_dir.join(name);
        if candidate.is_file() {
            return candidate;
        }
    }
    cfg_dir.join("config.toml")
}

/// The syntax a config file is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigFormat {
    Toml,
    Json,
}

impl ConfigFormat {
    /// The format of `text` read from `path`: by its extension, or TOML before JSON when the
    /// extension doesn't say.
    pub fn detect(path: &Path, text: &str) -> Self {
        let suffix = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if suffix.eq_ignore_ascii_case("json") {
            Self::Json
        } else if suffix.eq_ignore_ascii_case("toml") || toml::from_str::<toml::Table>(text).is_ok()
        {
            Self::Toml
        } else {
            Self::Json
        }
    }

    /// Parse and validate `text` written in this format.
    pub fn parse(self, text: &str) -> Result<AppConfig> {
        match self {
            Self::Toml => AppConfig::from_toml_str(text),
            Self::Json => AppConfig::from_json_str(text),
        }
    }
}

/// Load and validate an AppConfig from TOML or JSON.
pub fn load_config(path: Option<&Path>) -> Result<(AppConfig, PathBuf)> {
    let cfg_path = find_config_path(path);
    let cfg = load_config_file(&cfg_path)?;
    Ok((cfg, cfg_path))
}

/// Load a config from an already resolved path.
pub(crate) fn load_config_file(cfg_path: &Path) -> Result<AppConfig> {
    if !cfg_path.is_file() {
        bail!(
            "Config file not found at {}. Run 'phrasehook init' to create one.",
            cfg_path.display()
        );
    }

    let raw_text = std::fs::read_to_string(cfg_path)
        .with_context(|| format!("Failed to read {}", cfg_path.display()))?;
    ConfigFormat::detect(cfg_path, &raw_text)
        .parse(&raw_text)
        .map_err(|err| anyhow!("Invalid config {}: {err}", cfg_path.display()))
}
