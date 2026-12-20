//! `phrasehook doctor`: check config, audio, models and the service in one table.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Result;
use comfy_table::{Attribute, Cell, Color};

use super::ui::{exit, new_table, status_cell};
use phrasehook_core::audio::{
    compute_rms, default_source_info, detect_audio_backend, open_microphone,
};
use phrasehook_core::config::{
    AppConfig, AudioBackendPref, expand_config_phrases, find_config_path, load_config,
};
use phrasehook_core::control::{self, Command, Response};
use phrasehook_core::models::{is_kws_model_installed, is_vad_installed};
use phrasehook_core::paths;
use phrasehook_core::service::{service_active_state, service_location};
use phrasehook_core::util::StopFlag;

pub(super) fn run(config: Option<PathBuf>, mic_check: bool) -> Result<()> {
    let mut issues = 0;
    let mut table = new_table("phrasehook doctor", &["Check", "Status", "Details"]);
    let mut row = |check: &str, status: Cell, details: String| {
        table.add_row(vec![
            Cell::new(check).add_attribute(Attribute::Bold),
            status,
            Cell::new(details),
        ]);
    };

    // 1. Config
    let cfg_path = find_config_path(config.as_deref());
    let mut cfg: Option<AppConfig> = None;
    if cfg_path.is_file() {
        match load_config(Some(&cfg_path)) {
            Ok((loaded, _)) => {
                let (triggers, variants) = expand_config_phrases(&loaded);
                row(
                    "Config",
                    status_cell("OK", Color::Green),
                    format!(
                        "{} ({} triggers, {} variants)",
                        cfg_path.display(),
                        triggers.len(),
                        variants.len()
                    ),
                );
                cfg = Some(loaded);
            }
            Err(err) => {
                issues += 1;
                row(
                    "Config",
                    status_cell("ERROR", Color::Red),
                    format!("{err:#}"),
                );
            }
        }
    } else {
        issues += 1;
        row(
            "Config",
            status_cell("MISSING", Color::Yellow),
            format!("{} (run 'phrasehook init')", cfg_path.display()),
        );
    }

    // 2. Audio backend
    let preferred = cfg
        .as_ref()
        .map(|c| c.audio.backend)
        .unwrap_or(AudioBackendPref::Auto);
    let (server, default_src) = default_source_info();
    let backend = match detect_audio_backend(preferred) {
        Ok(backend) => {
            let mut detail = format!("backend={backend}");
            if let Some(server) = &server {
                detail.push_str(&format!(", server={server}"));
            }
            if let Some(default_src) = &default_src {
                detail.push_str(&format!(", default_source={default_src}"));
            }
            row("Audio Backend", status_cell("OK", Color::Green), detail);
            Some(backend)
        }
        Err(err) => {
            issues += 1;
            row(
                "Audio Backend",
                status_cell("ERROR", Color::Red),
                err.to_string(),
            );
            None
        }
    };

    // 3. Live mic probe
    if mic_check && backend.is_some() {
        let audio_cfg = cfg.as_ref().map(|c| c.audio.clone()).unwrap_or_default();
        let stop = StopFlag::new();
        match open_microphone(&audio_cfg, stop.clone()) {
            Ok((_, chunks)) => {
                // Never hang the probe on a silent/stalled capture stream.
                let watchdog = stop.clone();
                std::thread::spawn(move || {
                    watchdog.wait(Duration::from_secs(3));
                    watchdog.set();
                });

                let t0 = Instant::now();
                let mut rms_vals: Vec<f32> = Vec::new();
                for chunk in chunks {
                    rms_vals.push(compute_rms(&chunk));
                    if rms_vals.len() >= 6 || t0.elapsed() > Duration::from_millis(1200) {
                        break;
                    }
                }
                stop.set();

                if rms_vals.is_empty() {
                    issues += 1;
                    row(
                        "Microphone Stream",
                        status_cell("ERROR", Color::Red),
                        "Received 0 audio frames.".to_string(),
                    );
                } else {
                    let avg_rms = rms_vals.iter().sum::<f32>() / rms_vals.len() as f32;
                    let note = if avg_rms < 1e-6 {
                        " (very quiet - check if mic is muted)"
                    } else {
                        ""
                    };
                    row(
                        "Microphone Stream",
                        status_cell("OK", Color::Green),
                        format!(
                            "Captured {} frames @ {}Hz, avg_rms={avg_rms:.5}{note}",
                            rms_vals.len(),
                            audio_cfg.sample_rate
                        ),
                    );
                }
            }
            Err(err) => {
                issues += 1;
                row(
                    "Microphone Stream",
                    status_cell("ERROR", Color::Red),
                    err.to_string(),
                );
            }
        }
    }

    // 4. Models
    let model_ref = cfg
        .as_ref()
        .map(|c| c.engine.model.clone())
        .unwrap_or_else(|| "gigaspeech-en".to_string());
    if is_kws_model_installed(&model_ref, None) {
        row(
            "KWS Model",
            status_cell("OK", Color::Green),
            format!("{model_ref} installed in {}", paths::models_dir().display()),
        );
    } else {
        issues += 1;
        row(
            "KWS Model",
            status_cell("NOT DOWNLOADED", Color::Yellow),
            format!("{model_ref} (auto-downloads on run, or run 'phrasehook model download')"),
        );
    }

    let vad_enabled = cfg.as_ref().map(|c| c.vad.enabled).unwrap_or(true);
    if !vad_enabled {
        row(
            "Silero VAD",
            status_cell("DISABLED", Color::DarkGrey),
            "vad.enabled = false".to_string(),
        );
    } else if is_vad_installed(None) {
        row(
            "Silero VAD",
            status_cell("OK", Color::Green),
            "silero_vad.onnx installed".to_string(),
        );
    } else {
        issues += 1;
        row(
            "Silero VAD",
            status_cell("NOT DOWNLOADED", Color::Yellow),
            "Will auto-download (~640 KB) on first run".to_string(),
        );
    }

    // 5. Service & daemon socket
    let svc_state = service_active_state();
    let svc_color = if svc_state == "active" {
        Color::Green
    } else {
        Color::DarkGrey
    };
    row(
        if cfg!(windows) {
            "Startup Entry"
        } else {
            "systemd Service"
        },
        status_cell(&svc_state, svc_color),
        service_location(),
    );

    let (state, color, details) =
        daemon_socket(control::send(Command::Status, None, Duration::from_secs(1)));
    row("Daemon Socket", status_cell(state, color), details);

    println!("{table}");
    if issues > 0 {
        return Err(exit(1));
    }
    Ok(())
}

