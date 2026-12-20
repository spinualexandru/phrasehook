//! The General page's Audio and Engine cards: the input source to listen to, and how the wake
//! word engine listens. Each change is written to the config file as it is made, through the file
//! the Phrases page loaded, and the daemon reloads it by itself.

use std::ops::RangeInclusive;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use phrasehook_core::audio::AudioDevice;
use phrasehook_core::config::Precision;
use phrasehook_core::models::{KWS_MODEL_REGISTRY, find_kws_spec};
use rune::{El, Tx, Waker, col, rich, row, text};
use rune_kit::{Collapsible, Kit, NumberField, NumberFieldState, Select, SelectAppearance, Switch};

use crate::app::State;
use crate::config_file::{ConfigFile, Setting};

/// Lists the input sources; slow enough (a `pactl` call) to run on a worker thread.
pub type ListSources = Arc<dyn Fn() -> Vec<AudioDevice> + Send + Sync>;

/// The input sources, as last listed.
struct Sources {
    list: ListSources,
    /// `None` until the first listing lands.
    devices: Option<Vec<AudioDevice>>,
    listing: bool,
    reports: (Sender<Vec<AudioDevice>>, Receiver<Vec<AudioDevice>>),
    waker: Option<Waker>,
}

impl Sources {
    fn new(list: ListSources) -> Self {
        Self {
            list,
            devices: None,
            listing: false,
            reports: channel(),
            waker: None,
        }
    }

    /// List them again on a worker; one listing at a time.
    fn refresh(&mut self) {
        if self.listing {
            return;
        }
        self.listing = true;
        let list = self.list.clone();
        let reports = self.reports.0.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let _ = reports.send(list());
            if let Some(wake) = waker {
                wake();
            }
        });
    }

    fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(devices) = self.reports.1.try_recv() {
            changed |= self.devices.as_ref() != Some(&devices);
            self.devices = Some(devices);
            self.listing = false;
        }
        changed
    }
}

/// The settings shown as a dropdown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    Device,
    Model,
    Precision,
}

/// The settings typed as a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Number {
    Cooldown,
    NumThreads,
    KeywordsScore,
    KeywordsThreshold,
    VadThreshold,
    PreRollMs,
    HangoverMs,
}

impl Number {
    const ALL: [Number; 7] = [
        Number::Cooldown,
        Number::NumThreads,
        Number::KeywordsScore,
        Number::KeywordsThreshold,
        Number::VadThreshold,
        Number::PreRollMs,
        Number::HangoverMs,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Number::Cooldown => "cooldown",
            Number::NumThreads => "num-threads",
            Number::KeywordsScore => "keywords-score",
            Number::KeywordsThreshold => "keywords-threshold",
            Number::VadThreshold => "vad-threshold",
            Number::PreRollMs => "pre-roll",
            Number::HangoverMs => "hangover",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Number::Cooldown => "Cooldown",
            Number::NumThreads => "Threads",
            Number::KeywordsScore => "Keyword score",
            Number::KeywordsThreshold => "Keyword threshold",
            Number::VadThreshold => "Voice threshold",
            Number::PreRollMs => "Pre-roll",
            Number::HangoverMs => "Hangover",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Number::Cooldown => "How long before the same phrase can fire again.",
            Number::NumThreads => "CPU threads the wake word model runs on.",
            Number::KeywordsScore => "How much phrases are boosted. Higher triggers more easily.",
            Number::KeywordsThreshold => {
                "The confidence a match needs, 0 to 1. Lower is more sensitive."
            }
            Number::VadThreshold => "How sure voice detection must be that someone speaks, 0 to 1.",
            Number::PreRollMs => {
                "Audio kept from before speech starts, so a phrase's start isn't clipped."
            }
            Number::HangoverMs => "How long to keep listening after speech stops.",
        }
    }

    /// The values the field takes; what the daemon accepts, or a sensible cap where it sets none.
    fn range(self) -> RangeInclusive<f64> {
        match self {
            Number::Cooldown => 0.0..=600.0,
            Number::NumThreads => 1.0..=32.0,
            Number::KeywordsScore => 0.0..=10.0,
            Number::KeywordsThreshold | Number::VadThreshold => 0.0..=1.0,
            Number::PreRollMs => 0.0..=3000.0,
            Number::HangoverMs => 100.0..=5000.0,
        }
    }

    fn step(self) -> f64 {
        match self {
            Number::Cooldown => 0.5,
            Number::NumThreads => 1.0,
            Number::KeywordsScore => 0.1,
            Number::KeywordsThreshold | Number::VadThreshold => 0.05,
            Number::PreRollMs | Number::HangoverMs => 50.0,
        }
    }

    fn decimals(self) -> u8 {
        match self {
            Number::NumThreads | Number::PreRollMs | Number::HangoverMs => 0,
            Number::Cooldown | Number::KeywordsScore | Number::KeywordsThreshold => 2,
            Number::VadThreshold => 2,
        }
    }

    fn suffix(self) -> Option<&'static str> {
        match self {
            Number::Cooldown => Some("s"),
            Number::PreRollMs | Number::HangoverMs => Some("ms"),
            _ => None,
        }
    }

    /// Whether it tunes voice detection, and so does nothing while that is off.
    fn is_vad(self) -> bool {
        matches!(
            self,
            Number::VadThreshold | Number::PreRollMs | Number::HangoverMs
        )
    }

    fn of(self, file: &ConfigFile) -> f64 {
        let (e, v) = (&file.engine, &file.vad);
        match self {
            Number::Cooldown => e.cooldown,
            Number::NumThreads => e.num_threads.into(),
            Number::KeywordsScore => e.keywords_score,
            Number::KeywordsThreshold => e.keywords_threshold,
            Number::VadThreshold => v.threshold,
            Number::PreRollMs => v.pre_roll_ms.into(),
            Number::HangoverMs => v.hangover_ms.into(),
        }
    }

    /// `value` as the setting to save, rounded as the field shows it.
    fn setting(self, value: f64) -> Setting {
        let scale = 10f64.powi(self.decimals().into());
        let value = (value * scale).round() / scale;
        let whole = value as i32;
        match self {
            Number::Cooldown => Setting::Cooldown(value),
            Number::NumThreads => Setting::NumThreads(whole),
            Number::KeywordsScore => Setting::KeywordsScore(value),
            Number::KeywordsThreshold => Setting::KeywordsThreshold(value),
            Number::VadThreshold => Setting::VadThreshold(value),
            Number::PreRollMs => Setting::PreRollMs(whole),
            Number::HangoverMs => Setting::HangoverMs(whole),
        }
    }
}

