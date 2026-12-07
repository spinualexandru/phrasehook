//! Minimal SentencePiece inference: `encode_as_pieces` for unigram models.
//!
//! sherpa-onnx KWS models ship a SentencePiece `bpe.model`, which despite the file name
//! is a *unigram* model (that is how icefall trains them). This module parses the model
//! protobuf directly and reproduces the upstream segmentation for text that has already
//! been normalized by [`crate::tokenizer::normalize_phrase_text`]; it does not apply
//! SentencePiece's own NFKC character map.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail};

const SPACE_SYMBOL: char = '\u{2581}'; // "▁"
const UNK_PENALTY: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PieceType {
    Normal,
    Unknown,
    Control,
    UserDefined,
    Unused,
    Byte,
}

#[derive(Debug, Clone)]
struct Piece {
    text: String,
    score: f32,
    kind: PieceType,
}

#[derive(Debug, Clone)]
pub struct SentencePieceModel {
    pieces: Vec<Piece>,
    /// Matchable pieces (normal + user-defined) by surface text.
    index: HashMap<String, usize>,
    add_dummy_prefix: bool,
    treat_whitespace_as_suffix: bool,
    min_score: f32,
    max_score: f32,
    max_piece_bytes: usize,
}

// --- Protobuf wire-format reader ---------------------------------------------

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

enum Field<'a> {
    Varint(u64),
    Fixed32(u32),
    Bytes(&'a [u8]),
    Other,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn varint(&mut self) -> Result<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let Some(&byte) = self.buf.get(self.pos) else {
                bail!("truncated varint");
            };
            self.pos += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        bail!("varint too long")
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.buf.len());
        let Some(end) = end else {
            bail!("truncated field");
        };
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    /// Read the next `(field_number, value)` pair, or `None` at end of buffer.
    fn next(&mut self) -> Result<Option<(u64, Field<'a>)>> {
        if self.pos >= self.buf.len() {
            return Ok(None);
        }
        let key = self.varint()?;
        let field = key >> 3;
        let value = match key & 7 {
            0 => Field::Varint(self.varint()?),
            1 => {
                self.take(8)?;
                Field::Other
            }
            2 => {
                let len = self.varint()? as usize;
                Field::Bytes(self.take(len)?)
            }
            5 => {
                let b = self.take(4)?;
                Field::Fixed32(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            }
            wire => bail!("unsupported protobuf wire type {wire}"),
        };
        Ok(Some((field, value)))
    }
}

fn parse_piece(buf: &[u8]) -> Result<Piece> {
    let mut reader = Reader::new(buf);
    let mut piece = Piece {
        text: String::new(),
        score: 0.0,
        kind: PieceType::Normal,
    };
    while let Some((field, value)) = reader.next()? {
        match (field, value) {
            (1, Field::Bytes(b)) => piece.text = String::from_utf8_lossy(b).into_owned(),
            (2, Field::Fixed32(bits)) => piece.score = f32::from_bits(bits),
            (3, Field::Varint(v)) => {
                piece.kind = match v {
                    2 => PieceType::Unknown,
                    3 => PieceType::Control,
                    4 => PieceType::UserDefined,
                    5 => PieceType::Unused,
                    6 => PieceType::Byte,
                    _ => PieceType::Normal,
                }
            }
            _ => {}
        }
    }
    Ok(piece)
}

