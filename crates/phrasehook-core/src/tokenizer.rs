//! Text normalization and sherpa-onnx keyword tokenization compiler.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, anyhow, bail};
use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use crate::config::CompiledVariant;
use crate::models::{ResolvedKwsModel, TokensType};
use crate::sentencepiece::SentencePieceModel;

static NON_WORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\w\s']").unwrap());
static WHITESPACE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseMode {
    Upper,
    Lower,
}

#[derive(Debug, Clone)]
pub struct TokenizedKeyword {
    pub variant: Arc<CompiledVariant>,
    pub normalized_text: String,
    pub tokens: Vec<String>,
    /// The sherpa-onnx keywords-file line (`tokens... [:boost] [#threshold] @id`).
    pub line: String,
}

fn load_token_table(tokens_path: &Path) -> Result<HashSet<String>> {
    let text = std::fs::read_to_string(tokens_path)
        .with_context(|| format!("Failed to read {}", tokens_path.display()))?;
    Ok(text
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_string)
        .collect())
}

/// Detect whether model vocabulary uses uppercase or lowercase ASCII tokens.
fn detect_case_mode(tokens_table: &HashSet<String>) -> CaseMode {
    let mut upper = 0usize;
    let mut lower = 0usize;
    for tok in tokens_table {
        let stripped = tok.trim_start_matches('\u{2581}');
        if !stripped.is_empty() && stripped.chars().all(|c| c.is_ascii_alphabetic()) {
            if stripped.chars().all(|c| c.is_ascii_uppercase()) {
                upper += 1;
            } else if stripped.chars().all(|c| c.is_ascii_lowercase()) {
                lower += 1;
            }
        }
    }
    if upper >= lower {
        CaseMode::Upper
    } else {
        CaseMode::Lower
    }
}

/// Normalize a user phrase for BPE / lexicon tokenization.
pub fn normalize_phrase_text(text: &str, case_mode: CaseMode, keep_apostrophe: bool) -> String {
    // Normalize unicode punctuation (curly apostrophes, dashes, etc.)
    let mut cleaned: String = text.nfkc().collect();
    cleaned = cleaned
        .replace(['\u{2019}', '\u{2018}', '`'], "'")
        .replace('-', " ");
    if !keep_apostrophe {
        cleaned = cleaned.replace('\'', " ");
    }
    let cleaned = NON_WORD_RE.replace_all(&cleaned, " ").replace('_', " ");
    let cleaned = WHITESPACE_RE.replace_all(&cleaned, " ");
    let cleaned = cleaned.trim();
    match case_mode {
        CaseMode::Upper => cleaned.to_uppercase(),
        CaseMode::Lower => cleaned.to_lowercase(),
    }
}

fn load_lexicon(lexicon_path: &Path) -> Result<HashMap<String, Vec<String>>> {
    let text = std::fs::read_to_string(lexicon_path)
        .with_context(|| format!("Failed to read {}", lexicon_path.display()))?;
    let mut table: HashMap<String, Vec<String>> = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(word) = parts.next() else { continue };
        let phones: Vec<String> = parts.map(str::to_string).collect();
        if !phones.is_empty() {
            table.entry(word.to_uppercase()).or_insert(phones);
        }
    }
    Ok(table)
}

