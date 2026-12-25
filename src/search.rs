//! `dikt search`: filters, then keyword (BM25) and semantic ranking combined.

use serde_json::{Map, Value, json};

use crate::bail;
use crate::error::Result;
use crate::index::{Chunk, Corpus, Document, Index, Part, Vectors};
use crate::model::{DIMENSIONS, Model};
use crate::settings::Settings;
use crate::setup;
use crate::store::{INACTIVE, Store, is_field};
use crate::text::{fragments, is_common, is_cyrillic, term, words};

/// Chunks embedded during a search; more than this is left to `dikt index build`.
const INLINE: usize = 8;

const K1: f32 = 1.2;
const B: f32 = 0.4;
/// Share of a word's fragments that must occur for a different word form to count as a match.
const FORM: f32 = 0.6;
/// Records kept as history count for less than current ones.
const INACTIVE_FACTOR: f32 = 0.6;

/// Fewest results shown when there are candidates, even if they are only weak matches.
const AT_LEAST: usize = 5;

/// Turn ranking signals into one score: the estimated chance that a result is relevant.
/// Fitted on the tuning questions by `examples/benchmark.rs --fit`.
#[derive(Debug, Clone, Copy)]
pub struct Weights {
    pub bias: f32,
    pub keyword: f32,
    pub meaning: f32,
    /// Lowest scores for `strong` and `related`; anything below is `weak`.
    pub labels: [f32; 2],
}

pub const HYBRID: Weights = Weights {
    bias: -28.06,
    keyword: 10.77,
    meaning: 44.46,
    labels: [0.6, 0.2],
};
pub const KEYWORD: Weights = Weights {
    bias: -4.74,
    keyword: 25.65,
    meaning: 0.0,
    labels: [0.6, 0.2],
};

/// Average embeddings of typical questions and passages, each for other scripts and Cyrillic.
///
/// All embeddings of this model point in a similar direction, and texts in one language are
/// closer to each other than their meaning justifies. Subtracting half of the average makes
/// similarities comparable. Written by `examples/benchmark.rs --fit`.
static CENTRES: &[u8; 4 * DIMENSIONS * 4] = include_bytes!("centres.bin");
const CENTRE_SHARE: f32 = 0.5;
/// Weight of the typical passage average against the collection's own, in passages.
const CENTRE_PRIOR: f32 = 20.0;

