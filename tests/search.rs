//! Search, index, conversion and the small commands, through the real executable.
//!
//! Tests of semantic search need the model. They run when `DIKT_TEST_CACHE` names a cache folder
//! filled by `dikt index setup` (as in CI) and are skipped otherwise.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;

struct Project {
    dir: TempDir,
    cache: PathBuf,
}

struct Output {
    code: i32,
    out: String,
    err: String,
}

impl Project {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let cache = dir.path().join("empty-cache");
        let project = Project { dir, cache };
        fs::create_dir(project.root()).unwrap();
        fs::write(project.root().join("dikt.toml"), "schema_version = 1\n").unwrap();
        fs::write(
            project.root().join("tags.yaml"),
            "tags: [home, cat, server]\nbroad_tags: []\n",
        )
        .unwrap();
        project
    }

    /// With the semantic model, or `None` when it is not available.
    fn semantic() -> Option<Self> {
        let Some(cache) = std::env::var_os("DIKT_TEST_CACHE") else {
            eprintln!("skipped: DIKT_TEST_CACHE is not set");
            return None;
        };
        let mut project = Project::new();
        project.cache = cache.into();
        Some(project)
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("dikt")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dikt"));
        command
            .current_dir(self.dir.path())
            .env("DIKT_CACHE_DIR", &self.cache)
            .env("DIKT_AUTHOR", "Alex Morgan")
            .env_remove("DIKT_ROOT")
            .args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        let output = self.command(args).output().unwrap();
        Output {
            code: output.status.code().unwrap(),
            out: String::from_utf8(output.stdout).unwrap().replace('\r', ""),
            err: String::from_utf8(output.stderr).unwrap().replace('\r', ""),
        }
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert_eq!(output.code, 0, "{args:?}: {}{}", output.out, output.err);
        output.out
    }

    fn add(&self, kind: &str, title: &str, text: &str, more: &[&str]) -> String {
        let mut args = vec!["add", kind, "--title", title, "--description", text];
        args.extend(["--tag", "home"]);
        if kind == "knowledge" {
            args.extend(["--source", "notes"]);
        }
        args.extend(more);
        self.ok(&args).trim().to_string()
    }

    fn search(&self, args: &[&str]) -> Value {
        let mut full = vec!["search", "--json"];
        full.extend(args);
        serde_json::from_str(&self.ok(&full)).unwrap()
    }

    fn ids(&self, args: &[&str]) -> Vec<String> {
        self.search(args)["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_string())
            .collect()
    }

    fn file(&self, id: &str) -> PathBuf {
        for folder in ["tasks", "ideas", "knowledge", "decisions"] {
            for entry in fs::read_dir(self.root().join(folder)).into_iter().flatten() {
                let path = entry.unwrap().path();
                if path.file_name().unwrap().to_string_lossy().starts_with(id) {
                    return path;
                }
            }
        }
        panic!("no file for {id}");
    }

    fn index(&self, name: &str) -> PathBuf {
        self.root().join(".dikt-index").join(name)
    }
}

fn files(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/files")
        .join(name)
}

fn accepted(project: &Project, title: &str, text: &str) -> String {
    project.add(
        "decision",
        title,
        "",
        &[
            "--status",
            "accepted",
            "--context",
            text,
            "--options",
            "a or b",
            "--decision",
            text,
            "--consequences",
            "none",
        ],
    )
}

#[test]
fn keyword_search_works_without_the_model_and_says_so() {
    let project = Project::new();
    let bowl = project.add(
        "knowledge",
        "Bowl in the kitchen",
        "The bowl moved because of the mess.",
        &[],
    );
    project.add("task", "Pay rent", "Before Friday.", &[]);
    let output = project.run(&["search", "why did the bowl move?"]);
    assert_eq!(output.code, 0);
    assert!(output.out.contains(&bowl) && !output.out.contains("Pay rent"));
    assert!(output.err.contains("Keyword-only") && output.err.contains("dikt index setup"));
    let json = project.search(&["bowl"]);
    assert_eq!(json["mode"], "keyword");
    assert_eq!(json["good_match"], true);
}

#[test]
fn results_carry_source_section_snippet_score_and_label() {
    let project = Project::new();
    let id = accepted(&project, "Food place", "The aardvark eats in the kitchen.");
    let json = project.search(&["aardvark"]);
    let row = &json["results"][0];
    assert_eq!(row["id"], id.as_str());
    assert_eq!(row["type"], "decision");
    assert_eq!(row["status"], "accepted");
    assert_eq!(row["title"], "Food place");
    assert_eq!(row["section"], "Context");
    assert!(row["snippet"].as_str().unwrap().contains("aardvark eats"));
    let path = row["path"].as_str().unwrap();
    assert!(path.starts_with("dikt/decisions/") && project.dir.path().join(path).is_file());
    let score = row["score"].as_f64().unwrap();
    assert!((0.0..=1.0).contains(&score));
    assert!(["exact", "strong", "related", "weak"].contains(&row["label"].as_str().unwrap()));
    let text = project.ok(&["search", "aardvark"]);
    for part in [
        id.as_str(),
        "accepted decision",
        "Food place",
        path,
        "> Context",
        "aardvark eats",
    ] {
        assert!(text.contains(part), "{part} in {text}");
    }
}