impl SentencePieceModel {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path)
            .with_context(|| format!("Failed to read SentencePiece model {}", path.display()))?;
        Self::from_bytes(&bytes)
            .with_context(|| format!("Invalid SentencePiece model {}", path.display()))
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut pieces = Vec::new();
        let mut add_dummy_prefix = true;
        let mut treat_whitespace_as_suffix = false;

        let mut reader = Reader::new(bytes);
        while let Some((field, value)) = reader.next()? {
            match (field, value) {
                (1, Field::Bytes(b)) => pieces.push(parse_piece(b)?),
                // TrainerSpec
                (2, Field::Bytes(b)) => {
                    let mut spec = Reader::new(b);
                    while let Some((f, v)) = spec.next()? {
                        match (f, v) {
                            // model_type: 1 = unigram (also the default when absent)
                            (3, Field::Varint(1)) => {}
                            (3, Field::Varint(other)) => bail!(
                                "unsupported SentencePiece model_type {other} (only unigram models are supported)"
                            ),
                            (24, Field::Varint(v)) => treat_whitespace_as_suffix = v != 0,
                            _ => {}
                        }
                    }
                }
                // NormalizerSpec
                (3, Field::Bytes(b)) => {
                    let mut spec = Reader::new(b);
                    while let Some((f, v)) = spec.next()? {
                        if let (3, Field::Varint(v)) = (f, v) {
                            add_dummy_prefix = v != 0;
                        }
                    }
                }
                _ => {}
            }
        }

        if pieces.is_empty() {
            bail!("model contains no pieces");
        }

        let mut index = HashMap::new();
        let mut min_score = f32::MAX;
        let mut max_score = f32::MIN_POSITIVE;
        let mut max_piece_bytes = 1;
        for (id, piece) in pieces.iter().enumerate() {
            if piece.kind == PieceType::Normal {
                min_score = min_score.min(piece.score);
                max_score = max_score.max(piece.score);
            }
            if matches!(piece.kind, PieceType::Normal | PieceType::UserDefined) {
                index.entry(piece.text.clone()).or_insert(id);
                max_piece_bytes = max_piece_bytes.max(piece.text.len());
            }
        }

        Ok(Self {
            pieces,
            index,
            add_dummy_prefix,
            treat_whitespace_as_suffix,
            min_score,
            max_score,
            max_piece_bytes,
        })
    }

    /// Collapse whitespace, escape it as "▁", and add the dummy whitespace prefix.
    fn normalize(&self, text: &str) -> String {
        let words: Vec<&str> = text.split_whitespace().collect();
        if words.is_empty() {
            return String::new();
        }
        let mut out = String::with_capacity(text.len() + 4);
        if self.add_dummy_prefix && !self.treat_whitespace_as_suffix {
            out.push(SPACE_SYMBOL);
        }
        for (i, word) in words.iter().enumerate() {
            if i > 0 {
                out.push(SPACE_SYMBOL);
            }
            out.push_str(word);
        }
        if self.add_dummy_prefix && self.treat_whitespace_as_suffix {
            out.push(SPACE_SYMBOL);
        }
        out
    }

    /// Segment `text` into pieces. Out-of-vocabulary spans are returned as their
    /// surface text, with adjacent unknown characters merged.
    pub fn encode_as_pieces(&self, text: &str) -> Vec<String> {
        let normalized = self.normalize(text);
        if normalized.is_empty() {
            return Vec::new();
        }
        let raw = self.viterbi(&normalized);

        // Merge continuous runs of unknown pieces.
        let mut out: Vec<String> = Vec::with_capacity(raw.len());
        let mut prev_unknown = false;
        for (surface, known) in raw {
            if !known && prev_unknown {
                if let Some(last) = out.last_mut() {
                    last.push_str(surface);
                }
            } else {
                out.push(surface.to_string());
            }
            prev_unknown = !known;
        }
        out
    }

    /// Viterbi best-path segmentation; returns `(surface, is_known)` spans.
    fn viterbi<'a>(&self, normalized: &'a str) -> Vec<(&'a str, bool)> {
        #[derive(Clone, Copy)]
        struct Node {
            // Scores are accumulated in f32, as upstream SentencePiece does; widening them
            // would change how near-ties between paths are broken.
            score: f32,
            starts_at: usize,
            known: bool,
            set: bool,
        }

        let size = normalized.len();
        let unk_score = self.min_score - UNK_PENALTY;
        let mut best = vec![
            Node {
                score: 0.0,
                starts_at: 0,
                known: false,
                set: false,
            };
            size + 1
        ];

        let mut boundaries: Vec<usize> = normalized.char_indices().map(|(i, _)| i).collect();
        boundaries.push(size);

        for (bi, &starts_at) in boundaries[..boundaries.len() - 1].iter().enumerate() {
            let score_here = best[starts_at].score;
            let char_end = boundaries[bi + 1];
            let mut has_single_node = false;

            for &ends_at in &boundaries[bi + 1..] {
                let length = ends_at - starts_at;
                if length > self.max_piece_bytes {
                    break;
                }
                let Some(&id) = self.index.get(&normalized[starts_at..ends_at]) else {
                    continue;
                };
                let piece = &self.pieces[id];
                // User defined symbols receive an extra bonus so they are always selected.
                let candidate = if piece.kind == PieceType::UserDefined {
                    f64::from(length as f32 * self.max_score) - 0.1 + f64::from(score_here)
                } else {
                    f64::from(piece.score + score_here)
                };
                let target = &mut best[ends_at];
                if !target.set || candidate > f64::from(target.score) {
                    *target = Node {
                        score: candidate as f32,
                        starts_at,
                        known: true,
                        set: true,
                    };
                }
                if ends_at == char_end {
                    has_single_node = true;
                }
            }

            if !has_single_node {
                let candidate = unk_score + score_here;
                let target = &mut best[char_end];
                if !target.set || candidate > target.score {
                    *target = Node {
                        score: candidate,
                        starts_at,
                        known: false,
                        set: true,
                    };
                }
            }
        }

        let mut out = Vec::new();
        let mut ends_at = size;
        while ends_at > 0 {
            let node = best[ends_at];
            out.push((&normalized[node.starts_at..ends_at], node.known));
            ends_at = node.starts_at;
        }
        out.reverse();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
    }

    fn bytes_field(field: u64, payload: &[u8], out: &mut Vec<u8>) {
        varint(field << 3 | 2, out);
        varint(payload.len() as u64, out);
        out.extend_from_slice(payload);
    }

    fn piece(text: &str, score: f32, kind: u64) -> Vec<u8> {
        let mut p = Vec::new();
        bytes_field(1, text.as_bytes(), &mut p);
        varint(2 << 3 | 5, &mut p);
        p.extend_from_slice(&score.to_le_bytes());
        varint(3 << 3, &mut p);
        varint(kind, &mut p);
        p
    }

    fn model_bytes(model_type: u64, pieces: &[(&str, f32, u64)]) -> Vec<u8> {
        let mut buf = Vec::new();
        for (text, score, kind) in pieces {
            bytes_field(1, &piece(text, *score, *kind), &mut buf);
        }
        let mut trainer = Vec::new();
        varint(3 << 3, &mut trainer);
        varint(model_type, &mut trainer);
        bytes_field(2, &trainer, &mut buf);
        buf
    }

    #[test]
    fn unigram_prefers_best_scoring_path_and_merges_unknowns() {
        let bytes = model_bytes(
            1,
            &[
                ("<unk>", 0.0, 2),
                ("▁", -3.0, 1),
                ("▁HE", -2.0, 1),
                ("Y", -2.5, 1),
                ("H", -5.0, 1),
                ("E", -5.0, 1),
                ("▁HEY", -9.0, 1),
            ],
        );
        let m = SentencePieceModel::from_bytes(&bytes).unwrap();
        assert_eq!(m.encode_as_pieces("HEY"), vec!["▁HE", "Y"]);
        assert_eq!(
            m.encode_as_pieces("  HEY   123 "),
            vec!["▁HE", "Y", "▁", "123"]
        );
        assert!(m.encode_as_pieces("   ").is_empty());
    }

    #[test]
    fn rejects_non_unigram_models() {
        let bytes = model_bytes(2, &[("<unk>", 0.0, 2), ("A", -1.0, 1)]);
        let err = SentencePieceModel::from_bytes(&bytes).unwrap_err();
        assert!(
            err.to_string()
                .contains("only unigram models are supported")
        );
    }
}
