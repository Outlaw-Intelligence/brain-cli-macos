//! FinalSpeed — bounded streaming read/traversal contract tests.
//!
//! FinalSpeed replaced the cached (batch) find path's two-phase pipeline
//! (collect every path, then reread every file into whole-vault
//! `(index, content)` buffers that were `concat()`ed and re-sorted) with a
//! fused, bounded streaming pass: guarded traversal and guarded reading run
//! together, and each owned result is streamed straight into the `FindCache`
//! over a channel whose capacity bounds the in-flight results (at most
//! `MAX_IN_FLIGHT_PER_WORKER` per worker), regardless of individual file
//! size. Results carry their file index into pre-allocated slots, so the
//! derived-doc order — and every downstream tie-break — is unchanged.
//!
//! These tests pin the properties that must survive the change:
//!
//!   1. Batch results stay byte-identical to fresh `find` on the parallel
//!      (>= PARALLEL_READ_THRESHOLD files) streaming path, including an
//!      oversized file whose unique token sits at the very end (proving the
//!      full guarded reread, not a truncated or metadata-shortcut read).
//!   2. Output is deterministic across processes and across repeated queries
//!      in one batch (slot-ordered streaming, no arrival-order leakage).
//!   3. Cache maintenance through the streaming path stays exact: a same-size
//!      edit is caught (no stale metadata shortcut), a removal is revoked,
//!      and an addition appears — each compared against fresh find.
//!   4. The fused traversal covers deep trees with the same file set and
//!      order as the previous two-phase pipeline.
//!   5. A guarded read failure on the parallel path fails closed: one safe
//!      JSON error object, nonzero exit, no partial results, no echoed
//!      query/content/vault path.
//!   6. Empty and directories-only vaults behave identically on both paths.
//!
//! Fixtures are fresh, unique, non-destructive directories under target/.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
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
        .join("final-speed-fixtures")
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
/// persists across them.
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

    /// Write one query, flush, and read exactly one result line.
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

/// Assert the batch result and the fresh-find result are identical.
fn assert_parity(label: &str, batch: &serde_json::Value, fresh: &serde_json::Value) {
    assert_eq!(
        batch, fresh,
        "batch/fresh parity broken for {label}:\n batch={batch}\n fresh={fresh}"
    );
}

/// Run `find-batch` once with a full stdin script and collect the raw output.
struct BatchRun {
    stdout: String,
    stderr: String,
    code: Option<i32>,
}

