//! Microphone capture: backend selection, live streams, device discovery and WAV input.

mod devices;
#[cfg(native_audio)]
mod native;
#[cfg(unix)]
mod subprocess;
mod wav;

use anyhow::{Result, bail};

use crate::config::{AudioBackendPref, AudioConfig};
use crate::util::StopFlag;
#[cfg(unix)]
use crate::util::which;

pub use devices::{AudioDevice, default_source_info, list_audio_devices};
pub use wav::read_wav_mono_float32;

#[cfg(unix)]
use subprocess::{CaptureTool, SubprocessCapture};

/// The capture backend actually in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    #[cfg(unix)]
    Pipewire,
    #[cfg(unix)]
    Pulse,
    #[cfg(all(unix, native_audio))]
    Alsa,
    #[cfg(windows)]
    Wasapi,
}

impl Backend {
    /// The cpal backend this platform has, if this build includes it.
    #[cfg(all(unix, native_audio))]
    pub const NATIVE: Self = Self::Alsa;
    #[cfg(windows)]
    pub const NATIVE: Self = Self::Wasapi;

    pub fn as_str(&self) -> &'static str {
        match self {
            #[cfg(unix)]
            Self::Pipewire => "pipewire",
            #[cfg(unix)]
            Self::Pulse => "pulse",
            #[cfg(all(unix, native_audio))]
            Self::Alsa => "alsa",
            #[cfg(windows)]
            Self::Wasapi => "wasapi",
        }
    }
}

impl std::fmt::Display for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A live stream of mono float32 audio chunks.
pub type AudioChunks = Box<dyn Iterator<Item = Vec<f32>> + Send>;

#[cfg(all(unix, native_audio))]
fn alsa_backend() -> Result<Backend> {
    Ok(Backend::Alsa)
}

#[cfg(all(unix, not(native_audio)))]
fn alsa_backend() -> Result<Backend> {
    bail!(
        "Audio backend 'alsa' is not included in this build. \
         Rebuild with: cargo install --path . --features alsa"
    )
}

/// Resolve the capture backend: the configured one, or the best available for `auto`
/// (PipeWire, then PulseAudio, then ALSA).
#[cfg(unix)]
pub fn detect_audio_backend(preferred: AudioBackendPref) -> Result<Backend> {
    match preferred {
        AudioBackendPref::Pipewire => {
            if which("pw-cat").is_none() {
                bail!("Audio backend 'pipewire' requested, but 'pw-cat' is not installed.");
            }
            Ok(Backend::Pipewire)
        }
        AudioBackendPref::Pulse => {
            if which("parec").is_none() {
                bail!("Audio backend 'pulse' requested, but 'parec' is not installed.");
            }
            Ok(Backend::Pulse)
        }
        AudioBackendPref::Alsa => alsa_backend(),
        AudioBackendPref::Wasapi => bail!("Audio backend 'wasapi' is only available on Windows."),
        AudioBackendPref::Auto => {
            if which("pw-cat").is_some() && devices::pipewire_socket_available() {
                Ok(Backend::Pipewire)
            } else if which("parec").is_some() {
                Ok(Backend::Pulse)
            } else {
                alsa_backend().map_err(|_| {
                    anyhow::anyhow!(
                        "No supported audio capture backend found. Install PipeWire ('pw-cat') \
                         or PulseAudio ('parec'), or rebuild phrasehook with '--features alsa'."
                    )
                })
            }
        }
    }
}

/// Resolve the capture backend: WASAPI, the only one Windows has.
#[cfg(windows)]
pub fn detect_audio_backend(preferred: AudioBackendPref) -> Result<Backend> {
    match preferred {
        AudioBackendPref::Auto | AudioBackendPref::Wasapi => Ok(Backend::Wasapi),
        other => bail!(
            "Audio backend '{}' is not available on Windows; use 'auto' or 'wasapi'.",
            other.as_str()
        ),
    }
}

/// Open a resilient live microphone stream yielding mono float32 chunks.
///
/// The iterator ends once `stop` is set.
pub fn open_microphone(cfg: &AudioConfig, stop: StopFlag) -> Result<(Backend, AudioChunks)> {
    let backend = detect_audio_backend(cfg.backend)?;
    let chunks: AudioChunks = match backend {
        #[cfg(unix)]
        Backend::Pipewire => Box::new(SubprocessCapture::new(CaptureTool::PwCat, cfg, stop)),
        #[cfg(unix)]
        Backend::Pulse => Box::new(SubprocessCapture::new(CaptureTool::Parec, cfg, stop)),
        #[cfg(all(unix, native_audio))]
        Backend::Alsa => native::open(cfg, stop),
        #[cfg(windows)]
        Backend::Wasapi => native::open(cfg, stop),
    };
    Ok((backend, chunks))
}

pub fn compute_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mean_square = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    mean_square.sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rms_of_constant_signal() {
        assert_eq!(compute_rms(&[]), 0.0);
        assert!((compute_rms(&[0.5, -0.5, 0.5, -0.5]) - 0.5).abs() < 1e-6);
    }
}
