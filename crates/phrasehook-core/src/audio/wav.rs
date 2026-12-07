//! Minimal PCM WAV reader for offline testing.

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};

struct WavData {
    channels: usize,
    sample_width: usize,
    sample_rate: u32,
    frames: Vec<u8>,
}

fn parse_wav(bytes: &[u8]) -> Result<WavData> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("file does not start with a RIFF/WAVE header");
    }
    let le16 = |b: &[u8]| u16::from_le_bytes([b[0], b[1]]);
    let le32 = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);

    let mut fmt: Option<(u16, usize, u32, usize)> = None;
    let mut pos = 12;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = le32(&bytes[pos + 4..pos + 8]) as usize;
        let body_start = pos + 8;
        let body_end = body_start.saturating_add(size).min(bytes.len());
        let body = &bytes[body_start..body_end];

        match id {
            b"fmt " => {
                if body.len() < 16 {
                    bail!("truncated fmt chunk");
                }
                let format_tag = le16(&body[0..2]);
                let channels = le16(&body[2..4]) as usize;
                let sample_rate = le32(&body[4..8]);
                let bits = le16(&body[14..16]) as usize;
                fmt = Some((format_tag, channels, sample_rate, bits.div_ceil(8)));
            }
            b"data" => {
                let (format_tag, channels, sample_rate, sample_width) =
                    fmt.ok_or_else(|| anyhow!("data chunk before fmt chunk"))?;
                // 1 = PCM, 0xFFFE = WAVE_FORMAT_EXTENSIBLE
                if format_tag != 1 && format_tag != 0xFFFE {
                    bail!("unknown format: {format_tag} (only PCM WAV is supported)");
                }
                if channels == 0 || sample_width == 0 || sample_rate == 0 {
                    bail!("invalid fmt chunk");
                }
                let frame_size = channels * sample_width;
                let usable = body.len() / frame_size * frame_size;
                return Ok(WavData {
                    channels,
                    sample_width,
                    sample_rate,
                    frames: body[..usable].to_vec(),
                });
            }
            _ => {}
        }
        pos = body_start + size + (size & 1);
    }
    bail!("fmt chunk and/or data chunk missing")
}

/// Linear-interpolation resampling of `audio` to `new_len` samples.
fn resample_linear(audio: &[f32], new_len: usize) -> Vec<f32> {
    let last = audio.len() - 1;
    let step = if new_len > 1 {
        last as f64 / (new_len - 1) as f64
    } else {
        0.0
    };
    (0..new_len)
        .map(|i| {
            let x = (i as f64 * step).min(last as f64);
            let lo = x.floor() as usize;
            let hi = (lo + 1).min(last);
            let frac = x - lo as f64;
            (f64::from(audio[lo]) * (1.0 - frac) + f64::from(audio[hi]) * frac) as f32
        })
        .collect()
}

/// Read a PCM WAV file as mono float32 normalized to [-1, 1], resampling if needed.
pub fn read_wav_mono_float32(path: &Path, target_sample_rate: u32) -> Result<(Vec<f32>, u32)> {
    let bytes =
        std::fs::read(path).with_context(|| format!("Failed to read {}", path.display()))?;
    let wav = parse_wav(&bytes).with_context(|| format!("Invalid WAV file {}", path.display()))?;

    let mut audio: Vec<f32> = match wav.sample_width {
        2 => wav
            .frames
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0)
            .collect(),
        4 => wav
            .frames
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0)
            .collect(),
        1 => wav
            .frames
            .iter()
            .map(|&b| (f32::from(b) - 128.0) / 128.0)
            .collect(),
        other => bail!(
            "Unsupported WAV sample width: {other} bytes in {}",
            path.display()
        ),
    };

    if wav.channels > 1 {
        audio = audio
            .chunks_exact(wav.channels)
            .map(|frame| frame.iter().sum::<f32>() / wav.channels as f32)
            .collect();
    }

    let mut sample_rate = wav.sample_rate;
    if sample_rate != target_sample_rate && !audio.is_empty() {
        // Lightweight linear resampling for WAV testing
        let duration = audio.len() as f64 / f64::from(sample_rate);
        let new_len =
            ((duration * f64::from(target_sample_rate)).round_ties_even() as usize).max(1);
        audio = resample_linear(&audio, new_len);
        sample_rate = target_sample_rate;
    }

    Ok((audio, sample_rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav_bytes(channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        let block = channels * bits / 8;
        out.extend_from_slice(&(rate * u32::from(block)).to_le_bytes());
        out.extend_from_slice(&block.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn reads_stereo_pcm16_as_mono_and_resamples() {
        let dir = std::env::temp_dir().join(format!("hc-wav-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stereo.wav");

        // 4 stereo frames: L = 16384 (0.5), R = -16384 (-0.5) -> mono 0.0; then L=R=16384.
        let mut data = Vec::new();
        for (l, r) in [
            (16384i16, -16384i16),
            (16384, 16384),
            (0, 0),
            (-32768, -32768),
        ] {
            data.extend_from_slice(&l.to_le_bytes());
            data.extend_from_slice(&r.to_le_bytes());
        }
        std::fs::write(&path, wav_bytes(2, 8000, 16, &data)).unwrap();

        let (audio, sr) = read_wav_mono_float32(&path, 8000).unwrap();
        assert_eq!(sr, 8000);
        assert_eq!(audio, vec![0.0, 0.5, 0.0, -1.0]);

        let (resampled, sr) = read_wav_mono_float32(&path, 16000).unwrap();
        assert_eq!(sr, 16000);
        assert_eq!(resampled.len(), 8);
        assert_eq!(resampled[0], 0.0);
        assert_eq!(*resampled.last().unwrap(), -1.0);

        std::fs::remove_dir_all(&dir).ok();
    }
}
