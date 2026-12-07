use phrasehook_core::config::DEFAULT_TOML_CONFIG;
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use tempfile::TempDir;

use super::*;
use crate::app::{Page, view};
use crate::phrases::Editor;
use crate::theme;

/// A window on the General page over a config file holding the starter config.
fn window() -> (Runtime<State>, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, DEFAULT_TOML_CONFIG).unwrap();
    let state = State {
        phrases: Editor::open(&path),
        ..State::demo(Page::General)
    }
    .with_settings();
    let mut rt = Runtime::new(state, view, theme::WINDOW, Env::default());
    rt.frame(0.0);
    (rt, dir)
}

fn settle(rt: &mut Runtime<State>) {
    for _ in 0..90 {
        rt.frame(1.0 / 60.0);
    }
}

/// Press `key`, scrolled into view first as a person would.
fn press(rt: &mut Runtime<State>, key: &str) {
    let target = key.to_owned();
    rt.update(move |_, tx| tx.scroll_into_view(target));
    settle(rt);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} is mounted"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn key(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
}

fn on_disk(dir: &TempDir) -> String {
    std::fs::read_to_string(dir.path().join("config.toml")).unwrap()
}

fn file(rt: &Runtime<State>) -> &ConfigFile {
    rt.state.phrases.file().expect("a loaded file")
}

#[test]
fn choosing_an_input_source_saves_it() {
    let (mut rt, dir) = window();
    press(&mut rt, "device-trigger");
    assert_eq!(rt.state.settings.open, Some(Menu::Device));
    // System default, the built-in source, then the Yeti.
    press(&mut rt, "option2");
    assert_eq!(rt.state.settings.open, None);
    let device = "alsa_input.usb-Blue_Microphones_Yeti-00.analog-stereo";
    assert_eq!(file(&rt).audio.device, device);
    assert!(on_disk(&dir).contains(&format!("device = \"{device}\"")));
}

#[test]
fn the_default_source_is_named_and_a_missing_one_is_kept() {
    let devices = demo_sources();
    let choices = device_choices(Some(&devices), "default");
    assert_eq!(
        choices[0].label,
        "System default · Built-in Audio Analog Stereo"
    );
    assert_eq!(choices.len(), 3);

    let choices = device_choices(Some(&devices), "unplugged-mic");
    assert_eq!(
        choices.last().unwrap().label,
        "unplugged-mic (not connected)"
    );
    let choices = device_choices(None, "unplugged-mic");
    assert_eq!(choices.last().unwrap().label, "unplugged-mic");
}

#[test]
fn choosing_a_model_saves_it() {
    let (mut rt, dir) = window();
    press(&mut rt, "model-trigger");
    press(&mut rt, "option1");
    assert_eq!(file(&rt).engine.model, "zh-en");
    assert!(on_disk(&dir).contains("model = \"zh-en\""));
}

#[test]
fn stepping_the_cooldown_saves_it() {
    let (mut rt, dir) = window();
    press(&mut rt, "cooldown/value/input");
    key(&mut rt, Key::Up);
    assert_eq!(file(&rt).engine.cooldown, 2.5);
    assert!(on_disk(&dir).contains("cooldown = 2.5 "));
    assert_eq!(rt.state.settings.field(Number::Cooldown).value(), Some(2.5));
}

#[test]
fn turning_voice_detection_off_saves_it_and_greys_out_its_tuning() {
    let (mut rt, dir) = window();
    press(&mut rt, "vad");
    assert!(!file(&rt).vad.enabled);
    assert!(on_disk(&dir).contains("enabled = false"));

    press(&mut rt, "advanced/trigger");
    assert!(rt.state.settings.advanced);
    // Disabled: a press doesn't focus it, and Up steps nothing.
    press(&mut rt, "pre-roll/value/input");
    key(&mut rt, Key::Up);
    assert_eq!(file(&rt).vad.pre_roll_ms, 400);

    press(&mut rt, "vad");
    assert!(file(&rt).vad.enabled);
}

#[test]
fn the_advanced_settings_open_and_save() {
    let (mut rt, dir) = window();
    assert!(rt.find("num-threads").is_none());
    press(&mut rt, "advanced/trigger");
    for number in Number::ALL {
        assert!(rt.find(number.key()).is_some(), "{} is shown", number.key());
    }
    press(&mut rt, "num-threads/value/input");
    key(&mut rt, Key::Up);
    assert_eq!(file(&rt).engine.num_threads, 3);
    press(&mut rt, "hangover/value/input");
    key(&mut rt, Key::Down);
    assert_eq!(file(&rt).vad.hangover_ms, 750);
    press(&mut rt, "keywords-threshold/value/input");
    key(&mut rt, Key::Up);
    assert_eq!(file(&rt).engine.keywords_threshold, 0.3);

    press(&mut rt, "precision-trigger");
    press(&mut rt, "option1");
    assert_eq!(file(&rt).engine.precision, Precision::Fp32);

    let text = on_disk(&dir);
    for line in [
        "num_threads = 3",
        "hangover_ms = 750 ",
        "keywords_threshold = 0.3 ",
        "precision = \"fp32\"",
    ] {
        assert!(text.contains(line), "{line} in:\n{text}");
    }
}

#[test]
fn a_setting_saved_keeps_unsaved_phrase_drafts_saveable() {
    let (mut rt, dir) = window();
    rt.update(|s, _| {
        s.phrases.add_rule();
    });
    press(&mut rt, "vad");
    assert!(rt.state.settings.error.is_none());
    assert!(rt.state.phrases.is_dirty());
    rt.update(|s, _| s.phrases.revert());
    assert!(!rt.state.phrases.is_dirty());
    assert!(on_disk(&dir).contains("enabled = false"));
}

#[test]
fn a_failed_save_says_why_and_shows_the_file_s_value_again() {
    let (mut rt, dir) = window();
    // Edited from a terminal while the window was open.
    std::fs::write(
        dir.path().join("config.toml"),
        DEFAULT_TOML_CONFIG.replace("2.0", "4.0"),
    )
    .unwrap();
    press(&mut rt, "cooldown/value/input");
    key(&mut rt, Key::Up);
    assert!(
        rt.state
            .settings
            .error
            .as_deref()
            .is_some_and(|e| e.contains("changed on disk"))
    );
    assert!(rt.find("settings-error").is_some());
    assert_eq!(rt.state.settings.field(Number::Cooldown).value(), Some(2.0));
}

#[test]
fn without_a_config_file_the_settings_say_so() {
    let dir = tempfile::tempdir().unwrap();
    let state = State {
        phrases: Editor::open(&dir.path().join("config.toml")),
        ..State::demo(Page::General)
    };
    let mut rt = Runtime::new(state, view, theme::WINDOW, Env::default());
    rt.frame(0.0);
    assert!(rt.find("settings-unavailable").is_some());
    assert!(rt.find("device-trigger").is_none());
}

#[test]
fn sources_are_listed_on_a_worker() {
    let mut settings = Settings::new(Arc::new(demo_sources));
    assert!(settings.sources.devices.is_none());
    settings.refresh();
    settings.refresh();
    settings.settle();
    assert_eq!(settings.sources.devices, Some(demo_sources()));
    assert!(!settings.poll(), "the second refresh waited for the first");
}
