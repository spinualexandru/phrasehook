//! The config file schema and its validation.

use std::collections::BTreeMap;
use std::fmt;

use anyhow::{Result, bail};
use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, Visitor};
use serde_json::Value;

use super::action::{ActionConfig, de_actions};
use super::expand::{ACTION_VARS, template_vars};

/// Free-form template variables (`vars` tables).
pub type Vars = BTreeMap<String, Value>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Precision {
    Int8,
    Fp32,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct EngineConfig {
    /// Model preset ('gigaspeech-en', 'zh-en') or path to a local sherpa-onnx KWS model directory.
    pub model: String,
    /// Quantization preference ('int8' uses low-CPU int8 encoder/joiner + fp32 decoder).
    pub precision: Precision,
    pub num_threads: i32,
    pub max_active_paths: i32,
    /// Default token boosting score for keywords (higher = easier to trigger).
    pub keywords_score: f64,
    /// Default acoustic confidence threshold (0.0-1.0, lower = more sensitive).
    pub keywords_threshold: f64,
    /// Trailing blanks required after a keyword; increase if keywords share prefixes.
    pub num_trailing_blanks: i32,
    pub provider: String,
    /// Default per-phrase cooldown in seconds.
    pub cooldown: f64,
    /// Short global debounce window in seconds across all phrases.
    pub global_cooldown: f64,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            model: "gigaspeech-en".to_string(),
            precision: Precision::Int8,
            // Each of the three transducer sessions can keep its own workers spinning
            // between chunks. One thread runs inference on the calling thread alone.
            num_threads: 1,
            max_active_paths: 4,
            keywords_score: 1.5,
            keywords_threshold: 0.25,
            num_trailing_blanks: 1,
            provider: "cpu".to_string(),
            cooldown: 2.0,
            global_cooldown: 0.5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct VadConfig {
    /// Gate KWS decoding with Silero VAD so idle CPU usage stays near zero.
    pub enabled: bool,
    pub threshold: f64,
    pub min_silence_duration: f64,
    pub min_speech_duration: f64,
    /// Audio buffered before speech onset so the start of a wake word is never clipped.
    pub pre_roll_ms: i32,
    /// Continue feeding KWS for this long after speech ends.
    pub hangover_ms: i32,
    pub num_threads: i32,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold: 0.45,
            min_silence_duration: 0.25,
            min_speech_duration: 0.1,
            pre_roll_ms: 400,
            hangover_ms: 800,
            num_threads: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioBackendPref {
    Auto,
    Pipewire,
    Pulse,
    Alsa,
    /// Windows Audio Session API, the Windows capture path.
    Wasapi,
}

impl AudioBackendPref {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Pipewire => "pipewire",
            Self::Pulse => "pulse",
            Self::Alsa => "alsa",
            Self::Wasapi => "wasapi",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AudioConfig {
    /// Audio capture backend ('auto' prefers PipeWire -> PulseAudio -> ALSA on Linux, and is
    /// WASAPI on Windows).
    pub backend: AudioBackendPref,
    /// Audio input source name/serial, or 'default' to follow the system default mic.
    pub device: String,
    pub sample_rate: u32,
    pub chunk_ms: u32,
    pub reconnect_delay: f64,
}

impl AudioConfig {
    /// Number of samples in one capture chunk.
    pub fn chunk_samples(&self) -> usize {
        (self.sample_rate as usize * self.chunk_ms as usize / 1000).max(1)
    }
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            backend: AudioBackendPref::Auto,
            device: "default".to_string(),
            sample_rate: 16000,
            chunk_ms: 64,
            reconnect_delay: 1.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FeedbackConfig {
    /// Sound played on every match: a built-in tone ("chime", "ding", "pop") or an audio
    /// file path. Omit for silence.
    pub sound: Option<String>,
    /// Send a desktop notification on every match.
    pub notify: bool,
}

/// One name an agent answers to, with the other ways it may be heard.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct NameConfig {
    pub name: String,
    #[serde(default)]
    pub may_sound_like: Vec<String>,
}

impl<'de> Deserialize<'de> for NameConfig {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = NameConfig;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a name string or a name table")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(NameConfig {
                    name: v.to_string(),
                    ..Default::default()
                })
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                NameConfig::deserialize(de::value::MapAccessDeserializer::new(map))
            }
        }
        d.deserialize_any(V)
    }
}

