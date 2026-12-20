//! Tests for template rendering, command execution, chimes, and webhooks.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

use phrasehook_core::actions::{
    build_template_context, describe_event_actions, execute_event_actions, render_template,
    synthesize_tone_wav,
};
use phrasehook_core::config::{
    ActionConfig, ActionType, CompiledTrigger, CompiledVariant, FeedbackConfig,
};
use phrasehook_core::engine::{DetectionEvent, unix_now};
use phrasehook_core::util::hostname;
use serde_json::{Value, json};

/// Text no shell may take apart: quotes of every kind, variables, separators.
const TRICKY: &str = "it's \"$HOME\" & %PATH% ‘curly’ `tick`; echo no";

fn sample_event(actions: Vec<ActionConfig>) -> DetectionEvent {
    let trigger = Arc::new(CompiledTrigger {
        trigger_id: "rule_0".to_string(),
        rule_index: 0,
        canonical_phrase: "Hey, Newton".to_string(),
        name: "Newton".to_string(),
        actions,
        vars: [
            ("room".to_string(), json!("office")),
            ("tricky".to_string(), json!(TRICKY)),
        ]
        .into(),
        ..Default::default()
    });
    let variant = Arc::new(CompiledVariant {
        keyword_id: "kw_0".to_string(),
        spoken_text: "Hey, Newtown".to_string(),
        trigger: Arc::clone(&trigger),
        boost: None,
        threshold: None,
    });
    DetectionEvent {
        trigger,
        variant,
        audio_time: 1.25,
        detected_at: unix_now(),
        tokens: Vec::new(),
        suppressed: false,
    }
}

#[test]
fn template_rendering_and_filters() {
    let ev = sample_event(vec![]);
    let ctx = build_template_context(&ev);
    assert_eq!(ctx["hostname"], hostname());
    assert_eq!(ctx["name"], "Newton");
    assert_eq!(ctx["matched"], "Hey, Newtown");

    let out = render_template(
        "ydotool type {{phrase|shell}} {{name|upper}} {{phrase|lower}} {{var.room}} {{unknown}}",
        &ctx,
    );
    assert_eq!(
        out,
        "ydotool type 'Hey, Newton' NEWTON hey, newton office {{unknown}}"
    );
    assert_eq!(
        render_template("{{ room }}/{{matched | shell}}", &ctx),
        "office/'Hey, Newtown'"
    );
}

/// A shell command writing `text` (shell syntax) to `path`: POSIX sh, or PowerShell on Windows.
fn write_command(text: &str, path: &std::path::Path) -> String {
    if cfg!(windows) {
        format!("[IO.File]::WriteAllText('{}', {text})", path.display())
    } else {
        format!("printf '%s' {text} > '{}'", path.display())
    }
}

#[test]
fn command_execution_and_env_vars() {
    let dir = tempfile::tempdir().unwrap();
    let out_file = dir.path().join("result.txt");
    let text = if cfg!(windows) {
        r#""$env:PHRASEHOOK_PHRASE|$env:PHRASEHOOK_NAME|{{matched}}""#
    } else {
        r#""$PHRASEHOOK_PHRASE|$PHRASEHOOK_NAME|{{matched}}""#
    };
    let mut action = ActionConfig::command(write_command(text, &out_file));
    action.background = false;
    let ev = sample_event(vec![action]);

    // Dry run must not execute
    let rendered_dry = execute_event_actions(&ev, None, true);
    assert_eq!(rendered_dry.len(), 1);
    assert!(!out_file.exists());

    // Real run executes with rendered template and PHRASEHOOK_* env vars
    execute_event_actions(&ev, None, false);
    assert_eq!(
        std::fs::read_to_string(&out_file).unwrap(),
        "Hey, Newton|Newton|Hey, Newtown"
    );
}

#[test]
fn shell_filter_survives_the_shell() {
    let dir = tempfile::tempdir().unwrap();
    let out_file = dir.path().join("quoted.txt");
    let mut action = ActionConfig::command(write_command("{{tricky|shell}}", &out_file));
    action.background = false;
    execute_event_actions(&sample_event(vec![action]), None, false);
    assert_eq!(std::fs::read_to_string(&out_file).unwrap(), TRICKY);

    // A plain word too: PowerShell would run a bare one as a command where it reads an
    // expression, as in this method call.
    let plain_file = dir.path().join("plain.txt");
    let mut action = ActionConfig::command(write_command("{{name|shell}}", &plain_file));
    action.background = false;
    execute_event_actions(&sample_event(vec![action]), None, false);
    assert_eq!(std::fs::read_to_string(&plain_file).unwrap(), "Newton");
}

