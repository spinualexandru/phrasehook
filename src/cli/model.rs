//! `phrasehook model`: list and download the ONNX models.

use anyhow::Result;
use comfy_table::{Attribute, Cell, CellAlignment, Color};
use console::style;

use super::ui::{download_with_progress, exit, new_table, status_cell};
use phrasehook_core::config::Precision;
use phrasehook_core::models::{
    KWS_MODEL_REGISTRY, ensure_kws_model, ensure_silero_vad, find_kws_spec, is_kws_model_installed,
    is_vad_installed,
};
use phrasehook_core::paths;

fn installed_cell(installed: bool) -> Cell {
    if installed {
        status_cell("yes", Color::Green)
    } else {
        status_cell("no", Color::DarkGrey)
    }
}

pub(super) fn list() -> Result<()> {
    let mut table = new_table(
        &format!("Models ({})", paths::models_dir().display()),
        &["Name", "Installed", "Size", "Tokens", "Description"],
    );
    let name_cell = |name: &str| {
        Cell::new(name)
            .fg(Color::Cyan)
            .add_attribute(Attribute::Bold)
    };

    for spec in KWS_MODEL_REGISTRY {
        table.add_row(vec![
            name_cell(spec.name),
            installed_cell(is_kws_model_installed(spec.name, None)),
            Cell::new(format!("{} MB", spec.size_mb)).set_alignment(CellAlignment::Right),
            Cell::new(spec.tokens_type.as_str()),
            Cell::new(spec.description),
        ]);
    }
    table.add_row(vec![
        name_cell("silero-vad"),
        installed_cell(is_vad_installed(None)),
        Cell::new("0.6 MB").set_alignment(CellAlignment::Right),
        Cell::new("vad"),
        Cell::new("Silero VAD v4 speech gate for near-zero idle CPU"),
    ]);
    println!("{table}");
    Ok(())
}

pub(super) fn download(name: &str, include_vad: bool) -> Result<()> {
    if find_kws_spec(name).is_none() {
        let valid: Vec<&str> = KWS_MODEL_REGISTRY.iter().map(|s| s.name).collect();
        eprintln!(
            "{} Available: {}",
            style(format!("Unknown model {name:?}.")).red().for_stderr(),
            valid.join(", ")
        );
        return Err(exit(1));
    }

    let resolved = download_with_progress(&format!("KWS ({name})"), |progress| {
        ensure_kws_model(name, Precision::Int8, None, true, progress)
    })?;
    println!(
        "{} {}",
        style("Installed KWS model:").green(),
        resolved.model_dir.display()
    );

    if include_vad {
        let vad_path = download_with_progress("Silero VAD", |progress| {
            ensure_silero_vad(None, true, progress)
        })?;
        println!(
            "{} {}",
            style("Installed Silero VAD:").green(),
            vad_path.display()
        );
    }
    Ok(())
}
