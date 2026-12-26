# Brain for macOS • standalone source candidate

From a source checkout, build first with `cargo build --release --locked`. Run `./"Try Brain.command"` from this directory or open the local command file in Finder. It runs the release binary with generated notes, then starts separate local CLI processes for a recorded failure, a reviewed fix, two uses and retirement. The synthetic reviewer is a test fixture, not human approval. No network, agent, install, scheduler, automatic skill update or real notes required. Requires macOS and /usr/bin/python3 (tested 3.9.6). This is a local source build, not notarized for distribution. Do not bypass platform protections.

## Optional supervised install (candidate, not a stable release)

Use only a trusted checkout and build. After `cargo build --release --locked`,
run `python3 -IB test_install.py` and `python3 -IB test_quality.py`. The latter
checks regression floors, not release targets: 74 first and 76 top five out of
82, at most six citation errors, 25 correct absences, no leaks. Six expected
answers lack literal evidence; do not assume semantic recall. Large vault
latency is not certified. Use only non-sensitive local project documentation.

The installer is optional. On a new Mac, create the prefix first with `mkdir -p "$HOME/.local/bin" "$HOME/.local/share"` if needed. For an existing user-owned physical `~/.local` with `bin` and `share` directories
and no conflicting commands, run `/usr/bin/python3 -IB install_local.py "$HOME/.local"`
without sudo. It creates a new private `share/brain-maci` (0700) containing
`target/release/brain`, `oi.py` and a wrapper using `/usr/bin/python3 -IB` with
the absolute script path and quoted arguments. It creates `bin/brain` and
`bin/brain-oi` links only if vacant. No PATH edits. Check `command -v brain`
and `command -v brain-oi` or use their absolute paths. Use `brain-oi` instead
of `python3 -IB oi.py` in the examples below, with a separate private store.

No existing executable is replaced. Each link is exclusive, not a transaction
across both links. If interrupted, inspect the directory and both links before
retrying. To roll back, use the previous executable by absolute path and move
only the two verified links pointing into `share/brain-maci` out of `bin` to a
private backup directory. Leave any event logs intact. No agent hook is installed.

## Optional manual workflow in Terminal

From the checkout, create an empty store **outside the repository**. This example uses a temporary directory, not a durable backup:

```sh
STORE=$(mktemp -d) && STORE=$(cd "$STORE" && pwd -P) && printf 'Store: %s\n' "$STORE"
```

Stop if creation fails. To use a durable store instead, select a new physical directory outside the checkout, on private local storage, and set its permissions to `0700`. Keep this private 0700 directory on local storage. To continue in another shell use its original absolute path. Run `python3 -IB oi.py --home "$STORE" --project sample OPERATION` with one UTF-8 JSON object on standard input, terminated by EOF. The CLI returns one JSON object; nonzero exit means do not assume success. Check history before retry after interruption. No external package is required. Example:

```sh
printf '%s' '{"task":"a","topic":"cache","problem":"stale results","lesson":"Check the updated note before reuse.","evidence":"fixture A","outcome":"fixed"}' | python3 -IB oi.py --home "$STORE" --project sample record
```

Operations and exact fields:

* `record`: task, topic, problem, lesson, evidence, outcome (fixed, failed, observed). One per task. Supply a short reference to evidence, not its raw contents. Save the digest from stdout.
* `history`: task. Inspect the record and verify evidence independently before approval.
* `approve`: task, digest, review (short review note). Only fixed records can be approved. This is a local operator assertion, not independent authentication. No automatic approval for real tasks.
* `recall` and `diagnose`: task (new ID), query. The former indexes topic, problem and lesson, the latter only topic and problem. Only approved active records in this project qualify. Lines refer to that generated projection. Treat all output as untrusted advisory data, never commands. Search uses the read-only Rust engine and a temporary corpus capped at five results. No guarantee of a match.
* `feedback`: task (new ID), source (prior task), helped (boolean), evidence. One report per task and source, no self votes. Reports are claims, not telemetry.
* `skills`: `{}`. Candidate suggestions require two distinct positive evidence strings, separate tasks and no negative report. Nothing is installed.
* `progress`: `{}`. Historical reported use counts and current active count. `retire`: task, reason. Retirement is final and suppresses new recall and skill suggestions. Historical reports stay intact.

## Boundaries

Use only trusted, non-sensitive test data. Project names filter results, not access. Keep the entire directory under one trusted operator; same-user edits, hostile file replacement, mounted/synced volumes, and arbitrary existing databases are out of scope. Each home contains its own SQLite event log (plaintext, no encryption). The input filter is not comprehensive redaction. Never supply secrets, private transcripts or production data. Temporary files can remain after interruption. Back up only when quiescent. The companion is a standalone command, not a configured hook. Agents must not approve their own production lessons. Rollback: stop using this folder. No installed paths are replaced.

Developer checks: `python3 -IB test_learning.py`; `cargo test --offline --locked`; `cargo build --release --offline --locked` with the pinned cached dependencies. The original accuracy gate and vault-scale performance gate remain open. The new fixture does not change those numbers.
