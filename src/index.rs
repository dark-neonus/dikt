//! Local search index: a disposable cache built from the Markdown files.
//!
//! `<collection>/.dikt-index/` holds, per corpus, `chunks.bin` (parsed files and their search
//! terms) and `vectors.bin` (embeddings). Every read compares the content hash of every source
//! file, so the cache can never disagree with the files; anything unreadable is rebuilt.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::model::{self, DIMENSIONS, Model};
use crate::setup::{self, MODEL};
use crate::store::{Item, KINDS, Store, directory, join_relative, parse_item_text, sections};
use crate::text::{self, CHUNK, fragments, term, without_embedded_files, words};

pub const FOLDER: &str = ".dikt-index";
/// Bump whenever chunking, terms or the layout of `chunks.bin` change: it is then rebuilt.
const CHUNKS_FORMAT: u32 = 2;
/// Bump whenever the layout of `vectors.bin` changes. Vectors are named by the text they stand
/// for, so they stay valid when chunking changes, and need not be computed again.
const VECTORS_FORMAT: u32 = 1;
const MAGIC: &[u8; 8] = b"DIKTIDX\n";
const TITLE_WEIGHT: u16 = 3;
const TAG_WEIGHT: u16 = 2;
/// Passages embedded per step of a build; progress is saved after each step.
const BATCH: usize = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Corpus {
    /// Tasks, ideas, knowledge and decisions
    Items,
    /// context/, docs/, guides/, procedures/ and tools/
    Docs,
}

impl Corpus {
    pub fn name(self) -> &'static str {
        match self {
            Corpus::Items => "items",
            Corpus::Docs => "docs",
        }
    }
}

