//! Capture through cpal: WASAPI on Windows, and on Linux the optional ALSA backend (cargo
//! feature `alsa`).
//!
//! On Linux it is the fallback for systems without `pw-cat` / `parec`, selected with
//! `audio.backend = "alsa"`.

use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TrySendError};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig, SupportedStreamConfig};

use super::{AudioChunks, AudioDevice};
use crate::config::AudioConfig;
use crate::util::StopFlag;

/// What the capture runs on, for messages.
const HOST: &str = if cfg!(windows) { "WASAPI" } else { "ALSA" };

fn device_name(device: &cpal::Device) -> String {
    device
        .description()
        .map(|d| d.name().to_string())
        .or_else(|_| device.id().map(|id| id.id().to_string()))
        .unwrap_or_else(|_| "unknown".to_string())
}

/// List the capture devices cpal sees.
pub fn list_devices() -> Vec<AudioDevice> {
    let host = cpal::default_host();
    let default_id = host.default_input_device().and_then(|d| d.id().ok());
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    devices
        .enumerate()
        .map(|(idx, device)| {
            let id = device.id().ok();
            let name = id
                .as_ref()
                .map(|id| id.id().to_string())
                .unwrap_or_else(|| device_name(&device));
            AudioDevice {
                description: format!("[{idx}] {}", device_name(&device)),
                name,
                is_default: id.is_some() && id == default_id,
                state: String::new(),
            }
        })
        .collect()
}

/// The default input device's name, if there is one.
#[cfg(windows)]
pub fn default_device_name() -> Option<String> {
    cpal::default_host()
        .default_input_device()
        .map(|device| device_name(&device))
}

fn find_device(host: &cpal::Host, wanted: &str) -> Result<cpal::Device> {
    if wanted.is_empty() || wanted == "default" {
        return host
            .default_input_device()
            .ok_or_else(|| anyhow!("no default {HOST} input device"));
    }
    let devices: Vec<cpal::Device> = host.input_devices()?.collect();
    let matches_exact = |d: &cpal::Device| {
        d.id()
            .is_ok_and(|id| id.id() == wanted || id.to_string() == wanted)
            || device_name(d) == wanted
    };
    let wanted_lower = wanted.to_lowercase();
    let matches_partial = |d: &cpal::Device| device_name(d).to_lowercase().contains(&wanted_lower);

    let position = devices
        .iter()
        .position(matches_exact)
        .or_else(|| devices.iter().position(matches_partial))
        .ok_or_else(|| anyhow!("{HOST} input device {wanted:?} not found"))?;
    Ok(devices.into_iter().nth(position).expect("index in range"))
}

fn format_rank(format: SampleFormat) -> Option<u8> {
    match format {
        SampleFormat::F32 => Some(0),
        SampleFormat::I16 => Some(1),
        SampleFormat::I32 => Some(2),
        SampleFormat::U16 => Some(3),
        SampleFormat::I8 => Some(4),
        SampleFormat::U8 => Some(5),
        SampleFormat::F64 => Some(6),
        _ => None,
    }
}

/// Prefer a native config at the target rate (fewest channels, float first); otherwise fall
/// back to the device default and resample in software.
fn choose_config(device: &cpal::Device, target_rate: u32) -> Result<SupportedStreamConfig> {
    let mut best: Option<((u16, u8), SupportedStreamConfig)> = None;
    if let Ok(ranges) = device.supported_input_configs() {
        for range in ranges {
            let Some(rank) = format_rank(range.sample_format()) else {
                continue;
            };
            let Some(config) = range.try_with_sample_rate(target_rate) else {
                continue;
            };
            let key = (config.channels(), rank);
            if best.as_ref().is_none_or(|(best_key, _)| key < *best_key) {
                best = Some((key, config));
            }
        }
    }
    if let Some((_, config)) = best {
        return Ok(config);
    }

    let config = device
        .default_input_config()
        .context("device has no usable input configuration")?;
    if format_rank(config.sample_format()).is_none() {
        bail!("unsupported sample format {}", config.sample_format());
    }
    Ok(config)
}

/// Downmixes, resamples and re-chunks interleaved device audio inside the stream callback.
struct Chunker {
    channels: usize,
    /// Input samples advanced per output sample (1.0 when no resampling is needed).
    step: f64,
    /// Fractional position of the next output sample between `prev` and the incoming sample.
    pos: f64,
    prev: Option<f32>,
    chunk_samples: usize,
    pending: Vec<f32>,
    tx: SyncSender<Vec<f32>>,
}

impl Chunker {
    fn emit(&mut self, sample: f32) {
        self.pending.push(sample);
        if self.pending.len() >= self.chunk_samples {
            let chunk =
                std::mem::replace(&mut self.pending, Vec::with_capacity(self.chunk_samples));
            // Drop audio rather than block the realtime callback if the consumer stalls.
            if let Err(TrySendError::Full(_)) = self.tx.try_send(chunk) {
                log::debug!("Audio consumer is behind; dropping a chunk.");
            }
        }
    }

