# dikt

**D**ecisions, **i**deas, **k**nowledge and **t**asks as validated local Markdown,
built for people and AI agents working inside a project.

`dikt` is a single Rust binary. It stores items as Markdown files with YAML
frontmatter, validates every write (schemas, tags, references, lifecycle
rules), and generates backlogs and daily/weekly activity reports. Agents get
skills and instructions that tell them to retrieve before reasoning and to
preserve only verified, reusable results.

Highlights:

- **Search by meaning.** `dikt search "QUESTION"` finds records in English and Ukrainian even when they use other words, on your own computer. See [Search](#search).
- **Safe writes.** Every change is validated, and invalid writes touch nothing.
- **Team-friendly IDs.** Items get hash IDs (`T-3f9a1c2e`) and record their author, so branches that each add items [merge without conflicts](#working-in-a-team).
- **Agent-ready.** `dikt init` installs skills and instructions for Claude Code, GitHub Copilot and `AGENTS.md` readers. See the [recorded example](#example-two-agent-chats).

**→ Full guide: [docs/TUTORIAL.md](docs/TUTORIAL.md)**

## Install into a project (uv)

```sh
uv add --dev dikt-cli
uv run dikt init                          # create dikt/ + agent skills and instructions
uv run dikt add task --title "Try DIKT" --tag dikt
uv run dikt index setup                   # optional, once per computer: 135 MB model for search by meaning
```

[`dikt-cli`](https://pypi.org/project/dikt-cli/) ships prebuilt binaries for
Linux, macOS and Windows, so no Rust toolchain is needed.

> Install **`dikt-cli`**; the installed command is `dikt`. The PyPI package
> named `dikt` is an unrelated project, so don't `uv add dikt`.

Other ways to install (details in the [tutorial](docs/TUTORIAL.md#install)):

- As a global tool: `uv tool install dikt-cli`
- Without installing: `uvx --from dikt-cli dikt --help`
- As a standalone binary: download `dikt-<version>-<target>.tar.gz`/`.zip` from the [releases page](https://github.com/dark-neonus/dikt/releases)
- From source (needs Rust ≥ 1.89): `uv add --dev "dikt-cli @ git+https://github.com/dark-neonus/dikt"` or `cargo install --git https://github.com/dark-neonus/dikt`

`dikt init` writes `uv run dikt` into the generated docs when the binary lives
in the project's `.venv`, and plain `dikt` otherwise. Override with `--command`.

### What `dikt init` creates

| Path | Owner | Purpose |
|---|---|---|
| `dikt/dikt.toml` | project | Collection marker used for discovery |
| `dikt/tags.yaml`, `Inbox.md`, `Scratch.md`, `procedures/*` | project | Starter data, never overwritten |
| `dikt/tasks/`, `ideas/`, `knowledge/`, `decisions/`, `reports/`, `context/`, `tools/`, `guides/`, `docs/` | project | Item storage and free-form resources |
| `dikt/README.md`, `STRUCTURE.md`, `AGENTS.md`, `CLAUDE.md`, `.gitignore` | dikt | Managed docs and full agent rules |
| `.claude/skills/dikt*/SKILL.md` | dikt | Claude Code skills (`--agents claude`) |
| `.github/skills/dikt*/SKILL.md`, `.github/prompts/dikt-*.prompt.md` | dikt | GitHub Copilot skills and prompts (`--agents copilot`) |
| Marked section in `AGENTS.md` / `CLAUDE.md` | dikt | Short pointer to the rules (`--agents agents-md`, `claude`) |

Running `init` again is safe: it creates anything that is missing and reports
what differs. `dikt how-to-update` explains how to move to a new version. `dikt init --refresh` rewrites
the managed files and the marked `<!-- dikt:start -->…<!-- dikt:end -->`
sections. It never touches items, reports, `tags.yaml`, procedures, Inbox or
Scratch. Text outside the marked sections of your `AGENTS.md`/`CLAUDE.md` is
always preserved.

## Usage

```sh
dikt add task --title "Fix export" --tag csv-export --priority 2 --due 2026-12-01
dikt search "why does the export fail?"
dikt list --type task --status todo
dikt update T-3f9a1c2e --status in_progress --add-check "Reproduce"
dikt log T-3f9a1c2e "Reproduced with an empty file"
dikt close T-3f9a1c2e --outcome "Fixed; regression test added"
dikt add knowledge --title "..." --source "Benchmark run 2026-11-20" --tag ...
dikt add decision --title "..." --tag ... --based-on K-7d21b0a4 \
  --context "..." --options "..." --decision "..." --consequences "..."
dikt report week
dikt validate
```

`add` prints the new item's ID (here `T-3f9a1c2e` is only an example); use the ID it
returns. `dikt list` shows the oldest items first.

The collection is found by walking up from the current directory and looking
for `dikt.toml` or `dikt/dikt.toml`. You can also pass `--root PATH` (before
the subcommand) or set `DIKT_ROOT`. The installed `dikt/README.md` has the full
command contract, lifecycle and tagging policy. `dikt <command> --help` lists
every option.

## Search

Ask in plain words. The best match comes first, with its file, section and a snippet. These are the
records from the [example below](#example-two-agent-chats), which are in English:

```console
$ dikt search "що любить мій кіт?" --limit 2
0.73 strong  T-75fa1246 [todo task] Buy the cat a new toy
    dikt/tasks/T-75fa1246-buy-the-cat-a-new-toy.md > Description
    Prefer a pink toy.
0.65 strong  K-4aff87c2 [active knowledge] Cat likes the color pink
    dikt/knowledge/K-4aff87c2-cat-likes-the-color-pink.md > Description
    My cat likes pink. Use this when buying things for him. Based on owner observation, not a controlled test.
3 more; use --limit to see them
```

- **Two kinds of search in one.** Keywords find exact terms and IDs; a small language model finds
  other wordings. `dikt index setup` downloads the model once per computer. Without it, search uses
  keywords only.
- **Local.** The model runs on the CPU. Your records and questions are never sent anywhere.
- **Always current.** The index notices changed files by itself. It is gitignored and can be deleted.
- **Leaves your computer usable.** Indexing uses half of the processor cores. `--threads N` changes that.
- **Filters** by type, status, tag, author, dates, relations and any other metadata.
- **Documents too.** `dikt convert report.pdf` turns the text of PDF, Office and CSV files into
  Markdown, and `dikt search "..." --in docs` searches it.

In our [benchmark](docs/BENCHMARK.md), the right record was among the first five for 91% of 160
questions, and first for 67%. About a third of the questions that had no answer still got an
unrelated record labelled as a match, so read a result before relying on it. With 5,000 items, a
search took 0.24 s on a 2018 laptop.

More: [Finding things](docs/TUTORIAL.md#9-finding-things) in the tutorial.

## Example: two agent chats

This is a real, unedited recording of two separate Claude Code sessions
(Claude Sonnet 5.6, started with `claude -p`) in a fresh project where dikt 1.0.0-rc.1
was installed (a local build), and `uv run dikt init` and `uv run dikt index setup` had been run. Nothing else was set up: the
agent found the `dikt` skill and the project instructions by itself. The
sessions could run `dikt`, read files and edit them, and use a few read-only
shell commands. The subject is a cat.

### Chat 1: saving things

Prompt:

```text
I am owner of cat.

I have next tasks: feed him this evening, go buy him new toy tommorow

I have an idea of finding him a friend

After a few playtimes with him I get to know that my cat like pink color, this knowledge can be used when buying him stuff

Also I decided to move his bowl with food to kitchen because in living room it made mess
```

Response:

> I saved everything to the project's DIKT records:
>
> | What | Saved as | ID |
> |---|---|---|
> | Feed him this evening | Task, due today (Dec 24) | `T-e8509d81` |
> | Buy him a new toy, preferably pink | Task, due tomorrow (Dec 25), linked to the pink note | `T-75fa1246` |
> | Find him a friend | Idea, not yet a task | `I-903fc2bd` |
> | He likes pink | Knowledge, based on your observations from playtime | `K-4aff87c2` |
> | Food bowl goes to the kitchen, because it made a mess in the living room | Decision, accepted | `D-f81a1e95` |
>
> **Tomorrow is Christmas Day**, so the pet shop may be closed or close early. Check its hours, or buy the toy this evening if it's still open.
>
> If you haven't moved the bowl yet, do it before this evening's feeding, or tell me and I'll add it as a task.
>
> I also added a few tags (such as `cat`, `feeding` and `toys`) to `dikt/tags.yaml`. The records pass validation but aren't committed; I can commit them as "Add cat care tasks and notes" if you like.

What ended up on disk (`uv run dikt list`; oldest first):

```text
K-4aff87c2 [active] Cat likes the color pink
T-e8509d81 [todo] Feed the cat this evening
T-75fa1246 [todo] Buy the cat a new toy
I-903fc2bd [open] Find a friend for the cat
D-f81a1e95 [accepted] Move the cat food bowl to the kitchen
```

The decision, as the agent stored it (`uv run dikt get D-f81a1e95 --full`):

```markdown
---
schema_version: 1
id: D-f81a1e95
type: decision
title: Move the cat food bowl to the kitchen
author: Alex Morgan
tags:
- cat
- feeding
created: "2026-12-24T20:47:38.053926+02:00"
updated: "2026-12-24T20:47:38.053926+02:00"
links:
  jira: []
  mr: []
  commits: []
  confluence: []
  items: []
status: accepted
decided: "2026-12-24"
revisit: null
revisit_when: ""
based_on: []
supersedes: []
superseded_by: null
---

## Description


## Context
The food bowl in the living room made a mess.

## Options
Keep the bowl in the living room, or move it to the kitchen.

## Decision
Move the bowl to the kitchen.

## Consequences
Expected: less mess in the living room. The cat is fed in the kitchen from now on.

## Log
- 2026-12-24T20:47:38.053974+02:00 [created] Move the cat food bowl to the kitchen
```

### Chat 2: using what was saved

A new chat, with no memory of chat 1. Prompt:

```text
Hello, I want buy my cat a toy, what would you suggest? Why?

Also I have found my cats bowl in kitchen, butI remember that it was in my living room, do you have any idea why is it there?
```

Response:

> **Toy: a pink wand toy (a feather or plush lure on a stick).**
>
> - **Why pink:** your notes say your cat likes pink. That's from watching him play a few times, not a controlled test. Cats also see reds and pinks poorly, so he may be responding to something else about those toys, such as texture or movement.
> - **Why a wand:** this is my general suggestion, not something from your notes. It lets him stalk, chase and pounce, and you get to play with him. Put it away afterwards, because strings can be dangerous if chewed or swallowed.
>
> If you want something he can play with alone, try a pink kicker pillow or a soft ball with no small parts that come off. Your "Buy the cat a new toy" task is due tomorrow, 25 December.
>
> **Bowl: it's in the kitchen because it was decided to move it there.** Your project has an accepted decision dated today, "Move the cat food bowl to the kitchen", recorded under Alex Morgan:
>
> - **Reason:** the bowl was making a mess in the living room.
> - **Plan:** feed him in the kitchen from now on.
>
> So you can leave it where it is. There's also an open task to feed him this evening, in case you haven't yet.

The agent ran two searches before answering, `buying a toy for the cat` and
`cat food bowl moved from living room to kitchen`, then read the records it found. It treated the
pink preference as an informal observation, because that is how it was recorded. It changed nothing
in the collection.

**How reliable is this?** The agent decides whether to look. We ran chat 2 six times on copies of
the project; all six searched first and found the bowl decision. The recording above is the first
of them. Check your own setup with a fresh chat (see the
[tutorial](docs/TUTORIAL.md#12-working-with-ai-agents)).

You can repeat this yourself (needs dikt 1.0.0 or newer):

```sh
mkdir cat-owner && cd cat-owner && git init && uv init --python 3.14
uv add --dev dikt-cli && uv run dikt init && uv run dikt index setup
claude          # then paste the chat 1 prompt, start a new chat, paste the chat 2 prompt
```

## Working in a team

Item IDs are short hashes of the type, title, first ten tags, creation time
and author. Two people who each add an item on their own branch therefore get
different IDs and different files, and Git merges the branches cleanly. Here
both Ada and Grace added a task titled "Update the README" on separate clones,
then Grace pulled. First with dikt 0.1.0 (sequential IDs):

```console
$ git pull --no-rebase
Auto-merging dikt/tasks/T-00001-update-the-readme.md
CONFLICT (add/add): Merge conflict in dikt/tasks/T-00001-update-the-readme.md
Automatic merge failed; fix conflicts and then commit the result.
$ dikt validate
Error: Invalid YAML: could not find expected ':' at line 8 column 1, while scanning a simple key at line 7 column 1
```

And with the current version:

```console
$ git pull --no-rebase
Merge made by the 'ort' strategy.
 dikt/tasks/T-9c7055c3-update-the-readme.md | 29 +++++++++++++++++++++++++++++
 1 file changed, 29 insertions(+)
$ dikt validate
Valid: 2 items
$ dikt list
T-9c7055c3 [todo] Update the README
T-c7a4b990 [todo] Update the README
```

Every new item records its `author` (`--author`, else `$DIKT_AUTHOR`, else
`git config user.name`), and `dikt list --author "Ada"` filters by it. IDs from
0.1.0 stay valid. Two people editing the *same* item, adding tags at the same
spot in `tags.yaml`, or generating the same day's report can still conflict in
Git; see [Git and teams](docs/TUTORIAL.md#14-git-and-teams).

## Development

```sh
cargo test                 # unit and integration tests; semantic ones are skipped
DIKT_TEST_CACHE=~/.cache/dikt cargo test --release   # with them, after `dikt index setup`
cargo clippy --all-targets
cargo run --release --example benchmark -- benchmark/tuning.txt   # search accuracy
uv build                   # binary wheel + sdist via maturin
```

Releasing: bump `version` in `Cargo.toml`, describe the version in `CHANGELOG.md`, commit, then
tag and push (`git tag v1.0.0 && git push origin v1.0.0`). Tags with a hyphen, such as
`v1.0.0-rc.1`, become pre-releases. The `Release` workflow runs the
tests, builds wheels (Linux glibc x86_64/aarch64, Linux musl x86_64, macOS
x86_64/arm64, Windows x86_64), an sdist and standalone binaries, and publishes them with
`SHA256SUMS` as a GitHub release, then uploads the wheels and sdist to PyPI
as `dikt-cli`.

PyPI upload uses [trusted publishing](https://docs.pypi.org/trusted-publishers/)
(no API token). One-time setup on pypi.org → *Your account → Publishing →
Add a new pending publisher*: PyPI project `dikt-cli`, owner `dark-neonus`,
repository `dikt`, workflow `release.yml`, environment `pypi`. To upload an
already-built release, run *Actions → Release → Run workflow* with its tag.

Layout:

```text
src/store.rs     parsing, validation (hand-written schema), IDs, lifecycle, transactional writes
src/views.rs     backlog, decision review flags, daily/weekly reports
src/search.rs    ranking, filters and result text (weights in the constants at the top)
src/index.rs     search index on disk: chunks, vectors, updates
src/model.rs     the embedding model, in plain Rust; tokenizer.rs is its tokenizer
src/setup.rs     model download and verification
src/convert.rs   PDF, Office and CSV files to Markdown
src/cli.rs       clap adapter, projection and filtering
src/init.rs      project installer (templates embedded at compile time)
src/yaml.rs      strict YAML loading and deterministic emitting
templates/       files installed by `dikt init` ({{DIKT}}, {{ROOT}}, {{UP}} placeholders)
tests/           store, cli, views, collaboration, init and search tests
benchmark/       search questions; examples/benchmark.rs runs them (docs/BENCHMARK.md)
```

Keep the core rules in `store`/`views` independent of the CLI adapter. Update
templates, tests and this README together.

## Limits

- Search is not perfect: see the [measured accuracy](docs/BENCHMARK.md). It is tuned for English and Ukrainian.
- The model runs on the CPU only. The first index of 5,000 items takes about two minutes.
- `dikt convert` extracts text only: no images and no OCR. `.doc` files need LibreOffice.
- Multi-file writes roll back on ordinary failures but are not crash-atomic.
- The write lock serializes writers on one machine only, not separate clones.
- There is no delete command and no schema migration command.
- Tags must be registered by editing `tags.yaml`; there is no tag command yet.
- Whether an agent searches DIKT or follows the saving rules is up to the agent. The instructions make it likely, and a fresh-chat check confirms it for your setup.
