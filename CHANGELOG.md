# Changelog

All notable changes to dikt. `dikt changelog` prints this file.

## 1.0.1 (2026-12-25)

### Added

- `dikt how-to-update` prints the steps to update dikt for the way it was installed.
- `--threads N` for `search`, `index setup` and `index build`, and `threads` under `[search]` in
  `dikt.toml`. `dikt index status` shows the number in use.

### Changed

- Search and indexing use half of the logical cores instead of all of them.

### Fixed

- Images and other files embedded in Markdown (`data:image/png;base64,...`) are no longer indexed
  as text. They slowed indexing down and appeared as search results. Existing indexes update
  themselves, and only changed parts are processed again.
- Search snippets stay short when a file contains long unbroken text.

## 1.0.0 (2026-12-24)

Search that understands questions, in English and Ukrainian.

### Added

- `dikt search "QUESTION"`: best matches first, combining keyword and semantic search. Every
  result shows its file, section, a snippet, a score and a label (`exact`, `strong`, `related`,
  `weak`). Search says `No good match` when nothing fits well.
- Filters for type, status, tag, author, evidence, relations and creation, update and due dates,
  plus `--where FIELD=VALUE` for any other metadata. They apply before ranking.
- `dikt search --in docs` for `context/`, `docs/`, `guides/`, `procedures/` and `tools/`.
- `dikt index setup`, `build` and `status`. The semantic model (about 135 MB) is downloaded only
  by `index setup`, once per computer, and runs locally on the CPU. Without it, search uses
  keywords.
- The search index updates itself when files change. It lives in the gitignored
  `dikt/.dikt-index/` and can be deleted at any time.
- `dikt convert FILE` turns the text of PDF, DOCX, PPTX, XLSX, XLS, CSV and DOC files into
  Markdown in `docs/`. DOC needs LibreOffice.
- Settings in `dikt.toml` to turn semantic search off and to include reports in document search.
- `dikt changelog` and `dikt meow`.

### Changed

- The installed skills and agent instructions use `dikt search`. Run `dikt init --refresh` in
  existing projects.
- Superseded, rejected, outdated and dropped records rank below current ones in search.
- Errors about unreadable YAML now name the file.
- Building from source needs Rust 1.89 or newer.

### Compatibility

- All 0.2.0 commands and files work unchanged, including `dikt list --query`.

## 0.2.0 (2026-11-20)

### Added

- Hash IDs such as `T-3f9a1c2e`, so that branches which each add items merge without conflicts.
  Sequential IDs from 0.1.0 stay valid.
- Items record their `author`; `dikt list --author` filters by it.
- A recorded example of two agent chats in the README.

### Changed

- `dikt list` shows the oldest items first.
- Agent instructions ask for a search before answering any question.

## 0.1.0 (2026-11-20)

First release.

- Decisions, ideas, knowledge and tasks as validated Markdown files.
- `dikt init` installs the collection plus skills and instructions for Claude Code, GitHub
  Copilot and `AGENTS.md` readers.
- Backlog, daily and weekly reports.
- Prebuilt binaries for Linux, macOS and Windows; `dikt-cli` on PyPI.