#[test]
fn exact_id_and_title_come_first() {
    let project = Project::new();
    for n in 0..4 {
        project.add(
            "idea",
            &format!("Red bicycle red bicycle {n}"),
            "Red bicycle, red bicycle.",
            &[],
        );
    }
    let id = project.add("task", "Red bicycle", "Sell it.", &[]);
    for question in [
        id.as_str(),
        &id.to_lowercase(),
        "Red bicycle",
        "red BICYCLE?",
    ] {
        let json = project.search(&[question]);
        assert_eq!(json["results"][0]["id"], id.as_str(), "{question}");
        assert_eq!(json["results"][0]["label"], "exact");
        assert_eq!(json["results"][0]["score"], 1.0);
    }
}

#[test]
fn ukrainian_word_forms_and_apostrophes_match() {
    let project = Project::new();
    let bowl = project.add(
        "knowledge",
        "Кухня",
        "Тут стоять миски, а раніше миску тримали у вітальні.",
        &[],
    );
    let ball = project.add("task", "Купити м’яч", "Для дитини.", &[]);
    project.add("idea", "Нова лампа", "Повісити у коридорі.", &[]);
    assert_eq!(project.ids(&["миска"]), [bowl.as_str()]);
    assert_eq!(project.ids(&["де м'яч?"]), [ball.as_str()]);
}

#[test]
fn rare_words_outweigh_common_ones() {
    let project = Project::new();
    for n in 0..6 {
        project.add(
            "task",
            &format!("Server job {n}"),
            "Restart the server and check the server log.",
            &[],
        );
    }
    let rare = project.add(
        "knowledge",
        "Note",
        "The zstd dictionary must be rebuilt on the machine.",
        &[],
    );
    assert_eq!(project.ids(&["server zstd"])[0], rare);
}

#[test]
fn replaced_records_are_labelled_and_ranked_below_their_replacement() {
    let project = Project::new();
    let old = accepted(
        &project,
        "Bowl spot for the bowl",
        "The bowl stays in the living room, bowl bowl.",
    );
    let new = accepted(&project, "Kitchen", "The bowl goes to the kitchen.");
    assert_eq!(
        project.ids(&["bowl"])[0],
        old,
        "older one matches better before"
    );
    project.ok(&["supersede", &old, "--by", &new]);
    let json = project.search(&["bowl"]);
    assert_eq!(json["results"][0]["id"], new.as_str());
    assert_eq!(json["results"][1]["status"], "superseded");
    assert_eq!(json["results"][1]["superseded_by"], new.as_str());
    let text = project.ok(&["search", "bowl"]);
    assert!(text.contains("superseded decision") && text.contains(&format!("Replaced by {new}")));
    // Asking for the old record itself still finds it first.
    assert_eq!(project.ids(&[&old])[0], old);
}

#[test]
fn a_broken_item_is_reported_and_does_not_block_search() {
    let project = Project::new();
    let good = project.add("task", "Water the cactus", "Monthly.", &[]);
    let bad = project.add("task", "Water the ficus", "Weekly.", &[]);
    fs::write(project.file(&bad), "---\nid: [broken\n---\n").unwrap();
    let output = project.run(&["search", "water"]);
    assert_eq!(output.code, 0);
    assert!(output.out.contains(&good) && !output.out.contains(&bad));
    assert!(output.err.contains("Skipped tasks/") && output.err.contains(&bad));
    // Still reported when the file is unchanged since the last search.
    assert!(project.run(&["search", "water"]).err.contains(&bad));
    // A copy with the same ID is ambiguous: neither is shown.
    let path = project.file(&good);
    fs::copy(&path, path.with_file_name(format!("{good}-copy.md"))).unwrap();
    let output = project.run(&["search", "cactus"]);
    assert!(output.err.contains("duplicate ID") && !output.out.contains(&good));
}

