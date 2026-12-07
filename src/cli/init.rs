//! `phrasehook init`: write a starter config and fetch the models.

use std::path::PathBuf;

use anyhow::Result;
use console::style;

use super::ui::{ensure_models_downloaded, load_config_or_fail, print_panel};
use phrasehook_core::config::{ConfigFormat, DEFAULT_JSON_CONFIG, DEFAULT_TOML_CONFIG};
use phrasehook_core::paths;
use phrasehook_core::util::expand_user;

pub(super) fn run(
    format: ConfigFormat,
    config: Option<PathBuf>,
    force: bool,
    download: bool,
) -> Result<()> {
    let (file_name, content) = match format {
        ConfigFormat::Toml => ("config.toml", DEFAULT_TOML_CONFIG),
        ConfigFormat::Json => ("config.json", DEFAULT_JSON_CONFIG),
    };
    let target = match config {
        Some(path) => expand_user(path),
        None => paths::config_dir().join(file_name),
    };
    if target.exists() && !force {
        println!(
            "{} {}",
            style("Config already exists:").yellow(),
            target.display()
        );
        println!("Use {} to overwrite it.", style("--force").bold());
    } else {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, content)?;
        println!("{} {}", style("Created config:").green(), target.display());
    }

    if download {
        let (cfg, _) = load_config_or_fail(Some(&target))?;
        ensure_models_downloaded(&cfg, true)?;
    }

    print_panel(
        "phrasehook ready",
        &[
            style("Next steps").bold().to_string(),
            format!(
                "1. Edit your wake phrases: {}",
                style(target.display()).cyan()
            ),
            format!(
                "2. Test live with your mic: {}",
                style("phrasehook test").green()
            ),
            format!(
                "3. Install background service: {}",
                style("phrasehook service install").green()
            ),
        ],
    );
    Ok(())
}
