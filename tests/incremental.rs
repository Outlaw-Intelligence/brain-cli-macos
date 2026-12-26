//! BuildR21 — incremental batch index (exact DF deltas) contract tests.
//!
//! `find-batch` shares one process-lifetime `FindCache` across queries.
//! BuildR21 makes that cache maintain an exact global document-frequency map,
//! applying the precise DF delta on every added, changed, or removed file, so
//! batch queries read query-term DF straight from the map instead of rescanning
//! every document per query. These tests pin the one property that matters:
//!
//!   For any sequence of queries against a (possibly changing) vault, the
//!   batch result for each query is byte-identical to running that query as a
//!   fresh `find` against the vault state at that moment.
//!
//! Coverage: static-vault parity, same-size edit, rename, removal, addition,
//! repeated-query cache reuse, symlink exclusion, a small-limit truncation
//! parity check, and the parallel-read path (>= PARALLEL_READ_THRESHOLD files).
//! Scoring, tiers, citations (1-based line / null), snippets, counts, and
//! ordering are all compared in full, so any DF drift shows up as a mismatch.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

fn bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_brain"))
}

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Fresh, unique, non-destructive fixture dir under target/ (no deletion).
fn fixture(name: &str) -> PathBuf {
    let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("incremental-fixtures")
        .join(format!("{name}-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&root).expect("create fixture dir");
    root
}

fn write(rel: &str, content: &str, root: &Path) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(&path, content).expect("write fixture");
}

struct Run {
    stdout: String,
    stderr: String,
    success: bool,
}

fn run(vault: &Path, args: &[&str]) -> Run {
    let mut full = vec!["--vault"];
    full.push(vault.to_str().expect("utf8 vault path"));
    full.extend_from_slice(args);
    let out = Command::new(bin()).args(&full).output().expect("run brain");
    Run {
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        success: out.status.success(),
    }
}

fn json(stdout: &str) -> serde_json::Value {
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout is not a single JSON document: {e}\nstdout={stdout}"))
}

/// A long-lived `find-batch` process whose stdin/stdout are driven one query
/// at a time, so the vault can be mutated between queries while the cache
/// (and its DF map) persists across them.
struct Batch {
    child: Child,
    stdin: Option<ChildStdin>,
    reader: BufReader<ChildStdout>,
}

impl Batch {
    fn spawn(vault: &Path, limit: usize) -> Batch {
        let mut child = Command::new(bin())
            .arg("--vault")
            .arg(vault.to_str().expect("utf8 vault path"))
            .args(["--json", "find-batch", "--limit", &limit.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn find-batch");
        let stdin = child.stdin.take().expect("batch stdin");
        let stdout = child.stdout.take().expect("batch stdout");
        Batch {
            child,
            stdin: Some(stdin),
            reader: BufReader::new(stdout),
        }
    }

    /// Write one query, flush, and read exactly one result line. The batch
    /// flushes stdout after every response, so this returns as soon as the
    /// query is answered.
    fn query(&mut self, q: &str) -> serde_json::Value {
        let stdin = self.stdin.as_mut().expect("batch stdin still open");
        writeln!(stdin, "{q}").expect("write query to batch");
        stdin.flush().expect("flush batch stdin");
        let mut line = String::new();
        let n = self
            .reader
            .read_line(&mut line)
            .expect("read batch result line");
        assert!(n > 0, "batch closed stdout before answering {q:?}");
        serde_json::from_str(line.trim())
            .unwrap_or_else(|e| panic!("batch result is not JSON: {e}\nline={line}"))
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        // Closing stdin signals EOF; the batch then exits its read loop.
        self.stdin = None;
        let _ = self.child.wait();
    }
}

/// Run `find QUERY --json --limit N` as a fresh process (no cache).
fn fresh_find(vault: &Path, query: &str, limit: usize) -> serde_json::Value {
    let r = run(
        vault,
        &["find", query, "--json", "--limit", &limit.to_string()],
    );
    assert!(r.success, "fresh find failed for {query:?}: {}", r.stderr);
    json(&r.stdout)
}

/// Assert the batch result and the fresh-find result are byte-identical.
fn assert_parity(label: &str, batch: &serde_json::Value, fresh: &serde_json::Value) {
    assert_eq!(
        batch, fresh,
        "batch/fresh parity broken for {label}:\n batch={batch}\n fresh={fresh}"
    );
}

// ---------------------------------------------------------------------------
// Static vault: batch (shared cache) must equal fresh find for every query.
// ---------------------------------------------------------------------------

#[test]
fn batch_matches_fresh_static_vault() {
    let root = fixture("inc_static");
    write(
        "notes/quantum.md",
        "# Quantum\nquantum entanglement is spooky\n",
        &root,
    );
    write(
        "notes/classical.md",
        "# Classical\nclassical mechanics is deterministic\n",
        &root,
    );
    write(
        "notes/relativity.md",
        "# Relativity\nrelativity curves spacetime\n",
        &root,
    );

    let queries = [
        "quantum",
        "entanglement",
        "classical",
        "deterministic",
        "relativity",
        "spacetime",
    ];
    let mut batch = Batch::spawn(&root, 1000);
    for q in queries {
        let b = batch.query(q);
        let f = fresh_find(&root, q, 1000);
        assert_parity(q, &b, &f);
        // Sanity: each term is unique to one note in this fixture.
        assert_eq!(b["count"], 1, "expected exactly one hit for {q:?}");
    }
}

// ---------------------------------------------------------------------------
// Same-size edit: content changes but byte length does not. A metadata
// shortcut (size/mtime) would miss this; guarded content rereads must catch it.
// ---------------------------------------------------------------------------

#[test]
fn same_size_edit_between_queries() {
    let root = fixture("inc_samesize");
    let alpha = root.join("notes/alpha.md");
    write(
        "notes/alpha.md",
        "# Alpha\nthe quick brown fox jumps\n",
        &root,
    );
    write("notes/beta.md", "# Beta\nsomething else entirely\n", &root);

    let before = std::fs::metadata(&alpha).expect("stat alpha").len();

    let mut batch = Batch::spawn(&root, 1000);

    // "quick" is present before the edit.
    let b1 = batch.query("quick");
    let f1 = fresh_find(&root, "quick", 1000);
    assert_parity("quick (pre-edit)", &b1, &f1);
    assert_eq!(b1["count"], 1);
    assert_eq!(b1["results"][0]["path"], "notes/alpha.md");

    // Same-size edit: "quick" (5 bytes) -> "swift" (5 bytes).
    write(
        "notes/alpha.md",
        "# Alpha\nthe swift brown fox jumps\n",
        &root,
    );
    let after = std::fs::metadata(&alpha).expect("stat alpha").len();
    assert_eq!(before, after, "edit must preserve byte size");

    // "quick" is gone; the batch must see the reread content, not stale DF.
    let b2 = batch.query("quick");
    let f2 = fresh_find(&root, "quick", 1000);
    assert_parity("quick (post-edit)", &b2, &f2);
    assert_eq!(b2["count"], 0, "edited-out term must not match");

    // "swift" is now present.
    let b3 = batch.query("swift");
    let f3 = fresh_find(&root, "swift", 1000);
    assert_parity("swift (post-edit)", &b3, &f3);
    assert_eq!(b3["count"], 1);
    assert_eq!(b3["results"][0]["path"], "notes/alpha.md");
}

// ---------------------------------------------------------------------------
// Rename: old path removed, new path added, content unchanged.
// ---------------------------------------------------------------------------

#[test]
fn rename_between_queries() {
    let root = fixture("inc_rename");
    write(
        "notes/oldname.md",
        "# Old\nthe zebrafish swims gracefully\n",
        &root,
    );

    let mut batch = Batch::spawn(&root, 1000);

    let b1 = batch.query("zebrafish");
    let f1 = fresh_find(&root, "zebrafish", 1000);
    assert_parity("zebrafish (pre-rename)", &b1, &f1);
    assert_eq!(b1["results"][0]["path"], "notes/oldname.md");

    std::fs::rename(root.join("notes/oldname.md"), root.join("notes/newname.md"))
        .expect("rename note");

    let b2 = batch.query("zebrafish");
    let f2 = fresh_find(&root, "zebrafish", 1000);
    assert_parity("zebrafish (post-rename)", &b2, &f2);
    assert_eq!(b2["count"], 1);
    assert_eq!(
        b2["results"][0]["path"], "notes/newname.md",
        "renamed note must be reported under its new path"
    );
}

// ---------------------------------------------------------------------------
// Removal: a file leaves the content index; its DF contribution must be
// dropped. Simulated WITHOUT deleting anything (the assignment prohibits
// deletes): the note is renamed to a non-.md extension, so it is no longer
// collected as a content file. From the index's perspective this is exactly
// a removal — the path vanishes from `files` and retain_files applies the
// negative DF delta — while the file itself is never removed from disk.
// ---------------------------------------------------------------------------

#[test]
fn removal_between_queries() {
    let root = fixture("inc_removal");
    write("notes/temp.md", "# Temp\ntemporary data here\n", &root);
    write("notes/keep.md", "# Keep\npersistent data here\n", &root);

    let mut batch = Batch::spawn(&root, 1000);

    let b1 = batch.query("data");
    let f1 = fresh_find(&root, "data", 1000);
    assert_parity("data (pre-removal)", &b1, &f1);
    assert_eq!(b1["count"], 2);

    // Leave the index without deleting: rename to a non-.md extension so the
    // collector no longer sees it. The file stays on disk.
    std::fs::rename(root.join("notes/temp.md"), root.join("notes/temp.bak"))
        .expect("de-index note by rename");

    let b2 = batch.query("data");
    let f2 = fresh_find(&root, "data", 1000);
    assert_parity("data (post-removal)", &b2, &f2);
    assert_eq!(b2["count"], 1, "de-indexed note must drop out");
    assert_eq!(b2["results"][0]["path"], "notes/keep.md");
    // The de-indexed file must still exist on disk (nothing was deleted).
    assert!(
        root.join("notes/temp.bak").exists(),
        "removal simulation must not delete the file"
    );
}

// ---------------------------------------------------------------------------
// Addition: a new file appears; its DF contribution must be added.
// ---------------------------------------------------------------------------

#[test]
fn addition_between_queries() {
    let root = fixture("inc_addition");
    write("notes/first.md", "# First\nonly content here\n", &root);

    let mut batch = Batch::spawn(&root, 1000);

    let b1 = batch.query("content");
    let f1 = fresh_find(&root, "content", 1000);
    assert_parity("content (pre-addition)", &b1, &f1);
    assert_eq!(b1["count"], 1);

    write("notes/second.md", "# Second\nmore content here\n", &root);

    let b2 = batch.query("content");
    let f2 = fresh_find(&root, "content", 1000);
    assert_parity("content (post-addition)", &b2, &f2);
    assert_eq!(b2["count"], 2, "added note must join the result set");
}

// ---------------------------------------------------------------------------
// Repeated query: byte-equal content reuse must not double-count DF.
// ---------------------------------------------------------------------------

#[test]
fn repeated_query_cache_reuse() {
    let root = fixture("inc_repeat");
    write("notes/a.md", "# A\nrepeated content here\n", &root);
    write("notes/b.md", "# B\nmore repeated content\n", &root);

    let mut batch = Batch::spawn(&root, 1000);
    let first = batch.query("content");
    let fresh = fresh_find(&root, "content", 1000);
    assert_parity("content (first)", &first, &fresh);

    // Repeat the same query several times; the cache reuse path must keep
    // DF exact (no inflation), so every answer equals the first.
    for i in 0..3 {
        let again = batch.query("content");
        assert_eq!(
            again, first,
            "repeat #{i} drifted from the first answer (DF inflation?)"
        );
    }
}

// ---------------------------------------------------------------------------
// Symlink exclusion: symlinks never enter the index, in batch or fresh.
// ---------------------------------------------------------------------------

#[test]
fn symlink_excluded_in_batch_and_fresh() {
    let root = fixture("inc_symlink");
    write("notes/real.md", "# Real\nreal content here\n", &root);
    std::os::unix::fs::symlink("real.md", root.join("notes/link.md")).expect("create symlink");

    let mut batch = Batch::spawn(&root, 1000);
    let b = batch.query("content");
    let f = fresh_find(&root, "content", 1000);
    assert_parity("content (symlink vault)", &b, &f);
    assert_eq!(b["count"], 1, "symlinked note must not create a second hit");
    assert_eq!(b["results"][0]["path"], "notes/real.md");
    // The symlink path must never appear.
    let results = b["results"].as_array().expect("results");
    assert!(
        !results.iter().any(|r| r["path"] == "notes/link.md"),
        "symlink path leaked into results"
    );
}

// ---------------------------------------------------------------------------
// Small limit: truncation parity (top-N selection depends on DF-correct scores).
// ---------------------------------------------------------------------------

#[test]
fn small_limit_truncation_parity() {
    let root = fixture("inc_limit");
    for i in 0..8 {
        write(
            &format!("notes/n{i}.md"),
            &format!("# Note {i}\nshared term alpha here {i}\n"),
            &root,
        );
    }

    let mut batch = Batch::spawn(&root, 3);
    let b = batch.query("alpha");
    let f = fresh_find(&root, "alpha", 3);
    assert_parity("alpha (limit 3)", &b, &f);
    assert_eq!(b["count"], 8, "count is the total before the limit");
    assert_eq!(b["truncated"], true);
    assert_eq!(b["results"].as_array().expect("results").len(), 3);
}

// ---------------------------------------------------------------------------
// Parallel-read path: >= PARALLEL_READ_THRESHOLD (256) files exercise the
// threaded reread branch, which shares the same incremental DF cache.
// ---------------------------------------------------------------------------

#[test]
fn parallel_path_parity() {
    let root = fixture("inc_parallel");
    // 260 files, each containing the shared term plus a unique term.
    for i in 0..260 {
        write(
            &format!("notes/p{i:03}.md"),
            &format!("# P{i}\ncommon term unique{i} tail\n"),
            &root,
        );
    }

    let mut batch = Batch::spawn(&root, 1000);

    // Shared term: every file matches; ordering is by path (deterministic).
    let b = batch.query("common");
    let f = fresh_find(&root, "common", 1000);
    assert_parity("common (parallel)", &b, &f);
    assert_eq!(b["count"], 260);

    // Unique term: exactly one file matches.
    let b2 = batch.query("unique123");
    let f2 = fresh_find(&root, "unique123", 1000);
    assert_parity("unique123 (parallel)", &b2, &f2);
    assert_eq!(b2["count"], 1);
}