#[test]
fn every_filter_works_alone_and_combined() {
    let project = Project::new();
    let base = project.add(
        "knowledge",
        "Lamp facts",
        "About the lamp.",
        &["--tag", "cat"],
    );
    let task = project.add(
        "task",
        "Lamp repair",
        "Fix the lamp.",
        &["--due", "2030-05-10", "--priority", "1", "--author", "Kim"],
    );
    let decision = project.add(
        "decision",
        "Lamp choice",
        "Which lamp.",
        &["--based-on", &base],
    );
    project.ok(&["update", &task, "--link", &format!("items={base}")]);
    project.ok(&["update", &task, "--link", "jira=ABC-1"]);
    let all = 3;
    let check = |args: &[&str], expected: &[&String]| {
        let mut full = vec!["lamp"];
        full.extend(args);
        let mut found = project.ids(&full);
        let mut expected: Vec<String> = expected.iter().map(|id| id.to_string()).collect();
        found.sort();
        expected.sort();
        assert_eq!(found, expected, "{args:?}");
    };
    assert_eq!(project.ids(&["lamp"]).len(), all);
    check(&["--type", "task"], &[&task]);
    check(
        &["--type", "task", "--type", "decision"],
        &[&task, &decision],
    );
    check(&["--status", "proposed"], &[&decision]);
    check(&["--tag", "cat"], &[&base]);
    check(&["--tag", "cat", "--tag", "home"], &[&base]);
    check(&["--author", "Kim"], &[&task]);
    check(&["--based-on", &base], &[&decision]);
    check(&["--related", &base], &[&task, &decision]);
    check(&["--due-before", "2030-05-10"], &[&task]);
    check(&["--due-after", "2030-05-11"], &[]);
    check(
        &["--created-after", "2020-01-01"],
        &[&base, &task, &decision],
    );
    check(&["--created-before", "2020-01-01"], &[]);
    check(&["--updated-after", "2999-01-01"], &[]);
    check(
        &["--updated-before", "2999-01-01"],
        &[&base, &task, &decision],
    );
    check(&["--where", "priority=1"], &[&task]);
    check(&["--where", "due=2030-05-10"], &[&task]);
    check(&["--where", "links.jira=ABC-1"], &[&task]);
    check(&["--where", "source=notes"], &[&base]);
    check(&["--type", "task", "--author", "Alex Morgan"], &[]);
    check(
        &[
            "--related",
            &base,
            "--type",
            "decision",
            "--where",
            "status=proposed",
        ],
        &[&decision],
    );
    for bad in [
        ["--where", "colour=red"],
        ["--where", "status"],
        ["--type", "note"],
        ["--created-after", "yesterday"],
    ] {
        assert_eq!(
            project.run(&["search", "lamp", bad[0], bad[1]]).code,
            2,
            "{bad:?}"
        );
    }
}

#[test]
fn filters_apply_before_the_limit() {
    let project = Project::new();
    for n in 0..12 {
        project.add(
            "task",
            &format!("Lamp lamp lamp {n}"),
            "Lamp lamp lamp.",
            &[],
        );
    }
    let idea = project.add(
        "idea",
        "Something else entirely",
        "It mentions one lamp among many other words here.",
        &[],
    );
    assert!(!project.ids(&["lamp", "--limit", "3"]).contains(&idea));
    assert_eq!(
        project.ids(&["lamp", "--limit", "3", "--type", "idea"]),
        [idea]
    );
}

#[test]
fn unanswerable_questions_get_no_good_match() {
    let project = Project::new();
    project.add("task", "Feed the cat", "In the evening.", &[]);
    assert_eq!(
        project.ok(&["search", "quantum chromodynamics"]).trim(),
        "No good match."
    );
    let json = project.search(&["quantum chromodynamics"]);
    assert_eq!(json["good_match"], false);
    assert_eq!(project.run(&["search", " ?! "]).code, 2);
}

#[test]
fn changes_are_found_by_content_even_with_the_same_size_and_time() {
    let project = Project::new();
    let id = project.add("task", "Paint", "Use green paint", &[]);
    assert_eq!(project.ids(&["green"]), [id.as_str()]);
    let path = project.file(&id);
    let before = fs::metadata(&path).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, text.replace("green", "ochre")).unwrap();
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(before.modified().unwrap()).unwrap();
    drop(file);
    assert_eq!(fs::metadata(&path).unwrap().len(), before.len());
    assert_eq!(project.ids(&["ochre"]), [id.as_str()]);
    assert!(project.ids(&["green"]).is_empty());
    fs::remove_file(&path).unwrap();
    assert!(project.ids(&["ochre"]).is_empty());
}

#[test]
fn only_changed_files_are_indexed_again_and_sources_stay_untouched() {
    let project = Project::new();
    let ids: Vec<String> = (0..5)
        .map(|n| project.add("task", &format!("Job {n}"), "Text.", &[]))
        .collect();
    let sources = || -> Vec<Vec<u8>> {
        ids.iter()
            .map(|id| fs::read(project.file(id)).unwrap())
            .collect()
    };
    let before = sources();
    assert!(
        project
            .ok(&["index", "build"])
            .contains("items: 5 files (5 updated, 0 removed)")
    );
    assert!(
        project
            .ok(&["index", "build"])
            .contains("items: 5 files (0 updated, 0 removed)")
    );
    project.ok(&["search", "job"]);
    assert_eq!(sources(), before);
    project.ok(&["log", &ids[0], "Progress"]);
    assert!(
        project
            .ok(&["index", "status"])
            .contains("1 new or changed")
    );
    assert!(
        project
            .ok(&["index", "build"])
            .contains("(1 updated, 0 removed)")
    );
    fs::remove_file(project.file(&ids[1])).unwrap();
    assert!(
        project
            .ok(&["index", "build"])
            .contains("items: 4 files (0 updated, 1 removed)")
    );
    assert!(
        project
            .ok(&["index", "build", "--full"])
            .contains("items: 4 files (4 updated")
    );
}

