//! Tests for daemon control socket, pause/resume, hot-reload, and service rendering.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{GenericFilePath, Stream};
use phrasehook_core::control::{self, Command, Response};
use phrasehook_core::daemon::{AlreadyRunning, DaemonOptions, WakeWordDaemon};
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
    let name = socket.to_fs_name::<GenericFilePath>().unwrap();
    let mut conn = Stream::connect(name).unwrap();
    conn.write_all(format!("{request}\n").as_bytes()).unwrap();
    let mut line = String::new();
    BufReader::new(conn).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

/// A control socket of this test's own: a file in `dir`, or on Windows a named pipe.
fn socket_path(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        let unique = dir.file_name().unwrap().to_string_lossy();
        PathBuf::from(format!(r"\\.\pipe\phrasehook-test-{unique}"))
    } else {
        dir.join("control.sock")
    }
}

#[test]
fn daemon_control_socket_and_hot_reload() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    std::fs::write(&cfg_path, ONE_PHRASE).unwrap();
    let sock_path = socket_path(dir.path());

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

    // Wait briefly for the socket to answer
    let deadline = Instant::now() + Duration::from_secs(3);
    while control::send(
        Command::Status,
        Some(&sock_path),
        Duration::from_millis(200),
    )
    .is_err()
        && Instant::now() < deadline
    {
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

    // A second daemon on the same socket refuses to start, rather than listen and act alongside.
    let second = WakeWordDaemon::new(DaemonOptions {
        config_path: Some(cfg_path.clone()),
        socket_path: Some(sock_path.clone()),
        hot_reload: false,
        dry_run: true,
        ..Default::default()
    });
    let err = second.err().expect("a second daemon must not start");
    assert!(err.is::<AlreadyRunning>(), "{err:#}");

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

    // Platform-incompatible capture must leave both the engine and audio config active.
    let unsupported = if cfg!(windows) { "pipewire" } else { "wasapi" };
    std::fs::write(
        &cfg_path,
        format!("[audio]\nbackend = \"{unsupported}\"\ndevice = \"other\"\n{ONE_PHRASE}"),
    )
    .unwrap();
    let rel_audio = send(Command::Reload, &sock_path);
    assert!(!rel_audio.ok);
    assert!(rel_audio.message.unwrap().contains(unsupported));
    let st = send(Command::Status, &sock_path).status.unwrap();
    assert_eq!(st.triggers, 2);
    assert_eq!(st.audio_device, "default");

    // Unknown commands and malformed requests are reported, not fatal
    let unknown = send_raw(r#"{"command": "frobnicate"}"#, &sock_path);
    assert_eq!(unknown["ok"], false);
    assert!(unknown["error"].as_str().unwrap().contains("frobnicate"));
    assert_eq!(send_raw("not json", &sock_path)["ok"], false);

    // Stop command
    assert!(send(Command::Stop, &sock_path).ok);

    ctrl_thread.join().unwrap().unwrap();
    daemon.shutdown();
    #[cfg(unix)]
    assert!(
        !sock_path.exists(),
        "control socket should be removed on stop"
    );
    assert!(control::send(Command::Status, Some(&sock_path), Duration::from_secs(1)).is_err());
}

/// Stop must be answered, and must end the control server, also while other clients keep
/// connecting: on Windows the wake-up that ends `accept` once raced with them.
#[test]
fn stop_is_answered_and_ends_the_server_under_load() {
    for round in 0..4 {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(&cfg_path, ONE_PHRASE).unwrap();
        let sock_path = socket_path(dir.path());
        let daemon = WakeWordDaemon::new(DaemonOptions {
            config_path: Some(cfg_path),
            socket_path: Some(sock_path.clone()),
            hot_reload: false,
            dry_run: true,
            ..Default::default()
        })
        .unwrap();
        let server = daemon.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || done_tx.send(server.run_control_server()));

        let deadline = Instant::now() + Duration::from_secs(3);
        while control::send(
            Command::Status,
            Some(&sock_path),
            Duration::from_millis(200),
        )
        .is_err()
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }

        // Clients that poll until the daemon is gone.
        let pollers: Vec<_> = (0..4)
            .map(|_| {
                let sock_path = sock_path.clone();
                std::thread::spawn(move || {
                    while control::send(Command::Status, Some(&sock_path), Duration::from_secs(1))
                        .is_ok()
                    {}
                })
            })
            .collect();
        std::thread::sleep(Duration::from_millis(20 * round));

        let answer = send(Command::Stop, &sock_path);
        assert!(answer.ok);
        assert_eq!(answer.message.as_deref(), Some("Stopping daemon."));
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the control server must end once the daemon is stopped")
            .unwrap();
        for poller in pollers {
            poller.join().unwrap();
        }
        daemon.shutdown();
    }
}

#[cfg(unix)]
#[test]
fn unix_control_server_stops_after_socket_unlink() {
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::mpsc;

    for replace in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(&cfg_path, ONE_PHRASE).unwrap();
        let sock_path = socket_path(dir.path());
        let daemon = WakeWordDaemon::new(DaemonOptions {
            config_path: Some(cfg_path),
            socket_path: Some(sock_path.clone()),
            ..Default::default()
        })
        .unwrap();
        let server = daemon.clone();
        let (done_tx, done_rx) = mpsc::channel();
        let thread = std::thread::spawn(move || done_tx.send(server.run_control_server()));

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if control::send(
                Command::Status,
                Some(&sock_path),
                Duration::from_millis(200),
            )
            .is_ok_and(|response| response.ok)
            {
                break;
            }
            assert!(Instant::now() < deadline, "control socket did not answer");
            std::thread::sleep(Duration::from_millis(20));
        }

        std::fs::remove_file(&sock_path).unwrap();
        let replacement = replace.then(|| UnixListener::bind(&sock_path).unwrap());
        daemon.stop();
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("shutdown must not depend on connecting to the socket path")
            .unwrap();
        thread.join().unwrap().unwrap();
        daemon.shutdown();
        if replacement.is_some() {
            assert!(
                UnixStream::connect(&sock_path).is_ok(),
                "replacement socket was removed"
            );
        } else {
            assert!(!sock_path.exists());
        }
    }
}

#[test]
#[cfg(unix)]
fn systemd_unit_rendering() {
    use phrasehook_core::systemd::render_service_unit;

    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    std::fs::write(&cfg, ONE_PHRASE).unwrap();
    let exe = Path::new("/opt/phrasehook/bin/phrasehook");
    let unit = render_service_unit(exe, Some(&cfg));
    assert!(unit.contains("After=pipewire.service pipewire-pulse.service"));
    assert!(unit.contains("ExecReload=/bin/kill -HUP $MAINPID"));
    assert!(unit.contains("Restart=on-failure"));
    assert!(unit.contains("RestartPreventExitStatus=3"));
    assert!(unit.contains(cfg.canonicalize().unwrap().to_str().unwrap()));
    assert!(unit.contains("ExecStart=/opt/phrasehook/bin/phrasehook run --config "));
    assert!(unit.ends_with("WantedBy=default.target\n"));
}
