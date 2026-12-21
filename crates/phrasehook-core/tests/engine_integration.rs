//! End-to-end integration tests with real sherpa-onnx KWS + Silero VAD ONNX models.
//!
//! The models (~17 MB) are downloaded into the regular phrasehook data directory on
//! first run, exactly like the application does.

use phrasehook_core::audio::read_wav_mono_float32;
use phrasehook_core::config::{AppConfig, Precision, expand_config_phrases};
use phrasehook_core::engine::{DetectionEvent, WakeWordEngine};
use phrasehook_core::models::{ResolvedKwsModel, ensure_kws_model, ensure_silero_vad};
use phrasehook_core::tokenizer::KeywordTokenizer;
use serde_json::json;

fn downloaded_models() -> ResolvedKwsModel {
    let kws = ensure_kws_model("gigaspeech-en", Precision::Int8, None, true, None).unwrap();
    ensure_silero_vad(None, true, None).unwrap();
    kws
}

fn matched(events: &[DetectionEvent]) -> Vec<&str> {
    events
        .iter()
        .filter(|e| !e.suppressed)
        .map(|e| e.trigger.canonical_phrase.as_str())
        .collect()
}

fn run_wav(engine: &mut WakeWordEngine, samples: &[f32], chunk_size: usize) -> Vec<DetectionEvent> {
    let mut events = Vec::new();
    for chunk in samples.chunks(chunk_size) {
        events.extend(engine.process_chunk(chunk));
    }
    events.extend(engine.flush());
    events
}

#[test]
fn bpe_tokenizer_handles_user_phonetic_aliases() {
    let kws_model = downloaded_models();
    let cfg = AppConfig::from_json_value(json!({
        "agent": {
            "names": [
                {"name": "Orchestrator", "may_sound_like": ["Orchestractor", "Or ke' strator"]},
                {"name": "Newton", "may_sound_like": ["Newtown", "Newawn"]},
            ],
        },
        "phrases": [
            {"phrase": "Hey, {{name}}", "actions": ["echo hey"]},
            {"phrase": "Bye, {{name}}", "actions": ["echo bye"]},
        ],
    }))
    .unwrap();
    let (_, variants) = expand_config_phrases(&cfg);
    let tokenizer = KeywordTokenizer::new(&kws_model).unwrap();
    let (compiled, warnings) = tokenizer.compile_variants(&variants);

    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(compiled.len(), 12);
    assert_eq!(variants.len(), 12);
    assert!(compiled.iter().all(|c| c.tokens.len() >= 2));
    assert!(
        compiled
            .iter()
            .all(|c| c.line.ends_with(&format!("@{}", c.variant.keyword_id)))
    );
    // Pinned token lines for the gigaspeech-en vocabulary.
    assert_eq!(compiled[0].line, "▁HE Y ▁OR CH EST RA T OR @kw_0");
    assert_eq!(compiled[1].line, "▁HE Y ▁OR CH EST R ACT OR @kw_1");
    assert_eq!(compiled[2].line, "▁HE Y ▁OR ▁K E ' ▁ST RA T OR @kw_2");
    assert_eq!(compiled[2].normalized_text, "HEY OR KE' STRATOR");
    assert_eq!(compiled[11].line, "▁BY E ▁NEW A W N @kw_11");
}

#[test]
fn keyword_lines_carry_boost_and_threshold_and_dedupe() {
    let kws_model = downloaded_models();
    let cfg = AppConfig::from_json_value(json!({
        "agent": {"names": ["Newton"]},
        "phrases": [
            {"phrase": "Hey {{name}}", "boost": 2.0, "threshold": 0.35, "actions": ["echo a"]},
            // Same acoustic tokens as the rule above -> warned about and dropped.
            {"phrase": "hey, newton!", "actions": ["echo b"]},
            // Not representable by the model vocabulary -> skipped with a warning.
            {"phrase": "Привет", "actions": ["echo c"]},
        ],
    }))
    .unwrap();
    let (_, variants) = expand_config_phrases(&cfg);
    let tokenizer = KeywordTokenizer::new(&kws_model).unwrap();
    let (compiled, warnings) = tokenizer.compile_variants(&variants);

    assert_eq!(compiled.len(), 1);
    assert_eq!(compiled[0].line, "▁HE Y ▁NEW T ON :2 #0.35 @kw_0");
    assert_eq!(
        warnings,
        [
            "Duplicate acoustic tokens for \"hey, newton!\" (already mapped to \"Hey Newton\"); keeping first.",
            "Skipping variant \"Привет\": Could not tokenize \"Привет\" cleanly (unknown tokens: [\"ПРИВЕТ\"]).",
        ]
    );
}