#[test]
fn the_index_can_be_deleted_damaged_or_outdated() {
    let project = Project::new();
    let id = project.add("task", "Feed the cat", "Evening.", &[]);
    let found = || assert_eq!(project.ids(&["cat"]), [id.as_str()]);
    found();
    let chunks = project.index("items/chunks.bin");
    let good = fs::read(&chunks).unwrap();
    fs::remove_dir_all(project.root().join(".dikt-index")).unwrap();
    found();
    assert_eq!(fs::read(&chunks).unwrap(), good);
    let mut flipped = good.clone();
    *flipped.last_mut().unwrap() ^= 0xff;
    let mut other_format = good.clone();
    other_format[8] ^= 0xff;
    for bad in [
        &good[..good.len() / 2],
        b"garbage",
        b"",
        &flipped,
        &other_format,
    ] {
        fs::write(&chunks, bad).unwrap();
        found();
        assert_eq!(fs::read(&chunks).unwrap(), good, "rebuilt");
    }
}

#[test]
fn tag_registry_changes_are_noticed() {
    let project = Project::new();
    let id = project.add("task", "Feed the cat", "Evening.", &[]);
    assert_eq!(project.ids(&["cat"]), [id.as_str()]);
    let tags = project.root().join("tags.yaml");
    fs::write(&tags, "tags: [cat]\nbroad_tags: []\n").unwrap();
    let output = project.run(&["search", "cat"]);
    assert!(output.err.contains("Unknown tags") && !output.out.contains(&id));
}

#[test]
fn git_never_sees_the_index() {
    let project = Project::new();
    project.add("task", "Feed the cat", "Evening.", &[]);
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(project.dir.path())
            .args(args)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    let before = git(&["status", "--porcelain", "-uall"]);
    project.ok(&["index", "build"]);
    project.ok(&["search", "cat"]);
    assert!(project.index("items/chunks.bin").is_file());
    assert_eq!(git(&["status", "--porcelain", "-uall"]), before);
}

#[test]
fn many_processes_can_search_and_build_at_once() {
    let project = Project::semantic().unwrap_or_else(Project::new);
    for n in 0..10 {
        project.add("task", &format!("Feed cat number {n}"), "Evening.", &[]);
    }
    let running: Vec<_> = (0..8)
        .map(|n| {
            let args: &[&str] = if n % 2 == 0 {
                &["index", "build"]
            } else {
                &["search", "feed cat"]
            };
            let mut command = project.command(args);
            command
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            command.spawn().unwrap()
        })
        .collect();
    for child in running {
        let output = child.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{err}");
        assert!(!err.contains("not saved"), "{err}");
    }
    let status = project.ok(&["index", "status"]);
    assert!(
        status.contains("items: 10 files, 0 new or changed, 0 deleted"),
        "{status}"
    );
    assert_eq!(project.ids(&["feed cat"]).len(), 10);
}

#[test]
fn long_items_are_split_and_name_the_right_section() {
    let project = Project::new();
    let filler = "Ordinary words fill this section up. ".repeat(40);
    let id = project.add(
        "decision",
        "Long one",
        &filler,
        &[
            "--context",
            &filler,
            "--options",
            &format!("{filler}\n\nThe walrus option. {filler}"),
            "--decision",
            &filler,
        ],
    );
    let json = project.search(&["walrus"]);
    assert_eq!(json["results"][0]["id"], id.as_str());
    assert_eq!(json["results"][0]["section"], "Options");
    assert!(
        json["results"][0]["snippet"]
            .as_str()
            .unwrap()
            .contains("walrus option")
    );
}

#[test]
fn notes_sources_and_checklists_are_searchable() {
    let project = Project::new();
    let id = project.add("task", "Trip", "Plan it.", &[]);
    project.ok(&["log", &id, "Booked the zeppelin"]);
    project.ok(&["update", &id, "--add-check", "Buy sunscreen"]);
    let fact = project.ok(&[
        "add",
        "knowledge",
        "--title",
        "Fact",
        "--tag",
        "home",
        "--source",
        "Almanac",
    ]);
    assert_eq!(project.ids(&["zeppelin"]), [id.as_str()]);
    assert_eq!(project.ids(&["sunscreen"]), [id.as_str()]);
    assert_eq!(project.ids(&["almanac"]), [fact.trim()]);
}