pub struct Settings {
    sources: Sources,
    /// The dropdown that is open.
    pub open: Option<Menu>,
    /// Whether the Advanced section of the Engine card is open.
    pub advanced: bool,
    /// One field per `Number`, in `Number::ALL`'s order.
    fields: [NumberFieldState; Number::ALL.len()],
    /// Why the last change wasn't saved.
    pub error: Option<String>,
}

impl Settings {
    /// The settings, listing the input sources with `list` once `refresh` asks.
    pub fn new(list: ListSources) -> Self {
        Self {
            sources: Sources::new(list),
            open: None,
            advanced: false,
            fields: Default::default(),
            error: None,
        }
    }

    /// The settings with the input sources `list` gives right now, already listed.
    pub fn known(list: ListSources) -> Self {
        let mut settings = Self::new(list);
        settings.sources.devices = Some((settings.sources.list)());
        settings
    }

    pub fn set_waker(&mut self, waker: Waker) {
        self.sources.waker = Some(waker);
    }

    /// List the input sources again.
    pub fn refresh(&mut self) {
        self.sources.refresh();
    }

    /// Land a listing; say whether the page shows anything new.
    pub fn poll(&mut self) -> bool {
        self.sources.poll()
    }

    /// Wait for the listing underway and land it.
    #[cfg(test)]
    pub fn settle(&mut self) {
        let timeout = std::time::Duration::from_secs(5);
        let devices =
            (self.sources.reports.1.recv_timeout(timeout)).expect("a listing is underway");
        self.sources.devices = Some(devices);
        self.sources.listing = false;
    }

    /// Show the file's values in the number fields.
    pub fn sync(&mut self, file: Option<&ConfigFile>) {
        let Some(file) = file else { return };
        for number in Number::ALL {
            self.fields[number as usize].set_value(Some(number.of(file)));
        }
    }

    pub fn field(&self, number: Number) -> &NumberFieldState {
        &self.fields[number as usize]
    }

    fn toggle(&mut self, menu: Menu) {
        self.open = if self.open == Some(menu) {
            None
        } else {
            Some(menu)
        };
        if self.open == Some(Menu::Device) {
            // A microphone may have been plugged in since.
            self.refresh();
        }
    }
}

/// Save `setting` to the config file; a failure says why and the fields go back to the file.
pub fn set(s: &mut State, setting: Setting) {
    let Some(file) = s.phrases.file_mut() else {
        return;
    };
    s.settings.error = file.set(&setting).err().map(|err| format!("{err:#}"));
    s.settings.sync(Some(file));
}

/// An option of a dropdown: what it shows, and what the file says for it.
#[derive(Clone, Debug, PartialEq)]
struct Choice {
    label: String,
    value: String,
}

