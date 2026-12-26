// BRAIN-CLI-1850f72c FinalC MEM-01 — per-file content size cap regressions.
//
// Covers the documented 8 MiB per-file maximum enforced while reading guarded
// content:
//   - Boundary: a note of exactly 8 MiB reads IN FULL (human and JSON modes) —
//     the cap never truncates or rejects a file at the limit.
//   - Over-limit: a note of 8 MiB + 1 byte is REJECTED (nonzero exit), never
//     truncated, and no content is emitted (human and JSON modes).
//   - Scan commands fail closed on an oversize note: `search` and `find` exit
//     nonzero with no partial results and no content leak.
//   - Batch: `find-batch` over a vault containing an oversize note emits
//     exactly one generic JSON error object (no partial results, no vault
//     paths, no query echo, no content), then exits nonzero.
//   - Scope: the cap applies to content reads only; metadata-only size
//     reporting (`list --sizes`) is unaffected.
//
// The cap is enforced on the same guarded file handle used for the open
// (Read::take(limit + 1)), not via metadata alone, so these CLI-level tests
// exercise the real read path end to end.
//
// Fixtures are fresh, unique, non-destructive directories under target/
// (no deletion), mirroring the other suites' convention.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

/// The documented per-file content maximum: 8 MiB.
const LIMIT: usize = 8 * 1024 * 1024;
/// One byte over the documented maximum.
const OVER: usize = LIMIT + 1;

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
        .join("read-cap-fixtures")
        .join(format!("{name}-{}-{seq}", std::process::id()));
    fs::create_dir_all(&root).expect("create fixture dir");
    root
}

fn write(rel: &str, content: &str, root: &Path) -> PathBuf {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(&p, content).expect("write file");
    p
}

/// Build a string of exactly `total_bytes` bytes: a unique `marker` prefix,
/// 'x' padding, and a trailing newline. Used for both the boundary (exactly
/// at the cap) and the over-limit (one byte past the cap) fixtures.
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