#[test]
fn docs_are_a_separate_index_without_reports() {
    let project = Project::new();
    let item = project.add("task", "Deploy", "Deploy the gadget.", &[]);
    for (path, text) in [
        (
            "guides/deploy.md",
            "# Deploy guide\n\nIntro.\n\n## Steps\n\nPush the gadget button.\n\n```\n# not a heading\n```\n",
        ),
        ("procedures/deep/er.md", "Restart the gadget twice.\n"),
        (
            "reports/daily/2026/2026-01-01.md",
            "# Report\n\nGadget gadget.\n",
        ),
        ("docs/ignored.txt", "gadget"),
    ] {
        let path = project.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    assert_eq!(project.ids(&["gadget"]), [item]);
    let paths = |json: Value| -> Vec<String> {
        let mut paths: Vec<String> = json["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["path"].as_str().unwrap().to_string())
            .collect();
        paths.sort();
        paths
    };
    let json = project.search(&["gadget", "--in", "docs"]);
    assert_eq!(
        paths(json.clone()),
        ["dikt/guides/deploy.md", "dikt/procedures/deep/er.md"]
    );
    let guide = json["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["title"] == "Deploy guide")
        .unwrap();
    assert_eq!(guide["section"], "Steps");
    assert_eq!(
        project
            .run(&["search", "gadget", "--in", "docs", "--type", "task"])
            .code,
        2
    );
    fs::write(project.root().join("dikt.toml"), "[docs]\nreports = true\n").unwrap();
    assert_eq!(paths(project.search(&["gadget", "--in", "docs"])).len(), 3);
}

#[test]
fn conversion_extracts_text_from_every_format() {
    let project = Project::new();
    let cases: [(&str, &[&str]); 7] = [
        (
            "bridges.pdf",
            &[
                "Пішохідний міст",
                "Cost & schedule < 90 days",
                "Рибальський",
            ],
        ),
        (
            "bridges.docx",
            &[
                "## Мости міста",
                "Cost & schedule < 90 days.",
                "- Перевірити опори",
                "| Bridge | Length |\n| --- | --- |\n| Рибальський | 428 |",
            ],
        ),
        (
            "roadmap.pptx",
            &[
                "## Slide 1",
                "Запуск у квітні",
                "glaciologist",
                "## Slide 2",
            ],
        ),
        (
            "stock.xlsx",
            &["## Склад", "| Ліхтар \\| LED | 12.5 | 2026-03-04 |"],
        ),
        (
            "stock.xls",
            &["## Склад", "| Ліхтар \\| LED | 12.5 | 2026-03-04 |"],
        ),
        (
            "people.csv",
            &["| Ім’я | Місто |", "| Олена | Львів; центр |"],
        ),
        ("bridges.doc", &["Пішохідний міст"]),
    ];
    for (name, expected) in cases {
        let output = project.run(&["convert", files(name).to_str().unwrap(), "--name", name]);
        if name.ends_with(".doc") && output.code == 2 {
            assert!(output.err.contains("LibreOffice"), "{}", output.err);
            continue;
        }
        assert_eq!(output.code, 0, "{name}: {}", output.err);
        let text = fs::read_to_string(project.root().join(format!("docs/{name}.md"))).unwrap();
        for part in expected {
            assert!(text.contains(part), "{part:?} in {name}:\n{text}");
        }
    }
    let json = project.search(&["glaciologist", "--in", "docs"]);
    assert_eq!(json["results"][0]["path"], "dikt/docs/roadmap.pptx.md");
}

#[test]
fn unreadable_files_create_nothing() {
    let project = Project::new();
    let scan = project.run(&["convert", files("scan.pdf").to_str().unwrap()]);
    assert_eq!(scan.code, 2);
    assert!(scan.err.contains("no text found"));
    for (name, bytes) in [
        ("a.pdf", "%PDF-1.4 nonsense"),
        ("a.docx", "nonsense"),
        ("a.xlsx", "nonsense"),
        ("a.odt", "x"),
        ("a.csv", ""),
    ] {
        let path = project.dir.path().join(name);
        fs::write(&path, bytes).unwrap();
        let output = project.run(&["convert", path.to_str().unwrap()]);
        assert_eq!(output.code, 2, "{name}: {}", output.out);
        assert!(!output.err.contains("panicked"), "{}", output.err);
    }
    assert!(!project.root().join("docs").exists());
}

#[test]
fn conversion_tracks_the_original_and_protects_edits() {
    let project = Project::new();
    let source = project.dir.path().join("my list.csv");
    fs::write(&source, "Thing,Count\nlantern,3\n").unwrap();
    let convert = |more: &[&str]| {
        let mut args = vec!["convert", source.to_str().unwrap()];
        args.extend(more);
        project.run(&args)
    };
    assert_eq!(convert(&[]).code, 0);
    let target = project.root().join("docs/my-list.md");
    assert!(
        fs::read_to_string(&target)
            .unwrap()
            .contains("source: my list.csv")
    );
    assert!(convert(&[]).out.contains("already up to date"));
    let docs = || project.run(&["search", "lantern", "--in", "docs"]);
    assert!(!docs().err.contains("out of date"));

    fs::write(&source, "Thing,Count\nlantern,4\n").unwrap();
    assert!(docs().err.contains("docs/my-list.md is out of date"));
    assert!(
        project
            .run(&["index", "status"])
            .err
            .contains("out of date")
    );
    assert_eq!(convert(&[]).code, 0);
    assert!(
        fs::read_to_string(&target)
            .unwrap()
            .contains("| lantern | 4 |")
    );
    assert!(!docs().err.contains("out of date"));

    let edited = fs::read_to_string(&target).unwrap() + "\nMy remark.\n";
    fs::write(&target, &edited).unwrap();
    let refused = convert(&[]);
    assert_eq!(refused.code, 2);
    assert!(refused.err.contains("edited by hand"));
    assert_eq!(fs::read_to_string(&target).unwrap(), edited);
    assert_eq!(convert(&["--force"]).code, 0);
    assert!(!fs::read_to_string(&target).unwrap().contains("My remark"));

    fs::write(project.root().join("docs/other.md"), "Mine.\n").unwrap();
    assert_eq!(convert(&["--name", "other"]).code, 2);
    assert_eq!(convert(&["--name", "../../escape"]).code, 0);
    assert!(project.root().join("docs/escape.md").is_file());
    fs::remove_file(&source).unwrap();
    assert!(docs().err.contains("original not found"));
}

#[test]
fn a_damaged_model_is_rejected() {
    let project = Project::new();
    let folder = project.dir.path().join("download");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("tokenizer.json"), "{}").unwrap();
    fs::write(folder.join("model.onnx"), "x").unwrap();
    let output = project.run(&["index", "setup", "--from", folder.to_str().unwrap()]);
    assert_eq!(output.code, 2);
    assert!(output.err.contains("checksum"), "{}", output.err);
    let leftovers: Vec<_> = walk(&project.cache);
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

fn walk(folder: &Path) -> Vec<PathBuf> {
    let mut result = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.path().is_dir() {
            result.extend(walk(&entry.path()));
        } else {
            result.push(entry.path());
        }
    }
    result
}

#[test]
fn a_bad_setting_is_an_error_and_unknown_ones_are_ignored() {
    let project = Project::new();
    project.add("task", "Feed the cat", "Evening.", &[]);
    let settings = project.root().join("dikt.toml");
    fs::write(
        &settings,
        "schema_version = 1\nfuture = true\n[search]\nnew = 1\n",
    )
    .unwrap();
    project.ok(&["search", "cat"]);
    fs::write(&settings, "[search]\nsemantic = \"maybe\"\n").unwrap();
    let output = project.run(&["search", "cat"]);
    assert_eq!(output.code, 2);
    assert!(output.err.contains("dikt.toml"));
}

#[test]
fn changelog_and_cat_need_no_collection() {
    let folder = TempDir::new().unwrap();
    let run = |argument: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_dikt"))
            .current_dir(folder.path())
            .env_remove("DIKT_ROOT")
            .arg(argument)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().replace('\r', "")
    };
    let changelog = include_str!("../CHANGELOG.md").replace('\r', "");
    assert_eq!(run("changelog").trim_end(), changelog.trim_end());
    let version = env!("CARGO_PKG_VERSION").split('-').next().unwrap();
    assert!(changelog.contains(&format!("## {version}")));
    assert_eq!(run("meow"), "  ^~^  ,\n ('Y') )\n /   \\/\n(\\|||/) meow\n");
}

const IMAGE_NOTE: &str =
    "# Camera notes\n\n## Tile size\n\nThe tile side equals two flight altitudes.\n\n";

/// Base64 of 40 KB that look random, as in a real image.
fn image() -> String {
    let mut state = 1u32;
    let characters = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let random = (0..53_336).map(|_| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        characters[(state >> 26) as usize] as char
    });
    format!("iVBORw0KGgo{}", random.collect::<String>())
}