const DOCS: [&str; 5] = ["context", "docs", "guides", "procedures", "tools"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Part {
    pub section: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chunk {
    pub parts: Vec<Part>,
    /// Hash of the text given to the model; the name of its vector.
    pub key: Key,
    /// (term, weighted count), sorted by term.
    pub words: Vec<(u32, u16)>,
    /// Fragment terms, sorted.
    pub fragments: Vec<u32>,
    pub length: u32,
    /// Written in Cyrillic; similarities are corrected per script.
    pub cyrillic: bool,
}

type Key = [u8; 16];

/// Where a converted document came from.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Origin {
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    /// Relative to the collection, `/`-separated.
    pub path: String,
    hash: [u8; 32],
    /// Why the file cannot be searched, if so.
    pub problem: Option<String>,
    pub title: String,
    metadata: String,
    pub origin: Option<Origin>,
    pub chunks: Vec<Chunk>,
}

impl Document {
    pub fn metadata(&self) -> Map<String, Value> {
        serde_json::from_str(&self.metadata).unwrap_or_default()
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Stored {
    /// Validity of items depends on the tag registry too.
    tags: [u8; 32],
    documents: Vec<Document>,
}

pub struct Index {
    corpus: Corpus,
    folder: PathBuf,
    pub documents: Vec<Document>,
    pub warnings: Vec<String>,
    /// Files parsed again by this refresh.
    pub updated: usize,
    pub removed: usize,
}

fn hash(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// Create the index folder; it ignores itself in Git even if the collection's own
/// `.gitignore` was changed.
fn prepare(store: &Store, corpus: Corpus) -> Result<PathBuf> {
    let base = store.safe_path(FOLDER)?;
    let folder = base.join(corpus.name());
    fs::create_dir_all(&folder)?;
    let ignore = base.join(".gitignore");
    if !ignore.exists() {
        fs::write(ignore, "# Generated search index. Safe to delete.\n*\n")?;
    }
    Ok(folder)
}

impl Index {
    /// Bring the index in line with the files on disk. Only new and changed files are parsed.
    pub fn refresh(store: &Store, corpus: Corpus, reports: bool, full: bool) -> Result<Index> {
        Index::open(store, corpus, reports, full, true)
    }

    /// Like [`Index::refresh`], but leaves the saved index as it is.
    pub fn inspect(store: &Store, corpus: Corpus, reports: bool) -> Result<Index> {
        Index::open(store, corpus, reports, false, false)
    }

    fn open(store: &Store, corpus: Corpus, reports: bool, full: bool, save: bool) -> Result<Index> {
        let base = store.safe_path(FOLDER)?.join(corpus.name());
        let old = if full {
            Stored::default()
        } else {
            read(&base.join("chunks.bin")).unwrap_or_default()
        };
        let known_tags = match corpus {
            Corpus::Items => Some(store.tags()?),
            Corpus::Docs => None,
        };
        let tags = hash(&match corpus {
            Corpus::Items => fs::read(store.root.join("tags.yaml"))?,
            Corpus::Docs => Vec::new(),
        });
        let mut previous: HashMap<String, Document> = if old.tags == tags {
            old.documents
                .into_iter()
                .map(|document| (document.path.clone(), document))
                .collect()
        } else {
            HashMap::new()
        };
        let mut warnings = Vec::new();
        let paths = match corpus {
            Corpus::Items => item_paths(store)?,
            Corpus::Docs => doc_paths(store, reports, &mut warnings)?,
        };
        let read: Vec<(String, Result<Vec<u8>>)> = paths
            .into_par_iter()
            .map(|path| {
                let bytes = store
                    .safe_path(&path)
                    .and_then(|file| Ok(fs::read(file)?))
                    .map_err(|error| Error(format!("{path}: {error}")));
                (path, bytes)
            })
            .collect();
        let hashes: Vec<Option<[u8; 32]>> = read
            .par_iter()
            .map(|(_, bytes)| bytes.as_ref().ok().map(|bytes| hash(bytes)))
            .collect();
        let mut documents = Vec::with_capacity(read.len());
        let mut pending = Vec::new();
        for ((path, bytes), hash) in read.into_iter().zip(hashes) {
            match (bytes, hash) {
                (Ok(bytes), Some(hash)) => match previous.remove(&path) {
                    Some(document) if document.hash == hash => documents.push(document),
                    _ => pending.push((path, bytes, hash)),
                },
                (Err(error), _) => warnings.push(format!("Skipped {error}")),
                (Ok(_), None) => unreachable!("readable files are hashed"),
            }
        }
        let (updated, removed) = (pending.len(), previous.len());
        let parsed: Vec<Document> = pending
            .into_par_iter()
            .map(|(path, bytes, hash)| {
                let mut document = Document {
                    title: String::new(),
                    metadata: "{}".into(),
                    origin: None,
                    chunks: Vec::new(),
                    problem: None,
                    path,
                    hash,
                };
                let outcome = match &known_tags {
                    Some(tags) => item_document(&mut document, bytes, |item, path| {
                        store.validate_item(item, tags)?;
                        crate::store::check_placement(item, path)
                    }),
                    None => doc_document(&mut document, bytes),
                };
                document.problem = outcome.err().map(|error| error.to_string());
                document
            })
            .collect();
        documents.extend(parsed);
        documents.sort_by(|a, b| a.path.cmp(&b.path));

        let mut index = Index {
            corpus,
            folder: base,
            documents,
            warnings,
            updated,
            removed,
        };
        if save && (updated + removed > 0 || full) {
            // The index is only a cache: failing to save it must not fail a search.
            let saved = prepare(store, corpus).and_then(|_| {
                let stored = Stored {
                    tags,
                    documents: std::mem::take(&mut index.documents),
                };
                let result = write(&index.folder.join("chunks.bin"), &stored);
                index.documents = stored.documents;
                result
            });
            if let Err(error) = saved {
                index
                    .warnings
                    .push(format!("Search index not saved: {error}"));
            }
        }
        index.exclude_invalid();
        Ok(index)
    }

    /// Drop unsearchable documents, with a warning naming each file.
    fn exclude_invalid(&mut self) {
        let mut seen: HashMap<String, usize> = HashMap::new();
        if self.corpus == Corpus::Items {
            for document in self.documents.iter().filter(|x| x.problem.is_none()) {
                *seen.entry(identifier(&document.path)).or_default() += 1;
            }
        }
        let warnings = &mut self.warnings;
        self.documents.retain(|document| {
            let problem = document.problem.clone().or_else(|| {
                let id = identifier(&document.path);
                (seen.get(&id) > Some(&1)).then(|| format!("duplicate ID {id}"))
            });
            if let Some(problem) = &problem {
                warnings.push(format!("Skipped {}: {problem}", document.path));
            }
            problem.is_none()
        });
    }

    pub fn chunks(&self) -> impl Iterator<Item = &Chunk> {
        self.documents.iter().flat_map(|document| &document.chunks)
    }

    fn vectors_path(&self) -> PathBuf {
        self.folder.join("vectors.bin")
    }

    pub fn vectors(&self) -> Vectors {
        Vectors::read(&self.vectors_path())
    }

    /// Text for the model, for every chunk without a vector.
    pub fn missing(&self, vectors: &Vectors) -> Vec<(Key, String)> {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for document in &self.documents {
            for chunk in &document.chunks {
                if !vectors.places.contains_key(&chunk.key) && seen.insert(chunk.key) {
                    result.push((chunk.key, passage(&document.title, &chunk.parts)));
                }
            }
        }
        result
    }

    /// Embed what is missing, saving after every batch so that an interrupted build resumes.
    pub fn embed(
        &self,
        store: &Store,
        model: &Model,
        vectors: &mut Vectors,
        full: bool,
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<usize> {
        let folder = prepare(store, self.corpus)?;
        let lock = lock_file(&folder)?;
        lock.lock()?;
        if full {
            *vectors = Vectors::default();
        } else {
            // Another process may have finished some or all of the work while we waited.
            *vectors = self.vectors();
        }
        vectors.compact(&self.vectors_path(), self.chunks().map(|chunk| chunk.key))?;
        let missing = self.missing(vectors);
        for (step, batch) in missing.chunks(BATCH).enumerate() {
            progress(step * BATCH, missing.len());
            let fresh = embed(model, batch)?;
            append(&self.vectors_path(), &fresh)?;
            vectors.extend(fresh);
        }
        Ok(missing.len())
    }

    /// Embed a few missing chunks for one search. Saved when no build is running.
    pub fn embed_few(
        &self,
        store: &Store,
        model: &Model,
        missing: &[(Key, String)],
        vectors: &mut Vectors,
    ) -> Result<()> {
        let fresh = embed(model, missing)?;
        let _ = prepare(store, self.corpus).and_then(|folder| {
            let lock = lock_file(&folder)?;
            if lock.try_lock().is_ok() {
                append(&self.vectors_path(), &fresh)?;
            }
            Ok(())
        });
        vectors.extend(fresh);
        Ok(())
    }

    /// Bytes used on disk.
    pub fn size(&self) -> u64 {
        ["chunks.bin", "vectors.bin"]
            .iter()
            .filter_map(|name| fs::metadata(self.folder.join(name)).ok())
            .map(|file| file.len())
            .sum()
    }
}

fn embed(model: &Model, batch: &[(Key, String)]) -> Result<Vec<(Key, Vec<f32>)>> {
    let texts: Vec<&str> = batch.iter().map(|(_, text)| text.as_str()).collect();
    Ok(batch
        .iter()
        .map(|(key, _)| *key)
        .zip(model::passages(model, &texts)?)
        .collect())
}

/// Held while vectors are written. The operating system releases it if the process dies.
fn lock_file(folder: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join("lock"))?)
}

fn identifier(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.splitn(3, '-').take(2).collect::<Vec<_>>().join("-")
}

// ---------------------------------------------------------------- finding files

fn item_paths(store: &Store) -> Result<Vec<String>> {
    let mut result = Vec::new();
    for (kind, _) in KINDS {
        let folder = directory(kind);
        let Ok(entries) = fs::read_dir(store.safe_path(folder)?) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".md") {
                result.push(format!("{folder}/{name}"));
            }
        }
    }
    result.sort();
    Ok(result)
}

fn doc_paths(store: &Store, reports: bool, warnings: &mut Vec<String>) -> Result<Vec<String>> {
    fn walk(folder: &Path, relative: &str, into: &mut Vec<String>) -> std::io::Result<()> {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let path = format!("{relative}/{name}");
            // Linked folders are not followed, so a link cannot loop or leave the collection.
            if entry.file_type()?.is_dir() {
                walk(&entry.path(), &path, into)?;
            } else if name.to_lowercase().ends_with(".md") && entry.path().is_file() {
                into.push(path);
            }
        }
        Ok(())
    }
    let mut result = Vec::new();
    for folder in DOCS.into_iter().chain(reports.then_some("reports")) {
        let path = store.safe_path(folder)?;
        if path.is_dir()
            && let Err(error) = walk(&path, folder, &mut result)
        {
            warnings.push(format!("Skipped part of {folder}: {error}"));
        }
    }
    result.sort();
    Ok(result)
}

