//! Search accuracy on the question sets in `benchmark/`.
//!
//! cargo run --release --example benchmark -- benchmark/tuning.txt [--signals FILE] [--misses]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;

use dikt::index::{Corpus, Index, Vectors};
use dikt::search::{Filters, Ranker, search_with};
use dikt::store::Store;
use dikt::{model::Model, setup};
use serde_json::json;

struct Question {
    kind: char,
    text: String,
    /// Position of the right item; none for questions without an answer.
    target: Option<usize>,
}

fn is_ukrainian(text: &str) -> bool {
    text.chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c))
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
        .position(|argument| argument == "--signals")
    {
        signals(
            &arguments[place + 1],
            &index,
            &vectors,
            &model,
            &questions,
            &ids,
        )?;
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
            rows.iter()
                .map(|row| row["id"].as_str().unwrap().to_string())
                .collect()
        },
    );
    let run = |question: &str, semantic: bool| -> Vec<String> {
        fs::write(
            root.join("dikt.toml"),
            format!("[search]\nsemantic = {semantic}\n"),
        )
        .unwrap();
        search_with(
            &store,
            Corpus::Items,
            question,
            &Filters::default(),
            10,
            Some(&model),
        )
        .unwrap()
        .hits
        .iter()
        .map(|hit| hit.metadata["id"].as_str().unwrap().to_string())
        .collect()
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
    search: impl Fn(&str) -> Vec<String>,
) {
    let mut table: BTreeMap<&str, (usize, [usize; 4])> = BTreeMap::new();
    for question in questions {
        let results = search(&question.text);
        let place = match question.target {
            Some(target) => results.iter().position(|id| *id == ids[target]),
            None => results.is_empty().then_some(0),
        };
        let language = if is_ukrainian(&question.text) {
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
}

/// Write the ranking signals of every question and item, for fitting the weights.
fn signals(
    path: &str,
    index: &Index,
    vectors: &Vectors,
    model: &Model,
    questions: &[Question],
    ids: &[String],
) -> dikt::Result<()> {
    let mut file = fs::File::create(path)?;
    writeln!(file, "question,kind,relevant,keyword,meaning,contrast")?;
    for (number, question) in questions.iter().enumerate() {
        let ranker = Ranker::new(&question.text, Some(model.query(&question.text)?));
        for ((signals, _), document) in ranker.rank(index, vectors).iter().zip(&index.documents) {
            let relevant = question
                .target
                .is_some_and(|target| document.path.contains(&ids[target]));
            writeln!(
                file,
                "{number},{},{},{},{},{}",
                question.kind,
                u8::from(relevant),
                signals.keyword,
                signals.meaning.unwrap_or(f32::NAN),
                signals.contrast
            )?;
        }
    }
    Ok(())
}