fn is_cjk_word(word: &str) -> bool {
    !word.is_empty() && word.chars().all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

enum Backend {
    Bpe(SentencePieceModel),
    Lexicon(HashMap<String, Vec<String>>),
}

/// Compiles human-readable wake phrases into sherpa-onnx keywords lines.
pub struct KeywordTokenizer {
    model: ResolvedKwsModel,
    tokens_table: HashSet<String>,
    case_mode: CaseMode,
    keep_apostrophe: bool,
    backend: Backend,
}

impl KeywordTokenizer {
    pub fn new(model: &ResolvedKwsModel) -> Result<Self> {
        let tokens_table = load_token_table(&model.tokens)?;
        let case_mode = detect_case_mode(&tokens_table);
        let keep_apostrophe = tokens_table.contains("'");

        let backend = match model.tokens_type {
            TokensType::Bpe => {
                let path = model
                    .bpe_model
                    .as_ref()
                    .ok_or_else(|| anyhow!("BPE model requires bpe.model path"))?;
                Backend::Bpe(SentencePieceModel::load(path)?)
            }
            TokensType::PhonePpinyin => {
                let path = model
                    .lexicon
                    .as_ref()
                    .ok_or_else(|| anyhow!("phone+ppinyin model requires lexicon path"))?;
                Backend::Lexicon(load_lexicon(path)?)
            }
        };

        Ok(Self {
            model: model.clone(),
            tokens_table,
            case_mode,
            keep_apostrophe,
            backend,
        })
    }

    pub fn case_mode(&self) -> CaseMode {
        self.case_mode
    }

    fn split_known(&self, pieces: Vec<String>) -> (Vec<String>, Vec<String>) {
        pieces
            .into_iter()
            .partition(|piece| self.tokens_table.contains(piece))
    }

    /// Normalize and tokenize a single spoken phrase into valid model tokens.
    pub fn tokenize(&self, text: &str) -> Result<(String, Vec<String>)> {
        let mut normalized = normalize_phrase_text(text, self.case_mode, self.keep_apostrophe);
        if normalized.is_empty() {
            bail!("Phrase {text:?} is empty after normalization.");
        }

        match &self.backend {
            Backend::Bpe(sp) => {
                let (mut valid, mut missing) = self.split_known(sp.encode_as_pieces(&normalized));
                if !missing.is_empty() || valid.is_empty() {
                    // Retry without apostrophes if an apostrophe caused an OOV
                    let fallback_norm = normalize_phrase_text(text, self.case_mode, false);
                    (valid, missing) = self.split_known(sp.encode_as_pieces(&fallback_norm));
                    if !missing.is_empty() || valid.is_empty() {
                        bail!("Could not tokenize {text:?} cleanly (unknown tokens: {missing:?}).");
                    }
                    normalized = fallback_norm;
                }
                Ok((normalized, valid))
            }
            Backend::Lexicon(lexicon) => {
                let lexicon_name = self
                    .model
                    .lexicon
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "lexicon".to_string());

                let mut tokens: Vec<String> = Vec::new();
                for word in normalized.split_whitespace() {
                    if let Some(phones) = lexicon.get(&word.to_uppercase()) {
                        tokens.extend(phones.iter().cloned());
                    } else if is_cjk_word(word) {
                        bail!(
                            "Chinese word {word:?} in {text:?} is not in {lexicon_name}; pinyin conversion \
                             is not supported. Add it to the model lexicon or use English phrases."
                        );
                    } else {
                        bail!(
                            "Word {word:?} in {text:?} is not in {lexicon_name}. \
                             Use the default 'gigaspeech-en' BPE model for arbitrary/invented English names."
                        );
                    }
                }

                let invalid: Vec<&String> = tokens
                    .iter()
                    .filter(|t| !self.tokens_table.contains(*t))
                    .collect();
                if !invalid.is_empty() || tokens.is_empty() {
                    let tokens_name = self
                        .model
                        .tokens
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "tokens.txt".to_string());
                    bail!("Tokens {invalid:?} from {text:?} are not present in {tokens_name}.");
                }
                Ok((normalized, tokens))
            }
        }
    }

    /// Compile all configured variants into sherpa-onnx keywords lines.
    ///
    /// Returns `(compiled_keywords, warnings)`.
    pub fn compile_variants(
        &self,
        variants: &[Arc<CompiledVariant>],
    ) -> (Vec<TokenizedKeyword>, Vec<String>) {
        let mut compiled: Vec<TokenizedKeyword> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        // token sequence -> index into `compiled`
        let mut seen_token_seq: HashMap<Vec<String>, usize> = HashMap::new();

        for variant in variants {
            let (normalized, tokens) = match self.tokenize(&variant.spoken_text) {
                Ok(result) => result,
                Err(err) => {
                    let msg = format!("Skipping variant {:?}: {err}", variant.spoken_text);
                    log::warn!("{msg}");
                    warnings.push(msg);
                    continue;
                }
            };

            if let Some(&prev_idx) = seen_token_seq.get(&tokens) {
                let prev = &compiled[prev_idx];
                if prev.variant.trigger.trigger_id != variant.trigger.trigger_id {
                    let msg = format!(
                        "Duplicate acoustic tokens for {:?} (already mapped to {:?}); keeping first.",
                        variant.spoken_text, prev.variant.trigger.canonical_phrase,
                    );
                    log::warn!("{msg}");
                    warnings.push(msg);
                }
                continue;
            }

            let mut parts = tokens.clone();
            if let Some(boost) = variant.boost {
                parts.push(format!(":{boost}"));
            }
            if let Some(threshold) = variant.threshold {
                parts.push(format!("#{threshold}"));
            }
            parts.push(format!("@{}", variant.keyword_id));

            seen_token_seq.insert(tokens.clone(), compiled.len());
            compiled.push(TokenizedKeyword {
                variant: Arc::clone(variant),
                normalized_text: normalized,
                tokens,
                line: parts.join(" "),
            });
        }

        (compiled, warnings)
    }

    /// Render compiled keywords in sherpa-onnx keywords-file format.
    pub fn keywords_text(compiled: &[TokenizedKeyword]) -> String {
        let mut content = compiled
            .iter()
            .map(|item| item.line.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if !compiled.is_empty() {
            content.push('\n');
        }
        content
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_strips_punctuation_and_cases() {
        assert_eq!(
            normalize_phrase_text("Hey, Or ke\u{2019} strator!", CaseMode::Upper, true),
            "HEY OR KE' STRATOR"
        );
        assert_eq!(
            normalize_phrase_text("well-known_thing  `x`", CaseMode::Lower, false),
            "well known thing x"
        );
        assert_eq!(normalize_phrase_text(" ... ", CaseMode::Upper, true), "");
    }

    #[test]
    fn case_mode_detection() {
        let upper: HashSet<String> = ["▁THE", "S", "'", "<blk>"].map(String::from).into();
        assert_eq!(detect_case_mode(&upper), CaseMode::Upper);
        let lower: HashSet<String> = ["▁the", "s", "ing"].map(String::from).into();
        assert_eq!(detect_case_mode(&lower), CaseMode::Lower);
    }
}