/// The agent: the names it answers to, which `{{name}}` stands for in a phrase.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AgentConfig {
    pub names: Vec<NameConfig>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            names: vec![NameConfig {
                name: "Computer".to_string(),
                ..Default::default()
            }],
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhraseRuleConfig {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub phrase: Option<String>,
    #[serde(default)]
    pub phrases: Vec<String>,
    #[serde(default)]
    pub may_sound_like: Vec<String>,
    #[serde(default, deserialize_with = "de_actions")]
    pub actions: Vec<ActionConfig>,
    #[serde(default)]
    pub boost: Option<f64>,
    #[serde(default)]
    pub threshold: Option<f64>,
    #[serde(default)]
    pub cooldown: Option<f64>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl PhraseRuleConfig {
    /// The rule's phrase templates, `phrase` first, borrowed.
    pub fn templates(&self) -> impl Iterator<Item = &str> {
        let phrase = self.phrase.as_deref().filter(|p| !p.is_empty());
        phrase
            .into_iter()
            .chain(self.phrases.iter().map(String::as_str))
    }

    pub fn all_templates(&self) -> Vec<String> {
        self.templates().map(str::to_owned).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AppConfig {
    pub engine: EngineConfig,
    pub vad: VadConfig,
    pub audio: AudioConfig,
    pub feedback: FeedbackConfig,
    pub agent: AgentConfig,
    pub phrases: Vec<PhraseRuleConfig>,
    pub vars: Vars,
}

fn check_range<T: PartialOrd + fmt::Display>(field: &str, value: T, min: T, max: T) -> Result<()> {
    if value < min || value > max {
        bail!("{field} must be between {min} and {max} (got {value}).");
    }
    Ok(())
}

fn check_min(field: &str, value: f64, min: f64) -> Result<()> {
    if value.is_nan() || value < min {
        bail!("{field} must be at least {min} (got {value}).");
    }
    Ok(())
}

impl AppConfig {
    /// Validate value ranges and cross-field rules that the type system can't express.
    pub fn validate(&self) -> Result<()> {
        let e = &self.engine;
        check_range("engine.num_threads", e.num_threads, 1, 32)?;
        check_range("engine.max_active_paths", e.max_active_paths, 1, 32)?;
        check_range("engine.keywords_threshold", e.keywords_threshold, 0.0, 1.0)?;
        check_range("engine.num_trailing_blanks", e.num_trailing_blanks, 0, 32)?;
        check_min("engine.cooldown", e.cooldown, 0.0)?;
        check_min("engine.global_cooldown", e.global_cooldown, 0.0)?;

        let v = &self.vad;
        check_range("vad.threshold", v.threshold, 0.0, 1.0)?;
        check_range(
            "vad.min_silence_duration",
            v.min_silence_duration,
            0.05,
            5.0,
        )?;
        check_range("vad.min_speech_duration", v.min_speech_duration, 0.02, 2.0)?;
        check_range("vad.pre_roll_ms", v.pre_roll_ms, 0, 3000)?;
        check_range("vad.hangover_ms", v.hangover_ms, 100, 5000)?;
        check_range("vad.num_threads", v.num_threads, 1, 8)?;

        let a = &self.audio;
        check_range("audio.sample_rate", a.sample_rate, 8000, 48000)?;
        check_range("audio.chunk_ms", a.chunk_ms, 16, 500)?;
        check_range("audio.reconnect_delay", a.reconnect_delay, 0.1, 60.0)?;

        if self.feedback.sound.as_deref() == Some("") {
            bail!("feedback.sound must not be empty (remove it to disable the sound).");
        }

        for (i, name) in self.agent.names.iter().enumerate() {
            if name.name.trim().is_empty() {
                bail!("agent.names[{i}] must not be empty.");
            }
        }

        for (i, rule) in self.phrases.iter().enumerate() {
            if rule.all_templates().is_empty() {
                bail!("phrases[{i}]: Phrase rule requires 'phrase' or non-empty 'phrases'.");
            }
            let templates = rule
                .templates()
                .chain(rule.may_sound_like.iter().map(String::as_str));
            if let Some(var) = templates
                .flat_map(template_vars)
                .find(|v| ACTION_VARS.contains(v))
            {
                bail!(
                    "phrases[{i}]: {{{{{var}}}}} is filled in only for actions; a phrase can use {{{{name}}}} and your own vars."
                );
            }
            if self.agent.names.is_empty()
                && rule
                    .templates()
                    .flat_map(template_vars)
                    .any(|v| v == "name")
            {
                bail!("phrases[{i}] uses {{{{name}}}}, but `agent.names` is empty.");
            }
            if let Some(threshold) = rule.threshold {
                check_range(&format!("phrases[{i}].threshold"), threshold, 0.0, 1.0)?;
            }
            if let Some(cooldown) = rule.cooldown {
                check_min(&format!("phrases[{i}].cooldown"), cooldown, 0.0)?;
            }
        }
        Ok(())
    }

    /// Build and validate a config from an in-memory JSON value.
    pub fn from_json_value(value: Value) -> Result<Self> {
        let cfg: AppConfig = serde_json::from_value(value)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn from_toml_str(text: &str) -> Result<Self> {
        let cfg: AppConfig = toml::from_str(text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn from_json_str(text: &str) -> Result<Self> {
        let cfg: AppConfig = serde_json::from_str(text)?;
        cfg.validate()?;
        Ok(cfg)
    }
}
