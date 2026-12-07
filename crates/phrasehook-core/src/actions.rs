//! Template rendering, built-in feedback chimes, and action execution.

use std::collections::HashMap;
use std::io::Read;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use regex::{Captures, Regex};
use serde_json::{Value, json};

use crate::config::{ActionConfig, ActionType, FeedbackConfig, var_to_string};
use crate::engine::DetectionEvent;
use crate::paths;
use crate::util::{expand_user, hostname, shell_quote, username, which};

static ACTION_TMPL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{\{\s*([a-zA-Z0-9_.-]+)(?:\s*\|\s*([a-zA-Z0-9_]+))?\s*\}\}").unwrap()
});

pub type TemplateContext = HashMap<String, String>;

/// Format Unix seconds as an RFC 3339 UTC timestamp with millisecond precision.
fn iso_timestamp(unix_seconds: f64) -> String {
    chrono::DateTime::from_timestamp_millis((unix_seconds * 1e3).round() as i64)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}

/// Build template substitution dictionary from a DetectionEvent.
pub fn build_template_context(event: &DetectionEvent) -> TemplateContext {
    let trigger = &event.trigger;

    let mut ctx = TemplateContext::new();
    for (key, value) in &trigger.vars {
        let rendered = var_to_string(value);
        ctx.insert(format!("var.{key}"), rendered.clone());
        ctx.insert(key.clone(), rendered);
    }

    let builtins = [
        ("name", trigger.name.clone()),
        ("phrase", trigger.canonical_phrase.clone()),
        ("matched", event.variant.spoken_text.clone()),
        ("trigger_id", trigger.trigger_id.clone()),
        ("hostname", hostname()),
        ("user", username()),
        ("timestamp", iso_timestamp(event.detected_at)),
    ];
    for (key, value) in builtins {
        ctx.insert(key.to_string(), value);
    }
    ctx
}

/// Render `{{var}}` and `{{var|filter}}` expressions.
pub fn render_template(template: &str, context: &TemplateContext) -> String {
    ACTION_TMPL_RE
        .replace_all(template, |caps: &Captures| {
            let Some(value) = context.get(&caps[1]) else {
                return caps[0].to_string();
            };
            match caps.get(2).map(|m| m.as_str()) {
                Some("shell") => shell_quote(value),
                Some("upper") => value.to_uppercase(),
                Some("lower") => value.to_lowercase(),
                _ => value.clone(),
            }
        })
        .into_owned()
}

