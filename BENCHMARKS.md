# Benchmarks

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

## No unsupported comparisons

The benchmark reports its own metadata. It does not compare against other tools,
versions, or hardware, and no cross-run or cross-platform comparison is implied
by the reported numbers.