/// The options for `audio.device`: the system default, each listed source, and the configured
/// source if it isn't listed.
fn device_choices(devices: Option<&[AudioDevice]>, current: &str) -> Vec<Choice> {
    let default = devices
        .unwrap_or_default()
        .iter()
        .find(|device| device.is_default);
    let mut choices = vec![Choice {
        label: match default {
            Some(device) => format!("System default · {}", device.description),
            None => "System default".to_owned(),
        },
        value: "default".to_owned(),
    }];
    for device in devices.unwrap_or_default() {
        let taken = choices.iter().any(|c| c.label == device.description);
        choices.push(Choice {
            label: if taken {
                format!("{} · {}", device.description, device.name)
            } else {
                device.description.clone()
            },
            value: device.name.clone(),
        });
    }
    if !choices.iter().any(|c| c.value == current) {
        choices.push(Choice {
            label: match devices {
                Some(_) => format!("{current} (not connected)"),
                None => current.to_owned(),
            },
            value: current.to_owned(),
        });
    }
    choices
}

/// The options for `engine.model`: the presets, and the configured model directory if it is one.
fn model_choices(current: &str) -> Vec<Choice> {
    let preset = |name: &str| Choice {
        label: name.to_owned(),
        value: name.to_owned(),
    };
    let mut choices: Vec<Choice> = KWS_MODEL_REGISTRY.iter().map(|m| preset(m.name)).collect();
    if find_kws_spec(current).is_none() {
        choices.push(preset(current));
    }
    choices
}

fn precision_choices() -> Vec<Choice> {
    ["int8", "fp32"]
        .map(|p| Choice {
            label: p.to_owned(),
            value: p.to_owned(),
        })
        .into()
}

fn precision(value: &str) -> Precision {
    match value {
        "fp32" => Precision::Fp32,
        _ => Precision::Int8,
    }
}

/// The Audio and Engine cards, or a note when there is no config file to save them to.
pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> Vec<El> {
    let Some(file) = s.phrases.file() else {
        return vec![
            rich(
                "Audio and engine settings are saved to the config file, which can't be read. \
                 See the Phrases page.",
                Vec::new(),
            )
            .key("settings-unavailable")
            .w_full()
            .font(k.ty.small)
            .color(k.c.text_muted),
        ];
    };
    let settings = &s.settings;
    let mut cards = vec![
        audio_card(settings, file, k, layer),
        engine_card(settings, file, k, layer),
    ];
    if let Some(error) = &settings.error {
        cards.push(
            rich(error.as_str(), Vec::new())
                .key("settings-error")
                .w_full()
                .font(k.ty.small)
                .color(k.c.danger.fg),
        );
    }
    cards
}

fn audio_card(settings: &Settings, file: &ConfigFile, k: &Kit, layer: &mut Vec<El>) -> El {
    let current = &file.audio.device;
    let devices = settings.sources.devices.as_deref();
    let choices = device_choices(devices, current);
    let device = select(
        Menu::Device,
        "device",
        "Input source",
        &choices,
        current,
        settings,
        k,
        layer,
        Setting::Device,
    );
    let about = match devices {
        None => "Listing sources…",
        Some([]) if cfg!(windows) => "No sources found: is a microphone connected and enabled?",
        Some([]) => "No sources found: is PipeWire or PulseAudio running?",
        Some(_) => "The microphone to listen to.",
    };
    card("audio", "Audio", k).child(setting_row("Input source", about, device, k))
}

fn engine_card(settings: &Settings, file: &ConfigFile, k: &Kit, layer: &mut Vec<El>) -> El {
    let (engine, vad) = (&file.engine, &file.vad);
    let model = select(
        Menu::Model,
        "model",
        "Model",
        &model_choices(&engine.model),
        &engine.model,
        settings,
        k,
        layer,
        Setting::Model,
    );
    let model_about = match find_kws_spec(&engine.model) {
        Some(spec) => spec.description,
        None => "A local sherpa-onnx keyword spotting model.",
    };
    let vad_switch = Switch::new(vad.enabled)
        .label("Voice detection")
        .hide_label()
        .on_toggle(|s: &mut State| {
            let enabled = s.phrases.file().is_some_and(|f| !f.vad.enabled);
            set(s, Setting::VadEnabled(enabled));
        })
        .build(k)
        .key("vad");

    let precision = select(
        Menu::Precision,
        "precision",
        "Precision",
        &precision_choices(),
        match engine.precision {
            Precision::Int8 => "int8",
            Precision::Fp32 => "fp32",
        },
        settings,
        k,
        layer,
        |value| Setting::Precision(precision(&value)),
    );
    let tuning = [
        Number::NumThreads,
        Number::KeywordsScore,
        Number::KeywordsThreshold,
        Number::VadThreshold,
        Number::PreRollMs,
        Number::HangoverMs,
    ];
    let rows = tuning.map(|number| {
        let off = number.is_vad() && !vad.enabled;
        number_row(settings, number, off, k)
    });
    let advanced = Collapsible::new("Advanced", settings.advanced)
        .arrow_always()
        .on_toggle(|s: &mut State| s.settings.advanced = !s.settings.advanced)
        .child(
            // Spaced as the card's own rows are.
            col()
                .w_full()
                .pt(6.0)
                .gap(10.0)
                .child(setting_row(
                    "Precision",
                    "int8 uses less CPU; fp32 may be a little more accurate.",
                    precision,
                    k,
                ))
                .children(rows),
        );

    card("engine", "Engine", k)
        .child(setting_row("Model", model_about, model, k))
        .child(number_row(settings, Number::Cooldown, false, k))
        .child(setting_row(
            "Voice detection",
            "Run the model only while someone speaks, so idle CPU use stays near zero.",
            vad_switch,
            k,
        ))
        .child(advanced.build(k).key("advanced"))
}