fn centre(place: usize) -> Vec<f32> {
    CENTRES[place * DIMENSIONS * 4..][..DIMENSIONS * 4]
        .chunks_exact(4)
        .map(|bytes| f32::from_le_bytes(bytes.try_into().expect("4 bytes")))
        .collect()
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// Signals for the best chunk of a document.
#[derive(Debug, Clone, Copy, Default)]
pub struct Signals {
    /// BM25 divided by its maximum for the query: 0 to 1.
    pub keyword: f32,
    /// Corrected cosine similarity, when the chunk has a vector.
    pub meaning: Option<f32>,
}

impl Signals {
    fn weights(&self) -> Weights {
        if self.meaning.is_some() {
            HYBRID
        } else {
            KEYWORD
        }
    }

    pub fn score(&self) -> f32 {
        let weights = self.weights();
        let sum = weights.bias
            + weights.keyword * self.keyword
            + weights.meaning * self.meaning.unwrap_or(0.0);
        1.0 / (1.0 + (-sum).exp())
    }
}

/// Corrected similarity between one question and the passages of one collection.
struct Meaning {
    query: Vec<f32>,
    /// Per script: the part subtracted from passages, its product with the query and with itself.
    centres: [(Vec<f32>, f32, f32); 2],
}

impl Meaning {
    fn new(question: &str, query: &[f32], chunks: &[&Chunk], vectors: &Vectors) -> Self {
        let own = centre(usize::from(is_cyrillic(question)));
        let mut query: Vec<f32> = query
            .iter()
            .zip(own)
            .map(|(value, centre)| value - CENTRE_SHARE * centre)
            .collect();
        let length = dot(&query, &query).sqrt().max(1e-6);
        query.iter_mut().for_each(|value| *value /= length);
        let mut sums = [2, 3].map(|place| {
            let mut sum = centre(place);
            sum.iter_mut().for_each(|value| *value *= CENTRE_PRIOR);
            (sum, CENTRE_PRIOR)
        });
        for chunk in chunks {
            if let Some(vector) = vectors.get(&chunk.key) {
                let (sum, count) = &mut sums[usize::from(chunk.cyrillic)];
                sum.iter_mut().zip(vector).for_each(|(a, b)| *a += b);
                *count += 1.0;
            }
        }
        let centres = sums.map(|(mut sum, count)| {
            sum.iter_mut()
                .for_each(|value| *value *= CENTRE_SHARE / count);
            let (with_query, with_itself) = (dot(&sum, &query), dot(&sum, &sum));
            (sum, with_query, with_itself)
        });
        Meaning { query, centres }
    }

    fn of(&self, chunk: &Chunk, vector: &[f32]) -> f32 {
        let (centre, with_query, with_itself) = &self.centres[usize::from(chunk.cyrillic)];
        let length = dot(vector, vector) - 2.0 * dot(vector, centre) + with_itself;
        (dot(vector, &self.query) - with_query) / length.max(1e-6).sqrt()
    }
}

#[derive(Debug, Default, Clone)]
pub struct Filters {
    pub kinds: Vec<String>,
    pub statuses: Vec<String>,
    pub tags: Vec<String>,
    pub author: Option<String>,
    pub based_on: Option<String>,
    pub related: Option<String>,
    pub created: Range,
    pub updated: Range,
    pub due: Range,
    pub fields: Vec<(String, String)>,
}

/// Inclusive dates, `YYYY-MM-DD`.
#[derive(Debug, Default, Clone)]
pub struct Range {
    pub after: Option<String>,
    pub before: Option<String>,
}

impl Range {
    fn is_empty(&self) -> bool {
        self.after.is_none() && self.before.is_none()
    }

    fn contains(&self, value: &str) -> bool {
        let Some(date) = value.get(..10) else {
            return self.is_empty();
        };
        self.after.as_deref().is_none_or(|after| date >= after)
            && self.before.as_deref().is_none_or(|before| date <= before)
    }
}

impl Filters {
    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
            && self.statuses.is_empty()
            && self.tags.is_empty()
            && self.author.is_none()
            && self.based_on.is_none()
            && self.related.is_none()
            && self.created.is_empty()
            && self.updated.is_empty()
            && self.due.is_empty()
            && self.fields.is_empty()
    }

    pub fn accepts(&self, metadata: &Map<String, Value>) -> bool {
        let text = |name: &str| metadata.get(name).and_then(Value::as_str).unwrap_or("");
        let any = |wanted: &[String], name| {
            wanted.is_empty() || wanted.iter().any(|wanted| wanted == text(name))
        };
        any(&self.kinds, "type")
            && any(&self.statuses, "status")
            && self.tags.iter().all(|tag| has(metadata.get("tags"), tag))
            && self
                .author
                .as_ref()
                .is_none_or(|author| author == text("author"))
            && self
                .based_on
                .as_ref()
                .is_none_or(|id| has(metadata.get("based_on"), id))
            && self.related.as_ref().is_none_or(|id| {
                crate::store::metadata_references(metadata)
                    .iter()
                    .any(|reference| reference == id)
            })
            && self.created.contains(text("created"))
            && self.updated.contains(text("updated"))
            && self.due.contains(text("due"))
            && self.fields.iter().all(|(name, wanted)| {
                let value = match name.strip_prefix("links.") {
                    Some(kind) => metadata.get("links").and_then(|links| links.get(kind)),
                    None => metadata.get(name),
                };
                has(value, wanted)
            })
    }
}

