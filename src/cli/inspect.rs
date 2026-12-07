//! `phrasehook phrases` and `phrasehook devices`: read-only listings.

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::Result;
use comfy_table::{Attribute, Cell, CellAlignment, Color};
use console::style;

use super::ui::{load_config_or_fail, name_label, new_table};
use phrasehook_core::audio::{default_source_info, detect_audio_backend, list_audio_devices};
use phrasehook_core::config::{ActionType, AudioBackendPref, expand_config_phrases};
use phrasehook_core::models::{ensure_kws_model, is_kws_model_installed};
use phrasehook_core::tokenizer::KeywordTokenizer;

pub(super) fn phrases(config: Option<PathBuf>) -> Result<()> {
    let (cfg, cfg_path) = load_config_or_fail(config.as_deref())?;

    let (triggers, variants) = expand_config_phrases(&cfg);
    println!("{} {}", style("Config:").bold(), cfg_path.display());

    let mut compiled_map = HashMap::new();
    let mut warnings = Vec::new();
    if is_kws_model_installed(&cfg.engine.model, None) {
        let model = ensure_kws_model(&cfg.engine.model, cfg.engine.precision, None, false, None)?;
        let tokenizer = KeywordTokenizer::new(&model)?;
        let (compiled, compile_warnings) = tokenizer.compile_variants(&variants);
        warnings = compile_warnings;
        for item in compiled {
            compiled_map.insert(item.variant.keyword_id.clone(), item.tokens);
        }
    } else {
        println!(
            "{}",
            style(format!(
                "Model '{}' not downloaded yet - token preview omitted. \
                 Run 'phrasehook model download' to inspect tokens.",
                cfg.engine.model
            ))
            .yellow()
        );
    }

    let mut table = new_table(
        &format!(
            "Wake Phrases ({} triggers, {} variants)",
            triggers.len(),
            variants.len()
        ),
        &[
            "Canonical Phrase",
            "Name",
            "Acoustic Variant",
            "Model Tokens",
            "Boost / Thr",
            "Actions",
        ],
    );

    for variant in &variants {
        let trigger = &variant.trigger;
        let tokens = compiled_map
            .get(&variant.keyword_id)
            .map(|t| t.join(" "))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "-".to_string());
        let boost = variant.boost.unwrap_or(cfg.engine.keywords_score);
        let threshold = variant.threshold.unwrap_or(cfg.engine.keywords_threshold);
        let summaries: Vec<String> = trigger
            .actions
            .iter()
            .map(|a| match a.kind {
                ActionType::Command => a
                    .command
                    .clone()
                    .unwrap_or_else(|| a.args.clone().unwrap_or_default().join(" ")),
                ActionType::Notify => format!("notify: {}", a.title),
                ActionType::Sound => format!("sound: {}", a.sound),
                ActionType::Webhook => format!("webhook: {}", a.url.as_deref().unwrap_or("")),
            })
            .collect();
        let actions = if summaries.is_empty() {
            Cell::new("(none)").fg(Color::DarkGrey)
        } else {
            Cell::new(summaries.join("; "))
        };

        table.add_row(vec![
            Cell::new(&trigger.canonical_phrase)
                .fg(Color::Green)
                .add_attribute(Attribute::Bold),
            Cell::new(name_label(&trigger.name)).fg(Color::Magenta),
            Cell::new(&variant.spoken_text).fg(Color::Cyan),
            Cell::new(tokens).fg(Color::DarkGrey),
            Cell::new(format!(":{boost} #{threshold}")).set_alignment(CellAlignment::Right),
            actions,
        ]);
    }

    println!("{table}");
    for warning in &warnings {
        println!("{} {warning}", style("Warning:").yellow());
    }
    Ok(())
}

pub(super) fn devices() -> Result<()> {
    let (server, default_src) = default_source_info();
    let backend = match detect_audio_backend(AudioBackendPref::Auto) {
        Ok(backend) => backend.to_string(),
        Err(err) => format!("unavailable ({err})"),
    };

    println!(
        "{} {}",
        style("Auto-selected capture backend:").bold(),
        style(backend).cyan()
    );
    if let Some(server) = server {
        println!("{} {server}", style("Audio server:").bold());
    }
    if let Some(default_src) = default_src {
        println!(
            "{} {}",
            style("Default source:").bold(),
            style(default_src).green()
        );
    }

    let devices = list_audio_devices();
    if devices.is_empty() {
        println!("{}", style("No microphone sources discovered.").yellow());
        return Ok(());
    }

    let mut table = new_table(
        "Input Microphones",
        &[
            "Default",
            "Device Name (for config audio.device)",
            "Description",
            "State",
        ],
    );
    for dev in devices {
        table.add_row(vec![
            Cell::new(if dev.is_default { "*" } else { "" })
                .fg(Color::Green)
                .set_alignment(CellAlignment::Center),
            Cell::new(dev.name).fg(Color::Cyan),
            Cell::new(dev.description),
            Cell::new(if dev.state.is_empty() {
                "-".to_string()
            } else {
                dev.state
            })
            .fg(Color::DarkGrey),
        ]);
    }
    println!("{table}");
    Ok(())
}
