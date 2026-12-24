//! Search accuracy on the question sets in `benchmark/`.
//!
//! cargo run --release --example benchmark -- benchmark/tuning.txt [--misses]
//!
//! To tune again (tuning questions only): `--centres src/centres.bin`, then `--fit`, then copy
//! the printed weights to `src/search.rs`.

use std::collections::BTreeMap;
use std::fs;

use dikt::index::{Corpus, Index, Vectors};
use dikt::model::{DIMENSIONS, Model};
use dikt::search::{Filters, Hit, Ranker, search_with};
use dikt::setup;
use dikt::store::Store;
use dikt::text::is_cyrillic;
use serde_json::json;

struct Question {
    kind: char,
    text: String,
    /// Position of the right item; none for questions without an answer.
    target: Option<usize>,
}

fn main() -> dikt::Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let source = fs::read_to_string(&arguments[0])?;
    let folder = tempfile::tempdir()?;
    let root = folder.path().join("dikt");
    fs::create_dir(&root)?;

    let (mut items, mut questions) = (Vec::new(), Vec::new());
    for line in source
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        if let Some(head) = line.strip_prefix("= ") {
            let head: Vec<&str> = head.split(" | ").collect();
            items.push((head[0], head[1], head[2], ""));
        } else if let Some((kind @ ("p" | "r" | "x" | "n"), text)) = line.split_once(": ") {
            questions.push(Question {
                kind: kind.chars().next().unwrap(),
                text: text.to_string(),
                target: (kind != "n").then(|| items.len() - 1),
            });
        } else {
            items.last_mut().expect("an item before its text").3 = line;
        }
    }
    let mut tags: Vec<&str> = items.iter().map(|item| item.1).collect();
    tags.sort();
    tags.dedup();
    fs::write(
        root.join("tags.yaml"),
        format!("tags: {}\nbroad_tags: []\n", json!(tags)),
    )?;
    let store = Store::new(&root)?;
    let mut ids = Vec::new();
    for (kind, tag, title, text) in &items {
        let mut fields = json!({"tags": [tag]});
        if *kind == "knowledge" {
            fields["source"] = json!("team notes");
        }
        let (description, body) = match text.split_once(" || ") {
            Some((context, decision)) => (
                "",
                vec![
                    ("Context", context.to_string()),
                    ("Decision", decision.to_string()),
                ],
            ),
            None => (*text, vec![]),
        };
        let fields = fields.as_object().cloned().unwrap();
        ids.push(
            store
                .create(kind, title, description, &body, fields)?
                .id()
                .to_string(),
        );
    }
    for question in questions.iter_mut().filter(|question| question.kind == 'x') {
        let target = question.target.unwrap();
        question.text = match question.text.as_str() {
            "id" => ids[target].clone(),
            _ => items[target].2.to_string(),
        };
    }

    let model = setup::load()?;
    let index = Index::refresh(&store, Corpus::Items, false, false)?;
    let mut vectors = Vectors::default();
    index.embed(&store, &model, &mut vectors, false, &mut |_, _| {})?;
    if let Some(place) = arguments
        .iter()
        .position(|argument| argument == "--centres")
    {
        return centres(&arguments[place + 1], &index, &vectors, &model, &questions);
    }
    if arguments.iter().any(|argument| argument == "--fit") {
        return fit(&index, &vectors, &model, &questions, &ids);
    }

    println!("{} items, {} questions", items.len(), questions.len());
    let misses = arguments.iter().any(|argument| argument == "--misses");
    report(
        "list --query (0.2.0)",
        &questions,
        &ids,
        false,
        |question| {
            let (_, out, _) = dikt::cli::run_captured(
                Some(&root),
                &[
                    "list", "--limit", "1000", "--fields", "id", "--query", question,
                ],
            );
            let rows: Vec<serde_json::Value> = serde_json::from_str(&out).unwrap_or_default();
            let id = |row: &serde_json::Value| row["id"].as_str().unwrap().to_string();
            (rows.iter().map(id).collect(), !rows.is_empty())
        },
    );
    let run = |question: &str, semantic: bool| -> (Vec<String>, bool) {
        fs::write(
            root.join("dikt.toml"),
            format!("[search]\nsemantic = {semantic}\n"),
        )
        .unwrap();
        let filters = Filters::default();
        let outcome =
            search_with(&store, Corpus::Items, question, &filters, 10, Some(&model)).unwrap();
        let id = |hit: &Hit| hit.metadata["id"].as_str().unwrap().to_string();
        (outcome.hits.iter().map(id).collect(), outcome.good_match)
    };
    report("keyword", &questions, &ids, false, |question| {
        run(question, false)
    });
    report("hybrid", &questions, &ids, misses, |question| {
        run(question, true)
    });
    Ok(())
}

