//! `dikt convert`: extract the text of office files as Markdown in `docs/`.

use std::fmt::Write as _;
use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;

use calamine::{Data, Reader as _};
use quick_xml::events::Event;
use serde_json::{Map, json};
use sha2::{Digest, Sha256};

use crate::bail;
use crate::error::{Error, Result};
use crate::index::front_matter;
use crate::setup::hex;
use crate::store::{Store, atomic_write, today};

/// Larger archive members are refused: real documents stay far below this.
const MAX_XML: u64 = 512 << 20;

fn fingerprint(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub fn convert(store: &Store, file: &Path, name: Option<&str>, force: bool) -> Result<String> {
    let file =
        dunce::canonicalize(file).map_err(|error| Error(format!("{}: {error}", file.display())))?;
    let bytes = fs::read(&file).map_err(|error| Error(format!("{}: {error}", file.display())))?;
    let stem = file
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let output = format!("docs/{}.md", file_stem(name.unwrap_or(&stem))?);
    let target = store.safe_path(&output)?;
    let source = origin(store, &file);
    let source_sha256 = fingerprint(&bytes);

    if target.exists() && !force {
        let existing = fs::read_to_string(&target)?;
        let (header, body) = front_matter(&existing);
        let field = |name: &str| header.get(name).and_then(|value| value.as_str());
        if field("source") != Some(&source) {
            bail!(
                "{output} already exists and was not made from {source}. Choose another --name, or --force to replace it."
            );
        }
        if field("content_sha256") != Some(&fingerprint(body.trim().as_bytes())) {
            bail!("{output} was edited by hand. Use --force to replace it.");
        }
        if field("source_sha256") == Some(&source_sha256) {
            return Ok(format!("{output}: already up to date"));
        }
    }

    let extension = file
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let text = extract(&file, &extension, bytes)
        .map_err(|error| Error(format!("{}: {error}", file.display())))?;
    let text = tidy(&text);
    if !text.chars().any(char::is_alphanumeric) {
        bail!(
            "{}: no text found (a scanned document or images only?). Nothing was created.",
            file.display()
        );
    }
    let body = format!("# {}\n\n{text}", stem.replace('#', ""));
    let mut header = Map::new();
    header.insert("source".into(), json!(source));
    header.insert("source_sha256".into(), json!(source_sha256));
    header.insert(
        "content_sha256".into(),
        json!(fingerprint(body.trim().as_bytes())),
    );
    header.insert("converted".into(), json!(today().to_string()));
    let header = crate::yaml::dump(&header);
    atomic_write(&target, &format!("---\n{header}---\n\n{body}\n"))?;
    Ok(format!("{output}: converted from {source}"))
}

/// Relative to the project folder when inside it, so that it works on other computers.
fn origin(store: &Store, file: &Path) -> String {
    let project = store.root.parent().unwrap_or(&store.root);
    match file.strip_prefix(project) {
        Ok(relative) => relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => file.display().to_string(),
    }
}

/// A portable file name that keeps letters of any language.
fn file_stem(name: &str) -> Result<String> {
    let name = name.strip_suffix(".md").unwrap_or(name);
    let mut result = String::new();
    for character in name.chars() {
        if character.is_alphanumeric() || matches!(character, '_' | '.') {
            result.push(character);
        } else if !result.is_empty() && !result.ends_with('-') {
            result.push('-');
        }
    }
    let result = result.trim_matches(['-', '.']).to_string();
    if result.is_empty() {
        bail!("Choose a name with letters or digits (--name)");
    }
    Ok(result)
}

/// Trim lines and collapse runs of blank lines.
fn tidy(text: &str) -> String {
    let mut result = String::new();
    let mut blank = 0;
    for line in text.replace('\u{0}', "").lines().map(str::trim_end) {
        if line.is_empty() {
            blank += 1;
            continue;
        }
        if !result.is_empty() {
            result.push_str(if blank > 0 { "\n\n" } else { "\n" });
        }
        blank = 0;
        result.push_str(line);
    }
    result
}

fn extract(file: &Path, extension: &str, bytes: Vec<u8>) -> Result<String> {
    match extension {
        "pdf" => pdf(bytes),
        "docx" => docx(bytes),
        "pptx" => pptx(bytes),
        "xlsx" | "xls" => workbook(bytes),
        "csv" => table(&bytes),
        "doc" => legacy_word(file),
        "" => bail!("files without an extension are not supported"),
        other => {
            bail!("unsupported file type .{other}; supported: pdf, docx, pptx, xlsx, xls, csv, doc")
        }
    }
}

fn pdf(bytes: Vec<u8>) -> Result<String> {
    // The PDF library can panic on malformed files; report that as an ordinary error.
    let worker = std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(move || {
            let hook = std::panic::take_hook();
            std::panic::set_hook(Box::new(|_| {}));
            let result = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(&bytes));
            std::panic::set_hook(hook);
            result
        })?;
    match worker.join() {
        Ok(Ok(Ok(text))) => Ok(text),
        Ok(Ok(Err(error))) => bail!("cannot read this PDF: {error}"),
        _ => bail!("cannot read this PDF: the file is damaged or uses an unsupported feature"),
    }
}