fn run_batch_stdin(vault: &Path, limit: usize, input: &str) -> BatchRun {
    let mut child = Command::new(bin())
        .arg("--vault")
        .arg(vault.to_str().expect("utf8 vault path"))
        .args(["--json", "find-batch", "--limit", &limit.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn find-batch");
    {
        let mut si = child.stdin.take().expect("batch stdin");
        si.write_all(input.as_bytes()).expect("write stdin");
    }
    let out = child.wait_with_output().expect("wait find-batch");
    BatchRun {
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        code: out.status.code(),
    }
}

fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

// ---------------------------------------------------------------------------
// 1. Oversized file on the parallel streaming path: the full guarded reread
//    must reach the very end of a multi-megabyte file, and the result must
//    match fresh find exactly.
// ---------------------------------------------------------------------------

#[test]
fn oversized_file_full_read_parity() {
    const N: usize = 300; // >= PARALLEL_READ_THRESHOLD (256): parallel path
    let root = fixture("fs_oversized");
    // One oversized file (~4 MiB): "common" near the start, a unique token
    // at the very end (proving the full guarded reread).
    let mut big = String::with_capacity(4 * 1024 * 1024 + 64);
    big.push_str("# Huge\ncommon term hugebody\n");
    while big.len() < 4 * 1024 * 1024 {
        big.push_str("filler filler filler filler filler\n");
    }
    big.push_str("zzqxtailterm\n");
    write("notes/huge.md", &big, &root);
    for i in 0..(N - 1) {
        write(
            &format!("notes/f{i:03}.md"),
            &format!("# F{i}\ncommon term unique{i} tail\n"),
            &root,
        );
    }

    let mut batch = Batch::spawn(&root, 1000);

    // Shared term: every file matches, including the oversized one.
    let b = batch.query("common");
    let f = fresh_find(&root, "common", 1000);
    assert_parity("common (oversized vault)", &b, &f);
    assert_eq!(b["count"], N as u64, "all {N} files must match");

    // Unique token at the END of the 4 MiB file: proves the full guarded
    // reread happened (a truncated or metadata-shortcut read would miss it).
    let b2 = batch.query("zzqxtailterm");
    let f2 = fresh_find(&root, "zzqxtailterm", 1000);
    assert_parity("zzqxtailterm (tail of oversized)", &b2, &f2);
    assert_eq!(b2["count"], 1);
    assert_eq!(b2["results"][0]["path"], "notes/huge.md");
}

// ---------------------------------------------------------------------------
// 2. Determinism: two separate batch processes produce byte-identical output,
//    and a repeated query inside one batch is identical (slot-ordered
//    streaming must not leak worker arrival order).
// ---------------------------------------------------------------------------

#[test]
fn streaming_determinism_two_runs() {
    const N: usize = 300;
    let root = fixture("fs_determinism");
    // Every file carries the same term: all docs tie on score, so the final
    // order depends only on the deterministic tie-break (relative path).
    for i in 0..N {
        write(
            &format!("notes/d{i:03}.md"),
            &format!("# D{i}\ncommontoken identical body text {i}\n"),
            &root,
        );
    }

    let q1 = run_batch_stdin(&root, 1000, "commontoken\ncommontoken\n");
    assert!(q1.code == Some(0), "batch failed: {}", q1.stderr);
    let q2 = run_batch_stdin(&root, 1000, "commontoken\ncommontoken\n");
    assert_eq!(
        q1.stdout, q2.stdout,
        "two batch runs must be byte-identical"
    );

    // Both lines are the same result, and it matches fresh find.
    let lines: Vec<&str> = q1.stdout.lines().collect();
    assert_eq!(lines.len(), 2, "expected two result lines");
    let first: serde_json::Value = serde_json::from_str(lines[0]).expect("line 1 JSON");
    let second: serde_json::Value = serde_json::from_str(lines[1]).expect("line 2 JSON");
    assert_eq!(first, second, "repeated query must be identical");
    let f = fresh_find(&root, "commontoken", 1000);
    assert_parity("commontoken (determinism)", &first, &f);
    assert_eq!(first["count"], N as u64);
}

// ---------------------------------------------------------------------------
// 3. Cache maintenance through the streaming path: same-size edit caught,
//    removal revoked, addition appears — each compared against fresh find.
// ---------------------------------------------------------------------------

#[test]
fn streaming_same_size_edit_revocation_addition() {
    const N: usize = 300;
    let root = fixture("fs_mutations");
    let edit_rel = "notes/edit042.md";
    // "alphaedit" (9 bytes) -> "betaredit" (9 bytes): same size, new content.
    write(edit_rel, "# Edit\nthe alphaedit note body here\n", &root);
    for i in 0..(N - 1) {
        if i == 42 {
            continue;
        }
        write(
            &format!("notes/m{i:03}.md"),
            &format!("# M{i}\ncommon term unique{i} tail\n"),
            &root,
        );
    }

    let mut batch = Batch::spawn(&root, 1000);

    // Pre-edit: "alphaedit" matches the edit file.
    let b1 = batch.query("alphaedit");
    let f1 = fresh_find(&root, "alphaedit", 1000);
    assert_parity("alphaedit (pre-edit)", &b1, &f1);
    assert_eq!(b1["count"], 1);
    assert_eq!(b1["results"][0]["path"], edit_rel);

    // Same-size edit: a size/mtime shortcut would miss this.
    write(edit_rel, "# Edit\nthe betaredit note body here\n", &root);
    let b2 = batch.query("alphaedit");
    let f2 = fresh_find(&root, "alphaedit", 1000);
    assert_parity("alphaedit (post-edit)", &b2, &f2);
    assert_eq!(b2["count"], 0, "same-size edit must be caught");
    let b3 = batch.query("betaredit");
    let f3 = fresh_find(&root, "betaredit", 1000);
    assert_parity("betaredit (post-edit)", &b3, &f3);
    assert_eq!(b3["count"], 1);
    assert_eq!(b3["results"][0]["path"], edit_rel);

    // Removal: the file is revoked from the cache and from results.
    std::fs::remove_file(root.join(edit_rel)).expect("remove edit file");
    let b4 = batch.query("betaredit");
    let f4 = fresh_find(&root, "betaredit", 1000);
    assert_parity("betaredit (post-removal)", &b4, &f4);
    assert_eq!(b4["count"], 0, "removed file must be revoked");

    // Addition: a new file appears on the next query.
    write(
        "notes/added999.md",
        "# Added\naddedterm appears here\n",
        &root,
    );
    let b5 = batch.query("addedterm");
    let f5 = fresh_find(&root, "addedterm", 1000);
    assert_parity("addedterm (post-addition)", &b5, &f5);
    assert_eq!(b5["count"], 1);
    assert_eq!(b5["results"][0]["path"], "notes/added999.md");
}

// ---------------------------------------------------------------------------
// 4. Fused traversal over a deep tree: the file set and order must match the
//    previous two-phase pipeline (root files first, then breadth-first
//    levels), verified by full parity against fresh find.
// ---------------------------------------------------------------------------

#[test]
fn deep_tree_fused_traversal_parity() {
    let root = fixture("fs_deeptree");
    // 6 root files + 5 level-1 dirs, each with 12 files and 5 level-2 dirs
    // of 12 files: 6 + 5*(12 + 5*12) = 366 files (>= 256: parallel path).
    for i in 0..6 {
        write(
            &format!("root{i}.md"),
            &format!("# Root{i}\ndeepcommon root{i} body\n"),
            &root,
        );
    }
    for d1 in 0..5 {
        for i in 0..12 {
            write(
                &format!("l1_{d1}/a{i:02}.md"),
                &format!("# A{d1}_{i}\ndeepcommon a{d1}_{i} body\n"),
                &root,
            );
        }
        for d2 in 0..5 {
            for i in 0..12 {
                write(
                    &format!("l1_{d1}/l2_{d2}/b{i:02}.md"),
                    &format!("# B{d1}_{d2}_{i}\ndeepcommon b{d1}_{d2}_{i} body\n"),
                    &root,
                );
            }
        }
    }

    let mut batch = Batch::spawn(&root, 1000);
    let b = batch.query("deepcommon");
    let f = fresh_find(&root, "deepcommon", 1000);
    assert_parity("deepcommon (deep tree)", &b, &f);
    assert_eq!(b["count"], 366, "fused traversal must cover every level");
}

// ---------------------------------------------------------------------------
// 5. Guarded read failure on the parallel streaming path fails closed: one
//    safe JSON error object, nonzero exit, no partial results, no echoed
//    query/content/vault path.
// ---------------------------------------------------------------------------

#[test]
fn parallel_read_failure_no_partial_output() {
    if is_root() {
        // chmod 000 does not block reads for root; the failure cannot be
        // induced deterministically. Skip rather than flake.
        eprintln!("skipping: running as root, chmod-based failure not inducible");
        return;
    }
    const N: usize = 300;
    let root = fixture("fs_failure");
    let locked_rel = "notes/locked123.md";
    for i in 0..N {
        let rel = if i == 123 {
            locked_rel.to_string()
        } else {
            format!("notes/x{i:03}.md")
        };
        write(
            &rel,
            &format!("# X{i}\ncommon term unique{i} tail\n"),
            &root,
        );
    }
    let locked = root.join(locked_rel);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");

    let r = run_batch_stdin(&root, 1000, "common\n");

    // Restore permissions before asserting (fixture stays non-destructive).
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644))
        .expect("chmod restore");

    // Fail closed: nonzero exit.
    assert_eq!(r.code, Some(1), "must exit 1, stderr: {}", r.stderr);

    // Exactly one response: the safe JSON error object. No partial results.
    let lines: Vec<&str> = r.stdout.lines().collect();
    assert_eq!(
        lines.len(),
        1,
        "expected exactly 1 stdout line (error only), got: {:?}",
        lines
    );
    let err: serde_json::Value = serde_json::from_str(lines[0]).expect("error line is JSON");
    assert!(
        err.get("error").and_then(|e| e.as_str()).is_some(),
        "error object must carry an error string: {err}"
    );
    assert!(
        err.get("results").is_none() && err.get("count").is_none(),
        "no partial result fields may accompany the error: {err}"
    );

    // Safety: no echoed query, file contents, locked file name, or vault path.
    assert!(
        !r.stdout.contains(root.to_str().unwrap()),
        "vault path must not be echoed, stdout: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains("locked123"),
        "locked file name must not be echoed, stdout: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains("tail"),
        "file contents must not be echoed, stdout: {}",
        r.stdout
    );
    assert!(
        r.stderr.is_empty(),
        "stderr must be empty, got: {}",
        r.stderr
    );
}

// ---------------------------------------------------------------------------
// 6. Edge vaults: empty and directories-only behave identically on both
//    paths (the fused pass must not invent files or fail on empty frontiers).
// ---------------------------------------------------------------------------

#[test]
fn empty_and_dirs_only_vault_parity() {
    // Empty vault.
    let empty = fixture("fs_empty");
    let mut batch = Batch::spawn(&empty, 1000);
    let b = batch.query("anything");
    let f = fresh_find(&empty, "anything", 1000);
    assert_parity("anything (empty vault)", &b, &f);
    assert_eq!(b["count"], 0);

    // Directories-only vault (no markdown files at any level).
    let dirs = fixture("fs_dirsonly");
    std::fs::create_dir_all(dirs.join("a/b/c")).expect("create nested dirs");
    let mut batch2 = Batch::spawn(&dirs, 1000);
    let b2 = batch2.query("anything");
    let f2 = fresh_find(&dirs, "anything", 1000);
    assert_parity("anything (dirs-only vault)", &b2, &f2);
    assert_eq!(b2["count"], 0);
}
