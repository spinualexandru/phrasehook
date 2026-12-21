//! Core wake word detection engine: Silero VAD pre-roll gating + sherpa-onnx KWS.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow};
use sherpa_onnx::{
    KeywordSpotter, KeywordSpotterConfig, OnlineStream, SileroVadModelConfig, VadModelConfig,
    VoiceActivityDetector,
};

use crate::config::{AppConfig, CompiledTrigger, CompiledVariant, expand_config_phrases};
use crate::models::{ResolvedKwsModel, ensure_kws_model, ensure_silero_vad};
use crate::tokenizer::{KeywordTokenizer, TokenizedKeyword};

const NEVER_FIRED: f64 = -1e9;

/// Emitted when a wake word variant matches.
#[derive(Debug, Clone)]
pub struct DetectionEvent {
    pub trigger: Arc<CompiledTrigger>,
    pub variant: Arc<CompiledVariant>,
    /// Seconds of audio processed when the keyword fired.
    pub audio_time: f64,
    /// Wall-clock detection time (Unix seconds).
    pub detected_at: f64,
    pub tokens: Vec<String>,
    /// True when the match fell inside a cooldown window and must not run actions.
    pub suppressed: bool,
}

pub fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

struct Spotter {
    // Declared before `kws` so the stream is destroyed first.
    stream: OnlineStream,
    kws: KeywordSpotter,
}

// ONNX Runtime can start a new environment before the last one's default logger
// has been destroyed. Both sherpa models share that process-wide environment.
fn lock_model_lifecycle() -> MutexGuard<'static, ()> {
    static LIFECYCLE: Mutex<()> = Mutex::new(());
    LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
struct NativeModels {
    spotter: Option<Spotter>,
    vad: Option<VoiceActivityDetector>,
}

impl Drop for NativeModels {
    fn drop(&mut self) {
        let _guard = lock_model_lifecycle();
        // Run both native destructors before the guard drops, including on partial startup.
        drop(self.spotter.take());
        drop(self.vad.take());
    }
}

/// Streaming open-vocabulary wake word spotter with optional Silero VAD gating.
pub struct WakeWordEngine {
    pub config: AppConfig,
    pub kws_model: ResolvedKwsModel,
    pub triggers: Vec<Arc<CompiledTrigger>>,
    pub compiled_keywords: Vec<TokenizedKeyword>,
    pub warnings: Vec<String>,

    sample_rate: i32,
    variant_by_id: HashMap<String, Arc<CompiledVariant>>,
    models: NativeModels,

    // Optional Silero VAD pre-gating
    vad_window_size: usize,
    vad_pending: Vec<f32>,
    pre_roll: VecDeque<Vec<f32>>,
    pre_roll_samples: usize,
    pre_roll_max_samples: usize,
    hangover_max_samples: usize,
    vad_active: bool,
    silence_samples: usize,