/// Whether a value, or any value inside it, is written as `wanted`.
fn has(value: Option<&Value>, wanted: &str) -> bool {
    match value {
        None | Some(Value::Null) => wanted == "null",
        Some(Value::String(text)) => text == wanted,
        Some(Value::Array(values)) => values.iter().any(|value| has(Some(value), wanted)),
        Some(Value::Object(values)) => values.values().any(|value| has(Some(value), wanted)),
        #[allow(clippy::cmp_owned)] // JSON numbers and booleans, compared as text
        Some(other) => other.to_string() == wanted,
    }
}

/// Parse `FIELD=VALUE`, rejecting fields no item can have.
pub fn field_filter(text: &str) -> Result<(String, String)> {
    let Some((name, value)) = text.split_once('=') else {
        bail!("Expected --where FIELD=VALUE");
    };
    if !is_field(name) {
        bail!("Unknown metadata field: {name}");
    }
    Ok((name.to_string(), value.to_string()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Label {
    Exact,
    Strong,
    Related,
    Weak,
}

impl Label {
    pub fn name(self) -> &'static str {
        match self {
            Label::Exact => "exact",
            Label::Strong => "strong",
            Label::Related => "related",
            Label::Weak => "weak",
        }
    }
}

pub struct Hit {
    pub path: String,
    pub title: String,
    pub metadata: Map<String, Value>,
    pub section: String,
    pub snippet: String,
    pub score: f32,
    pub label: Label,
    /// Position of the document and of its best chunk in the index.
    source: (usize, usize),
}

impl Hit {
    fn text(&self, name: &str) -> Option<&str> {
        self.metadata.get(name).and_then(Value::as_str)
    }

    pub fn json(&self) -> Value {
        let mut row = Map::new();
        for field in ["id", "type", "status"] {
            if let Some(value) = self.text(field) {
                row.insert(field.into(), json!(value));
            }
        }
        row.insert("title".into(), json!(self.title));
        row.insert("path".into(), json!(self.path));
        row.insert("section".into(), json!(self.section));
        row.insert("snippet".into(), json!(self.snippet));
        let score = (f64::from(self.score) * 100.0).round() / 100.0;
        row.insert("score".into(), json!(score));
        row.insert("label".into(), json!(self.label.name()));
        if let Some(id) = self.text("superseded_by") {
            row.insert("superseded_by".into(), json!(id));
        }
        Value::Object(row)
    }
}

pub struct Outcome {
    pub hits: Vec<Hit>,
    /// Results found, including those beyond the limit.
    pub total: usize,
    /// At least one result is better than `weak`.
    pub good_match: bool,
    pub semantic: bool,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

struct QueryWord {
    term: u32,
    fragments: Vec<u32>,
}

/// Ranking state for one query over one index.
pub struct Ranker {
    words: Vec<QueryWord>,
    exact: Vec<String>,
    question: String,
    query: Option<Vec<f32>>,
}

impl Ranker {
    pub fn new(question: &str, query: Option<Vec<f32>>) -> Self {
        let mut all = words(question);
        let exact = all.clone();
        if !all.iter().all(|word| is_common(word)) {
            all.retain(|word| !is_common(word));
        }
        all.sort();
        all.dedup();
        Ranker {
            words: all
                .iter()
                .map(|word| {
                    let mut pieces: Vec<u32> =
                        fragments(word).iter().map(|piece| term(piece)).collect();
                    pieces.sort_unstable();
                    QueryWord {
                        term: term(word),
                        fragments: pieces,
                    }
                })
                .collect(),
            exact,
            question: question.trim().to_string(),
            query,
        }
    }

    /// The question is this document's ID or its exact title.
    fn is_exact(&self, document: &Document, id: &str) -> bool {
        (!id.is_empty() && self.question.eq_ignore_ascii_case(id))
            || (!self.exact.is_empty() && words(&document.title) == self.exact)
    }

    /// How often the word occurs: exactly, or as the share of a similar word form.
    fn frequency(&self, word: &QueryWord, chunk: &Chunk) -> f32 {
        if let Ok(place) = chunk
            .words
            .binary_search_by_key(&word.term, |entry| entry.0)
        {
            return f32::from(chunk.words[place].1);
        }
        if word.fragments.is_empty() {
            return 0.0;
        }
        let found = word
            .fragments
            .iter()
            .filter(|piece| chunk.fragments.binary_search(piece).is_ok())
            .count();
        let share = found as f32 / word.fragments.len() as f32;
        if share >= FORM { share * share } else { 0.0 }
    }

    /// Best signals per document, with the place of the best chunk. Statistics such as word
    /// rarity come from the whole index, so filters do not change a result's score.
    pub fn rank(&self, index: &Index, vectors: &Vectors) -> Vec<(Signals, usize)> {
        use rayon::prelude::*;
        let chunks: Vec<&Chunk> = index.chunks().collect();
        let count = chunks.len().max(1) as f32;
        let average = chunks.iter().map(|chunk| chunk.length as f32).sum::<f32>() / count;
        let meaning = self
            .query
            .as_ref()
            .map(|query| Meaning::new(&self.question, query, &chunks, vectors));
        let raw: Vec<(Vec<f32>, Option<f32>)> = chunks
            .par_iter()
            .with_min_len(256)
            .map(|chunk| {
                let frequencies = self
                    .words
                    .iter()
                    .map(|word| self.frequency(word, chunk))
                    .collect();
                let meaning = meaning
                    .as_ref()
                    .and_then(|meaning| Some(meaning.of(chunk, vectors.get(&chunk.key)?)));
                (frequencies, meaning)
            })
            .collect();
        let rarity: Vec<f32> = (0..self.words.len())
            .map(|word| {
                let containing = raw.iter().filter(|(f, _)| f[word] > 0.0).count() as f32;
                (1.0 + (count - containing + 0.5) / (containing + 0.5)).ln()
            })
            .collect();
        let maximum = rarity.iter().sum::<f32>() * (K1 + 1.0);
        let mut signals = raw
            .iter()
            .zip(&chunks)
            .map(|((frequencies, meaning), chunk)| {
                let penalty = K1 * (1.0 - B + B * chunk.length as f32 / average.max(1.0));
                let keyword: f32 = frequencies
                    .iter()
                    .zip(&rarity)
                    .map(|(f, rarity)| rarity * f * (K1 + 1.0) / (f + penalty))
                    .sum();
                Signals {
                    keyword: if maximum > 0.0 {
                        keyword / maximum
                    } else {
                        0.0
                    },
                    meaning: *meaning,
                }
            });
        index
            .documents
            .iter()
            .map(|document| {
                let mut best = (Signals::default(), 0);
                let mut best_score = f32::MIN;
                for (place, signal) in signals.by_ref().take(document.chunks.len()).enumerate() {
                    let score = signal.score();
                    if score > best_score {
                        best = (signal, place);
                        best_score = score;
                    }
                }
                best
            })
            .collect()
    }

    /// The part of a chunk that matches best, and a short quote from it.
    fn quote(&self, chunk: &Chunk) -> (String, String) {
        let matches = |text: &str| -> usize {
            words(text)
                .iter()
                .filter(|word| self.mentions(word))
                .count()
        };
        let mut best: Option<(&Part, usize)> = None;
        for part in &chunk.parts {
            let found = matches(&part.text);
            if best.is_none_or(|(_, most)| found > most) {
                best = Some((part, found));
            }
        }
        let Some((part, _)) = best else {
            return (String::new(), String::new());
        };
        (
            part.section.clone(),
            snippet(&part.text, |word| self.mentions(word)),
        )
    }

    fn mentions(&self, word: &str) -> bool {
        let hash = term(word);
        let pieces: Vec<u32> = fragments(word).iter().map(|piece| term(piece)).collect();
        self.words.iter().any(|query| {
            query.term == hash
                || (!query.fragments.is_empty()
                    && query
                        .fragments
                        .iter()
                        .filter(|x| pieces.contains(x))
                        .count() as f32
                        >= FORM * query.fragments.len() as f32)
        })
    }
}

/// About 30 words around the densest group of matching words, on one line. Long unbroken text,
/// such as minified code, is shortened.
fn snippet(text: &str, mentions: impl Fn(&str) -> bool) -> String {
    const LENGTH: usize = 30;
    const LONGEST_WORD: usize = 80;
    const LONGEST: usize = 500;
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let hits: Vec<bool> = tokens
        .iter()
        .map(|token| words(token).iter().any(|word| mentions(word)))
        .collect();
    let last = tokens.len().saturating_sub(LENGTH);
    let density = |start: usize| {
        hits[start..]
            .iter()
            .take(LENGTH)
            .filter(|hit| **hit)
            .count()
    };
    let mut start = 0;
    for candidate in 1..=last {
        if density(candidate) > density(start) {
            start = candidate;
        }
    }
    // Show a little of what comes before the first match.
    if start > 0 {
        start = (start + LENGTH / 2)
            .min(start + hits[start..].iter().position(|hit| *hit).unwrap_or(0));
        start = start.saturating_sub(5).min(last);
    }
    let mut quote = String::new();
    let mut end = start;
    let mut length = 0;
    while end < (start + LENGTH).min(tokens.len()) && length < LONGEST {
        if end > start {
            quote.push(' ');
        }
        match tokens[end].char_indices().nth(LONGEST_WORD) {
            Some((cut, _)) => quote.extend([&tokens[end][..cut], "…"]),
            None => quote.push_str(tokens[end]),
        }
        length += tokens[end].chars().count().min(LONGEST_WORD) + 1;
        end += 1;
    }
    format!(
        "{}{}{}",
        if start > 0 { "… " } else { "" },
        quote,
        if end < tokens.len() { " …" } else { "" }
    )
}

pub fn search(
    store: &Store,
    corpus: Corpus,
    question: &str,
    filters: &Filters,
    limit: usize,
) -> Result<Outcome> {
    search_with(store, corpus, question, filters, limit, None)
}

/// Like [`search`], with a model that is already loaded.
pub fn search_with(
    store: &Store,
    corpus: Corpus,
    question: &str,
    filters: &Filters,
    limit: usize,
    loaded: Option<&Model>,
) -> Result<Outcome> {
    if words(question).is_empty() {
        bail!("The question has no words to search for");
    }
    let settings = Settings::load(store)?;
    let mut index = Index::refresh(store, corpus, settings.docs.reports, false)?;
    let mut warnings = std::mem::take(&mut index.warnings);
    let mut notes = Vec::new();
    if corpus == Corpus::Docs {
        warnings.extend(crate::index::outdated(store, &index));
    }

    let mut vectors = Vectors::default();
    let mut query = None;
    if !settings.search.semantic {
        notes.push("Keyword-only search: semantic search is turned off in dikt.toml.".into());
    } else if loaded.is_none() && !setup::installed() {
        notes.push(
            "Keyword-only search: run `dikt index setup` once (135 MB download) to also search by meaning."
                .into(),
        );
    } else if !index.documents.is_empty() {
        let mut own = None;
        let model = match loaded {
            Some(model) => Ok(model),
            None => setup::load().map(|model| &*own.insert(model)),
        };
        match model.and_then(|model| Ok((model.query(question)?, model))) {
            Ok((embedding, model)) => {
                vectors = index.vectors();
                let missing = index.missing(&vectors);
                if missing.len() <= INLINE {
                    if !missing.is_empty() {
                        index.embed_few(store, model, &missing, &mut vectors)?;
                    }
                } else {
                    notes.push(format!(
                        "{} new or changed parts are searched by keyword only until you run `dikt index build`.",
                        missing.len()
                    ));
                }
                query = Some(embedding);
            }
            Err(error) => warnings.push(format!(
                "Keyword-only search: {error}. Run `dikt index setup` to repair it."
            )),
        }
    }
    let semantic = query.is_some();

    let ranker = Ranker::new(question, query);
    let mut hits: Vec<Hit> = ranker
        .rank(&index, &vectors)
        .into_iter()
        .zip(&index.documents)
        .enumerate()
        .filter_map(|(position, ((signals, chunk), document))| {
            let id = document.path.rsplit('/').next().unwrap_or("");
            let id = id.splitn(3, '-').take(2).collect::<Vec<_>>().join("-");
            let id = if corpus == Corpus::Items {
                id.as_str()
            } else {
                ""
            };
            let exact = ranker.is_exact(document, id);
            let mut score = signals.score();
            let labels = signals.weights().labels;
            // Without a shared word and without a vector there is nothing to go by.
            if !exact && signals.keyword == 0.0 && signals.meaning.is_none() {
                return None;
            }
            let metadata = document.metadata();
            if !filters.accepts(&metadata) {
                return None;
            }
            let label = if exact {
                score = 1.0;
                Label::Exact
            } else if score >= labels[0] {
                Label::Strong
            } else if score >= labels[1] {
                Label::Related
            } else {
                Label::Weak
            };
            let status = metadata.get("status").and_then(Value::as_str);
            let inactive = status.is_some_and(|status| INACTIVE.contains(&status));
            if inactive && !exact {
                score *= INACTIVE_FACTOR;
            }
            Some(Hit {
                path: format!("{}/{}", folder_name(store), document.path),
                title: document.title.clone(),
                metadata,
                section: String::new(),
                snippet: String::new(),
                score,
                label,
                source: (position, chunk),
            })
        })
        .collect();
    let is_exact = |hit: &Hit| hit.label == Label::Exact;
    hits.sort_by(|a, b| {
        is_exact(b)
            .cmp(&is_exact(a))
            .then(b.score.total_cmp(&a.score))
            .then_with(|| a.path.cmp(&b.path))
    });
    replacements_first(&mut hits);
    let good = hits.iter().filter(|hit| hit.label != Label::Weak).count();
    // Weak matches only fill up a short list, and are noise next to an exact match.
    let exact = hits.iter().any(is_exact);
    let mut place = 0;
    hits.retain(|hit| {
        place += 1;
        hit.label != Label::Weak || (place <= AT_LEAST && !exact)
    });
    let total = hits.len();
    hits.truncate(limit);
    for hit in &mut hits {
        let (document, chunk) = hit.source;
        if let Some(chunk) = index.documents[document].chunks.get(chunk) {
            (hit.section, hit.snippet) = ranker.quote(chunk);
        }
    }
    Ok(Outcome {
        hits,
        total,
        good_match: good > 0,
        semantic,
        warnings,
        notes,
    })
}

fn folder_name(store: &Store) -> String {
    store
        .root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// When a decision and its replacement both match, the replacement comes first (unless the old
/// one was asked for by ID or title).
fn replacements_first(hits: &mut Vec<Hit>) {
    // Each record moves at most once, so a (broken) circle of replacements ends too.
    let mut moved = std::collections::HashSet::new();
    let mut place = 0;
    while place < hits.len() {
        let newer = hits[place].text("superseded_by").map(String::from);
        let found = newer
            .filter(|id| hits[place].label != Label::Exact && !moved.contains(id))
            .and_then(|id| {
                hits.iter()
                    .skip(place + 1)
                    .position(|hit| hit.text("id") == Some(&id))
            });
        match found {
            Some(offset) => {
                let newer = hits.remove(place + 1 + offset);
                moved.extend(newer.text("id").map(String::from));
                hits.insert(place, newer);
                // The moved record may itself be superseded: look at this place again.
            }
            None => place += 1,
        }
    }
}
