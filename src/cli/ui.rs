//! Shared terminal output helpers: tables, panels, progress bars and error reporting.

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use comfy_table::presets::UTF8_FULL_CONDENSED;
use comfy_table::{Attribute, Cell, Color, ContentArrangement, Table};
use console::{measure_text_width, style};
use indicatif::{ProgressBar, ProgressStyle};

use phrasehook_core::config::{AppConfig, load_config};
use phrasehook_core::models::{
    Progress, ensure_kws_model, ensure_silero_vad, is_kws_model_installed, is_vad_installed,
};

/// Exit with a specific status code after the error has already been reported.
#[derive(Debug)]
pub(super) struct Exit(pub(super) i32);

impl fmt::Display for Exit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "exit status {}", self.0)
    }
}

impl std::error::Error for Exit {}

pub(super) fn exit(code: i32) -> anyhow::Error {
    anyhow!(Exit(code))
}

/// Print a red-labelled error to stderr and return an exit-code error.
pub(super) fn fail(label: &str, detail: impl fmt::Display) -> anyhow::Error {
    eprintln!("{} {detail}", style(label).red().for_stderr());
    exit(1)
}

pub(super) fn new_table(title: &str, headers: &[&str]) -> Table {
    println!("{}", style(title).italic());
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL_CONDENSED.with_rounded_corners())
        .set_content_arrangement(ContentArrangement::Dynamic);
    if !headers.is_empty() {
        table.set_header(
            headers
                .iter()
                .map(|h| Cell::new(h).add_attribute(Attribute::Bold)),
        );
    }
    table
}

pub(super) fn print_panel(title: &str, lines: &[String]) {
    let inner = lines
        .iter()
        .map(|l| measure_text_width(l))
        .max()
        .unwrap_or(0)
        .max(measure_text_width(title) + 2);
    let border = |s: String| style(s).green();

    let title_pad = inner - measure_text_width(title);
    println!(
        "{}",
        border(format!("╭─ {title} {}╮", "─".repeat(title_pad)))
    );
    for line in lines {
        let pad = " ".repeat(inner - measure_text_width(line));
        println!("{} {line}{pad} {}", border("│".into()), border("│".into()));
    }
    println!("{}", border(format!("╰{}╯", "─".repeat(inner + 2))));
}

pub(super) fn download_with_progress<T>(
    label: &str,
    download: impl FnOnce(Progress<'_>) -> Result<T>,
) -> Result<T> {
    let bar = ProgressBar::new_spinner();
    if let Ok(bar_style) = ProgressStyle::with_template(
        "{msg:.cyan.bold} [{bar:30}] {bytes}/{total_bytes} {bytes_per_sec} ETA {eta}",
    ) {
        bar.set_style(bar_style.progress_chars("━━─"));
    }
    bar.set_message(label.to_string());

    let mut on_progress = |downloaded: u64, total: Option<u64>| {
        if let Some(total) = total {
            bar.set_length(total);
        }
        bar.set_position(downloaded);
    };
    let result = download(Some(&mut on_progress));
    bar.finish_and_clear();
    result
}

pub(super) fn ensure_models_downloaded(cfg: &AppConfig, announce: bool) -> Result<()> {
    let model = &cfg.engine.model;
    if !is_kws_model_installed(model, None) {
        if announce {
            println!("Downloading KWS model {}...", style(model).bold());
        }
        download_with_progress(&format!("KWS ({model})"), |progress| {
            ensure_kws_model(model, cfg.engine.precision, None, true, progress)
        })?;
        if announce {
            println!("{} {model}", style("Model ready:").green());
        }
    } else if announce {
        println!("{} {model}", style("Model already installed:").green());
    }

    if cfg.vad.enabled {
        if !is_vad_installed(None) {
            if announce {
                println!("Downloading Silero VAD model...");
            }
            download_with_progress("Silero VAD", |progress| {
                ensure_silero_vad(None, true, progress)
            })?;
            if announce {
                println!("{}", style("Silero VAD ready.").green());
            }
        } else if announce {
            println!("{}", style("Silero VAD already installed.").green());
        }
    }
    Ok(())
}

pub(super) fn load_config_or_fail(config: Option<&Path>) -> Result<(AppConfig, PathBuf)> {
    load_config(config).map_err(|err| fail("Config error:", format!("{err:#}")))
}

/// Display form of the agent's name a phrase was heard with (`-` for a phrase without `{{name}}`).
pub(super) fn name_label(name: &str) -> &str {
    if name.is_empty() { "-" } else { name }
}

pub(super) fn status_cell(text: &str, color: Color) -> Cell {
    Cell::new(text).fg(color)
}
