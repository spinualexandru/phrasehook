//! Reference tests: the built-in SentencePiece encoder and keyword tokenizer must
//! reproduce the output of the upstream SentencePiece library (the one the model was
//! trained with) for the default `gigaspeech-en` model.
//!
//! Fixtures live in `tests/data/*.jsonl`.

use std::path::PathBuf;

use phrasehook_core::config::Precision;
use phrasehook_core::models::ensure_kws_model;
use phrasehook_core::sentencepiece::SentencePieceModel;
use phrasehook_core::tokenizer::KeywordTokenizer;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

fn fixture(name: &str) -> Vec<Value> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("valid fixture line"))
        .collect()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .expect("array")
        .iter()
        .map(|v| v.as_str().expect("string").to_string())
        .collect()
}

#[test]
fn sentencepiece_pieces_match_reference() {
    let sp_path = ensure_kws_model("gigaspeech-en", Precision::Int8, None, true, None)
        .unwrap()
        .bpe_model
        .unwrap();
    let sp = SentencePieceModel::load(&sp_path).unwrap();

    let cases = fixture("sp_cases.jsonl");
    assert!(!cases.is_empty());
    let mut mismatches = Vec::new();
    for case in &cases {
        let text = case["text"].as_str().unwrap();
        // Upstream applies NFKC internally; phrasehook normalizes before encoding.
        let normalized: String = text.nfkc().collect();
        let got = sp.encode_as_pieces(&normalized);
        let want = strings(&case["pieces"]);
        if got != want {
            mismatches.push(format!("{text:?}: got {got:?}, want {want:?}"));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} of {} cases differ:\n{}",
        mismatches.len(),
        cases.len(),
        mismatches
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn keyword_tokenizer_matches_reference() {
    let model = ensure_kws_model("gigaspeech-en", Precision::Int8, None, true, None).unwrap();
    let tokenizer = KeywordTokenizer::new(&model).unwrap();

    let cases = fixture("tok_cases.jsonl");
    assert!(!cases.is_empty());
    let mut mismatches = Vec::new();
    for case in &cases {
        let text = case["text"].as_str().unwrap();
        let got = tokenizer.tokenize(text);
        if case.get("error").is_some() {
            if let Ok((normalized, tokens)) = &got {
                mismatches.push(format!(
                    "{text:?}: expected an error, got {normalized:?} {tokens:?}"
                ));
            }
            continue;
        }
        let want = (
            case["normalized"].as_str().unwrap().to_string(),
            strings(&case["tokens"]),
        );
        match got {
            Ok(result) if result == want => {}
            other => mismatches.push(format!("{text:?}: got {other:?}, want {want:?}")),
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} of {} cases differ:\n{}",
        mismatches.len(),
        cases.len(),
        mismatches
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