    // Audio clock (samples of audio processed) used for deterministic cooldowns
    total_samples: u64,
    last_global_fire: f64,
    last_trigger_fire: HashMap<String, f64>,
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl WakeWordEngine {
    pub fn new(config: &AppConfig, models_dir: Option<&Path>, auto_download: bool) -> Result<Self> {
        // sherpa-onnx takes the sample rate as i32; config validation keeps it in range.
        let sample_rate = i32::try_from(config.audio.sample_rate)
            .map_err(|_| anyhow!("audio.sample_rate is out of range"))?;

        let kws_model = ensure_kws_model(
            &config.engine.model,
            config.engine.precision,
            models_dir,
            auto_download,
            None,
        )?;

        let (triggers, raw_variants) = expand_config_phrases(config);
        let tokenizer = KeywordTokenizer::new(&kws_model)?;
        let (compiled_keywords, warnings) = tokenizer.compile_variants(&raw_variants);
        let variant_by_id = compiled_keywords
            .iter()
            .map(|item| (item.variant.keyword_id.clone(), Arc::clone(&item.variant)))
            .collect();

        let mut models = NativeModels::default();
        if compiled_keywords.is_empty() {
            log::warn!("No enabled/valid wake phrases configured; engine is idle.");
        } else {
            let mut kws_cfg = KeywordSpotterConfig::default();
            kws_cfg.feat_config.sample_rate = sample_rate;
            kws_cfg.feat_config.feature_dim = 80;
            kws_cfg.model_config.transducer.encoder = Some(path_str(&kws_model.encoder));
            kws_cfg.model_config.transducer.decoder = Some(path_str(&kws_model.decoder));
            kws_cfg.model_config.transducer.joiner = Some(path_str(&kws_model.joiner));
            kws_cfg.model_config.tokens = Some(path_str(&kws_model.tokens));
            kws_cfg.model_config.num_threads = config.engine.num_threads;
            kws_cfg.model_config.provider = Some(config.engine.provider.clone());
            kws_cfg.max_active_paths = config.engine.max_active_paths;
            kws_cfg.num_trailing_blanks = config.engine.num_trailing_blanks;
            kws_cfg.keywords_score = config.engine.keywords_score as f32;
            kws_cfg.keywords_threshold = config.engine.keywords_threshold as f32;
            kws_cfg.keywords_buf = Some(KeywordTokenizer::keywords_text(&compiled_keywords));

            let _guard = lock_model_lifecycle();
            let kws = KeywordSpotter::create(&kws_cfg).ok_or_else(|| {
                anyhow!(
                    "Failed to initialize the sherpa-onnx keyword spotter for model '{}' ({}).",
                    kws_model.name,
                    kws_model.model_dir.display()
                )
            })?;
            let stream = kws.create_stream();
            models.spotter = Some(Spotter { stream, kws });
        }

        let vad_window_size = 512usize;
        if config.vad.enabled {
            let vad_model_path = ensure_silero_vad(models_dir, auto_download, None)?;
            let vad_cfg = VadModelConfig {
                silero_vad: SileroVadModelConfig {
                    model: Some(path_str(&vad_model_path)),
                    threshold: config.vad.threshold as f32,
                    min_silence_duration: config.vad.min_silence_duration as f32,
                    min_speech_duration: config.vad.min_speech_duration as f32,
                    window_size: vad_window_size as i32,
                    max_speech_duration: 15.0,
                },
                sample_rate,
                num_threads: config.vad.num_threads,
                provider: Some(config.engine.provider.clone()),
                ..Default::default()
            };
            let _guard = lock_model_lifecycle();
            models.vad = Some(
                VoiceActivityDetector::create(&vad_cfg, 20.0).ok_or_else(|| {
                    anyhow!(
                        "Failed to initialize Silero VAD from {}.",
                        vad_model_path.display()
                    )
                })?,
            );
        }

        let ms_to_samples = |ms: i32| (i64::from(sample_rate) * i64::from(ms) / 1000) as usize;

        Ok(Self {
            config: config.clone(),
            kws_model,
            triggers,
            compiled_keywords,
            warnings,
            sample_rate,
            variant_by_id,
            models,
            vad_window_size,
            vad_pending: Vec::new(),
            pre_roll: VecDeque::new(),
            pre_roll_samples: 0,
            pre_roll_max_samples: ms_to_samples(config.vad.pre_roll_ms),
            hangover_max_samples: ms_to_samples(config.vad.hangover_ms),
            vad_active: false,
            silence_samples: 0,
            total_samples: 0,
            last_global_fire: NEVER_FIRED,
            last_trigger_fire: HashMap::new(),
        })
    }

    pub fn is_speech_active(&self) -> bool {
        if self.models.vad.is_some() {
            self.vad_active
        } else {
            true
        }
    }

    pub fn audio_time(&self) -> f64 {
        self.total_samples as f64 / f64::from(self.sample_rate)
    }

    /// Reset streaming KWS and VAD buffers.
    pub fn reset(&mut self) {
        if let Some(spotter) = &self.models.spotter {
            spotter.kws.reset(&spotter.stream);
        }
        if let Some(vad) = &self.models.vad {
            vad.reset();
        }
        self.vad_pending.clear();
        self.pre_roll.clear();
        self.pre_roll_samples = 0;
        self.vad_active = false;
        self.silence_samples = 0;
    }

    fn push_pre_roll(&mut self, chunk: &[f32]) {
        if self.pre_roll_max_samples == 0 {
            return;
        }
        self.pre_roll.push_back(chunk.to_vec());
        self.pre_roll_samples += chunk.len();
        while let Some(front) = self.pre_roll.front() {
            if self.pre_roll_samples - front.len() < self.pre_roll_max_samples {
                break;
            }
            self.pre_roll_samples -= front.len();
            self.pre_roll.pop_front();
        }
    }

    fn drain_pre_roll(&mut self) -> Option<Vec<f32>> {
        if self.pre_roll.is_empty() {
            return None;
        }
        let combined: Vec<f32> = self.pre_roll.drain(..).flatten().collect();
        self.pre_roll_samples = 0;
        Some(combined)
    }

    fn decode_kws(&mut self, events: &mut Vec<DetectionEvent>) {
        let Some(spotter) = &self.models.spotter else {
            return;
        };

        while spotter.kws.is_ready(&spotter.stream) {
            spotter.kws.decode(&spotter.stream);
            let Some(result) = spotter.kws.get_result(&spotter.stream) else {
                continue;
            };
            let keyword = result.keyword.trim();
            if keyword.is_empty() {
                continue;
            }
            spotter.kws.reset(&spotter.stream);

            let Some(variant) = self.variant_by_id.get(keyword) else {
                log::debug!("Unknown keyword result tag from KWS: {keyword:?}");
                continue;
            };

            let now_audio = self.total_samples as f64 / f64::from(self.sample_rate);
            let trigger = &variant.trigger;
            let last_trigger = self
                .last_trigger_fire
                .get(&trigger.trigger_id)
                .copied()
                .unwrap_or(NEVER_FIRED);
            let suppressed = (now_audio - last_trigger) < trigger.cooldown
                || (now_audio - self.last_global_fire) < self.config.engine.global_cooldown;
            if !suppressed {
                self.last_trigger_fire
                    .insert(trigger.trigger_id.clone(), now_audio);
                self.last_global_fire = now_audio;
            }

            events.push(DetectionEvent {
                trigger: Arc::clone(trigger),
                variant: Arc::clone(variant),
                audio_time: now_audio,
                detected_at: unix_now(),
                tokens: result.tokens_arr,
                suppressed,
            });
        }
    }

    fn feed_kws(&mut self, samples: &[f32], events: &mut Vec<DetectionEvent>) {
        let Some(spotter) = &self.models.spotter else {
            return;
        };
        if samples.is_empty() {
            return;
        }
        spotter.stream.accept_waveform(self.sample_rate, samples);
        self.decode_kws(events);
    }

    fn reset_kws_stream(&self) {
        if let Some(spotter) = &self.models.spotter {
            spotter.kws.reset(&spotter.stream);
        }
    }

    /// Feed a mono float32 audio chunk and return any wake word detections.
    pub fn process_chunk(&mut self, samples: &[f32]) -> Vec<DetectionEvent> {
        let mut events = Vec::new();
        if samples.is_empty() {
            return events;
        }

        if self.models.vad.is_none() {
            self.total_samples += samples.len() as u64;
            self.feed_kws(samples, &mut events);
            return events;
        }

        // Combine with any leftover samples smaller than Silero's 512-sample window
        let mut work = std::mem::take(&mut self.vad_pending);
        work.extend_from_slice(samples);

        let ws = self.vad_window_size;
        let mut offset = 0;

        while offset + ws <= work.len() {
            let window = &work[offset..offset + ws];
            offset += ws;
            self.total_samples += ws as u64;

            let speaking = {
                let Some(vad) = &self.models.vad else { break };
                vad.accept_waveform(window);
                // Drain accumulated segments so the VAD ring buffer never grows unbounded
                while !vad.is_empty() {
                    vad.pop();
                }
                vad.detected()
            };

            if speaking {
                self.silence_samples = 0;
                if !self.vad_active {
                    self.vad_active = true;
                    if let Some(pre) = self.drain_pre_roll() {
                        self.feed_kws(&pre, &mut events);
                    }
                }
                self.feed_kws(window, &mut events);
            } else if self.vad_active {
                self.feed_kws(window, &mut events);
                self.silence_samples += ws;
                if self.silence_samples >= self.hangover_max_samples {
                    // Flush short silence tail so end-of-phrase words finalize
                    let tail = vec![0.0f32; (0.25 * f64::from(self.sample_rate)) as usize];
                    self.feed_kws(&tail, &mut events);
                    self.reset_kws_stream();
                    self.vad_active = false;
                    self.silence_samples = 0;
                }
            } else {
                self.push_pre_roll(window);
            }
        }

        work.drain(..offset);
        self.vad_pending = work;
        events
    }

    /// Finalize decoding at end-of-stream (for WAV file processing).
    pub fn flush(&mut self) -> Vec<DetectionEvent> {
        let mut events = Vec::new();
        if self.models.spotter.is_none() {
            return events;
        }

        if !self.vad_pending.is_empty() {
            let pending = std::mem::take(&mut self.vad_pending);
            self.total_samples += pending.len() as u64;
            if self.models.vad.is_none() || self.vad_active {
                self.feed_kws(&pending, &mut events);
            }
        }

        if self.models.vad.is_none() || self.vad_active {
            let tail = vec![0.0f32; (0.66 * f64::from(self.sample_rate)) as usize];
            if let Some(spotter) = &self.models.spotter {
                spotter.stream.accept_waveform(self.sample_rate, &tail);
                spotter.stream.input_finished();
            }
            self.decode_kws(&mut events);
            if let Some(spotter) = &mut self.models.spotter {
                spotter.stream = spotter.kws.create_stream();
            }
            self.vad_active = false;
            self.silence_samples = 0;
        }
        events
    }
}