fn render_recursive(value: &Value, context: &TemplateContext) -> Value {
    match value {
        Value::String(s) => Value::String(render_template(s, context)),
        Value::Array(items) => {
            Value::Array(items.iter().map(|v| render_recursive(v, context)).collect())
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), render_recursive(v, context)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Generate a subtle, pleasant built-in notification WAV file.
pub fn synthesize_tone_wav(name: &str, dest: &Path) -> Result<PathBuf> {
    const SR: u32 = 24000;
    // (frequency Hz, start s, duration s, amplitude)
    let (notes, total_dur): (&[(f32, f32, f32, f32)], f64) = match name {
        "ding" => (&[(880.0, 0.0, 0.22, 0.35)], 0.24),
        "pop" => (&[(520.0, 0.0, 0.07, 0.35), (780.0, 0.05, 0.08, 0.30)], 0.15),
        // "chime" - warm ascending two-tone chime
        _ => (
            &[(587.33, 0.0, 0.14, 0.28), (880.0, 0.09, 0.22, 0.32)],
            0.33,
        ),
    };

    let sr = SR as f32;
    let n = (f64::from(SR) * total_dur) as usize;
    let mut buf = vec![0.0f32; n];

    for &(freq, start_s, dur_s, amp) in notes {
        let i0 = (f64::from(start_s) * f64::from(SR)) as usize;
        let length = ((f64::from(dur_s) * f64::from(SR)) as usize).min(n.saturating_sub(i0));
        let decay_rate = 6.5 / dur_s.max(0.05);
        for k in 0..length {
            let t = k as f32 / sr;
            let attack = (t / 0.012).min(1.0);
            let decay = (-t * decay_rate).exp();
            let phase = 2.0 * std::f32::consts::PI * freq * t;
            let tone = phase.sin() + 0.25 * (2.0 * phase).sin();
            buf[i0 + k] += amp * attack * decay * tone;
        }
    }

    let mut wav = Vec::with_capacity(44 + n * 2);
    let data_len = (n * 2) as u32;
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&SR.to_le_bytes());
    wav.extend_from_slice(&(SR * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for sample in buf {
        let pcm = (sample.clamp(-0.95, 0.95) * 32767.0) as i16;
        wav.extend_from_slice(&pcm.to_le_bytes());
    }

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(dest, wav).with_context(|| format!("Failed to write {}", dest.display()))?;
    Ok(dest.to_path_buf())
}

fn resolve_sound_file(sound: &str) -> Result<PathBuf> {
    if matches!(sound, "chime" | "ding" | "pop") {
        let path = paths::data_dir()
            .join("sounds")
            .join(format!("{sound}.wav"));
        if !path.is_file() {
            synthesize_tone_wav(sound, &path)?;
        }
        return Ok(path);
    }
    Ok(expand_user(sound))
}

/// Wait for a detached child in the background so it never lingers as a zombie.
fn reap_in_background(mut child: Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

fn spawn_quiet(program: &str, args: &[String]) -> Result<()> {
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("failed to start {program}"))?;
    reap_in_background(child);
    Ok(())
}

fn play_sound_file(path: &Path, volume: f64) {
    if !path.is_file() {
        log::warn!("Sound file not found: {}", path.display());
        return;
    }

    let vol = volume.clamp(0.0, 1.0);
    let file = path.to_string_lossy().into_owned();
    let (program, args): (&str, Vec<String>) = if which("pw-play").is_some() {
        (
            "pw-play",
            vec!["--volume".into(), format!("{vol:.2}"), file],
        )
    } else if which("paplay").is_some() {
        (
            "paplay",
            vec![format!("--volume={}", (vol * 65536.0) as i64), file],
        )
    } else if which("ffplay").is_some() {
        (
            "ffplay",
            ["-nodisp", "-autoexit", "-loglevel", "quiet", &file]
                .map(String::from)
                .into(),
        )
    } else if which("aplay").is_some() {
        ("aplay", vec!["-q".into(), file])
    } else {
        log::warn!(
            "No audio player found (pw-play, paplay, ffplay, aplay) to play {}",
            path.display()
        );
        return;
    };

    if let Err(err) = spawn_quiet(program, &args) {
        log::warn!("Failed to play sound {}: {err}", path.display());
    }
}

/// An action with all of its templates rendered for a specific detection.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedAction {
    pub kind: ActionType,
    pub summary: String,
    pub action: ActionConfig,
    pub rendered_command: Option<String>,
    pub rendered_args: Option<Vec<String>>,
    pub rendered_title: Option<String>,
    pub rendered_body: Option<String>,
    pub rendered_url: Option<String>,
    pub rendered_payload: Option<Value>,
}

impl RenderedAction {
    fn new(action: &ActionConfig, summary: String) -> Self {
        Self {
            kind: action.kind,
            summary,
            action: action.clone(),
            rendered_command: None,
            rendered_args: None,
            rendered_title: None,
            rendered_body: None,
            rendered_url: None,
            rendered_payload: None,
        }
    }
}

fn render_actions(
    event: &DetectionEvent,
    feedback: Option<&FeedbackConfig>,
    ctx: &TemplateContext,
) -> Vec<RenderedAction> {
    let mut actions: Vec<ActionConfig> = Vec::new();

    if let Some(feedback) = feedback {
        if let Some(sound) = &feedback.sound {
            actions.push(ActionConfig::sound(sound.clone()));
        }
        if feedback.notify {
            actions.push(ActionConfig::notify("phrasehook", "Heard '{{phrase}}'"));
        }
    }
    actions.extend(event.trigger.actions.iter().cloned());

    let mut rendered = Vec::with_capacity(actions.len());
    for act in &actions {
        match act.kind {
            ActionType::Command => {
                if let Some(command) = &act.command {
                    let cmd_str = render_template(command, ctx);
                    let mut item = RenderedAction::new(act, cmd_str.clone());
                    item.rendered_command = Some(cmd_str);
                    rendered.push(item);
                } else {
                    let args: Vec<String> = act
                        .args
                        .iter()
                        .flatten()
                        .map(|a| render_template(a, ctx))
                        .collect();
                    let summary = args
                        .iter()
                        .map(|a| shell_quote(a))
                        .collect::<Vec<_>>()
                        .join(" ");
                    let mut item = RenderedAction::new(act, summary);
                    item.rendered_args = Some(args);
                    rendered.push(item);
                }
            }
            ActionType::Notify => {
                let title = render_template(&act.title, ctx);
                let body = render_template(&act.body, ctx);
                let mut item = RenderedAction::new(act, format!("notify: {title} - {body}"));
                item.rendered_title = Some(title);
                item.rendered_body = Some(body);
                rendered.push(item);
            }
            ActionType::Sound => {
                let sound_val = render_template(&act.sound, ctx);
                let mut item = RenderedAction::new(act, format!("sound: {sound_val}"));
                item.rendered_command = Some(sound_val);
                rendered.push(item);
            }
            ActionType::Webhook => {
                let url = render_template(act.url.as_deref().unwrap_or(""), ctx);
                let payload = match &act.payload {
                    Some(payload) => render_recursive(payload, ctx),
                    None => json!({
                        "phrase": ctx["phrase"],
                        "matched": ctx["matched"],
                        "name": ctx["name"],
                        "hostname": ctx["hostname"],
                        "user": ctx["user"],
                        "timestamp": ctx["timestamp"],
                    }),
                };
                let mut item =
                    RenderedAction::new(act, format!("{} {url}", act.method.to_uppercase()));
                item.rendered_url = Some(url);
                item.rendered_payload = Some(payload);
                rendered.push(item);
            }
        }
    }
    rendered
}

/// Render all actions (including optional global feedback) for a detection event.
pub fn describe_event_actions(
    event: &DetectionEvent,
    feedback: Option<&FeedbackConfig>,
) -> Vec<RenderedAction> {
    render_actions(event, feedback, &build_template_context(event))
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|sig| -sig))
        .unwrap_or(-1)
}

