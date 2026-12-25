//! `dikt how-to-update`: instructions for the way this copy of dikt was installed.

use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Install {
    /// A dependency of a uv project.
    Project,
    /// `uv tool install`.
    Tool,
    /// `uvx`, from uv's cache.
    Uvx,
    /// `cargo install`.
    Cargo,
    /// A downloaded binary, or anything not recognised.
    Unknown,
}

const PROJECT: &str = "uv add --dev dikt-cli --upgrade";
const TOOL: &str = "uv tool upgrade dikt-cli";
const UVX: &str = "uvx --from dikt-cli@latest dikt --version";
const CARGO: &str = "cargo install --git https://github.com/dark-neonus/dikt";
const DOWNLOAD: &str = "https://github.com/dark-neonus/dikt/releases";

/// `executable` must have its links resolved: uv puts a link to the real file on the PATH.
fn detect(executable: &Path) -> Install {
    let Some(home) = executable.parent().and_then(Path::parent) else {
        return Install::Unknown;
    };
    if home.join("uv-receipt.toml").is_file() {
        return Install::Tool;
    }
    if home.join("pyvenv.cfg").is_file() {
        let cached = home.components().any(|part| {
            let name = part.as_os_str().to_string_lossy();
            name.starts_with("archive-v") || name.starts_with("environments-v")
        });
        let project = home
            .parent()
            .is_some_and(|project| project.join("uv.lock").is_file());
        return match (cached, project) {
            (true, _) => Install::Uvx,
            (_, true) => Install::Project,
            _ => Install::Unknown,
        };
    }
    let by_cargo = fs::read_to_string(home.join(".crates.toml"))
        .is_ok_and(|list| list.lines().any(|line| line.starts_with("\"dikt ")));
    if by_cargo {
        Install::Cargo
    } else {
        Install::Unknown
    }
}

fn instructions(install: Install) -> String {
    let (found, dikt) = match install {
        Install::Project => ("installed in this project with uv", "uv run dikt"),
        Install::Tool => ("installed as a global tool with uv", "dikt"),
        Install::Uvx => (
            "run with uvx, without installing it",
            "uvx --from dikt-cli dikt",
        ),
        Install::Cargo => ("installed with cargo", "dikt"),
        Install::Unknown => ("installed in a way dikt does not recognise", "dikt"),
    };
    let mut text = format!(
        "dikt {}, {found}\n\nThis command only prints instructions and changes nothing.\n\n",
        env!("CARGO_PKG_VERSION")
    );
    let update = match install {
        Install::Project => Some(PROJECT),
        Install::Tool => Some(TOOL),
        Install::Uvx => Some(UVX),
        Install::Cargo => Some(CARGO),
        Install::Unknown => None,
    };
    if let Some(update) = update {
        text += &format!("1. Update dikt:\n\n   {update}\n");
    } else {
        text += &format!(
            "1. Update dikt, the way you installed it:

   In a uv project       {PROJECT}
   Global tool (uv)      {TOOL}
   uvx                   {UVX}
   cargo                 {CARGO}
   Standalone binary     download the new version and replace the old file:
                         {DOWNLOAD}
"
        );
    }
    text += &format!(
        "
2. Commit your work, then run this in every project that uses dikt:

   {dikt} validate          # check your items
   {dikt} init --refresh    # update dikt's own docs and agent skills
   git diff{space}  # review what changed
   {dikt} changelog         # see what is new
",
        space = " ".repeat(dikt.len() + 17 - "git diff".len()),
    );
    if install == Install::Unknown {
        text += "\n   In a uv project, write `uv run dikt` instead of `dikt`.\n";
    }
    text += &format!(
        "
`init --refresh` rewrites dikt/README.md, STRUCTURE.md, AGENTS.md, CLAUDE.md and .gitignore,
the dikt skills and prompts, and the marked sections in your root AGENTS.md and CLAUDE.md.
Edits you made there are lost. It never touches items, reports, tags.yaml, dikt.toml,
procedures, Inbox or Scratch.

Extra steps, by the version you update from:
   1.0.0            none; the search index updates itself
   0.2.0 or older   {dikt} index setup    # once per computer, 135 MB: search by meaning
"
    );
    match install {
        Install::Project => {
            text += &format!(
                "
Still the old version? Your pyproject.toml limits it. Remove the limit with:
   uv add --dev \"dikt-cli>={}\" --upgrade
",
                env!("CARGO_PKG_VERSION")
            );
        }
        Install::Tool => {
            text += "\n\"Nothing to upgrade\" although there is a new version? Run:\n   uv tool install dikt-cli@latest\n";
        }
        _ => {}
    }
    text
}

pub fn how_to_update() -> String {
    let install = std::env::current_exe()
        .ok()
        .and_then(|path| dunce::canonicalize(path).ok())
        .map_or(Install::Unknown, |path| detect(&path));
    instructions(install)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_installation_is_recognised_by_the_files_around_it() {
        let folder = tempfile::TempDir::new().unwrap();
        let place = |home: &str, files: &[&str]| {
            let executable = folder.path().join(home).join("bin/dikt");
            fs::create_dir_all(executable.parent().unwrap()).unwrap();
            for file in files {
                fs::write(
                    folder.path().join(file),
                    "\"dikt 1.0.0 (git+x)\" = [\"dikt\"]",
                )
                .unwrap();
            }
            detect(&executable)
        };
        assert_eq!(
            place("app/.venv", &["app/.venv/pyvenv.cfg", "app/uv.lock"]),
            Install::Project
        );
        assert_eq!(
            place("pip/.venv", &["pip/.venv/pyvenv.cfg"]),
            Install::Unknown
        );
        assert_eq!(
            place(
                "tools/dikt-cli",
                &[
                    "tools/dikt-cli/pyvenv.cfg",
                    "tools/dikt-cli/uv-receipt.toml"
                ]
            ),
            Install::Tool
        );
        assert_eq!(
            place("archive-v0/x", &["archive-v0/x/pyvenv.cfg"]),
            Install::Uvx
        );
        assert_eq!(place(".cargo", &[".cargo/.crates.toml"]), Install::Cargo);
        assert_eq!(place("usr", &[]), Install::Unknown);
    }

    #[test]
    fn every_command_is_in_the_tutorial() {
        let tutorial = include_str!("../docs/TUTORIAL.md").replace('\r', "");
        let start = tutorial.find("\n## 16. ").unwrap();
        let section = &tutorial[start..tutorial.find("\n## 17. ").unwrap()];
        for update in [PROJECT, TOOL, UVX, CARGO, DOWNLOAD] {
            assert!(section.contains(update), "{update}");
            assert!(instructions(Install::Unknown).contains(update), "{update}");
        }
        for install in [
            Install::Project,
            Install::Tool,
            Install::Uvx,
            Install::Cargo,
        ] {
            let text = instructions(install);
            for step in [
                "validate",
                "init --refresh",
                "git diff",
                "changelog",
                "index setup",
            ] {
                assert!(text.contains(step) && section.contains(step), "{step}");
            }
        }
        assert!(instructions(Install::Project).contains("uv run dikt init --refresh"));
    }
}
