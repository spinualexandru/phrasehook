//! Audio server and microphone discovery: through `pactl` on Linux, and cpal on Windows.

#[cfg(unix)]
use std::io::Read;
#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use crate::util::which;

#[derive(Debug, Clone, PartialEq)]
pub struct AudioDevice {
    pub name: String,
    pub description: String,
    pub is_default: bool,
    pub state: String,
}

#[cfg(unix)]
/// Run a short helper command and capture its stdout, giving up after `timeout`.
fn command_output(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        out
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => return None,
        }
    };
    let out = reader.join().ok()?;
    status
        .success()
        .then(|| String::from_utf8_lossy(&out).into_owned())
}

#[cfg(unix)]
pub(super) fn pipewire_socket_available() -> bool {
    let runtime = std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|v| !v.is_empty())
        // SAFETY: getuid has no preconditions and cannot fail.
        .unwrap_or_else(|| format!("/run/user/{}", unsafe { libc::getuid() }));
    if Path::new(&runtime).join("pipewire-0").exists() {
        return true;
    }
    if which("pactl").is_some()
        && let Some(out) = command_output("pactl", &["info"], Duration::from_secs(2))
    {
        return out.contains("PipeWire");
    }
    false
}

#[cfg(unix)]
/// Return `(server_name, default_source_name)` via pactl if available.
pub fn default_source_info() -> (Option<String>, Option<String>) {
    if which("pactl").is_none() {
        return (None, None);
    }
    let Some(out) = command_output("pactl", &["info"], Duration::from_secs(2)) else {
        return (None, None);
    };

    let mut server = None;
    let mut default_src = None;
    for line in out.lines() {
        if let Some(rest) = line.strip_prefix("Server Name:") {
            server = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("Default Source:") {
            default_src = Some(rest.trim().to_string());
        }
    }
    (server, default_src)
}

#[cfg(unix)]
fn parse_pactl_sources(out: &str, default_src: Option<&str>) -> Vec<AudioDevice> {
    let mut devices = Vec::new();
    let mut name = String::new();
    let mut description = String::new();
    let mut state = String::new();

    let mut flush = |name: &str, description: &str, state: &str| {
        if !name.is_empty() && !name.ends_with(".monitor") {
            devices.push(AudioDevice {
                name: name.to_string(),
                description: if description.is_empty() {
                    name
                } else {
                    description
                }
                .to_string(),
                is_default: Some(name) == default_src,
                state: state.to_string(),
            });
        }
    };

    for line in out.lines() {
        let stripped = line.trim();
        if stripped.starts_with("Source #") {
            flush(&name, &description, &state);
            name.clear();
            description.clear();
            state.clear();
        } else if let Some(rest) = stripped.strip_prefix("State:") {
            state = rest.trim().to_string();
        } else if let Some(rest) = stripped.strip_prefix("Name:") {
            name = rest.trim().to_string();
        } else if let Some(rest) = stripped.strip_prefix("Description:") {
            description = rest.trim().to_string();
        }
    }
    flush(&name, &description, &state);
    devices
}

#[cfg(unix)]
/// List available microphone input sources across PipeWire/PulseAudio or ALSA.
pub fn list_audio_devices() -> Vec<AudioDevice> {
    if which("pactl").is_some() {
        let (_, default_src) = default_source_info();
        match command_output("pactl", &["list", "sources"], Duration::from_secs(3)) {
            Some(out) => {
                let devices = parse_pactl_sources(&out, default_src.as_deref());
                if !devices.is_empty() {
                    return devices;
                }
            }
            None => log::debug!("Failed to list sources via pactl"),
        }
    }

    #[cfg(native_audio)]
    {
        super::native::list_devices()
    }
    #[cfg(not(native_audio))]
    {
        Vec::new()
    }
}

/// Return `(server_name, default_source_name)`: WASAPI, and the default input device.
#[cfg(windows)]
pub fn default_source_info() -> (Option<String>, Option<String>) {
    (
        Some("WASAPI".to_string()),
        super::native::default_device_name(),
    )
}

/// List the microphones WASAPI offers.
#[cfg(windows)]
pub fn list_audio_devices() -> Vec<AudioDevice> {
    super::native::list_devices()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn parses_pactl_sources() {
        let out = "Source #1\n\tState: SUSPENDED\n\tName: alsa_output.monitor\n\tDescription: Monitor\n\
                   Source #2\n\tState: RUNNING\n\tName: rnnoise_source\n\tDescription: Noise Cancelling\n";
        let devices = parse_pactl_sources(out, Some("rnnoise_source"));
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].name, "rnnoise_source");
        assert!(devices[0].is_default);
        assert_eq!(devices[0].state, "RUNNING");
    }
}
