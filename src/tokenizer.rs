//! Tokenizer of the embedding model: SentencePiece-style Unigram, read from `tokenizer.json`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::Deserialize;
use serde::de::IgnoredAny;
use spm_precompiled::Precompiled;

use crate::bail;
use crate::error::{Error, Result};

const START: u32 = 0;
const END: u32 = 2;
const UNKNOWN: u32 = 3;
const UNKNOWN_PENALTY: f64 = 10.0;
const SPACE: char = '▁';

pub struct Tokenizer {
    /// Unicode clean-up rules shipped with the model.
    rules: Precompiled,
    pieces: HashMap<String, (u32, f64)>,
    longest: usize,
    unknown_score: f64,
}

#[derive(Deserialize)]
struct File {
    normalizer: Normalizers,
    model: Unigram,
}

#[derive(Deserialize)]
struct Normalizers {
    normalizers: (Precompiled, IgnoredAny),
}

#[derive(Deserialize)]
struct Unigram {
    #[serde(rename = "type")]
    kind: String,
    vocab: Vec<(String, f64)>,
}

impl Tokenizer {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = fs::read(path)?;
        let file: File =
            serde_json::from_slice(&bytes).map_err(|error| Error(error.to_string()))?;
        if file.model.kind != "Unigram" || file.model.vocab.len() <= UNKNOWN as usize {
            bail!("unexpected tokenizer type");
        }
        let vocabulary = file.model.vocab;
        let longest = vocabulary.iter().map(|(piece, _)| piece.len()).max();
        let lowest = vocabulary.iter().map(|(_, score)| *score);
        Ok(Tokenizer {
            rules: file.normalizer.normalizers.0,
            longest: longest.unwrap_or(0),
            unknown_score: lowest.fold(f64::INFINITY, f64::min) - UNKNOWN_PENALTY,
            pieces: vocabulary
                .into_iter()
                .enumerate()
                .map(|(id, (piece, score))| (piece, (id as u32, score)))
                .collect(),
        })
    }

    /// Token IDs including the start and end markers, at most `limit` of them.
    pub fn encode(&self, text: &str, limit: usize) -> Vec<u32> {
        let mut ids = vec![START];
        ids.extend(self.segment(&self.normalize(text)));
        ids.truncate(limit - 1);
        ids.push(END);
        ids
    }

    fn normalize(&self, text: &str) -> String {
        let clean = self.rules.normalize_string(text);
        let mut result = String::with_capacity(clean.len() + 8);
        if !clean.is_empty() && !clean.starts_with([' ', SPACE]) {
            result.push(SPACE);
        }
        let mut spaced = false;
        for character in clean.chars() {
            let space = character == ' ';
            if !(space && spaced) {
                result.push(if space { SPACE } else { character });
            }
            spaced = space;
        }
        result
    }

    /// Most probable split into vocabulary pieces (Viterbi).
    fn segment(&self, text: &str) -> Vec<u32> {
        #[derive(Clone, Copy)]
        struct Step {
            score: f64,
            start: usize,
            id: u32,
        }
        let mut best: Vec<Option<Step>> = vec![None; text.len() + 1];
        best[0] = Some(Step {
            score: 0.0,
            start: 0,
            id: UNKNOWN,
        });
        for (start, first) in text.char_indices() {
            let base = best[start].map_or(0.0, |step| step.score);
            let mut offer = |end: usize, score: f64, id: u32| {
                if best[end].is_none_or(|step| base + score > step.score) {
                    best[end] = Some(Step {
                        score: base + score,
                        start,
                        id,
                    });
                }
            };
            let mut known = false;
            for (offset, character) in text[start..].char_indices() {
                let length = offset + character.len_utf8();
                if length > self.longest {
                    break;
                }
                if let Some((id, score)) = self.pieces.get(&text[start..start + length]) {
                    offer(start + length, *score, *id);
                    known |= offset == 0;
                }
            }
            if !known {
                offer(start + first.len_utf8(), self.unknown_score, UNKNOWN);
            }
        }
        let mut ids = Vec::new();
        let mut end = text.len();
        while end > 0 {
            let Some(step) = best[end] else { break };
            // Neighbouring unknown characters form one unknown token.
            if step.id != UNKNOWN || ids.last() != Some(&UNKNOWN) {
                ids.push(step.id);
            }
            end = step.start;
        }
        ids.reverse();
        ids
    }
}
