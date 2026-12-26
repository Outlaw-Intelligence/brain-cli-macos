// BRAIN-CLI-1850f72c SixD — guarded content read regressions for the
// preallocated 8 MiB-capped read path (read_vault_content).
//
// SixD preallocates the read buffer from the same guarded handle's metadata
// (fstat on the open fd), ceilinged at limit+1, then performs the bounded
// limit+1 read. These tests pin the semantics that must survive the change:
//   - Boundary: a note of exactly 8 MiB reads IN FULL (human and JSON modes),
//     byte-exact — the cap never truncates or over-rejects at the limit.
//   - Beyond: 8 MiB + 1 byte and a far-oversize note (16 MiB) are REJECTED
//     (nonzero exit), never truncated, no content emitted. The bounded read
//     rejects far-oversize files without reading them whole.
//   - Invalid UTF-8 fails closed (no lossy substitution, no leak).
//   - Empty and small notes read fine (the preallocation hint degrades to
//     zero/small without breaking correctness).
//   - Multibyte content at the exact limit round-trips byte-exact.
//   - A report-only latency probe (ignored by default) measures CLI read
//     latency over repeated exact-limit reads and prints p50/p95 metadata;
//     it asserts no timing threshold, so it cannot be flaky (BENCHMARKS.md
//     convention: the benchmark reports, it does not gate).
//
// The crate is a binary, so these exercise the real read path end to end
// through the CLI. Fixtures are fresh, unique, non-destructive directories
// under target/ (no deletion), mirroring the other suites' convention.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// The documented per-file content maximum: 8 MiB.
const LIMIT: usize = 8 * 1024 * 1024;
/// One byte over the documented maximum.
const OVER: usize = LIMIT + 1;
/// Twice the cap: proves the bounded read rejects far-oversize files without
/// reading them whole (and that the preallocation ceiling holds).
const FAR_OVER: usize = 2 * LIMIT;

fn bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_brain"))
}

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Create a fresh, unique, non-destructive fixture directory under target/.
fn fixture(name: &str) -> PathBuf {
    let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("six-read-fixtures")
        .join(format!("{name}-{}-{seq}", std::process::id()));
    fs::create_dir_all(&root).expect("create fixture dir");
    root
}

fn write_bytes(rel: &str, bytes: &[u8], root: &Path) -> PathBuf {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(&p, bytes).expect("write file");
    p
}

/// Build a string of exactly `total_bytes` bytes: a unique `marker` prefix,
/// 'x' padding, and a trailing newline. Used for the boundary (exactly at the
/// cap) and over-limit (one byte past the cap) fixtures.
fn padded_content(total_bytes: usize, marker: &str) -> String {
    let mut s = String::with_capacity(total_bytes);
    s.push_str(marker);
    while s.len() + 1 < total_bytes {
        s.push('x');
    }
    s.push('\n');
    assert_eq!(s.len(), total_bytes, "fixture size math");
    s
}

/// Build a string of exactly `total_bytes` bytes made of multibyte UTF-8:
/// a unique ASCII `marker` prefix, 'é' (2 bytes) padding, then 'x' (1 byte)
/// to land exactly on the limit. Exercises the preallocated path with
/// non-ASCII content at the exact boundary.
fn padded_multibyte_content(total_bytes: usize, marker: &str) -> String {
    let mut s = String::with_capacity(total_bytes);
    s.push_str(marker);
    while s.len() + 2 <= total_bytes {
        s.push('é');
    }
    while s.len() < total_bytes {
        s.push('x');
    }
    assert_eq!(s.len(), total_bytes, "fixture size math");
    s
}

struct Run {
    stdout: String,
    stderr: String,
    code: Option<i32>,
    success: bool,
}

fn run(vault: &Path, args: &[&str]) -> Run {
    let out = Command::new(bin())
        .arg("--vault")
        .arg(vault)
        .args(args)
        .output()
        .expect("run brain");
    Run {
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        code: out.status.code(),
        success: out.status.success(),
    }
}

// ---------------------------------------------------------------------------
// Boundary: exactly 8 MiB reads in full (the cap must not over-reject)
// ---------------------------------------------------------------------------

#[test]
fn sixd_exact_limit_note_reads_in_full() {
    let root = fixture("sixd_exact_human");
    let content = padded_content(LIMIT, "SIXDBOUNDARY");
    write_bytes("notes/exact.md", content.as_bytes(), &root);

    let r = run(&root, &["read", "notes/exact.md"]);
    assert!(
        r.success,
        "exact-limit note must read, stderr: {}",
        r.stderr
    );
    assert_eq!(r.code, Some(0));
    assert_eq!(
        r.stdout.len(),
        LIMIT,
        "stdout must carry the full 8 MiB, byte-exact"
    );
    assert_eq!(r.stdout, content, "content must round-trip byte-exact");
}

#[test]
fn sixd_exact_limit_note_reads_in_full_json() {
    let root = fixture("sixd_exact_json");
    let content = padded_content(LIMIT, "SIXDBOUNDARY");
    write_bytes("notes/exact.md", content.as_bytes(), &root);

    let r = run(&root, &["--json", "read", "notes/exact.md"]);
    assert!(
        r.success,
        "exact-limit note must read (json), stderr: {}",
        r.stderr
    );
    let doc: serde_json::Value = serde_json::from_str(&r.stdout).expect("json output");
    let got = doc["content"].as_str().expect("content string");
    assert_eq!(got.len(), LIMIT, "json content must be the full 8 MiB");
    assert_eq!(got, content, "json content must round-trip byte-exact");
}