/// The Daemon Socket row's state, its color and the details, for the daemon's answer to a
/// status request.
fn daemon_socket(answer: Result<Response>) -> (&'static str, Color, String) {
    match answer {
        Ok(Response {
            paused,
            status: Some(st),
            ..
        }) => {
            let state = if paused == Some(true) {
                "paused"
            } else {
                "listening"
            };
            (
                "RUNNING",
                Color::Green,
                format!(
                    "pid={}, state={state}, detections={}",
                    st.pid, st.detections_total
                ),
            )
        }
        // It answered, but not with a status this build can read.
        Ok(Response { error, .. }) => (
            "RUNNING",
            Color::Yellow,
            match error {
                Some(error) => format!("status unreadable: {error}"),
                None => "status unreadable".to_owned(),
            },
        ),
        Err(_) => (
            "NOT RUNNING",
            Color::DarkGrey,
            control::socket_path().display().to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phrasehook_core::control::Status;

    #[test]
    fn daemon_socket_row() {
        let status = Status {
            pid: 42,
            uptime_seconds: 1.0,
            config_path: String::new(),
            model: String::new(),
            vad_enabled: false,
            audio_backend: String::new(),
            audio_device: String::new(),
            triggers: 0,
            variants: 0,
            detections_total: 3,
            last_detection: None,
        };
        let running = Response {
            paused: Some(true),
            status: Some(status),
            ..Response::success()
        };
        assert_eq!(
            daemon_socket(Ok(running)),
            (
                "RUNNING",
                Color::Green,
                "pid=42, state=paused, detections=3".to_owned()
            )
        );

        // A status that didn't deserialize leaves `status` empty: still a live daemon.
        let unreadable = serde_json::from_str(r#"{"ok": true, "paused": false, "pid": "x"}"#);
        assert_eq!(
            daemon_socket(Ok(unreadable.unwrap())),
            ("RUNNING", Color::Yellow, "status unreadable".to_owned())
        );
        assert_eq!(
            daemon_socket(Ok(Response::failure("Bad request: oops"))),
            (
                "RUNNING",
                Color::Yellow,
                "status unreadable: Bad request: oops".to_owned()
            )
        );

        let (state, color, _) = daemon_socket(Err(anyhow::anyhow!("no socket")));
        assert_eq!((state, color), ("NOT RUNNING", Color::DarkGrey));
    }
}
