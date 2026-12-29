# Benchmarks

## Apple Silicon: process startup, batch queries and memory

One local run on Apple M5 Pro, macOS 27.2.1, arm64, Rust 1.95.0, with Obsidian
closed. The Rust CLI was built from source, using the locked dependencies.
The optional measurement script uses Python 3.9+ and macOS `/usr/bin/time`.
Run from the project root:

```sh
RUSTFLAGS="--remap-path-prefix=$HOME=/local" cargo build --release --locked
python3 -IB measure_mac.py
```

| Generated notes | Fresh median / p95 (ms) | Warm batch median / p95 (ms) | Batch peak RSS (bytes) |
| ---: | ---: | ---: | ---: |
| 256 | 6.729 / 7.786 | 1.054 / 1.117 | 4,669,440 |
| 1,024 | 20.554 / 23.043 | 3.845 / 4.154 | 6,291,456 |

The release profile enables thin link-time optimization and strips symbols.
This executable was 1,449,680 bytes. Build paths and compiler versions can affect size.
Batch reads still check permissions, identities and file contents. The fast path
can keep verified files open for a single directory with enough file descriptors.
Nested collections, low descriptor limits and changing notes may take longer.

Each fixture is a short note with a unique term in both its filename and line 3.
Each mode runs 33 queries and discards the first timing. Fresh includes creation
of each process and output collection. Batch measures a write, flush and one
reply from the same child. The script checks the first path and line outside
the timed section. RSS comes from a separate, fully checked batch. It excludes
Python and is not total machine memory. The OS file cache was not flushed.
A real vault with longer notes, common terms or other I/O can behave differently.
These workloads do not compare different products.

## Additional Rust regression benchmark

This document describes the retrieval benchmarks in `tests/relevance.rs`.

## What is benchmarked

`find_batch_warm_benchmark` (ignored by default) measures warm latency of the
real `find-batch --json` path. For each corpus size (256 and 1024 notes) it
runs a single `find-batch --json` child process, writes each query to stdin
(flushed), and reads one result line per query. Because every query runs in one
child, the in-process per-file cache is warm across queries — this is not merely
an OS-warm file cache. The first query is excluded from the statistics because
it is the cold pass that derives every file.

The benchmark reports JSON metadata (corpus size, query count, p50, p95) and
asserts no timing threshold, so it cannot be flaky.

## Reproducible invocation

From the repository root, with a stable Rust toolchain:

```sh
cargo test --offline --locked --release --test relevance \
    find_batch_warm_benchmark -- --ignored --nocapture
```

The `--nocapture` flag prints the `FIND_BATCH_WARM_JSON {...}` metadata lines.
Each run builds a fresh synthetic corpus under `target/` (no deletion), so runs
are reproducible but nothing is persisted between runs.

## Synthetic vs real vault

The benchmark uses a synthetic corpus generated under `target/`. It never reads
a real vault. The corpus is fixed and held out: note contents and the query set
are defined in the test and are not tuned to the implementation. Treat the
numbers as indicative of relative cost on synthetic data, not as a prediction
for any particular real vault.

## Limitations

- Wall-clock latency on the benchmark host; no isolation of CPU, cache, or I/O.
- The in-process cache does not persist across separate invocations, so only the
  single-child batch path is measured as warm.
- p50/p95 are computed over the warm queries (32 minus the excluded cold one).
- No timing threshold is asserted; the benchmark reports, it does not gate.

### Scope of the Rust test

The benchmark reports its own metadata. It does not compare against other tools,
versions, or hardware, and no cross-run or cross-platform comparison is implied
by the reported numbers.

## Check retrieval quality separately from speed

Run these from the repository root with the locked dependencies cached:

```sh
cargo test --offline --locked --test literal_citations
python3 test_quality.py
```

The first check generates eight Markdown notes with search terms on different
lines. It verifies the first result's relative path and exact line number for
each term, then checks that an unrelated query returns no results. These are
literal matches, not a test of translation or semantic similarity.

The second check runs the existing release scorecard on 107 synthetic queries.
Of 82 answerable queries, at least 74 must return the expected note first and
at least 76 must return it in the first five. At most six citation errors are
allowed, including missing notes. All 25 negative queries must return no hits,
and the harness must report zero path leaks. These are regression thresholds,
not accuracy guarantees for other collections.