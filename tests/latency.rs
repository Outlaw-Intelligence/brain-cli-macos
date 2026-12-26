// BRAIN-CLI-1850f72c CycleA4 — LAT-04 regression: the bounded parallel
// cached collection (collect_content_files_parallel in src/rank.rs) must
// produce results identical to the sequential cold collection across vault
// shapes: 8+ root dirs (partitioned across the four scoped workers), mixed
// eligible files, root and nested excluded directories, symlinks, and vault
// mutations (add/rename) between batch requests.
//
// No timings are asserted — this is a correctness regression, not a
// benchmark. Fixtures are fresh, unique, non-destructive directories under
// target/ (no deletion), mirroring the warm suite's convention.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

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
        .join("latency-fixtures")
        .join(format!("{name}-{}-{seq}", std::process::id()));
    fs::create_dir_all(&root).expect("create fixture dir");
    root
}

fn write(rel: &str, content: &str, root: &Path) -> PathBuf {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).expect("create parent");
    fs::write(&p, content).expect("write file");
    p
}

struct Run {
    stdout: String,
    stderr: String,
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
        success: out.status.success(),
    }
}

fn json(stdout: &str) -> serde_json::Value {
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout is not a single JSON document: {e}\nstdout={stdout}"))
}

/// A long-lived `find-batch` process whose stdin/stdout are driven one query
/// at a time, so the vault can be mutated between queries while the cache
/// persists across them (mirrors the incremental suite's driver).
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

/// Assert the batch result and the fresh-find result are identical.
fn assert_parity(label: &str, batch: &serde_json::Value, fresh: &serde_json::Value) {
    assert_eq!(
        batch, fresh,
        "batch/fresh parity broken for {label}:\n batch={batch}\n fresh={fresh}"
    );
}

/// Sorted list of result paths from a find JSON document.
fn paths(v: &serde_json::Value) -> Vec<String> {
    let mut p: Vec<String> = v["results"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|r| r["path"].as_str().unwrap_or("").to_string())
                .collect()
        })
        .unwrap_or_default();
    p.sort();
    p
}

// ---------------------------------------------------------------------------
// LAT-04 core regression: 10 root dirs (partitioned across the four scoped
// workers, uneven last group), root-level files, deep nesting, non-md files.
// The parallel cached collection must match the sequential cold collection
// exactly.
// ---------------------------------------------------------------------------

#[test]
fn parallel_collection_matches_cold_across_root_dirs() {
    let root = fixture("lat_parity");
    // Root-level eligible file.
    write("top.md", "# Top\nzebra top level note\n", &root);
    // 10 root dirs -> four workers, groups [3,3,3,1].
    write("dir1/a.md", "# A\nzebra alpha one\n", &root);
    write("dir1/deep/b.md", "# B\nzebra beta deep nested\n", &root);
    write("dir2/c.md", "# C\nzebra gamma two\n", &root);
    write("dir3/d.md", "# D\nzebra delta three\n", &root);
    write("dir3/sub/e.md", "# E\nzebra epsilon nested deeper\n", &root);
    write("dir4/f.md", "# F\nzebra zeta four\n", &root);
    write("dir5/g.md", "# G\nzebra eta five\n", &root);
    write("dir6/h.md", "# H\nzebra theta six\n", &root);
    write("dir7/i.md", "# I\nzebra iota seven\n", &root);
    write("dir8/j.md", "# J\nzebra kappa eight\n", &root);
    write("dir9/k.md", "# K\nzebra lambda nine\n", &root);
    write("dir10/l.md", "# L\nzebra mu ten\n", &root);
    // Non-markdown: never collected.
    write("notes.txt", "zebra not markdown\n", &root);

    let mut batch = Batch::spawn(&root, 1000);

    // Broad query: every eligible file matches.
    let b = batch.query("zebra");
    let f = fresh_find(&root, "zebra", 1000);
    assert_parity("zebra", &b, &f);
    assert_eq!(b["count"], 13, "all 13 eligible .md files must match");
    let p = paths(&b);
    assert!(p.contains(&"top.md".to_string()), "root-level file missing");
    assert!(
        p.contains(&"dir1/deep/b.md".to_string()),
        "deeply nested file missing"
    );
    assert!(
        p.contains(&"dir10/l.md".to_string()),
        "last worker group (uneven partition) missing"
    );
    assert!(
        !p.iter().any(|x| x.ends_with(".txt")),
        "non-markdown file must not be collected: {p:?}"
    );
    // No duplicate paths (single collection, symlinks not followed).
    let mut deduped = p.clone();
    deduped.dedup();
    assert_eq!(deduped.len(), p.len(), "duplicate paths in results: {p:?}");

    // Targeted queries hitting different worker groups.
    for q in ["alpha", "kappa", "lambda", "epsilon"] {
        let b = batch.query(q);
        let f = fresh_find(&root, q, 1000);
        assert_parity(q, &b, &f);
        assert_eq!(b["count"], 1, "{q:?} should match exactly one note");
    }
}