/// Run brain with `stdin_text` piped to stdin (find-batch reads queries from
/// stdin, one per line).
fn run_stdin(vault: &Path, args: &[&str], stdin_text: &str) -> Run {
    let mut child = Command::new(bin())
        .arg("--vault")
        .arg(vault)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn brain");
    {
        let mut sin = child.stdin.take().expect("stdin pipe");
        sin.write_all(stdin_text.as_bytes()).expect("write stdin");
    }
    let out = child.wait_with_output().expect("wait brain");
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
fn exact_limit_note_reads_in_full() {
    let root = fixture("exact_human");
    let content = padded_content(LIMIT, "MEMCAPBOUNDARY");
    write("notes/exact.md", &content, &root);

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
fn exact_limit_note_reads_in_full_json() {
    let root = fixture("exact_json");
    let content = padded_content(LIMIT, "MEMCAPBOUNDARY");
    write("notes/exact.md", &content, &root);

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

// ---------------------------------------------------------------------------
// Over-limit: 8 MiB + 1 byte is rejected, never truncated, no content leak
// ---------------------------------------------------------------------------

#[test]
fn over_limit_note_rejected_read() {
    let root = fixture("over_human");
    let content = padded_content(OVER, "MEMCAPLEAK");
    write("notes/huge.md", &content, &root);

    let r = run(&root, &["read", "notes/huge.md"]);
    assert!(!r.success, "oversize note must be rejected, not read");
    assert_eq!(r.code, Some(1), "must exit 1, stderr: {}", r.stderr);
    assert!(
        r.stdout.is_empty(),
        "no partial content may be emitted, got {} bytes",
        r.stdout.len()
    );
    assert!(
        !r.stdout.contains("MEMCAPLEAK") && !r.stderr.contains("MEMCAPLEAK"),
        "oversize content must not leak"
    );
}

#[test]
fn over_limit_note_rejected_read_json() {
    let root = fixture("over_json");
    let content = padded_content(OVER, "MEMCAPLEAK");
    write("notes/huge.md", &content, &root);

    let r = run(&root, &["--json", "read", "notes/huge.md"]);
    assert!(!r.success, "oversize note must be rejected (json)");
    assert_eq!(r.code, Some(1));
    let doc: serde_json::Value = serde_json::from_str(&r.stdout).expect("json error object");
    assert!(
        doc.get("error").and_then(|e| e.as_str()).is_some(),
        "error object must carry an error string: {doc}"
    );
    assert!(
        !r.stdout.contains("MEMCAPLEAK"),
        "oversize content must not leak into the json error"
    );
}

// ---------------------------------------------------------------------------
// Scan commands fail closed on an oversize note (no partial results)
// ---------------------------------------------------------------------------

#[test]
fn over_limit_search_fails_closed() {
    let root = fixture("over_search");
    write("notes/alpha.md", "# Alpha\nthe alpha note.\n", &root);
    let content = padded_content(OVER, "MEMCAPLEAK");
    write("notes/huge.md", &content, &root);

    // Human mode.
    let r = run(&root, &["search", "alpha"]);
    assert!(!r.success, "search must fail closed on an oversize note");
    assert_eq!(r.code, Some(1));
    assert!(
        !r.stdout.contains("MEMCAPLEAK"),
        "no content leak from search"
    );

    // JSON mode: a single JSON error object, no partial results.
    let rj = run(&root, &["--json", "search", "alpha"]);
    assert!(!rj.success, "json search must fail closed");
    assert_eq!(rj.code, Some(1));
    let doc: serde_json::Value = serde_json::from_str(&rj.stdout).expect("json error object");
    assert!(doc.get("error").is_some(), "error object required: {doc}");
    assert!(
        !rj.stdout.contains("MEMCAPLEAK"),
        "no content leak from json search"
    );
}

#[test]
fn over_limit_find_fails_closed() {
    let root = fixture("over_find");
    write("notes/alpha.md", "# Alpha\nthe alpha note.\n", &root);
    let content = padded_content(OVER, "MEMCAPLEAK");
    write("notes/huge.md", &content, &root);

    let r = run(&root, &["--json", "find", "alpha"]);
    assert!(!r.success, "find must fail closed on an oversize note");
    assert_eq!(r.code, Some(1));
    let doc: serde_json::Value = serde_json::from_str(&r.stdout).expect("json error object");
    assert!(doc.get("error").is_some(), "error object required: {doc}");
    assert!(
        !r.stdout.contains("MEMCAPLEAK"),
        "no content leak from find"
    );
}

// ---------------------------------------------------------------------------
// Batch: exactly one generic error object, no partial results, no leaks
// ---------------------------------------------------------------------------

#[test]
fn batch_over_limit_fails_closed_generic_error() {
    let root = fixture("over_batch");
    write("notes/alpha.md", "# Alpha\nthe alpha note.\n", &root);
    let content = padded_content(OVER, "MEMCAPLEAK");
    write("notes/huge.md", &content, &root);

    // Every find query rereads the whole vault, so the first query already
    // hits the oversize note and fails closed.
    let r = run_stdin(&root, &["--json", "find-batch"], "alpha\nbeta\n");
    assert_eq!(r.code, Some(1), "must exit 1, stderr: {}", r.stderr);

    let lines: Vec<&str> = r.stdout.lines().collect();
    assert_eq!(
        lines.len(),
        1,
        "exactly one response (the error object), no partial results: {:?}",
        lines
    );

    let err: serde_json::Value = serde_json::from_str(lines[0]).expect("line 1 is JSON");
    assert!(
        err.get("error").and_then(|e| e.as_str()).is_some(),
        "error object must carry an error string: {err}"
    );

    // No partial results, no query echo, no vault paths, no content leak.
    assert!(
        !r.stdout.contains("MEMCAPLEAK"),
        "oversize content must not leak into the batch error"
    );
    assert!(
        !r.stdout.contains(root.to_str().unwrap()),
        "vault path must not be echoed, stdout: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains("alpha") && !r.stdout.contains("beta"),
        "queries must not be echoed, stdout: {}",
        r.stdout
    );
    assert!(
        r.stderr.is_empty(),
        "stderr must be empty, got: {}",
        r.stderr
    );
}

// ---------------------------------------------------------------------------
// Scope: the cap applies to content reads, not metadata-only size reporting
// ---------------------------------------------------------------------------

#[test]
fn list_sizes_unaffected_by_content_cap() {
    let root = fixture("list_sizes");
    let content = padded_content(OVER, "MEMCAPSIZE");
    write("notes/huge.md", &content, &root);

    // `list --sizes` reports sizes from metadata; it does not read content,
    // so the per-file content cap does not apply here.
    let r = run(&root, &["list", "--sizes"]);
    assert!(
        r.success,
        "list --sizes must still succeed on an oversize note, stderr: {}",
        r.stderr
    );
    assert!(
        r.stdout.contains("notes/huge.md"),
        "the oversize note must still be listed: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains("MEMCAPSIZE"),
        "list must not emit content"
    );
}