// ---------------------------------------------------------------- reading files

fn utf8(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|_| Error::new("not valid UTF-8"))
}

fn item_document(
    document: &mut Document,
    bytes: Vec<u8>,
    check: impl Fn(&Item, &str) -> Result<()>,
) -> Result<()> {
    let item = parse_item_text(&utf8(bytes)?)?;
    check(&item, &document.path)?;
    let mut parts = Vec::new();
    for (section, (start, end)) in sections(&item.body)? {
        let content = without_embedded_files(&item.body[start..end]);
        let content = content.trim();
        let text = if section == "Log" {
            notes(content)
        } else {
            content.to_string()
        };
        push(&mut parts, section, text);
    }
    push(&mut parts, "Details".into(), details(&item.metadata));
    document.title = item.str("title").to_string();
    document.metadata = serde_json::to_string(&item.metadata).expect("JSON serialization");
    document.chunks = chunks(&document.title, &item.list("tags"), parts);
    Ok(())
}

fn push(parts: &mut Vec<Part>, section: String, text: String) {
    let text = without_embedded_files(&text).into_owned();
    if !text.trim().is_empty() {
        parts.push(Part { section, text });
    }
}

/// What people wrote in the log, without timestamps and automatic entries.
fn notes(log: &str) -> String {
    log.lines()
        .filter_map(|line| match line.split_once("] ") {
            Some((head, note)) if head.starts_with("- ") => {
                head.ends_with("[note").then(|| note.to_string())
            }
            _ => Some(line.to_string()),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Free text held in metadata.
fn details(metadata: &Map<String, Value>) -> String {
    let mut lines = Vec::new();
    for (field, label) in [("source", "Source"), ("revisit_when", "Revisit when")] {
        if let Some(text) = metadata.get(field).and_then(Value::as_str)
            && !text.is_empty()
        {
            lines.push(format!("{label}: {text}"));
        }
    }
    if let Some(Value::Array(entries)) = metadata.get("checklist") {
        for entry in entries {
            let text = entry
                .as_str()
                .or_else(|| entry.as_object()?.values().find_map(|value| value.as_str()));
            lines.extend(text.map(|text| format!("- {text}")));
        }
    }
    if let Some(Value::Object(links)) = metadata.get("links") {
        for (kind, values) in links.iter().filter(|(kind, _)| *kind != "items") {
            for value in values.as_array().into_iter().flatten() {
                lines.extend(value.as_str().map(|value| format!("{kind}: {value}")));
            }
        }
    }
    lines.join("\n")
}

fn doc_document(document: &mut Document, bytes: Vec<u8>) -> Result<()> {
    let text = utf8(bytes)?;
    let (header, body) = front_matter(&text);
    let body = without_embedded_files(body);
    document.origin = header
        .get("source")
        .zip(header.get("source_sha256"))
        .and_then(|(path, sha256)| {
            Some(Origin {
                path: path.as_str()?.to_string(),
                sha256: sha256.as_str()?.to_string(),
            })
        });
    let stem = Path::new(&document.path)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut title = None;
    let mut parts: Vec<Part> = Vec::new();
    let mut section = String::new();
    let mut content = String::new();
    let mut fence: Option<char> = None;
    for line in body.lines() {
        let trimmed = line.trim_start();
        let marker = trimmed.chars().next().filter(|c| {
            matches!(c, '`' | '~') && trimmed.chars().take_while(|x| x == c).count() >= 3
        });
        match (fence, marker) {
            (None, Some(open)) => fence = Some(open),
            (Some(open), Some(close)) if open == close => fence = None,
            _ => {}
        }
        let level = line.chars().take_while(|c| *c == '#').count();
        let heading = line.get(level..).filter(|rest| rest.starts_with(' '));
        match heading {
            Some(heading) if fence.is_none() && marker.is_none() && (1..=6).contains(&level) => {
                push(&mut parts, section.clone(), std::mem::take(&mut content));
                section = heading.trim().trim_end_matches('#').trim().to_string();
                if title.is_none() && level == 1 {
                    title = Some(section.clone());
                }
            }
            _ => {
                content.push_str(line);
                content.push('\n');
            }
        }
    }
    push(&mut parts, section, content);
    document.title = title
        .or_else(|| Some(header.get("title")?.as_str()?.to_string()))
        .filter(|title| !title.is_empty())
        .unwrap_or(stem);
    if parts.is_empty() {
        push(&mut parts, String::new(), document.title.clone());
    }
    document.chunks = chunks(&document.title, &[], parts);
    Ok(())
}

/// Leading YAML block (empty when absent or unreadable) and the remaining text.
pub fn front_matter(text: &str) -> (Map<String, Value>, &str) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let split = || {
        let rest = text
            .strip_prefix("---\n")
            .or_else(|| text.strip_prefix("---\r\n"))?;
        let mut offset = 0;
        for line in rest.split_inclusive('\n') {
            if line.trim_end() == "---" {
                return Some((&rest[..offset], &rest[offset + line.len()..]));
            }
            offset += line.len();
        }
        None
    };
    match split() {
        Some((header, body)) => match crate::yaml::load(header) {
            Ok(Value::Object(header)) => (header, body),
            _ => (Map::new(), body),
        },
        None => (Map::new(), text),
    }
}

// ---------------------------------------------------------------- chunks

/// Short documents stay whole; long ones are split by section, and long sections further.
fn chunks(title: &str, tags: &[String], parts: Vec<Part>) -> Vec<Chunk> {
    let total: usize = parts.iter().map(|part| part.text.chars().count()).sum();
    let groups: Vec<Vec<Part>> = if total <= CHUNK {
        vec![parts]
    } else {
        parts
            .into_iter()
            .flat_map(|part| {
                text::split(&part.text).into_iter().map(move |text| {
                    vec![Part {
                        section: part.section.clone(),
                        text,
                    }]
                })
            })
            .collect()
    };
    groups
        .into_iter()
        .map(|parts| chunk(title, tags, parts))
        .collect()
}

fn chunk(title: &str, tags: &[String], parts: Vec<Part>) -> Chunk {
    let mut counts: BTreeMap<u32, u16> = BTreeMap::new();
    let mut pieces = HashSet::new();
    let mut length = 0u32;
    let mut count = |text: &str, weight: u16| {
        for word in words(text) {
            let entry = counts.entry(term(&word)).or_default();
            *entry = entry.saturating_add(weight);
            length += u32::from(weight);
            pieces.extend(fragments(&word).iter().map(|piece| term(piece)));
        }
    };
    count(title, TITLE_WEIGHT);
    for tag in tags {
        count(tag, TAG_WEIGHT);
    }
    for part in &parts {
        count(&part.section, 1);
        count(&part.text, 1);
    }
    let mut fragments: Vec<u32> = pieces.into_iter().collect();
    fragments.sort_unstable();
    let passage = passage(title, &parts);
    let digest = hash(passage.as_bytes());
    Chunk {
        cyrillic: text::is_cyrillic(&passage),
        key: digest[..16].try_into().expect("16 bytes"),
        words: counts.into_iter().collect(),
        fragments,
        length,
        parts,
    }
}

/// The text the model reads for a chunk.
fn passage(title: &str, parts: &[Part]) -> String {
    let mut result = title.to_string();
    for part in parts {
        result.push('\n');
        result.push_str(&part.text);
    }
    result
}

// ---------------------------------------------------------------- files on disk

fn header(kind: &str, format: u32) -> Vec<u8> {
    let mut header = MAGIC.to_vec();
    header.extend(format.to_le_bytes());
    header.extend(&hash(kind.as_bytes())[..12]);
    header
}

fn read(path: &Path) -> Option<Stored> {
    let bytes = fs::read(path).ok()?;
    let rest = bytes.strip_prefix(header("chunks", CHUNKS_FORMAT).as_slice())?;
    let (checksum, payload) = rest.split_at_checked(4)?;
    if crc32fast::hash(payload).to_le_bytes() != checksum {
        return None;
    }
    postcard::from_bytes(payload).ok()
}

fn write(path: &Path, stored: &Stored) -> Result<()> {
    let payload = postcard::to_stdvec(stored).map_err(|error| Error(error.to_string()))?;
    let mut bytes = header("chunks", CHUNKS_FORMAT);
    bytes.extend(crc32fast::hash(&payload).to_le_bytes());
    bytes.extend(payload);
    replace(path, &bytes)
}

/// Atomic, but without waiting for the disk: a torn file fails its checksum and is rebuilt.
fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    let folder = path.parent().expect("index files have a folder");
    let mut temporary = tempfile::Builder::new()
        .prefix(".dikt-")
        .tempfile_in(folder)?;
    temporary.write_all(bytes)?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

const RECORD: usize = 16 + DIMENSIONS * 4 + 4;

/// Embeddings by chunk key.
#[derive(Default)]
pub struct Vectors {
    places: HashMap<Key, usize>,
    values: Vec<f32>,
}

impl Vectors {
    pub fn get(&self, key: &Key) -> Option<&[f32]> {
        let start = *self.places.get(key)? * DIMENSIONS;
        Some(&self.values[start..start + DIMENSIONS])
    }

    fn insert(&mut self, key: Key, vector: impl IntoIterator<Item = f32>) {
        let place = self.values.len() / DIMENSIONS;
        self.values.extend(vector);
        self.places.insert(key, place);
    }

    fn extend(&mut self, fresh: Vec<(Key, Vec<f32>)>) {
        for (key, vector) in fresh {
            self.insert(key, vector);
        }
    }

    fn read(path: &Path) -> Vectors {
        let mut result = Vectors::default();
        let Ok(bytes) = fs::read(path) else {
            return result;
        };
        let Some(records) = bytes.strip_prefix(header(MODEL, VECTORS_FORMAT).as_slice()) else {
            return result;
        };
        // An unfinished or damaged record is left out and embedded again.
        for record in records.chunks_exact(RECORD) {
            let (body, checksum) = record.split_at(RECORD - 4);
            if crc32fast::hash(body).to_le_bytes() == checksum {
                let (key, vector) = body.split_at(16);
                result.insert(
                    key.try_into().expect("16 bytes"),
                    vector
                        .chunks_exact(4)
                        .map(|bytes| f32::from_le_bytes(bytes.try_into().expect("4 bytes"))),
                );
            }
        }
        result
    }

    /// Rewrite the file with exactly the vectors still in use. The caller holds the lock.
    fn compact(&mut self, path: &Path, used: impl Iterator<Item = Key>) -> Result<()> {
        let used: HashSet<Key> = used.collect();
        let mut kept = Vectors::default();
        let mut bytes = header(MODEL, VECTORS_FORMAT);
        for key in &used {
            if let Some(vector) = self.get(key) {
                bytes.extend(record(key, vector));
                kept.insert(*key, vector.iter().copied());
            }
        }
        if fs::metadata(path).map_or(0, |file| file.len()) != bytes.len() as u64
            || kept.places.len() != self.places.len()
        {
            replace(path, &bytes)?;
        }
        *self = kept;
        Ok(())
    }
}

fn record(key: &Key, vector: &[f32]) -> Vec<u8> {
    let mut bytes = key.to_vec();
    bytes.extend(vector.iter().flat_map(|value| value.to_le_bytes()));
    bytes.extend(crc32fast::hash(&bytes).to_le_bytes());
    bytes
}

/// Add records at the end. The caller holds the lock.
fn append(path: &Path, fresh: &[(Key, Vec<f32>)]) -> Result<()> {
    let expected = header(MODEL, VECTORS_FORMAT);
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    let mut start = vec![0u8; expected.len()];
    if file.read_exact(&mut start).is_err() || start != expected {
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&expected)?;
    }
    // Cut off a record left unfinished by a crash.
    let length = file.metadata()?.len();
    let whole = length - (length - expected.len() as u64) % RECORD as u64;
    file.set_len(whole)?;
    file.seek(SeekFrom::Start(whole))?;
    let bytes: Vec<u8> = fresh
        .iter()
        .flat_map(|(key, vector)| record(key, vector))
        .collect();
    file.write_all(&bytes)?;
    Ok(())
}

/// Converted documents whose original has changed or disappeared since.
pub fn outdated(store: &Store, index: &Index) -> Vec<String> {
    index
        .documents
        .iter()
        .filter_map(|document| {
            let origin = document.origin.as_ref()?;
            let path = resolve_origin(store, &origin.path);
            match fs::read(&path) {
                Ok(bytes) if setup::hex(&hash(&bytes)) == origin.sha256 => None,
                Ok(_) => Some(format!(
                    "{} is out of date: {} has changed. Run `dikt convert` on it again.",
                    document.path, origin.path
                )),
                Err(_) => Some(format!(
                    "{}: original not found: {}",
                    document.path, origin.path
                )),
            }
        })
        .collect()
}

/// Origins are stored relative to the project folder, or absolute when outside it.
pub fn resolve_origin(store: &Store, origin: &str) -> PathBuf {
    let path = Path::new(origin);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        join_relative(store.root.parent().unwrap_or(&store.root), origin)
    }
}