/// Run a command to completion (optionally bounded by `timeout` seconds), capturing stderr.
fn run_foreground(mut cmd: Command, timeout: Option<f64>) -> Result<(i32, String)> {
    let mut child = cmd
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to start command")?;

    let stderr_reader = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut raw = Vec::new();
            let _ = stderr.read_to_end(&mut raw);
            String::from_utf8_lossy(&raw).into_owned()
        })
    });

    let status = match timeout {
        None => child.wait()?,
        Some(seconds) => {
            let deadline = Instant::now() + Duration::from_secs_f64(seconds);
            loop {
                if let Some(status) = child.try_wait()? {
                    break status;
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    bail!("Command timed out after {seconds} seconds");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };

    let stderr = stderr_reader
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    Ok((exit_code(status), stderr))
}

fn run_command_action(
    item: &RenderedAction,
    ctx: &TemplateContext,
    base_env: &[(&'static str, String)],
) -> Result<()> {
    let act = &item.action;

    let (mut cmd, display) = if let Some(command) = &item.rendered_command {
        log::info!("Executing command: {command}");
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(command);
        (cmd, command.clone())
    } else if let Some(args) = item.rendered_args.as_ref().filter(|a| !a.is_empty()) {
        let display = format!("{args:?}");
        log::info!("Executing args: {display}");
        let mut cmd = Command::new(&args[0]);
        cmd.args(&args[1..]);
        (cmd, display)
    } else {
        return Ok(());
    };

    cmd.envs(base_env.iter().map(|(k, v)| (*k, v.as_str())));
    for (key, value) in &act.env {
        cmd.env(key, render_template(value, ctx));
    }
    if let Some(cwd) = &act.cwd {
        cmd.current_dir(expand_user(render_template(cwd, ctx)));
    }

    if act.background {
        // Detach into its own session so the command outlives signals sent to the daemon.
        // SAFETY: setsid is async-signal-safe and is the only call made between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let child = cmd.spawn().context("failed to start command")?;
        reap_in_background(child);
    } else {
        let (code, stderr) = run_foreground(cmd, act.timeout)?;
        if code != 0 {
            log::warn!(
                "Command exited with {code}: {display} (stderr: {})",
                stderr.trim()
            );
        }
    }
    Ok(())
}

fn run_notify_action(item: &RenderedAction, ctx: &TemplateContext) -> Result<()> {
    if which("notify-send").is_none() {
        log::warn!("notify-send is not installed; skipping desktop notification.");
        return Ok(());
    }
    let act = &item.action;
    let mut args = vec![
        "--app-name=phrasehook".to_string(),
        format!("--urgency={}", act.urgency.as_str()),
    ];
    if let Some(icon) = act.icon.as_ref().filter(|i| !i.is_empty()) {
        args.push("--icon".to_string());
        args.push(render_template(icon, ctx));
    }
    args.push(
        item.rendered_title
            .clone()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "phrasehook".to_string()),
    );
    args.push(item.rendered_body.clone().unwrap_or_default());
    spawn_quiet("notify-send", &args)
}

fn run_webhook_action(item: &RenderedAction, ctx: &TemplateContext) -> Result<()> {
    let act = &item.action;
    let url = item.rendered_url.as_deref().unwrap_or("");

    let mut headers: Vec<(String, String)> = act
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), render_template(v, ctx)))
        .collect();
    let has_header = |headers: &[(String, String)], name: &str| {
        headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
    };

    let data = match &item.rendered_payload {
        Some(Value::String(text)) => {
            if !has_header(&headers, "Content-Type") {
                headers.push(("Content-Type".into(), "text/plain; charset=utf-8".into()));
            }
            text.clone().into_bytes()
        }
        payload => {
            if !has_header(&headers, "Content-Type") {
                headers.push(("Content-Type".into(), "application/json".into()));
            }
            serde_json::to_vec(payload.as_ref().unwrap_or(&Value::Null))?
        }
    };
    if !has_header(&headers, "User-Agent") {
        headers.push((
            "User-Agent".into(),
            concat!("phrasehook/", env!("CARGO_PKG_VERSION")).into(),
        ));
    }

    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs_f64(act.timeout.unwrap_or(5.0)))
        .build();
    let mut request = agent.request(&act.method.to_uppercase(), url);
    for (key, value) in &headers {
        request = request.set(key, value);
    }
    let response = request.send_bytes(&data).map_err(|err| anyhow!("{err}"))?;
    log::info!("Webhook {url} -> HTTP {}", response.status());
    Ok(())
}

