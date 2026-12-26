# brain

A fast, read-only command-line tool for searching and ranking a markdown
vault — an Obsidian-style folder of `.md` notes.

## First search on a Mac

You need Git, the Xcode command line tools and stable Rust with Cargo. No account,
model, API key, Python or background service is needed for search. The first
build may download crates. From a new directory:

```sh
git clone --branch feat/mac-learning https://github.com/Outlaw-Intelligence/brain-cli-macos.git
cd brain-cli-macos
cargo build --release --locked
./target/release/brain --vault "$(pwd -P)/examples/notes" --json find rainwater
```

Expect `Garden.md`, line 3, and a snippet mentioning `rainwater`. For a literal
starting with a dash, use `find -- -mulch`. To search your own notes, replace
the example path with a physical folder of Markdown files. Use only trusted,
non-sensitive examples for this candidate. Do not search the entire build tree:
`target/` can contain large test fixtures. A citation is evidence to check,
not a generated answer. Search runs locally and exits.

**Candidate branch.** This is the standalone CLI and an optional manual lesson
store, not a hosted service or agent integration. No private lessons or agent
configuration are needed or included. See [setup and limits](START-HERE.md).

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