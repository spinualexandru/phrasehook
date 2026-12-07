//! The daemon's control protocol: a Unix socket at [`socket_path`] that takes one JSON
//! [`Request`] per connection and answers with one JSON [`Response`], each on its own line.
//!
//! The daemon serves it (`WakeWordDaemon::run_control_server`); [`send`] is the client.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::paths;

/// Where the running daemon listens.
pub fn socket_path() -> PathBuf {
    paths::runtime_dir().join("control.sock")
}

/// What a client asks the daemon to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Command {
    Status,
    Pause,
    Resume,
    Toggle,
    Reload,
    Stop,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub command: Command,
}

/// The daemon's answer. Which fields are set depends on the command: `paused` after
/// status/pause/resume/toggle, `message` after reload/stop, `status` after status, and `error`
/// when the request couldn't be read.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(flatten)]
    pub status: Option<Status>,
}

impl Response {
    pub fn success() -> Self {
        Self {
            ok: true,
            ..Self::default()
        }
    }

    pub fn failure(error: impl Into<String>) -> Self {
        Self {
            error: Some(error.into()),
            ..Self::default()
        }
    }
}

/// A snapshot of the running daemon, answered to [`Command::Status`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub pid: u32,
    pub uptime_seconds: f64,
    pub config_path: String,
    pub model: String,
    pub vad_enabled: bool,
    pub audio_backend: String,
    pub audio_device: String,
    /// Phrase rules after name expansion.
    pub triggers: usize,
    /// Acoustic variants the spotter listens for.
    pub variants: usize,
    pub detections_total: u64,
    pub last_detection: Option<Detection>,
}

/// The most recent wake word the daemon acted on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Detection {
    pub phrase: String,
    pub matched: String,
    pub name: String,
    /// Unix seconds.
    pub timestamp: f64,
}

/// Send `command` to the daemon listening on `socket_path` (default: [`socket_path`]) and wait
/// up to `timeout` for its answer.
pub fn send(command: Command, socket_path: Option<&Path>, timeout: Duration) -> Result<Response> {
    let sock_path = socket_path.map_or_else(self::socket_path, Path::to_path_buf);
    if !sock_path.exists() {
        bail!(
            "Daemon is not running (socket not found: {}).",
            sock_path.display()
        );
    }

    let mut client = UnixStream::connect(&sock_path)
        .with_context(|| format!("Could not connect to daemon socket {}", sock_path.display()))?;
    client.set_read_timeout(Some(timeout))?;
    client.set_write_timeout(Some(timeout))?;
    let mut line = serde_json::to_vec(&Request { command })?;
    line.push(b'\n');
    client.write_all(&line)?;

    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = client
            .read(&mut buf)
            .context("Timed out waiting for a response from the daemon")?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
        if buf[..n].contains(&b'\n') {
            break;
        }
    }

    let text = String::from_utf8_lossy(&raw);
    let text = text.trim();
    if text.is_empty() {
        bail!("Empty response from daemon.");
    }
    serde_json::from_str(text).context("Invalid response from daemon")
}