/// Parts in an index, from `dikt index status`.
fn parts(project: &Project, corpus: &str) -> usize {
    let status = project.ok(&["index", "status"]);
    let line = status
        .lines()
        .find(|line| line.starts_with(corpus))
        .unwrap();
    let before = line.split(" parts not embedded").next().unwrap();
    before.rsplit(' ').next().unwrap().parse().unwrap()
}

/// An idea with a text too long for a command line on Windows.
fn add_long(project: &Project, title: &str, text: &str) -> String {
    let id = project.add("idea", title, "", &[]);
    let file = project.dir.path().join("text.md");
    fs::write(&file, text).unwrap();
    let file = file.to_str().unwrap();
    project.ok(&["edit", &id, "--section", "Description", "--file", file]);
    id
}

fn image_forms() -> [String; 4] {
    let image = image();
    [
        format!("![][image1]\n\n[image1]: <data:image/png;base64,{image}>\n"),
        format!("![][image1]\n\n[image1]: data:image/jpeg;base64,{image}\n"),
        format!("![wiring diagram](data:image/svg+xml;base64,{image})\n\nLens cleaned weekly.\n"),
        format!(
            "<img alt=\"wiring diagram\" src=\"data:image/png;base64,{image}\">\n\nLens cleaned weekly.\n"
        ),
    ]
}

#[test]
fn embedded_images_are_not_indexed() {
    let project = &Project::new();
    for (number, form) in image_forms().iter().enumerate() {
        let id = add_long(
            project,
            &format!("Camera idea {number}"),
            &format!("Two altitudes.\n\n{form}"),
        );
        let path = project.root().join("context/camera.md");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let note = format!("{IMAGE_NOTE}{form}");
        fs::write(&path, &note).unwrap();
        let item = fs::read(project.file(&id)).unwrap();
        project.ok(&["index", "build"]);
        assert_eq!(parts(project, "docs"), 1, "form {number}");
        assert_eq!(parts(project, "items"), number + 1, "form {number}");
        for question in [
            "what is the camera battery capacity?",
            "xK9 qZ7",
            "tile size",
            "wiring diagram",
            "weekly lens",
        ] {
            for corpus in ["docs", "items"] {
                let found = project.search(&[question, "--in", corpus]);
                for row in found["results"].as_array().unwrap() {
                    let snippet = row["snippet"].as_str().unwrap();
                    assert!(
                        snippet.chars().count() < 200 && !snippet.contains("base64"),
                        "{snippet}"
                    );
                }
                let answered = match question {
                    "xK9 qZ7" => false,
                    "tile size" if corpus == "docs" => true,
                    "wiring diagram" | "weekly lens" if number >= 2 => true,
                    _ => continue,
                };
                assert_eq!(
                    found["good_match"], answered,
                    "form {number}: {question} in {corpus}"
                );
            }
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), note);
        assert_eq!(fs::read(project.file(&id)).unwrap(), item);
    }
}