fn real_kws_and_silero_vad_on_speech_wavs(vad_enabled: bool) {
    let kws_model = downloaded_models();
    let test_wavs = kws_model.model_dir.join("test_wavs");
    assert!(test_wavs.join("0.wav").is_file());
    assert!(test_wavs.join("1.wav").is_file());

    let cfg = AppConfig::from_json_value(json!({
        "engine": {
            "model": "gigaspeech-en",
            "precision": "int8",
            "keywords_score": 1.5,
            "keywords_threshold": 0.25,
            "cooldown": 0.5,
        },
        "vad": {
            "enabled": vad_enabled,
            "threshold": 0.4,
            "pre_roll_ms": 400,
            "hangover_ms": 800,
        },
        "phrases": [
            {"phrase": "Light up", "actions": ["echo light"]},
            {"phrase": "Lovely child", "actions": ["echo child"]},
            {"phrase": "Forever", "actions": ["echo forever"]},
        ],
    }))
    .unwrap();

    let mut engine = WakeWordEngine::new(&cfg, None, true).unwrap();

    // 0.wav contains "...THE YELLOW LAMPS WOULD LIGHT UP HERE AND THERE..."
    let (audio0, sr0) = read_wav_mono_float32(&test_wavs.join("0.wav"), 16000).unwrap();
    let chunk_size = (f64::from(sr0) * 0.064) as usize;
    let events0 = run_wav(&mut engine, &audio0, chunk_size);
    assert_eq!(matched(&events0), ["Light up"]);
    // Detection lands shortly after the phrase is spoken (~3.5 s into the clip).
    assert!(
        (3.0..4.5).contains(&events0[0].audio_time),
        "{}",
        events0[0].audio_time
    );
    assert!(!events0[0].tokens.is_empty());

    engine.reset();

    // 1.wav contains "...A LOVELY CHILD... FOR EVER..."
    let (audio1, _) = read_wav_mono_float32(&test_wavs.join("1.wav"), 16000).unwrap();
    let events1 = run_wav(&mut engine, &audio1, chunk_size);
    assert_eq!(matched(&events1), ["Lovely child", "Forever"]);
}

#[test]
fn real_kws_on_speech_wavs_without_vad() {
    real_kws_and_silero_vad_on_speech_wavs(false);
}

#[test]
fn real_kws_on_speech_wavs_with_silero_vad() {
    real_kws_and_silero_vad_on_speech_wavs(true);
}

#[test]
fn cooldown_suppresses_repeat_detections() {
    let kws_model = downloaded_models();
    let wav = kws_model.model_dir.join("test_wavs").join("0.wav");
    let (audio, sr) = read_wav_mono_float32(&wav, 16000).unwrap();
    let chunk_size = (f64::from(sr) * 0.064) as usize;

    let cfg = AppConfig::from_json_value(json!({
        "engine": {"cooldown": 60.0},
        "vad": {"enabled": false},
        "phrases": [{"phrase": "Light up", "actions": ["echo light"]}],
    }))
    .unwrap();
    let mut engine = WakeWordEngine::new(&cfg, None, true).unwrap();

    // Same clip twice on one audio clock: the second hit is inside the 60 s cooldown.
    let first = run_wav(&mut engine, &audio, chunk_size);
    let second = run_wav(&mut engine, &audio, chunk_size);
    assert_eq!(first.iter().filter(|e| !e.suppressed).count(), 1);
    assert_eq!(second.len(), 1);
    assert!(second[0].suppressed);
}

#[test]
fn silero_vad_stays_idle_on_silence() {
    downloaded_models();
    let cfg = AppConfig::from_json_value(json!({
        "vad": {"enabled": true, "threshold": 0.45},
        "phrases": [{"phrase": "Hey computer", "actions": ["echo hi"]}],
    }))
    .unwrap();
    let mut engine = WakeWordEngine::new(&cfg, None, true).unwrap();

    let silence = vec![0.0f32; 16000 * 2];
    let mut events = Vec::new();
    for chunk in silence.chunks(1024) {
        events.extend(engine.process_chunk(chunk));
    }
    assert!(events.is_empty());
    assert!(!engine.is_speech_active());
}

#[test]
fn engines_can_start_and_stop_concurrently() {
    downloaded_models();
    let start = std::sync::Barrier::new(3);
    std::thread::scope(|scope| {
        for (keywords, vad) in [(true, false), (false, true), (true, true)] {
            let start = &start;
            scope.spawn(move || {
                start.wait();
                let cfg = AppConfig::from_json_value(json!({
                    "vad": {"enabled": vad},
                    "phrases": [{"phrase": "Hey computer", "enabled": keywords}],
                }))
                .unwrap();
                for _ in 0..2 {
                    let mut engine = WakeWordEngine::new(&cfg, None, false).unwrap();
                    assert_eq!(!engine.compiled_keywords.is_empty(), keywords);
                    assert!(engine.process_chunk(&[0.0; 1024]).is_empty());
                }
            });
        }
    });
}

#[test]
fn engine_without_phrases_is_idle() {
    downloaded_models();
    let cfg = AppConfig::from_json_value(json!({"vad": {"enabled": false}})).unwrap();
    let mut engine = WakeWordEngine::new(&cfg, None, true).unwrap();
    assert!(engine.triggers.is_empty());
    assert!(engine.process_chunk(&[0.0; 1024]).is_empty());
    assert!(engine.flush().is_empty());
}
