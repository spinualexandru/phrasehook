//! Microphone capture: backend selection, live streams, device discovery and WAV input.

#[cfg(feature = "alsa")]
mod alsa;
mod devices;
mod subprocess;
mod wav;

use anyhow::{Result, bail};

use crate::config::{AudioBackendPref, AudioConfig};
use crate::util::{StopFlag, which};

pub use devices::{AudioDevice, default_source_info, list_audio_devices};
pub use wav::read_wav_mono_float32;

use subprocess::{CaptureTool, SubprocessCapture};

/// The capture backend actually in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Pipewire,
    Pulse,
    #[cfg(feature = "alsa")]
    Alsa,
}

impl Backend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pipewire => "pipewire",
            Self::Pulse => "pulse",
            #[cfg(feature = "alsa")]
            Self::Alsa => "alsa",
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

#[cfg(feature = "alsa")]
fn alsa_backend() -> Result<Backend> {
    Ok(Backend::Alsa)
}

#[cfg(not(feature = "alsa"))]
fn alsa_backend() -> Result<Backend> {
    bail!(
        "Audio backend 'alsa' is not included in this build. \
         Rebuild with: cargo install --path . --features alsa"
    )
}

/// Resolve the capture backend: the configured one, or the best available for `auto`
/// (PipeWire, then PulseAudio, then ALSA).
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

/// Open a resilient live microphone stream yielding mono float32 chunks.
///
/// The iterator ends once `stop` is set.
pub fn open_microphone(cfg: &AudioConfig, stop: StopFlag) -> Result<(Backend, AudioChunks)> {
    let backend = detect_audio_backend(cfg.backend)?;
    let chunks: AudioChunks = match backend {
        Backend::Pipewire => Box::new(SubprocessCapture::new(CaptureTool::PwCat, cfg, stop)),
        Backend::Pulse => Box::new(SubprocessCapture::new(CaptureTool::Parec, cfg, stop)),
        #[cfg(feature = "alsa")]
        Backend::Alsa => alsa::open(cfg, stop),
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
