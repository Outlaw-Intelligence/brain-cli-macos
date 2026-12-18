# Contributing

## Checks

Before submitting a change, run the standard checks from the repository root
with a stable Rust toolchain:

```sh
cargo fmt
cargo fmt --check
cargo clippy --offline --locked --all-targets -- -D warnings
cargo test --offline --locked
```

The retrieval benchmarks live in `tests/relevance.rs`. The ignored timing
benchmark is run explicitly (see `BENCHMARKS.md`); it asserts no threshold.

## Privacy

- Never point the tests or benchmarks at a real vault. Fixtures are synthetic
  and created under `target/` (no deletion).
- Do not commit private paths, vault contents, or personal identifiers. Test
  output and error messages must not leak absolute vault paths.
- Keep `OBSIDIAN_VAULT_PATH` pinned (set or removed) in every test run so the
  ambient environment cannot influence results.

## macOS

- The guarded open uses the Darwin-only `O_NOFOLLOW_ANY` flag, so the crate is
  macOS-specific. Behavior on other platforms is not guaranteed.
- `$TMPDIR` on macOS resolves under `/var`, which is a symlink to
  `/private/var`. The guarded open rejects symlinked path components, so any
  synthetic vault path must be resolved to its physical form (for example with
  `cd "$dir" && pwd -P`) before the CLI reads it.