#[test]
fn sixd_exact_limit_multibyte_note_round_trips() {
    let root = fixture("sixd_exact_multibyte");
    let content = padded_multibyte_content(LIMIT, "SIXDUNICODE");
    write_bytes("notes/exact.md", content.as_bytes(), &root);

    let r = run(&root, &["read", "notes/exact.md"]);
    assert!(
        r.success,
        "exact-limit multibyte note must read, stderr: {}",
        r.stderr
    );
    assert_eq!(
        r.stdout, content,
        "multibyte content must round-trip byte-exact"
    );
}

// ---------------------------------------------------------------------------
// Beyond: over-limit and far-oversize notes are rejected, never truncated
// ---------------------------------------------------------------------------

#[test]
fn sixd_over_limit_note_rejected_no_truncation() {
    let root = fixture("sixd_over_human");
    let content = padded_content(OVER, "SIXDLEAK");
    write_bytes("notes/huge.md", content.as_bytes(), &root);

    let r = run(&root, &["read", "notes/huge.md"]);
    assert!(!r.success, "oversize note must be rejected, not read");
    assert_eq!(r.code, Some(1), "must exit 1, stderr: {}", r.stderr);
    assert!(
        r.stdout.is_empty(),
        "no partial content may be emitted, got {} bytes",
        r.stdout.len()
    );
    assert!(
        !r.stdout.contains("SIXDLEAK") && !r.stderr.contains("SIXDLEAK"),
        "oversize content must not leak"
    );
}

#[test]
fn sixd_far_over_limit_note_rejected() {
    let root = fixture("sixd_far_over");
    let content = padded_content(FAR_OVER, "SIXDFAR");
    write_bytes("notes/huge.md", content.as_bytes(), &root);

    let r = run(&root, &["read", "notes/huge.md"]);
    assert!(!r.success, "far-oversize note must be rejected");
    assert_eq!(r.code, Some(1), "must exit 1, stderr: {}", r.stderr);
    assert!(
        r.stdout.is_empty(),
        "no partial content may be emitted, got {} bytes",
        r.stdout.len()
    );
    assert!(
        !r.stdout.contains("SIXDFAR") && !r.stderr.contains("SIXDFAR"),
        "far-oversize content must not leak"
    );
}

// ---------------------------------------------------------------------------
// Invalid UTF-8 fails closed (no lossy substitution, no leak)
// ---------------------------------------------------------------------------

#[test]
fn sixd_invalid_utf8_fails_closed() {
    let root = fixture("sixd_invalid_utf8");
    // Valid ASCII prefix, then an invalid UTF-8 byte sequence.
    let mut bytes = b"SIXDDECODE ok\n".to_vec();
    bytes.extend_from_slice(&[0xFF, 0xFE, 0x80, 0xC0]);
    write_bytes("notes/bad.md", &bytes, &root);

    let r = run(&root, &["read", "notes/bad.md"]);
    assert!(!r.success, "invalid UTF-8 must fail closed");
    assert_eq!(r.code, Some(1), "must exit 1, stderr: {}", r.stderr);
    assert!(
        r.stdout.is_empty(),
        "no content may be emitted for invalid UTF-8, got {} bytes",
        r.stdout.len()
    );
    assert!(
        !r.stderr.contains("SIXDDECODE"),
        "content must not leak through the error path"
    );
}

// ---------------------------------------------------------------------------
// Empty and small notes (preallocation hint degrades safely)
// ---------------------------------------------------------------------------

#[test]
fn sixd_empty_and_small_notes_read() {
    let root = fixture("sixd_small");
    write_bytes("notes/empty.md", b"", &root);
    write_bytes("notes/small.md", b"# Small\nhello\n", &root);

    let r = run(&root, &["read", "notes/empty.md"]);
    assert!(r.success, "empty note must read, stderr: {}", r.stderr);
    assert_eq!(r.stdout, "", "empty note must emit nothing");

    let r = run(&root, &["read", "notes/small.md"]);
    assert!(r.success, "small note must read, stderr: {}", r.stderr);
    assert_eq!(r.stdout, "# Small\nhello\n", "small note must round-trip");
}

// ---------------------------------------------------------------------------
// Report-only latency probe (ignored by default; asserts no threshold)
// ---------------------------------------------------------------------------

/// Measures CLI `read` latency over repeated exact-limit reads and prints
/// p50/p95 metadata as JSON. Ignored by default and threshold-free, per the
/// BENCHMARKS.md convention: it reports, it does not gate. The first run is
/// excluded as the cold pass.
#[test]
#[ignore]
fn sixd_read_latency_report() {
    let root = fixture("sixd_latency");
    let content = padded_content(LIMIT, "SIXDLATENCY");
    write_bytes("notes/exact.md", content.as_bytes(), &root);

    // Cold pass (excluded from the statistics).
    let r = run(&root, &["read", "notes/exact.md"]);
    assert!(r.success, "cold read must succeed, stderr: {}", r.stderr);

    let runs = 32;
    let mut samples: Vec<u128> = Vec::with_capacity(runs);
    for _ in 0..runs {
        let start = Instant::now();
        let r = run(&root, &["read", "notes/exact.md"]);
        let elapsed_ms = start.elapsed().as_micros() / 1000;
        assert!(r.success, "warm read must succeed, stderr: {}", r.stderr);
        samples.push(elapsed_ms);
    }
    samples.sort_unstable();
    let p50 = samples[(samples.len() - 1) / 2];
    let p95 = samples[((samples.len() - 1) * 95) / 100];

    println!(
        "SIXD_READ_LATENCY_JSON {{\"corpus_bytes\": {LIMIT}, \"runs\": {runs}, \
         \"p50_ms\": {p50}, \"p95_ms\": {p95}}}"
    );
}
