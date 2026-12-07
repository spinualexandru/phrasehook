//! Tests for daemon control socket, pause/resume, hot-reload, and systemd unit rendering.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use phrasehook_core::control::{self, Command, Response};
use phrasehook_core::daemon::{DaemonOptions, WakeWordDaemon};
use phrasehook_core::systemd::render_service_unit;
use serde_json::{Value, json};

const ONE_PHRASE: &str = r#"
[vad]
enabled = false

[[phrases]]
phrase = "Hey computer"
  [[phrases.actions]]
  type = "command"
  command = "echo one"
"#;

const TWO_PHRASES: &str = r#"
[vad]
enabled = false

[[phrases]]
phrase = "Hey computer"
  [[phrases.actions]]
  type = "command"
  command = "echo one"

[[phrases]]
phrase = "Bye computer"
  [[phrases.actions]]
  type = "command"
  command = "echo two"
"#;

fn send(command: Command, socket: &Path) -> Response {
    control::send(command, Some(socket), Duration::from_secs(3)).unwrap()
}

/// Send one raw request line and read the raw answer, bypassing the typed client.
fn send_raw(request: &str, socket: &Path) -> Value {
    let mut conn = UnixStream::connect(socket).unwrap();
    conn.write_all(format!("{request}\n").as_bytes()).unwrap();
    let mut line = String::new();
    BufReader::new(conn).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

#[test]
fn daemon_control_socket_and_hot_reload() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    std::fs::write(&cfg_path, ONE_PHRASE).unwrap();
    let sock_path = dir.path().join("control.sock");

    let daemon = WakeWordDaemon::new(DaemonOptions {
        config_path: Some(cfg_path.clone()),
        socket_path: Some(sock_path.clone()),
        hot_reload: false,
        dry_run: true,
        ..Default::default()
    })
    .unwrap();

    let server = daemon.clone();
    let ctrl_thread = std::thread::spawn(move || server.run_control_server());

    // Wait briefly for socket bind
    let deadline = Instant::now() + Duration::from_secs(3);
    while !sock_path.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }

    // The wire format, as documented: one flat JSON object.
    let raw = send_raw(r#"{"command": "status"}"#, &sock_path);
    assert_eq!(
        raw,
        json!({
            "ok": true,
            "paused": false,
            "pid": std::process::id(),
            "uptime_seconds": raw["uptime_seconds"],
            "config_path": cfg_path.to_string_lossy(),
            "model": "gigaspeech-en",
            "vad_enabled": false,
            "audio_backend": "",
            "audio_device": "default",
            "triggers": 1,
            "variants": 1,
            "detections_total": 0,
            "last_detection": null,
        })
    );

    let resp = send(Command::Status, &sock_path);
    assert!(resp.ok);
    assert_eq!(resp.paused, Some(false));
    let st = resp.status.expect("status");
    assert_eq!(st.triggers, 1);
    assert_eq!(st.variants, 1);
    assert_eq!(st.model, "gigaspeech-en");
    assert!(!st.vad_enabled);
    assert_eq!(st.pid, std::process::id());
    assert_eq!(st.config_path, cfg_path.to_string_lossy());
    assert_eq!(st.detections_total, 0);
    assert_eq!(st.last_detection, None);

    // Pause & toggle
    assert_eq!(send(Command::Pause, &sock_path).paused, Some(true));
    assert_eq!(send(Command::Status, &sock_path).paused, Some(true));
    assert_eq!(send(Command::Toggle, &sock_path).paused, Some(false));
    assert_eq!(send(Command::Resume, &sock_path).paused, Some(false));
    assert!(send(Command::Resume, &sock_path).status.is_none());

    let triggers = || send(Command::Status, &sock_path).status.unwrap().triggers;

    // Edit config with a second phrase and reload
    std::fs::write(&cfg_path, TWO_PHRASES).unwrap();
    let rel = send(Command::Reload, &sock_path);
    assert!(rel.ok);
    assert_eq!(
        rel.message.as_deref(),
        Some("Reloaded config (2 triggers, 2 acoustic variants).")
    );
    assert_eq!(triggers(), 2);

    // Broken config edit must NOT crash or wipe active config
    std::fs::write(&cfg_path, "this is = [not valid toml").unwrap();
    let rel_bad = send(Command::Reload, &sock_path);
    assert!(!rel_bad.ok);
    assert_eq!(triggers(), 2);

    // Unknown commands and malformed requests are reported, not fatal
    let unknown = send_raw(r#"{"command": "frobnicate"}"#, &sock_path);
    assert_eq!(unknown["ok"], false);
    assert!(unknown["error"].as_str().unwrap().contains("frobnicate"));
    assert_eq!(send_raw("not json", &sock_path)["ok"], false);

    // Stop command
    assert!(send(Command::Stop, &sock_path).ok);

    ctrl_thread.join().unwrap().unwrap();
    daemon.shutdown();
    assert!(
        !sock_path.exists(),
        "control socket should be removed on stop"
    );
    assert!(control::send(Command::Status, Some(&sock_path), Duration::from_secs(1)).is_err());
}

#[test]
fn systemd_unit_rendering() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    std::fs::write(&cfg, ONE_PHRASE).unwrap();
    let exe = Path::new("/opt/phrasehook/bin/phrasehook");
    let unit = render_service_unit(exe, Some(&cfg));
    assert!(unit.contains("After=pipewire.service pipewire-pulse.service"));
    assert!(unit.contains("ExecReload=/bin/kill -HUP $MAINPID"));
    assert!(unit.contains("Restart=on-failure"));
    assert!(unit.contains(cfg.canonicalize().unwrap().to_str().unwrap()));
    assert!(unit.contains("ExecStart=/opt/phrasehook/bin/phrasehook run --config "));
    assert!(unit.ends_with("WantedBy=default.target\n"));
}