type Archive = zip::ZipArchive<Cursor<Vec<u8>>>;

fn archive(bytes: Vec<u8>) -> Result<Archive> {
    zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| Error(format!("not a readable Office file: {error}")))
}

fn member(archive: &mut Archive, name: &str) -> Result<String> {
    let entry = archive
        .by_name(name)
        .map_err(|error| Error(format!("not a readable Office file: {name}: {error}")))?;
    let mut text = String::new();
    entry
        .take(MAX_XML)
        .read_to_string(&mut text)
        .map_err(|error| Error(format!("{name}: {error}")))?;
    Ok(text)
}

/// Text of Word and PowerPoint XML, which use the same element names: `p` paragraph, `t` text,
/// `tab`, `br`, `tbl`/`tr`/`tc` table parts. Headings, list items and tables become Markdown;
/// a table inside a table becomes text of the outer cell.
fn office_text(xml: &str) -> Result<String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut result = String::new();
    let mut paragraph = String::new();
    let mut prefix = String::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let (mut in_text, mut tables) = (false, 0usize);
    let fail = |error: &dyn std::fmt::Display| Error(format!("damaged document: {error}"));
    loop {
        let event = reader.read_event().map_err(|error| fail(&error))?;
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(element) | Event::Empty(element) => match element.local_name().as_ref() {
                "t" => in_text = !empty,
                "tab" => paragraph.push(' '),
                "br" | "cr" => paragraph.push('\n'),
                "pStyle" => {
                    for attribute in element.attributes().flatten() {
                        if attribute.key.local_name().as_ref() == "val" {
                            prefix = heading(&attribute.value);
                        }
                    }
                }
                "numPr" if prefix.is_empty() => prefix = "- ".into(),
                "tbl" if !empty => tables += 1,
                "tr" if tables == 1 => rows.push(Vec::new()),
                "tc" if tables == 1 => {
                    if let Some(row) = rows.last_mut() {
                        row.push(String::new());
                    }
                }
                _ => {}
            },
            Event::Text(text) if in_text => paragraph.push_str(&text),
            Event::GeneralRef(reference) if in_text => match reference.resolve_char_ref() {
                Ok(Some(character)) => paragraph.push(character),
                _ => paragraph.push_str(
                    quick_xml::escape::resolve_predefined_entity(&reference).unwrap_or(""),
                ),
            },
            Event::End(element) => match element.local_name().as_ref() {
                "t" => in_text = false,
                "p" => {
                    let text = paragraph.trim();
                    let cell = rows.last_mut().and_then(|row| row.last_mut());
                    match cell {
                        Some(cell) if tables > 0 => {
                            cell.push_str(text);
                            cell.push(' ');
                        }
                        _ if !text.is_empty() => {
                            let _ = write!(result, "{prefix}{text}\n\n");
                        }
                        _ => {}
                    }
                    paragraph.clear();
                    prefix.clear();
                }
                "tbl" => {
                    tables = tables.saturating_sub(1);
                    if tables == 0 {
                        result.push_str(&markdown_table(rows.drain(..)));
                        result.push('\n');
                    }
                }
                _ => {}
            },
            Event::Eof => return Ok(result),
            _ => {}
        }
    }
}

fn heading(style: &str) -> String {
    let lower = style.to_lowercase();
    let level = lower
        .strip_prefix("heading")
        .and_then(|level| level.trim().parse::<usize>().ok());
    match level {
        Some(level) => format!("{} ", "#".repeat((level + 1).clamp(2, 6))),
        None if lower == "title" => "## ".into(),
        None if lower.starts_with("list") => "- ".into(),
        None => String::new(),
    }
}

fn docx(bytes: Vec<u8>) -> Result<String> {
    office_text(&member(&mut archive(bytes)?, "word/document.xml")?)
}

