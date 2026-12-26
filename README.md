# Brain CLI for macOS

[Hermes Agent skill](#hermes-agent-add-on) · [Build on Mac](#first-search-on-a-mac) · [Benchmarks](BENCHMARKS.md)

**Search your Markdown notes without opening Obsidian.** Brain reads a folder
directly and returns ranked matches with relative file paths, line numbers and
snippets. Pipe JSON to a script, look up a decision from Terminal, or follow
wikilinks across notes. An ordinary Markdown directory works too.

```console
$ ./target/release/brain --vault examples/notes --json find rainwater
{"count":1,"results":[{"line":3,"path":"Garden.md","reason":"phrase","snippet":"Collect rainwater in a covered barrel."}],"truncated":false}
```

## Why use it on a Mac?

* **No running app required.** Search needs no plugin, local REST endpoint,
  MCP server, embedding model or account. Brain reads saved files, not unsaved
  edits or Obsidian's in-memory state.
* **Native Rust executable.** Verified on Apple Silicon. macOS path guards
  reject symlinked roots. Larger collections use bounded parallel reads.
* **One command or a batch.** `find` exits after one query. `find-batch` reuses
  derived data in memory, checks the files again, and leaves no index behind.

On an Apple M5 Pro with Obsidian closed, 1,024 short generated notes took
**3.845 ms per warm query** (median) in one `find-batch` process, versus
**20.554 ms** launching `find` each time. A separate batch peaked at **6 MiB RSS**.
For repeated queries, keep the process open and read one JSON reply per line.
These are sample measurements, not guarantees.
[Reproduce the benchmark](BENCHMARKS.md) or [review the safety model](SECURITY.md).

### Brain or an Obsidian MCP server?

Use Brain for local, read-only shell pipelines. An app-backed MCP integration
can be a better fit for editing, plugin features, or an assistant that expects
a tool server. Some MCP servers also work directly on files. The benchmark below measures Brain alone. It does not establish a speed or
memory advantage over every MCP server.

## Hermes Agent add-on

[Brain for Hermes](skills/brain-macos/SKILL.md) is an optional community skill,
not an official Nous Research plugin. It guides Hermes to search an approved
folder and cite supporting lines. The CLI works independently.

1. Build the CLI below and check the bundled example. Keep the executable in
   a trusted location. The skill does not install Rust or the CLI.
2. Review the linked skill. With Hermes Agent installed, run this in Terminal
   for the desired profile and review any prompts:

   ```sh
   hermes skills install https://raw.githubusercontent.com/Outlaw-Intelligence/brain-cli-macos/3ac8434d1d5f5a6bdde0219687a6527343e214ee/skills/brain-macos/SKILL.md
   ```

   Reviewed SKILL.md SHA256: `266531fc6839c127b639e89b9044a3a7dab114e5930a9a382db0661122d61d67`.

3. Start a fresh Hermes session at the project root. Ask: “Use brain-macos
   with the local release build. Search only examples/notes for rainwater.
   Cite the file and line.” Expect `Garden.md:3`.

Brain searches locally. Hermes can send the query and snippets to its model
provider and record them in logs. Use only material approved for that context.
The skill does not ingest a vault, run a background service or save lessons.

## First search on a Mac

[Download the source ZIP](https://github.com/Outlaw-Intelligence/brain-cli-macos/archive/refs/heads/main.zip)
or [browse releases](https://github.com/Outlaw-Intelligence/brain-cli-macos/releases).
Released under the [MIT License](LICENSE). This is source code, not a signed
Mac application. If you downloaded the ZIP, unzip it, open Terminal in the
extracted directory and start with the `cargo build` line below.

You need the Xcode command line tools and stable Rust with Cargo. No account,
model, API key, Python or background service is needed for search. The first
build may download crates. To use Git instead of the ZIP:

```sh
git clone https://github.com/Outlaw-Intelligence/brain-cli-macos.git
cd brain-cli-macos
cargo build --release --locked
./target/release/brain --vault "$(pwd -P)/examples/notes" --json find rainwater
```

Expect `Garden.md`, line 3, and a snippet mentioning `rainwater`. For a literal
starting with a dash, use `find -- -mulch`. To search your own notes, replace
the example path with a physical folder of Markdown files. Use only trusted,
non-sensitive examples when evaluating the tool. Do not search the entire build tree:
`target/` can contain large test fixtures. A citation is evidence to check,
not a generated answer. Search runs locally and exits.

**Source distribution.** This is the standalone CLI and an optional manual lesson
store, not a hosted service or agent integration. No private lessons or agent
configuration are needed or included. See [setup and limits](START-HERE.md).

## Check a result before relying on it

Ranking is lexical, not semantic. A filename-only hit can have a null line.
In the bundled synthetic evaluation, the expected note appeared first for
74 of 82 answerable queries and in the top five for 76. All 25 negative queries
correctly returned no answers. Six expected answers lacked literal evidence;
for example `ci cd` did not match a note about continuous deployment. Write
aliases in the note when terminology differs. Always inspect the cited text.

To query twice without launching a second process:

```sh
printf '%s\n' rainwater shelves | ./target/release/brain --vault "$(pwd -P)/examples/notes" --json find-batch
```

## Platform

`brain` is macOS-specific. Guarded file opens rely on the Darwin-only
`O_NOFOLLOW_ANY` flag, so the tool targets macOS and is verified on Apple
Silicon with a stable Rust toolchain.

## Build

Requires a stable Rust toolchain. Build with the locked dependency set:

```sh
cargo build --locked
```

The binary is `target/debug/brain` (or `target/release/brain` after
`cargo build --release --locked`).

## Optional local learning companion

Build with `cargo build --release --locked`, then run `./"Try Brain.command"`
on macOS with system Python 3.9 or newer. This exercises citations and the lesson
lifecycle on generated notes. See [the operator guide](START-HERE.md) for the
JSON workflow and `python3 -IB test_learning.py` for regression tests.
Unlike the read-only Rust CLI, `oi.py` saves plaintext in an explicit private
store. Use non-sensitive examples only. It never trains a model, installs a
skill, or automatically approves real lessons. Keep stores outside Git.

## Configuring the vault

`brain` has no built-in default vault. Point it at a vault explicitly, either
per invocation or through the environment:

- `--vault <path>` — explicit vault root (global flag).
- `OBSIDIAN_VAULT_PATH` — environment fallback, used only when `--vault` is
  absent.

Precedence: `--vault` wins over `OBSIDIAN_VAULT_PATH`. If neither is set, or
the value is empty, `brain` fails closed with a generic error and a non-zero
exit. It never falls back to the current directory.

## Quick start (synthetic vault)

This creates a throwaway vault in a temp directory and runs a few commands
against it:

```sh
cargo build --locked

# Run the example in a subshell so it cannot affect the caller's shell.
# `set -eu` aborts on any failed command or unset variable.
(
  set -eu

  # Create a throwaway vault. Abort if mktemp fails or returns an empty path.
  VAULT="$(mktemp -d)"
  [ -n "$VAULT" ] || { echo "error: mktemp -d returned an empty path" >&2; exit 1; }

  # On macOS, $TMPDIR lives under /var, which is a symlink to /private/var.
  # The guarded open rejects symlinked path components, so resolve the
  # physical (symlink-free) path before writing. Abort if resolution fails
  # or returns an empty path.
  VAULT="$(cd "$VAULT" && pwd -P)"
  [ -n "$VAULT" ] || { echo "error: could not resolve a physical vault path" >&2; exit 1; }

  mkdir -p "$VAULT/notes"
  printf '# Alpha\n\nThe alpha note about widgets.\n' > "$VAULT/notes/alpha.md"
  printf '# Bravo\n\nThe bravo note about gadgets.\n' > "$VAULT/notes/bravo.md"

  ./target/debug/brain --vault "$VAULT" list
  ./target/debug/brain --vault "$VAULT" find alpha
  ./target/debug/brain --vault "$VAULT" --json find alpha

  # Environment fallback (CLI --vault still takes precedence).
  OBSIDIAN_VAULT_PATH="$VAULT" ./target/debug/brain find alpha
)
```

## Commands

| Command | Description |
| --- | --- |
| `list [--dir DIR] [--sizes]` | List markdown files in the vault. |
| `read <path> [-n]` | Read a note by vault-relative path. |
| `search <query> [-l N] [-c [N]] [--dir DIR] [-f] [-t TAG]` | Full-text search across notes. |
| `find <query> [-l N]` | Rank notes by relevance to a query. |
| `find-batch [-l N]` | Rank one query per stdin line (requires `--json`). |
| `stats` | Vault statistics. |
| `frontmatter <path>` | Frontmatter metadata for a file. |
| `links <path>` | Outgoing wikilinks from a note. |
| `backlinks <path>` | Incoming links to a note. |
| `orphans` | Notes with no incoming links. |
| `graph [notes...]` | The vault link graph. |

## JSON output

`--json` emits machine-readable JSON on stdout. It is supported for `search`,
`graph`, `links`, `backlinks`, `orphans`, `list`, `stats`, `read`,
`frontmatter`, `find`, and `find-batch`. Using `--json` with any other command
fails closed with a JSON error object and a non-zero exit.

## Batch find

`find-batch` reads one query per line from stdin and writes one JSON object per
line to stdout. It requires `--json`. On the first failing query it emits a
single JSON error object, flushes, and exits non-zero without processing later
lines. Error objects never echo the query, file contents, or vault paths.

## Ranking (`find`)

`find` ranks notes with a BM25-style lexical scorer over casefolded,
Unicode-normalized tokens. Results are tiered:

1. Exact filename-stem match.
2. Exact heading match.
3. Phrase match.
4. Token match.

Within a tier, higher scores rank first; ties break by vault-relative path, so
output is deterministic. Each file contributes at most one hit, with a
best-evidence line and a centered snippet. `count` is the total number of
matches before the limit; `truncated` indicates whether results were capped.

Limitations: matching is lexical, not semantic — it does not understand
synonyms or meaning. Exact token and phrase matching means inflected or
alternate spellings may not match. When several files share a stem or heading,
the tie-break is by path, not by relevance.

## Data handling

`find` and `find-batch` derive per-file data (tokens, headings, term
frequencies) and cache it in process memory for the duration of the run. There
is no disk persistence and no cache is written between invocations. The first
query over a file is cold (it derives data); later queries over byte-identical
content are warm (they reuse derived data). The cache is bounded to the files
present and drops entries for files that disappear.

## Trust and sensitive output

The vault root is the operator-selected trust anchor. `brain` rejects a
symlinked root, skips symlinks inside the vault, prunes excluded directories
(for example `.obsidian`, `.git`, `node_modules`), and reads content through a
guarded open that resists symlink-swap races. Because output contains note
contents, treat `brain` output as sensitive when pointing it at private vaults.
See [SECURITY.md](SECURITY.md) for the guard model and vulnerability reporting.

## Verification

```sh
cargo fmt --check
cargo test --locked
```

Targeted suites: `cargo test --locked --test warm`, `--test rank`, and
`--test portable`.