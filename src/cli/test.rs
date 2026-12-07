//! `phrasehook test`: try wake-word detection on a WAV file or the live microphone.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use console::style;
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use super::ui::{ensure_models_downloaded, fail, load_config_or_fail, name_label};
use phrasehook_core::actions::execute_event_actions;
use phrasehook_core::audio::{compute_rms, open_microphone, read_wav_mono_float32};
use phrasehook_core::config::AppConfig;
use phrasehook_core::engine::WakeWordEngine;
use phrasehook_core::models::is_kws_model_installed;
use phrasehook_core::util::{StopFlag, expand_user};

fn clear_meter_line() {
    print!("\r{}\r", " ".repeat(78));
    let _ = std::io::stdout().flush();
}

fn test_wav(engine: &mut WakeWordEngine, cfg: &AppConfig, wav: &Path, execute: bool) -> Result<()> {
    let wav_path = expand_user(wav);
    if !wav_path.is_file() {
        return Err(fail("WAV file not found:", wav_path.display()));
    }
    let (samples, sr) = read_wav_mono_float32(&wav_path, cfg.audio.sample_rate)
        .map_err(|err| fail("WAV error:", format!("{err:#}")))?;
    let chunk_size = cfg.audio.chunk_samples();

    let t0 = Instant::now();
    let mut all_events = Vec::new();
    for chunk in samples.chunks(chunk_size) {
        all_events.extend(engine.process_chunk(chunk));
    }
    all_events.extend(engine.flush());
    let elapsed = t0.elapsed().as_secs_f64();
    let dur = samples.len() as f64 / f64::from(sr);
    let wav_name = wav_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    if all_events.is_empty() {
        println!(
            "{} in {wav_name} ({dur:.2}s audio processed in {:.1}ms).",
            style("No wake words detected").yellow(),
            elapsed * 1000.0
        );
        return Ok(());
    }

    for ev in &all_events {
        let tag = if ev.suppressed {
            style("(cooldown suppressed)").dim()
        } else {
            style("MATCH").green().bold()
        };
        println!(
            "{tag} @{:.2}s  phrase={}  matched={}  name={}",
            ev.audio_time,
            style(format!("{:?}", ev.trigger.canonical_phrase)).bold(),
            style(format!("{:?}", ev.variant.spoken_text)).cyan(),
            style(name_label(&ev.trigger.name)).magenta(),
        );
        if !ev.suppressed {
            let prefix = if execute {
                "  -> ran:"
            } else {
                "  -> would run:"
            };
            for item in execute_event_actions(ev, Some(&cfg.feedback), !execute) {
                println!("{prefix} {}", style(&item.summary).dim());
            }
        }
    }
    println!(
        "{}",
        style(format!(
            "Processed {dur:.2}s audio in {:.1}ms (RTF={:.4}).",
            elapsed * 1000.0,
            elapsed / dur.max(1e-6)
        ))
        .dim()
    );
    Ok(())
}

fn test_live(engine: &mut WakeWordEngine, cfg: &AppConfig, execute: bool) -> Result<()> {
    let stop = StopFlag::new();
    let (backend, chunks) = open_microphone(&cfg.audio, stop.clone())
        .map_err(|err| fail("Audio error:", format!("{err:#}")))?;

    // Ctrl+C / SIGTERM end the capture stream so we can exit cleanly.
    let mut signals = Signals::new([SIGINT, SIGTERM])?;
    let signal_handle = signals.handle();
    let signal_stop = stop.clone();
    let signal_thread = std::thread::spawn(move || {
        if signals.forever().next().is_some() {
            signal_stop.set();
        }
    });

    println!(
        "Listening via {} (device={}). Speak a configured wake phrase... Press {} to stop.\n",
        style(backend).bold(),
        style(&cfg.audio.device).cyan(),
        style("Ctrl+C").bold(),
    );

    let mut last_meter: Option<Instant> = None;
    for chunk in chunks {
        let events = engine.process_chunk(&chunk);

        if !events.is_empty() {
            // Clear live meter line before printing detection
            clear_meter_line();
            for ev in &events {
                if ev.suppressed {
                    println!(
                        "{}",
                        style(format!(
                            "[cooldown] {:?} (matched {:?})",
                            ev.trigger.canonical_phrase, ev.variant.spoken_text
                        ))
                        .dim()
                    );
                    continue;
                }
                println!(
                    "{} {} {}",
                    style("DETECTED").green().bold(),
                    style(format!("{:?}", ev.trigger.canonical_phrase)).bold(),
                    style(format!(
                        "(matched {:?}, name={}, tokens={})",
                        ev.variant.spoken_text,
                        name_label(&ev.trigger.name),
                        ev.tokens.join(" ")
                    ))
                    .dim(),
                );
                let verb = if execute { "ran" } else { "dry-run" };
                for item in execute_event_actions(ev, Some(&cfg.feedback), !execute) {
                    println!("  {}: {}", style(verb).cyan(), item.summary);
                }
            }
        }

        if last_meter.is_none_or(|t| t.elapsed() >= Duration::from_millis(80)) {
            last_meter = Some(Instant::now());
            let rms = compute_rms(&chunk);
            let bars = ((rms * 200.0) as usize).min(20);
            let state = if engine.is_speech_active() {
                "SPEAKING"
            } else {
                "idle    "
            };
            print!(
                "\r  mic [{}{}] rms={rms:.4}  vad={state} ",
                "#".repeat(bars),
                "-".repeat(20 - bars)
            );
            let _ = std::io::stdout().flush();
        }
    }

    signal_handle.close();
    let _ = signal_thread.join();
    clear_meter_line();
    println!("\n{}", style("Stopped.").dim());
    Ok(())
}

pub(super) fn run(
    config: Option<PathBuf>,
    wav: Option<PathBuf>,
    execute: bool,
    no_vad: bool,
    threshold: Option<f64>,
    boost: Option<f64>,
) -> Result<()> {
    let (mut cfg, cfg_path) = load_config_or_fail(config.as_deref())?;

    if no_vad {
        cfg.vad.enabled = false;
    }
    if let Some(threshold) = threshold {
        cfg.engine.keywords_threshold = threshold;
    }
    if let Some(boost) = boost {
        cfg.engine.keywords_score = boost;
    }
    cfg.validate()
        .map_err(|err| fail("Config error:", format!("{err:#}")))?;

    if !is_kws_model_installed(&cfg.engine.model, None) {
        println!("Downloading model {}...", style(&cfg.engine.model).bold());
    }
    ensure_models_downloaded(&cfg, false)?;

    let mut engine = WakeWordEngine::new(&cfg, None, true)
        .map_err(|err| fail("Engine error:", format!("{err:#}")))?;
    println!(
        "{}  config={}  triggers={}  variants={}  vad={}  mode={}",
        style("phrasehook test").cyan().bold(),
        style(cfg_path.display()).dim(),
        style(engine.triggers.len()).bold(),
        style(engine.compiled_keywords.len()).bold(),
        style(if cfg.vad.enabled { "on" } else { "off" }).bold(),
        style(if execute { "EXECUTE" } else { "dry-run" }).bold(),
    );
    for warning in &engine.warnings {
        println!("{} {warning}", style("Warning:").yellow());
    }

    match wav {
        Some(wav) => test_wav(&mut engine, &cfg, &wav, execute),
        None => test_live(&mut engine, &cfg, execute),
    }
}