/// Execute all actions for a detection event sequentially.
///
/// With `dry_run`, actions are rendered and returned but nothing is executed.
pub fn execute_event_actions(
    event: &DetectionEvent,
    feedback: Option<&FeedbackConfig>,
    dry_run: bool,
) -> Vec<RenderedAction> {
    let ctx = build_template_context(event);
    let rendered_list = render_actions(event, feedback, &ctx);
    if dry_run {
        return rendered_list;
    }

    let base_env: Vec<(&'static str, String)> = [
        ("PHRASEHOOK_NAME", "name"),
        ("PHRASEHOOK_PHRASE", "phrase"),
        ("PHRASEHOOK_MATCHED", "matched"),
        ("PHRASEHOOK_TRIGGER_ID", "trigger_id"),
        ("PHRASEHOOK_HOSTNAME", "hostname"),
        ("PHRASEHOOK_USER", "user"),
        ("PHRASEHOOK_TIMESTAMP", "timestamp"),
    ]
    .into_iter()
    .map(|(env_key, ctx_key)| (env_key, ctx[ctx_key].clone()))
    .collect();

    for item in &rendered_list {
        let result = match item.kind {
            ActionType::Command => run_command_action(item, &ctx, &base_env),
            ActionType::Notify => run_notify_action(item, &ctx),
            ActionType::Sound => {
                resolve_sound_file(item.rendered_command.as_deref().unwrap_or("chime"))
                    .map(|path| play_sound_file(&path, item.action.volume))
            }
            ActionType::Webhook => run_webhook_action(item, &ctx),
        };
        if let Err(err) = result {
            log::error!("Action failed ({}): {err:#}", item.summary);
        }
    }

    rendered_list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_timestamp_is_rfc3339_utc() {
        assert_eq!(iso_timestamp(0.0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_timestamp(1_700_000_000.25), "2023-11-14T22:13:20.250Z");
    }
}