// ---------------------------------------------------------------------------
// LAT-04: excluded directories pruned at root level and nested inside
// otherwise-collected subtrees — same crate predicate as the sequential walk.
// ---------------------------------------------------------------------------

#[test]
fn excluded_dirs_pruned_root_and_nested() {
    let root = fixture("lat_excluded");
    write("dir1/ok.md", "# Ok\nzebra visible note\n", &root);
    write("dir2/ok2.md", "# Ok2\nzebra visible two\n", &root);
    // Root-level excluded dirs.
    write(".git/hidden.md", "zebra hidden git\n", &root);
    write(".obsidian/hidden2.md", "zebra hidden obsidian\n", &root);
    write("node_modules/hidden3.md", "zebra hidden nm\n", &root);
    write(".venv/hidden4.md", "zebra hidden venv\n", &root);
    // Nested excluded dirs inside otherwise-collected subtrees.
    write("dir1/.git/nested.md", "zebra hidden nested git\n", &root);
    write("dir2/node_modules/nm.md", "zebra hidden nested nm\n", &root);
    write("dir1/__pycache__/pc.md", "zebra hidden pycache\n", &root);

    let mut batch = Batch::spawn(&root, 1000);

    let b = batch.query("zebra");
    let f = fresh_find(&root, "zebra", 1000);
    assert_parity("zebra", &b, &f);
    assert_eq!(b["count"], 2, "only the two visible notes may match");
    assert_eq!(
        paths(&b),
        vec!["dir1/ok.md".to_string(), "dir2/ok2.md".to_string()]
    );

    // Hidden content is unreachable by query.
    for q in ["hidden", "nested", "pycache"] {
        let b = batch.query(q);
        let f = fresh_find(&root, q, 1000);
        assert_parity(q, &b, &f);
        assert_eq!(b["count"], 0, "{q:?} must not reach excluded content");
    }
}

// ---------------------------------------------------------------------------
// LAT-04: symlinked files and directories are skipped, never followed —
// no duplicates, no escapes, parity with the sequential walk.
// ---------------------------------------------------------------------------

#[test]
fn symlinks_never_followed() {
    let root = fixture("lat_symlinks");
    write("real.md", "# Real\nzebra real note\n", &root);
    write("dir1/a.md", "# A\nzebra dir one\n", &root);
    write("dir1/deep/b.md", "# B\nzebra dir deep\n", &root);

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("real.md"), root.join("link.md"))
            .expect("symlink file");
        std::os::unix::fs::symlink(root.join("dir1"), root.join("linkdir")).expect("symlink dir");
    }

    let mut batch = Batch::spawn(&root, 1000);
    let b = batch.query("zebra");
    let f = fresh_find(&root, "zebra", 1000);
    assert_parity("zebra", &b, &f);
    assert_eq!(b["count"], 3, "only the three real files may match");
    let p = paths(&b);
    assert!(
        !p.iter().any(|x| x.contains("link")),
        "symlinked paths must not appear: {p:?}"
    );
    let mut deduped = p.clone();
    deduped.dedup();
    assert_eq!(deduped.len(), p.len(), "duplicate paths in results: {p:?}");
}

// ---------------------------------------------------------------------------
// LAT-04: vault mutations between batch requests (add, then cross-dir
// rename) are picked up by the cached parallel collection and stay in
// parity with fresh finds.
// ---------------------------------------------------------------------------

#[test]
fn add_and_rename_between_requests() {
    let root = fixture("lat_mutations");
    write("dir1/x.md", "# X\nzebra alpha original\n", &root);
    write("dir2/y.md", "# Y\nzebra beta original\n", &root);

    let mut batch = Batch::spawn(&root, 1000);

    // Baseline: two notes.
    let b = batch.query("zebra");
    let f = fresh_find(&root, "zebra", 1000);
    assert_parity("zebra (baseline)", &b, &f);
    assert_eq!(b["count"], 2);

    // Add a new file in a new root dir between requests.
    write("dir3/z.md", "# Z\nzebra gamma added\n", &root);
    let b = batch.query("zebra");
    let f = fresh_find(&root, "zebra", 1000);
    assert_parity("zebra (after add)", &b, &f);
    assert_eq!(b["count"], 3, "added file must be collected");
    assert!(
        paths(&b).contains(&"dir3/z.md".to_string()),
        "added file missing from results"
    );

    // Rename across root dirs (different worker partitions) between requests.
    fs::create_dir_all(root.join("dir4")).expect("create dir4");
    fs::rename(root.join("dir3/z.md"), root.join("dir4/z.md")).expect("rename z");
    let b = batch.query("zebra");
    let f = fresh_find(&root, "zebra", 1000);
    assert_parity("zebra (after rename)", &b, &f);
    let p = paths(&b);
    assert_eq!(b["count"], 3, "rename must not change the match count");
    assert!(
        p.contains(&"dir4/z.md".to_string()),
        "renamed file missing from results: {p:?}"
    );
    assert!(
        !p.contains(&"dir3/z.md".to_string()),
        "stale pre-rename path must not appear: {p:?}"
    );
}