/// Print accuracy per kind of question.
fn report(
    name: &str,
    questions: &[Question],
    ids: &[String],
    misses: bool,
    search: impl Fn(&str) -> (Vec<String>, bool),
) {
    let mut hidden = 0;
    let mut table: BTreeMap<&str, (usize, [usize; 4])> = BTreeMap::new();
    for question in questions {
        let (results, good) = search(&question.text);
        let place = match question.target {
            Some(target) => results.iter().position(|id| *id == ids[target]),
            None => (!good).then_some(0),
        };
        let language = if is_cyrillic(&question.text) {
            "2 Ukrainian"
        } else {
            "2 English"
        };
        let kind = match question.kind {
            'p' => "3 reworded",
            'r' => "4 rare words",
            'x' => "5 exact ID/title",
            _ => "6 no answer",
        };
        let answerable = question.target.is_some();
        let rows = [
            Some(kind),
            answerable.then_some("1 all"),
            answerable.then_some(language),
        ];
        for row in rows.into_iter().flatten() {
            let entry = table.entry(row).or_default();
            entry.0 += 1;
            for (slot, limit) in [1, 3, 5, 10].into_iter().enumerate() {
                entry.1[slot] += usize::from(place.is_some_and(|place| place < limit));
            }
        }
        if question.target.is_some() && !good {
            hidden += 1;
        }
        if misses && place.is_none_or(|place| place >= 5) {
            println!(
                "  miss [{}] {} -> place {:?}",
                question.kind, question.text, place
            );
        }
    }
    println!(
        "\n{name}\n  {:<18}{:>5}{:>8}{:>8}{:>8}{:>8}",
        "", "n", "top 1", "top 3", "top 5", "top 10"
    );
    for (row, (count, found)) in table {
        let shares = found.map(|x| format!("{:>7.1}%", 100.0 * x as f64 / count as f64));
        if row.starts_with('6') {
            println!(
                "  {:<18}{count:>5}{}  \"no good match\"",
                &row[2..],
                shares[0]
            );
        } else {
            println!("  {:<18}{count:>5}{}", &row[2..], shares.concat());
        }
    }
    println!("  answerable questions called \"no good match\": {hidden}");
}

/// Average embeddings for `src/centres.bin`: questions, then passages; other scripts, then
/// Cyrillic.
fn centres(
    path: &str,
    index: &Index,
    vectors: &Vectors,
    model: &Model,
    questions: &[Question],
) -> dikt::Result<()> {
    let mut sums = vec![(vec![0f64; DIMENSIONS], 0f64); 4];
    let mut add = |place: usize, vector: &[f32]| {
        let (sum, count) = &mut sums[place];
        sum.iter_mut()
            .zip(vector)
            .for_each(|(a, b)| *a += f64::from(*b));
        *count += 1.0;
    };
    for question in questions.iter().filter(|question| question.kind != 'x') {
        add(
            usize::from(is_cyrillic(&question.text)),
            &model.query(&question.text)?,
        );
    }
    for chunk in index.chunks() {
        add(
            2 + usize::from(chunk.cyrillic),
            vectors.get(&chunk.key).expect("embedded"),
        );
    }
    let bytes: Vec<u8> = sums
        .iter()
        .flat_map(|(sum, count)| sum.iter().map(move |value| (value / count) as f32))
        .flat_map(f32::to_le_bytes)
        .collect();
    Ok(fs::write(path, bytes)?)
}

/// Fit the score by logistic regression on every (question, item) pair, and list the best
/// scores of unanswerable questions, which decide the label thresholds.
fn fit(
    index: &Index,
    vectors: &Vectors,
    model: &Model,
    questions: &[Question],
    ids: &[String],
) -> dikt::Result<()> {
    for semantic in [true, false] {
        let mut rows: Vec<(usize, [f64; 3], f64)> = Vec::new();
        for (number, question) in questions.iter().enumerate().filter(|(_, q)| q.kind != 'x') {
            let query = semantic.then(|| model.query(&question.text)).transpose()?;
            let ranked = Ranker::new(&question.text, query).rank(index, vectors);
            for ((signals, _), document) in ranked.iter().zip(&index.documents) {
                let relevant = question
                    .target
                    .is_some_and(|t| document.path.contains(&ids[t]));
                let meaning = f64::from(signals.meaning.unwrap_or(0.0));
                let features = [1.0, f64::from(signals.keyword), meaning];
                rows.push((number, features, f64::from(u8::from(relevant))));
            }
        }
        let chance = |w: &[f64; 3], x: &[f64; 3]| {
            1.0 / (1.0 + (-(0..3).map(|i| w[i] * x[i]).sum::<f64>()).exp())
        };
        let mut weights = [0f64; 3];
        for _ in 0..100 {
            // Newton's method; the small ridge keeps unused features at zero.
            let mut system = [[0f64; 4]; 3];
            for (_, x, y) in &rows {
                let p = chance(&weights, x);
                for i in 0..3 {
                    system[i][3] += x[i] * (y - p);
                    for j in 0..3 {
                        system[i][j] += x[i] * x[j] * p * (1.0 - p);
                    }
                }
            }
            for i in 0..3 {
                system[i][i] += 0.005;
                system[i][3] -= if i > 0 { 0.005 * weights[i] } else { 0.0 };
            }
            for i in 0..3 {
                let row = system[i];
                for (k, other) in system.iter_mut().enumerate().filter(|(k, _)| *k != i) {
                    let _ = k;
                    let factor = other[i] / row[i];
                    (0..4).for_each(|j| other[j] -= factor * row[j]);
                }
            }
            (0..3).for_each(|i| weights[i] += system[i][3] / system[i][i]);
        }
        let mut best = BTreeMap::<usize, (f64, f64)>::new();
        for (number, x, y) in &rows {
            let p = chance(&weights, x);
            let entry = best.entry(*number).or_insert((0.0, 0.0));
            entry.0 = entry.0.max(p);
            entry.1 += y * p;
        }
        let pick = |answerable: bool| {
            let mut scores: Vec<f64> = best
                .iter()
                .filter(|(number, _)| questions[**number].target.is_some() == answerable)
                .map(|(_, (top, right))| if answerable { *right } else { *top })
                .collect();
            scores.sort_by(f64::total_cmp);
            scores
                .iter()
                .map(|score| format!("{score:.3}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        println!("semantic {semantic}: bias, keyword, meaning = {weights:.3?}");
        println!("  best score without an answer: {}", pick(false));
        println!("  score of the right item:      {}\n", pick(true));
    }
    Ok(())
}