/// A card of settings under a heading, like the background service's.
fn card(key: &'static str, title: &'static str, k: &Kit) -> El {
    col()
        .key(key)
        .role("group")
        .label(title)
        .w_full()
        .padding(12.0)
        .gap(10.0)
        .radius(12.0)
        .fill(k.c.layer_01)
        .child(
            text(title)
                .role("heading")
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        )
}

/// A setting's name and what it does, with its control at the end of the row.
fn setting_row(title: &str, about: &str, control: El, k: &Kit) -> El {
    let words = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(title).font(k.ty.ui).color(k.c.text_base))
        .child(
            rich(about, Vec::new())
                .w_full()
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    row()
        .w_full()
        .py(2.0)
        .gap(12.0)
        .center_y()
        .child(words)
        .child(control)
}

/// A number setting's row; `off` greys it out.
fn number_row(settings: &Settings, number: Number, off: bool, k: &Kit) -> El {
    let mut field = NumberField::new(settings.field(number))
        .label(number.title())
        .range(number.range())
        .step(number.step())
        .decimals(number.decimals())
        .allow_empty(false)
        .stepper(true)
        .width(Some(128.0))
        .disabled(off)
        .on_edit(move |s: &mut State| &mut s.settings.fields[number as usize])
        .on_commit(move |s: &mut State, value: Option<f64>| {
            if let Some(value) = value {
                set(s, number.setting(value));
            }
        });
    if let Some(suffix) = number.suffix() {
        field = field.suffix(suffix);
    }
    let about = if off {
        "Voice detection is off."
    } else {
        number.about()
    };
    setting_row(number.title(), about, field.build(k).key(number.key()), k)
}

/// A dropdown over `choices`, showing the one whose value is `current`; choosing one saves
/// `setting` of its value.
#[allow(clippy::too_many_arguments)]
fn select(
    menu: Menu,
    key: &'static str,
    label: &str,
    choices: &[Choice],
    current: &str,
    settings: &Settings,
    k: &Kit,
    layer: &mut Vec<El>,
    setting: fn(String) -> Setting,
) -> El {
    let labels: Vec<&str> = choices.iter().map(|c| c.label.as_str()).collect();
    let shown = choices
        .iter()
        .find(|c| c.value == current)
        .map(|c| c.label.as_str());
    let choices = choices.to_vec();
    Select::new(key, &labels)
        .label(label)
        .appearance(SelectAppearance::Field)
        .width(220.0)
        .current(shown)
        .open(settings.open == Some(menu))
        .on_toggle(move |s: &mut State| s.settings.toggle(menu))
        .on_close(|s: &mut State| s.settings.open = None)
        .on_choose(move |s: &mut State, label: &str, _: &mut Tx| {
            s.settings.open = None;
            if let Some(choice) = choices.iter().find(|c| c.label == label) {
                set(s, setting(choice.value.clone()));
            }
        })
        .build(k, layer)
}

/// The input sources the scenes and tests show, whatever the machine has.
pub fn demo_sources() -> Vec<AudioDevice> {
    let source = |name: &str, description: &str, is_default| AudioDevice {
        name: name.to_owned(),
        description: description.to_owned(),
        is_default,
        state: "SUSPENDED".to_owned(),
    };
    vec![
        source(
            "alsa_input.pci-0000_00_1f.3.analog-stereo",
            "Built-in Audio Analog Stereo",
            true,
        ),
        source(
            "alsa_input.usb-Blue_Microphones_Yeti-00.analog-stereo",
            "Yeti Stereo Microphone",
            false,
        ),
    ]
}

#[cfg(test)]
mod tests;
