//! Capture through a `pw-cat` / `parec` child process that streams raw samples on stdout.

use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::Backend;
use crate::config::AudioConfig;
use crate::util::{StopFlag, poll_readable};

/// The command-line recorder behind a subprocess capture stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CaptureTool {
    PwCat,
    Parec,
}

impl CaptureTool {
    fn backend(self) -> Backend {
        match self {
            Self::PwCat => Backend::Pipewire,
            Self::Parec => Backend::Pulse,
        }
    }

    /// The argv that records `cfg`'s device as raw mono float32 samples on stdout.
    fn command(self, cfg: &AudioConfig) -> Vec<String> {
        let device = Some(cfg.device.as_str()).filter(|d| !d.is_empty() && *d != "default");
        match self {
            Self::PwCat => {
                let mut cmd = vec![
                    "pw-cat".to_string(),
                    "--record".to_string(),
                    "--raw".to_string(),
                    "--rate".to_string(),
                    cfg.sample_rate.to_string(),
                    "--channels".to_string(),
                    "1".to_string(),
                    "--format".to_string(),
                    "f32".to_string(),
                    "--latency".to_string(),
                    format!("{}ms", cfg.chunk_ms),
                    "--media-category".to_string(),
                    "Capture".to_string(),
                    "--media-role".to_string(),
                    "Communication".to_string(),
                    "-P".to_string(),
                    "application.name=phrasehook".to_string(),
                ];
                if let Some(device) = device {
                    cmd.extend(["--target".to_string(), device.to_string()]);
                }
                cmd.push("-".to_string());
                cmd
            }
            Self::Parec => {
                let mut cmd = vec![
                    "parec".to_string(),
                    "--raw".to_string(),
                    format!("--rate={}", cfg.sample_rate),
                    "--channels=1".to_string(),
                    "--format=float32le".to_string(),
                    format!("--latency-msec={}", cfg.chunk_ms),
                    "--client-name=phrasehook".to_string(),
                    "--stream-name=wakeword".to_string(),
                ];
                if let Some(device) = device {
                    cmd.push(format!("--device={device}"));
                }
                cmd
            }
        }
    }
}

fn terminate_child(child: &mut Child) {
    if !matches!(child.try_wait(), Ok(None)) {
        return;
    }
    // SAFETY: sending SIGTERM to a child we spawned and have not yet reaped.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            _ => return,
        }
    }
}

/// Resilient `pw-cat` / `parec` capture stream that reconnects when the process exits.
pub(super) struct SubprocessCapture {
    backend: Backend,
    cfg: AudioConfig,
    stop: StopFlag,
    cmd: Vec<String>,
    chunk_bytes: usize,
    delay: f64,
    child: Option<Child>,
    buf: Vec<u8>,
    started_ok: bool,
}

impl SubprocessCapture {
    pub(super) fn new(tool: CaptureTool, cfg: &AudioConfig, stop: StopFlag) -> Self {
        Self {
            backend: tool.backend(),
            cmd: tool.command(cfg),
            chunk_bytes: cfg.chunk_samples() * size_of::<f32>(),
            delay: cfg.reconnect_delay,
            cfg: cfg.clone(),
            stop,
            child: None,
            buf: Vec::new(),
            started_ok: false,
        }
    }