#[test]
fn args_command_with_env_cwd_and_background_detach() {
    let dir = tempfile::tempdir().unwrap();

    // Foreground argv command: custom env + cwd, no shell involved.
    let (fg_args, fg_summary): (&[&str], &str) = if cfg!(windows) {
        (
            &[
                "powershell",
                "-NoProfile",
                "-Command",
                "[IO.File]::WriteAllText(\"$PWD\\fg.txt\", $env:GREETING)",
            ],
            r#"powershell '-NoProfile' '-Command' '[IO.File]::WriteAllText("$PWD\fg.txt", $env:GREETING)'"#,
        )
    } else {
        (
            &["sh", "-c", "printf '%s' \"$GREETING\" > fg.txt"],
            "sh -c 'printf '\"'\"'%s'\"'\"' \"$GREETING\" > fg.txt'",
        )
    };
    let mut fg = ActionConfig::args(fg_args.iter().copied());
    fg.background = false;
    fg.cwd = Some(dir.path().to_string_lossy().into_owned());
    fg.env = [("GREETING".to_string(), "hi {{name}}".to_string())].into();

    // Background shell command runs detached; poll for its output.
    let bg_file = dir.path().join("bg.txt");
    let bg = ActionConfig::command(write_command("'{{matched}}'", &bg_file));

    // A failing/timing-out action must not prevent later actions from running.
    let mut slow = ActionConfig::command(if cfg!(windows) {
        "Start-Sleep 5"
    } else {
        "sleep 5"
    });
    slow.background = false;
    slow.timeout = Some(0.1);

    let ev = sample_event(vec![slow, fg, bg]);
    let started = std::time::Instant::now();
    let rendered = execute_event_actions(&ev, None, false);
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    assert_eq!(rendered[1].summary, fg_summary);

    assert_eq!(
        std::fs::read_to_string(dir.path().join("fg.txt")).unwrap(),
        "hi Newton"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::fs::read_to_string(&bg_file)
        .unwrap_or_default()
        .is_empty()
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_to_string(&bg_file).unwrap(), "Hey, Newtown");
}

/// Accept one HTTP request, reply 200, and return `(request_line, headers, body)`.
fn serve_one_request(listener: TcpListener) -> (String, Vec<String>, String) {
    let (stream, _) = listener.accept().unwrap();
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).unwrap();

    let mut headers = Vec::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let line = line.trim_end().to_string();
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
            content_length = value.trim().parse().unwrap();
        }
        headers.push(line);
    }
    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body).unwrap();

    let mut stream = reader.into_inner();
    stream
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .unwrap();
    (
        request_line.trim_end().to_string(),
        headers,
        String::from_utf8(body).unwrap(),
    )
}

#[test]
fn webhook_action_delivery() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || serve_one_request(listener));

    let mut action = ActionConfig::webhook(format!("http://127.0.0.1:{port}/hook"));
    action.payload =
        Some(json!({"who": "{{phrase}}", "heard": "{{matched}}", "n": [1, "{{name}}"]}));
    action.headers = [("X-Room".to_string(), "{{room}}".to_string())].into();
    let ev = sample_event(vec![action]);
    execute_event_actions(&ev, None, false);

    let (request_line, headers, body) = server.join().unwrap();
    assert_eq!(request_line, "POST /hook HTTP/1.1");
    let headers_lower: Vec<String> = headers.iter().map(|h| h.to_lowercase()).collect();
    assert!(headers_lower.contains(&"content-type: application/json".to_string()));
    assert!(headers_lower.contains(&"x-room: office".to_string()));
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"who": "Hey, Newton", "heard": "Hey, Newtown", "n": [1, "Newton"]})
    );
}

#[test]
fn webhook_default_payload_and_string_body() {
    let ev = sample_event(vec![ActionConfig::webhook("http://example.invalid/a"), {
        let mut a = ActionConfig::webhook("http://example.invalid/{{name|lower}}");
        a.payload = Some(json!("heard {{matched}}"));
        a.method = "put".to_string();
        a
    }]);
    let rendered = describe_event_actions(&ev, None);
    let default_payload = rendered[0].rendered_payload.as_ref().unwrap();
    assert_eq!(default_payload["phrase"], "Hey, Newton");
    assert_eq!(default_payload["matched"], "Hey, Newtown");
    assert_eq!(default_payload["name"], "Newton");
    assert!(
        default_payload["timestamp"]
            .as_str()
            .unwrap()
            .ends_with('Z')
    );

    assert_eq!(rendered[1].summary, "PUT http://example.invalid/newton");
    assert_eq!(
        rendered[1].rendered_payload,
        Some(json!("heard Hey, Newtown"))
    );
}

#[test]
fn builtin_chime_synthesis_and_feedback_describe() {
    let dir = tempfile::tempdir().unwrap();
    for tone in ["chime", "ding", "pop"] {
        let wav_path = synthesize_tone_wav(tone, &dir.path().join(format!("{tone}.wav"))).unwrap();
        assert!(wav_path.is_file());
        assert!(wav_path.metadata().unwrap().len() > 1000);

        // The generated file must be a readable 24 kHz mono PCM WAV with audible content.
        let (samples, sr) =
            phrasehook_core::audio::read_wav_mono_float32(&wav_path, 24000).unwrap();
        assert_eq!(sr, 24000);
        assert!(phrasehook_core::audio::compute_rms(&samples) > 0.01);
        assert!(samples.iter().all(|s| s.abs() <= 0.95));
    }

    let ev = sample_event(vec![]);
    let feedback = FeedbackConfig {
        sound: Some("chime".to_string()),
        notify: true,
    };
    let rendered = describe_event_actions(&ev, Some(&feedback));
    let kinds: Vec<ActionType> = rendered.iter().map(|r| r.kind).collect();
    assert_eq!(kinds, [ActionType::Sound, ActionType::Notify]);
    assert_eq!(
        rendered[1].summary,
        "notify: phrasehook - Heard 'Hey, Newton'"
    );
}