fn pptx(bytes: Vec<u8>) -> Result<String> {
    let mut archive = archive(bytes)?;
    let mut slides: Vec<(u32, String)> = archive
        .file_names()
        .filter_map(|name| {
            let name = name.ok()?;
            let number = name
                .strip_prefix("ppt/slides/slide")?
                .strip_suffix(".xml")?;
            Some((number.parse().ok()?, name.to_string()))
        })
        .collect();
    slides.sort();
    let mut result = String::new();
    for (place, (_, name)) in slides.iter().enumerate() {
        let text = office_text(&member(&mut archive, name)?)?;
        if !text.trim().is_empty() {
            let _ = write!(result, "## Slide {}\n\n{text}\n\n", place + 1);
        }
    }
    Ok(result)
}

fn workbook(bytes: Vec<u8>) -> Result<String> {
    let mut workbook = calamine::open_workbook_auto_from_rs(Cursor::new(bytes))
        .map_err(|error| Error(format!("cannot read this workbook: {error}")))?;
    let mut result = String::new();
    for name in workbook.sheet_names() {
        let sheet = workbook
            .worksheet_range(&name)
            .map_err(|error| Error(format!("sheet {name}: {error}")))?;
        let rows = sheet.rows().map(|row| {
            row.iter()
                .map(|cell| match cell {
                    Data::Empty => String::new(),
                    Data::DateTime(value) => value
                        .as_datetime()
                        .map(|date| date.to_string().trim_end_matches(" 00:00:00").to_string())
                        .unwrap_or_else(|| value.to_string()),
                    other => other.to_string(),
                })
                .collect()
        });
        let text = markdown_table(rows);
        if !text.is_empty() {
            let _ = write!(result, "## {name}\n\n{text}\n\n");
        }
    }
    Ok(result)
}

fn table(bytes: &[u8]) -> Result<String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::new("not UTF-8 text; save the file as CSV UTF-8 and try again"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let first = text.lines().next().unwrap_or("");
    let delimiter = b",;\t"
        .iter()
        .copied()
        .max_by_key(|delimiter| {
            (
                first.matches(*delimiter as char).count(),
                *delimiter == b',',
            )
        })
        .unwrap_or(b',');
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(text.as_bytes());
    let rows = reader
        .records()
        .map(|row| {
            row.map(|row| row.iter().map(String::from).collect())
                .map_err(|error| Error(error.to_string()))
        })
        .collect::<Result<Vec<Vec<String>>>>()?;
    Ok(markdown_table(rows.into_iter()))
}

/// The first nonempty row becomes the header.
fn markdown_table(rows: impl Iterator<Item = Vec<String>>) -> String {
    let mut result = String::new();
    for row in rows {
        let cells: Vec<String> = row
            .iter()
            .map(|cell| {
                cell.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .replace('|', "\\|")
            })
            .collect();
        if cells.iter().all(String::is_empty) {
            continue;
        }
        let first = result.is_empty();
        let _ = writeln!(result, "| {} |", cells.join(" | "));
        if first {
            let _ = writeln!(result, "|{}", " --- |".repeat(cells.len()));
        }
    }
    result
}

/// Old binary Word files, through LibreOffice.
fn legacy_word(file: &Path) -> Result<String> {
    let folder = tempfile::tempdir()?;
    let profile = folder.path().join("profile");
    let candidates = [
        "soffice",
        "libreoffice",
        "/Applications/LibreOffice.app/Contents/MacOS/soffice",
        r"C:\Program Files\LibreOffice\program\soffice.exe",
    ];
    for program in candidates {
        // A separate profile keeps this independent of a LibreOffice window the user has open.
        let started = std::process::Command::new(program)
            .arg(format!(
                "-env:UserInstallation=file://{}{}",
                if cfg!(windows) { "/" } else { "" },
                profile.display().to_string().replace('\\', "/")
            ))
            .args(["--headless", "--convert-to", "docx", "--outdir"])
            .arg(folder.path())
            .arg(file)
            .output();
        match started {
            Err(_) => continue,
            Ok(_) => {
                let converted = fs::read_dir(folder.path())?
                    .flatten()
                    .map(|entry| entry.path())
                    .find(|path| path.extension().is_some_and(|x| x == "docx"));
                let Some(converted) = converted else {
                    bail!("LibreOffice could not convert this file");
                };
                return docx(fs::read(converted)?);
            }
        }
    }
    bail!(
        "old .doc files need LibreOffice (https://www.libreoffice.org). Install it, or save the file as .docx."
    )
}