    fn push_mono(&mut self, sample: f32) {
        if self.step == 1.0 {
            self.emit(sample);
            return;
        }
        // Lightweight linear-interpolation resampling (no anti-aliasing filter).
        let prev = self.prev.unwrap_or(sample);
        while self.pos <= 1.0 {
            self.emit(prev + (sample - prev) * self.pos as f32);
            self.pos += self.step;
        }
        self.pos -= 1.0;
        self.prev = Some(sample);
    }

    fn push_interleaved<T>(&mut self, data: &[T])
    where
        T: Copy,
        f32: FromSample<T>,
    {
        let channels = self.channels.max(1);
        for frame in data.chunks_exact(channels) {
            let sum: f32 = frame.iter().map(|&s| f32::from_sample_(s)).sum();
            self.push_mono(sum / channels as f32);
        }
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut chunker: Chunker,
    err_tx: mpsc::Sender<String>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| chunker.push_interleaved(data),
        move |err: cpal::Error| match err.kind() {
            cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied => {
                log::debug!("{HOST} stream status: {err}");
            }
            _ => {
                let _ = err_tx.send(err.to_string());
            }
        },
        None,
    )
}

fn start_stream(
    cfg: &AudioConfig,
    tx: SyncSender<Vec<f32>>,
    err_tx: mpsc::Sender<String>,
) -> Result<cpal::Stream> {
    let host = cpal::default_host();
    let device = find_device(&host, &cfg.device)?;
    let target_rate = cfg.sample_rate;
    let supported = choose_config(&device, target_rate)?;
    let config = supported.config();

    let chunk_samples = cfg.chunk_samples();
    let chunker = Chunker {
        channels: usize::from(config.channels),
        step: f64::from(config.sample_rate) / f64::from(target_rate),
        pos: 0.0,
        prev: None,
        chunk_samples,
        pending: Vec::with_capacity(chunk_samples),
        tx,
    };

    let stream = match supported.sample_format() {
        SampleFormat::F32 => build_stream::<f32>(&device, config, chunker, err_tx),
        SampleFormat::I16 => build_stream::<i16>(&device, config, chunker, err_tx),
        SampleFormat::I32 => build_stream::<i32>(&device, config, chunker, err_tx),
        SampleFormat::U16 => build_stream::<u16>(&device, config, chunker, err_tx),
        SampleFormat::I8 => build_stream::<i8>(&device, config, chunker, err_tx),
        SampleFormat::U8 => build_stream::<u8>(&device, config, chunker, err_tx),
        SampleFormat::F64 => build_stream::<f64>(&device, config, chunker, err_tx),
        other => bail!("unsupported sample format {other}"),
    }?;
    stream.play()?;

    log::info!(
        "Starting {} capture (device={}, {}Hz{})",
        super::Backend::NATIVE,
        cfg.device,
        cfg.sample_rate,
        if config.sample_rate == target_rate {
            String::new()
        } else {
            format!(", resampled from {}Hz", config.sample_rate)
        }
    );
    Ok(stream)
}

/// Owns the (non-`Send`) stream on a dedicated thread and reconnects after failures.
fn capture_thread(cfg: AudioConfig, stop: StopFlag, closed: StopFlag, tx: SyncSender<Vec<f32>>) {
    let done = || stop.is_set() || closed.is_set();
    let mut delay = cfg.reconnect_delay;

    while !done() {
        let (err_tx, err_rx) = mpsc::channel::<String>();
        let failure = match start_stream(&cfg, tx.clone(), err_tx) {
            Ok(stream) => {
                delay = cfg.reconnect_delay;
                let failure = loop {
                    if stop.wait(Duration::from_millis(200)) || closed.is_set() {
                        break None;
                    }
                    if let Ok(message) = err_rx.try_recv() {
                        break Some(message);
                    }
                };
                drop(stream);
                failure
            }
            Err(err) => Some(format!("{err:#}")),
        };

        let Some(message) = failure else { break };
        if done() {
            break;
        }
        log::warn!("{HOST} stream error ({message}); reconnecting in {delay:.1}s...");
        stop.wait(Duration::from_secs_f64(delay));
        delay = (delay * 1.5).min(10.0);
    }
}

struct CpalCapture {
    rx: mpsc::Receiver<Vec<f32>>,
    stop: StopFlag,
    closed: StopFlag,
}

impl Iterator for CpalCapture {
    type Item = Vec<f32>;

    fn next(&mut self) -> Option<Vec<f32>> {
        loop {
            if self.stop.is_set() {
                return None;
            }
            match self.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(chunk) => return Some(chunk),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

impl Drop for CpalCapture {
    fn drop(&mut self) {
        self.closed.set();
    }
}

/// Open a resilient cpal microphone stream yielding mono float32 chunks.
pub fn open(cfg: &AudioConfig, stop: StopFlag) -> AudioChunks {
    let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(64);
    let closed = StopFlag::new();

    let thread_cfg = cfg.clone();
    let thread_stop = stop.clone();
    let thread_closed = closed.clone();
    let spawned = std::thread::Builder::new()
        .name("hc-native-capture".to_string())
        .spawn(move || capture_thread(thread_cfg, thread_stop, thread_closed, tx));
    if let Err(err) = spawned {
        log::error!("Failed to start {HOST} capture thread: {err}");
    }

    Box::new(CpalCapture { rx, stop, closed })
}