    fn spawn(&mut self) -> std::io::Result<()> {
        log::info!(
            "Starting {} audio capture (device={}, {}Hz)",
            self.backend,
            self.cfg.device,
            self.cfg.sample_rate
        );
        let child = Command::new(&self.cmd[0])
            .args(&self.cmd[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        self.child = Some(child);
        self.buf.clear();
        self.started_ok = false;
        Ok(())
    }

    /// Stop the capture process and return `(exit_code, stderr_text)`.
    fn shutdown_child(&mut self) -> Option<(String, String)> {
        let mut child = self.child.take()?;
        terminate_child(&mut child);
        let mut stderr_msg = String::new();
        if let Some(mut stderr) = child.stderr.take() {
            let mut raw = Vec::new();
            let _ = stderr.read_to_end(&mut raw);
            stderr_msg = String::from_utf8_lossy(&raw).trim().to_string();
        }
        let code = match child.wait() {
            Ok(status) => match (status.code(), status.signal()) {
                (Some(code), _) => code.to_string(),
                (None, Some(sig)) => format!("-{sig}"),
                _ => "?".to_string(),
            },
            Err(_) => "?".to_string(),
        };
        Some((code, stderr_msg))
    }

    /// Handle a dead capture process: log, back off, and get ready to respawn.
    fn reconnect(&mut self, spawn_error: Option<std::io::Error>) {
        let (code, stderr_msg) = self.shutdown_child().unwrap_or_default();
        if self.stop.is_set() {
            return;
        }
        match spawn_error {
            Some(err) => log::warn!(
                "{} audio capture failed to start ({err}); retrying in {:.1}s...",
                self.backend,
                self.delay
            ),
            None => {
                let stderr_part = if stderr_msg.is_empty() {
                    String::new()
                } else {
                    format!(", stderr={stderr_msg:?}")
                };
                log::warn!(
                    "{} audio capture exited (code={code}{stderr_part}); reconnecting in {:.1}s...",
                    self.backend,
                    self.delay
                );
            }
        }
        let wait = self.delay;
        if !self.started_ok {
            self.delay = (self.delay * 1.5).min(10.0);
        }
        self.stop.wait(Duration::from_secs_f64(wait));
    }

    fn pop_chunk(&mut self) -> Option<Vec<f32>> {
        if self.buf.len() < self.chunk_bytes {
            return None;
        }
        let chunk = self.buf[..self.chunk_bytes]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        self.buf.drain(..self.chunk_bytes);
        Some(chunk)
    }
}

impl Iterator for SubprocessCapture {
    type Item = Vec<f32>;

    fn next(&mut self) -> Option<Vec<f32>> {
        loop {
            if self.stop.is_set() {
                self.shutdown_child();
                return None;
            }
            if let Some(chunk) = self.pop_chunk() {
                return Some(chunk);
            }
            if self.child.is_none() {
                if let Err(err) = self.spawn() {
                    self.reconnect(Some(err));
                }
                continue;
            }

            let Some(child) = self.child.as_mut() else {
                continue;
            };
            let Some(stdout) = child.stdout.as_mut() else {
                self.reconnect(None);
                continue;
            };

            if !poll_readable(stdout.as_raw_fd(), 200) {
                if !matches!(child.try_wait(), Ok(None)) {
                    self.reconnect(None);
                }
                continue;
            }

            let want = self.chunk_bytes.saturating_sub(self.buf.len()).max(4096);
            let old_len = self.buf.len();
            self.buf.resize(old_len + want, 0);
            match stdout.read(&mut self.buf[old_len..]) {
                Ok(n) if n > 0 => {
                    self.buf.truncate(old_len + n);
                    self.started_ok = true;
                    self.delay = self.cfg.reconnect_delay;
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {
                    self.buf.truncate(old_len);
                }
                _ => {
                    self.buf.truncate(old_len);
                    self.reconnect(None);
                }
            }
        }
    }
}

impl Drop for SubprocessCapture {
    fn drop(&mut self) {
        self.shutdown_child();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_commands() {
        let mut cfg = AudioConfig::default();
        let pw = CaptureTool::PwCat.command(&cfg);
        assert_eq!(pw[0], "pw-cat");
        assert_eq!(pw.last().unwrap(), "-");
        assert!(!pw.contains(&"--target".to_string()));

        cfg.device = "my_mic".to_string();
        let pw = CaptureTool::PwCat.command(&cfg);
        assert_eq!(&pw[pw.len() - 3..], ["--target", "my_mic", "-"]);
        let pa = CaptureTool::Parec.command(&cfg);
        assert_eq!(pa.last().unwrap(), "--device=my_mic");
    }
}