#[test]
fn snippets_stay_short_without_word_boundaries() {
    let project = Project::new();
    project.add(
        "task",
        "Fix the script",
        &format!("wombat {}", format!("{} ", "x9".repeat(300)).repeat(40)),
        &[],
    );
    let found = project.search(&["wombat"]);
    let snippet = found["results"][0]["snippet"].as_str().unwrap();
    assert!(
        snippet.contains("wombat") && snippet.chars().count() < 620,
        "{snippet}"
    );
}

#[test]
fn the_number_of_threads_can_be_chosen() {
    let project = Project::new();
    project.add("task", "Feed the cat", "Evening.", &[]);
    let status = |args: &[&str], variable: Option<&str>| {
        let mut command = project.command(&[&["index", "status"], args].concat());
        command.env_remove("RAYON_NUM_THREADS");
        command.envs(variable.map(|value| ("RAYON_NUM_THREADS", value)));
        let output = String::from_utf8(command.output().unwrap().stdout).unwrap();
        output.lines().last().unwrap_or_default().to_string()
    };
    let cores = std::thread::available_parallelism().unwrap().get();
    let half = format!(
        "Threads: {} (half of {cores} logical cores)",
        (cores / 2).max(1)
    );
    assert_eq!(status(&[], None), half);
    assert_eq!(status(&[], Some("0")), half);
    fs::write(project.root().join("dikt.toml"), "[search]\nthreads = 3\n").unwrap();
    assert_eq!(status(&[], None), "Threads: 3 (dikt.toml)");
    assert_eq!(status(&[], Some("5")), "Threads: 5 (RAYON_NUM_THREADS)");
    assert_eq!(
        status(&["--threads", "2"], Some("5")),
        "Threads: 2 (--threads)"
    );

    for args in [["search", "cat"], ["index", "build"], ["index", "setup"]] {
        for bad in ["0", "-1", "many", "257"] {
            let output = project.run(&[&args[..], &[&format!("--threads={bad}")]].concat());
            assert_eq!(output.code, 2, "{args:?} {bad}");
            assert!(output.err.contains("--threads"), "{}", output.err);
        }
        let help = project.ok(&[&args[..], &["--help"]].concat());
        assert!(help.contains("--threads <N>") && help.contains("half of the logical cores"));
    }
    for bad in ["0", "257", "-1", "\"all\""] {
        fs::write(
            project.root().join("dikt.toml"),
            format!("[search]\nthreads = {bad}\n"),
        )
        .unwrap();
        let output = project.run(&["search", "cat"]);
        assert_eq!(output.code, 2);
        assert!(
            output.err.contains("dikt.toml") && output.err.contains("threads"),
            "{}",
            output.err
        );
    }
}

#[test]
fn how_to_update_needs_no_collection_and_changes_nothing() {
    let folder = TempDir::new().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_dikt"))
        .current_dir(folder.path())
        .env_remove("DIKT_ROOT")
        .arg("how-to-update")
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with(&format!("dikt {}, ", env!("CARGO_PKG_VERSION"))));
    // A test build is not a known kind of installation, so every one is listed.
    for method in [
        "uv add --dev",
        "uv tool upgrade",
        "uvx",
        "cargo install",
        "releases",
    ] {
        assert!(text.contains(method), "{method}: {text}");
    }
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
}

// ------------------------------------------------------------ with the semantic model

#[test]
fn embedded_images_change_no_semantic_result() {
    let Some(project) = Project::semantic() else {
        return;
    };
    let data = image();
    for form in image_forms() {
        let results = |form: &str| {
            for folder in ["ideas", "context", ".dikt-index"] {
                let _ = fs::remove_dir_all(project.root().join(folder));
            }
            add_long(
                &project,
                "Camera idea",
                &format!("Two altitudes.\n\n{form}"),
            );
            fs::create_dir_all(project.root().join("context")).unwrap();
            fs::write(
                project.root().join("context/camera.md"),
                format!("{IMAGE_NOTE}{form}"),
            )
            .unwrap();
            let mut rows = Vec::new();
            for question in [
                "what is the camera battery capacity?",
                "xK9 qZ7",
                "tile size",
                "wiring diagram",
            ] {
                for corpus in ["docs", "items"] {
                    let found = project.search(&[question, "--in", corpus]);
                    let row = &found["results"][0];
                    assert_eq!(found["mode"], "hybrid");
                    let kept =
                        ["score", "label", "section", "snippet"].map(|name| row[name].clone());
                    rows.push((question, corpus, found["good_match"].clone(), kept));
                }
            }
            rows
        };
        let with = results(&form);
        // The same text, with the address of the image empty or its definition absent.
        let without = match form.find("\n[image1]: ") {
            Some(definition) => form[..definition].to_string(),
            None => {
                let start = form.find("data:").unwrap();
                let end = form.find(&data).unwrap() + data.len();
                format!("{}{}", &form[..start], &form[end..])
            }
        };
        assert_eq!(with, results(&without));
        for (question, corpus, good, _) in with {
            if corpus == "docs" {
                assert_eq!(
                    good,
                    question == "tile size" || form.contains(question),
                    "{question}"
                );
            }
        }
    }
}

#[test]
fn results_do_not_depend_on_the_number_of_threads() {
    let Some(project) = Project::semantic() else {
        return;
    };
    for number in 0..30 {
        project.add(
            "task",
            &format!("Chore {number}"),
            &format!("Water plant {number} and wash the dishes."),
            &[],
        );
    }
    let run = |threads: &str| {
        let _ = fs::remove_dir_all(project.root().join(".dikt-index"));
        project.ok(&["index", "build", "--threads", threads]);
        project.ok(&[
            "search",
            "looking after flowers",
            "--limit",
            "30",
            "--json",
            "--threads",
            threads,
        ])
    };
    let one = run("1");
    assert!(one.contains("\"hybrid\""));
    assert_eq!(run("4"), one);
    assert_eq!(run("7"), one);
}

#[test]
fn semantic_search_finds_items_without_shared_words() {
    let Some(project) = Project::semantic() else {
        return;
    };
    let hours = project.add(
        "knowledge",
        "Phone line until six",
        "The hotline closes at 18:00, later only e-mail is answered.",
        &[],
    );
    let plants = project.add("task", "Water the ficus", "Every Sunday.", &[]);
    let cat = project.add(
        "decision",
        "Миска стоїть на кухні",
        "Кіт їсть на кухні, бо у вітальні було брудно.",
        &[],
    );
    let first = |question: &str| project.ids(&[question])[0].clone();
    assert_eq!(
        project.search(&["when do you stop taking calls?"])["mode"],
        "hybrid"
    );
    assert_eq!(first("when do you stop taking calls?"), hours);
    assert_eq!(first("до котрої можна подзвонити?"), hours);
    assert_eq!(first("how do I look after my plants?"), plants);
    assert_eq!(first("where does our pet have its meals?"), cat);
    let json = project.search(&["Kubernetes ingress timeout"]);
    assert_eq!(json["good_match"], false);
    assert!(
        json["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["label"] == "weak")
    );
}

#[test]
fn semantic_search_can_be_turned_off() {
    let Some(project) = Project::semantic() else {
        return;
    };
    project.add("task", "Feed the cat", "Evening.", &[]);
    fs::write(
        project.root().join("dikt.toml"),
        "[search]\nsemantic = false\n",
    )
    .unwrap();
    assert_eq!(project.search(&["cat"])["mode"], "keyword");
    assert!(project.run(&["search", "cat"]).err.contains("turned off"));
    assert!(!project.index("items/vectors.bin").exists());
}

#[test]
fn builds_resume_and_embed_only_what_is_missing() {
    let Some(project) = Project::semantic() else {
        return;
    };
    let ids: Vec<String> = (0..12)
        .map(|n| project.add("task", &format!("Job {n}"), &format!("Text {n}."), &[]))
        .collect();
    // Too many new parts for a search: keyword search covers them and says so.
    let output = project.run(&["search", "job"]);
    assert!(
        output.err.contains("12 new or changed parts") && output.err.contains("dikt index build")
    );
    assert!(output.out.contains("Job"));
    let embedded = |expected: &str| {
        let out = project.ok(&["index", "build"]);
        let line = out.lines().next().unwrap().to_string();
        assert!(
            line.ends_with(&format!(" {expected} parts embedded")),
            "{line}"
        );
    };
    embedded("12");
    embedded("0");
    // Cut the file inside the eighth vector, as a crash would.
    let vectors = project.index("items/vectors.bin");
    let bytes = fs::read(&vectors).unwrap();
    let record = 16 + 384 * 4 + 4;
    let header = bytes.len() - 12 * record;
    fs::write(&vectors, &bytes[..header + 7 * record + 100]).unwrap();
    embedded("5");
    // One damaged vector.
    let mut bytes = fs::read(&vectors).unwrap();
    bytes[header + 3 * record + 50] ^= 0xff;
    fs::write(&vectors, &bytes).unwrap();
    embedded("1");
    // Vectors of another model.
    bytes[header - 1] ^= 0xff;
    fs::write(&vectors, &bytes).unwrap();
    embedded("12");
    // One edited item: a search embeds it by itself.
    project.ok(&[
        "edit",
        &ids[3],
        "--section",
        "Description",
        "--text",
        "Wash the windows.",
    ]);
    assert_eq!(project.ids(&["cleaning glass panes"])[0], ids[3]);
    embedded("0");
}
