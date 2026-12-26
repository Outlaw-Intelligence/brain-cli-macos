//! SixD — FindCache identity: warm reuse, churn exactness, fail-closed.
//!
//! SixD optimizes the cached (batch) find path's per-file cache — repeated
//! warm lookups of unchanged files and the `retain_files` allocations —
//! without weakening any observable contract. These tests pin the
//! properties that must survive:
//!
//!   1. Warm batch results stay byte-identical to fresh `find`, across
//!      repeated queries in one batch process (cache identity).
//!   2. A same-size edit is caught (no metadata shortcut): the edited-out
//!      term stops matching and the new term starts matching, exactly as
//!      a fresh find sees.
//!   3. A rename revokes the old path and indexes the new one.
//!   4. A churn sequence (add -> same-size edit -> rename) stays exact at
//!      every step, compared against fresh find.
//!   5. A guarded read failure fails closed: one safe JSON error object,
//!      nonzero exit, no partial results, no echoed query/content/vault path.
//!   6. Warm repeated-query latency on a large synthetic vault meets the
//!      SixD targets (median < 50 ms, p95 < 100 ms) with a stable top-5.
//!
//! Fixtures are fresh, unique, non-destructive directories under target/
//! (no deletion), mirroring the warm/final_speed suites' convention.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

fn bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_brain"))
}

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Fresh, unique, non-destructive fixture dir under target/.
fn fixture(name: &str) -> PathBuf {
    let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("six-cache-fixtures")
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

/// A long-lived `find-batch` process driven one query at a time, so the
/// vault can be mutated between queries while the cache persists.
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
        let n = self.reader.read_line(&mut line).expect("read batch result");
        assert!(n > 0, "batch process closed stdout without a result");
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
fn assert_matches_fresh(batch: &serde_json::Value, vault: &Path, query: &str, limit: usize) {
    let fresh = fresh_find(vault, query, limit);
    assert_eq!(
        batch, &fresh,
        "batch result must equal fresh find for {query:?}"
    );
}

/// Collect the result paths of a find JSON document, in order.
fn result_paths(v: &serde_json::Value) -> Vec<String> {
    v["results"]
        .as_array()
        .expect("results array")
        .iter()
        .map(|r| r["path"].as_str().expect("path string").to_string())
        .collect()
}

// ---------------------------------------------------------------------------
// 1. Warm cache identity: repeated batch queries stay byte-identical to
//    fresh find.
// ---------------------------------------------------------------------------

/// Build a small mixed-tier vault.
fn build_mixed_vault(name: &str) -> PathBuf {
    let root = fixture(name);
    write("alpha.md", "# Alpha\nalpha alpha beta notes\n", &root);
    write("beta.md", "beta gamma delta\n", &root);
    write("gamma.md", "# Gamma\nepsilon zeta\n", &root);
    write("delta.md", "alpha beta together in one phrase\n", &root);
    write("epsilon.md", "alpha alone but not beta together\n", &root);
    write("zeta.md", "completely unrelated content\n", &root);
    root
}

#[test]
fn warm_batch_is_byte_identical_to_fresh_find() {
    let root = build_mixed_vault("warm_identity");
    let mut batch = Batch::spawn(&root, 10);
    // Warm-up query (cold derive for every file), then repeated warm
    // queries: every result must stay byte-identical to a fresh find.
    batch.query("alpha");
    for _ in 0..4 {
        for q in ["alpha", "beta", "gamma", "alpha beta"] {
            let v = batch.query(q);
            assert_matches_fresh(&v, &root, q, 10);
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Same-size edit is caught (no metadata shortcut).
// ---------------------------------------------------------------------------

#[test]
fn same_size_edit_is_caught_not_shortcut() {
    let root = fixture("same_size_edit");
    let note = write("note.md", "alpha zebra\n", &root);
    // A second file keeps "alpha" ordinarily matchable after the edit, so
    // the no-hit fallbacks stay gated out and the assertion isolates the
    // edited file.
    write("other.md", "beta gamma alpha\n", &root);

    let mut batch = Batch::spawn(&root, 10);
    // Warm: "alpha" matches note.md.
    let v = batch.query("alpha");
    assert_matches_fresh(&v, &root, "alpha", 10);
    assert!(
        result_paths(&v).contains(&"note.md".to_string()),
        "precondition: note.md matches alpha before the edit"
    );

    // Same byte length, different content: "alpha" -> "omega".
    fs::write(&note, "omega zebra\n").expect("same-size edit");
    assert_eq!(
        fs::metadata(&note).expect("metadata").len(),
        12,
        "edit must be byte-length preserving"
    );

    // The edited-out file must stop matching; the new term must start.
    let v = batch.query("alpha");
    assert_matches_fresh(&v, &root, "alpha", 10);
    assert!(
        !result_paths(&v).contains(&"note.md".to_string()),
        "edited-out file must not match (no stale metadata shortcut)"
    );
    let v = batch.query("omega");
    assert_matches_fresh(&v, &root, "omega", 10);
    assert!(
        result_paths(&v).contains(&"note.md".to_string()),
        "new term must match after a same-size edit"
    );
}

// ---------------------------------------------------------------------------
// 3. Rename revokes the old path and indexes the new one.
// ---------------------------------------------------------------------------

#[test]
fn rename_revokes_old_path_and_indexes_new() {
    let root = fixture("rename");
    let old = write("old.md", "kilo mike\n", &root);
    write("other.md", "alpha beta\n", &root);

    let mut batch = Batch::spawn(&root, 10);
    let v = batch.query("kilo");
    assert_matches_fresh(&v, &root, "kilo", 10);
    assert!(result_paths(&v).contains(&"old.md".to_string()));

    // Rename within the vault: the old path must be revoked, the new one
    // indexed, exactly as a fresh find sees.
    fs::rename(&old, root.join("new.md")).expect("rename");

    let v = batch.query("kilo");
    assert_matches_fresh(&v, &root, "kilo", 10);
    let paths = result_paths(&v);
    assert!(
        !paths.contains(&"old.md".to_string()),
        "renamed-away path must be revoked"
    );
    assert!(
        paths.contains(&"new.md".to_string()),
        "renamed-to path must be indexed"
    );
}

// ---------------------------------------------------------------------------
// 4. Churn sequence stays exact at every step.
// ---------------------------------------------------------------------------

#[test]
fn churn_sequence_stays_exact() {
    let root = fixture("churn");
    write("a.md", "alpha one\n", &root);
    write("b.md", "beta two\n", &root);

    let mut batch = Batch::spawn(&root, 10);
    // Baseline warm query.
    let v = batch.query("alpha");
    assert_matches_fresh(&v, &root, "alpha", 10);

    // Step 1: add a file.
    write("c.md", "gamma three alpha\n", &root);
    let v = batch.query("alpha");
    assert_matches_fresh(&v, &root, "alpha", 10);
    assert!(
        result_paths(&v).contains(&"c.md".to_string()),
        "addition appears"
    );

    // Step 2: same-size edit of an existing file.
    let a = root.join("a.md");
    fs::write(&a, "alpha ONX\n").expect("same-size edit");
    // "alpha ONX\n" is 10 bytes, matching "alpha one\n".
    assert_eq!(fs::metadata(&a).expect("metadata").len(), 10);
    let v = batch.query("alpha");
    assert_matches_fresh(&v, &root, "alpha", 10);
    assert!(
        result_paths(&v).contains(&"a.md".to_string()),
        "edited file still matches alpha"
    );

    // Step 3: rename a file.
    fs::rename(&a, root.join("a2.md")).expect("rename");
    let v = batch.query("alpha");
    assert_matches_fresh(&v, &root, "alpha", 10);
    let paths = result_paths(&v);
    assert!(!paths.contains(&"a.md".to_string()), "old path revoked");
    assert!(paths.contains(&"a2.md".to_string()), "new path indexed");

    // Step 4: remove a file (rename away entirely).
    fs::rename(root.join("c.md"), root.join("c_gone.md.bak")).expect("remove");
    let v = batch.query("alpha");
    assert_matches_fresh(&v, &root, "alpha", 10);
    assert!(
        !result_paths(&v).contains(&"c.md".to_string()),
        "removed file revoked"
    );
}

// ---------------------------------------------------------------------------
// 5. Guarded read failure fails closed (privacy: no echoed content).
// ---------------------------------------------------------------------------

#[test]
fn unreadable_file_fails_closed_without_leaking() {
    let root = fixture("fail_closed");
    let secret = "zebra quantum flux capacitor secret marker\n";
    write("visible.md", "alpha beta gamma\n", &root);
    let locked = write("locked.md", secret, &root);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod 000");

    // chmod 000 only blocks reads for non-root; self-detect without unsafe
    // so the test skips rather than flakes when run as root.
    if fs::read_to_string(&locked).is_ok() {
        eprintln!("skipping: chmod-based read failure not inducible (root?)");
        let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o644));
        return;
    }

    let mut child = Command::new(bin())
        .arg("--vault")
        .arg(&root)
        .args(["--json", "find-batch", "--limit", "5"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn find-batch");
    {
        let mut sin = child.stdin.take().expect("stdin");
        writeln!(sin, "alpha").expect("write query");
        sin.flush().expect("flush");
    }
    let mut line = String::new();
    BufReader::new(child.stdout.take().expect("stdout"))
        .read_line(&mut line)
        .expect("read error line");
    let code = child.wait().expect("wait").code();

    // Restore permissions so the fixture stays inspectable (not a deletion).
    let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o644));

    assert_eq!(code, Some(1), "must exit nonzero");
    let v: serde_json::Value =
        serde_json::from_str(line.trim()).expect("exactly one safe JSON error object");
    assert_eq!(
        v,
        serde_json::json!({"error": "find-batch query failed"}),
        "exactly one safe error object, no partial results"
    );
    assert!(!line.contains("alpha"), "query must not be echoed");
    assert!(!line.contains("zebra"), "file content must not be echoed");
    assert!(
        !line.contains(root.to_str().expect("utf8 vault path")),
        "vault path must not be echoed"
    );
}

// ---------------------------------------------------------------------------
// 6. Warm latency targets + top-5 stability on a large synthetic vault.
// ---------------------------------------------------------------------------

#[test]
fn warm_latency_and_top5_stability() {
    // 300 docs (>= PARALLEL_READ_THRESHOLD, exercising the parallel
    // streaming path) x 26 lines. Every doc carries "alpha"; docs 0..99
    // also carry "zebra", so the two queries differ in match breadth.
    const N_DOCS: usize = 300;
    const LINES: usize = 25;
    let root = fixture("latency");
    for d in 0..N_DOCS {
        let mut content = String::new();
        content.push_str(&format!("# Heading {d}\n"));
        for l in 0..LINES {
            if d < 100 {
                content.push_str(&format!("alpha zebra token{d}_{l} filler{d}_{l}\n"));
            } else {
                content.push_str(&format!("alpha token{d}_{l} filler{d}_{l}\n"));
            }
        }
        write(&format!("doc{d:04}.md"), &content, &root);
    }

    let mut batch = Batch::spawn(&root, 5);
    // Warm-up: cold derive for every file (page cache, allocator, binary).
    batch.query("alpha");

    // Measured warm queries: alternate the two queries, 10 rounds each.
    let mut samples: Vec<(f64, String)> = Vec::new(); // (seconds, query)
    let mut top5: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    for round in 0..10 {
        for q in ["alpha", "zebra"] {
            let start = Instant::now();
            let v = batch.query(q);
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            assert_matches_fresh(&v, &root, q, 5);
            let paths = result_paths(&v);
            let head: Vec<String> = paths.iter().take(5).cloned().collect();
            match top5.get_mut(q) {
                Some(prev) => assert_eq!(
                    prev, &head,
                    "top-5 must be stable across warm queries for {q:?}"
                ),
                None => {
                    top5.insert(q.to_string(), head);
                }
            }
            samples.push((elapsed, q.to_string()));
            let _ = round;
        }
    }

    // Latency targets: median < 50 ms, p95 < 100 ms over warm queries.
    let mut times: Vec<f64> = samples.iter().map(|(t, _)| *t).collect();
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = times[times.len() / 2];
    let p95_idx = ((times.len() as f64) * 0.95).ceil() as usize;
    let p95 = times[p95_idx.min(times.len() - 1)];
    eprintln!(
        "six_cache warm latency: median={median:.1}ms p95={p95:.1}ms over {} queries",
        times.len()
    );
    assert!(
        median < 50.0,
        "warm median latency {median:.1}ms must be < 50ms"
    );
    assert!(p95 < 100.0, "warm p95 latency {p95:.1}ms must be < 100ms");

    // Top-5 correctness: the warm top-5 must equal a fresh find's top-5.
    for q in ["alpha", "zebra"] {
        let fresh = fresh_find(&root, q, 5);
        let fresh_head: Vec<String> = result_paths(&fresh).into_iter().take(5).collect();
        assert_eq!(
            top5.get(q).expect("top5 recorded"),
            &fresh_head,
            "warm top-5 must equal fresh find top-5 for {q:?}"
        );
    }
}
#[test]
fn warm_siblings_reread_and_respect_revocation() {
    let root = fixture("warm_siblings");
    for i in 0..320 {
        write(&format!("s{i}.md"), "ordinary", &root);
    }
    let note = write("selected.md", "alpha", &root);
    let mut b = Batch::spawn(&root, 5);
    assert_matches_fresh(&b.query("alpha"), &root, "alpha", 5);
    fs::write(&note, "bravo").unwrap();
    for q in ["alpha", "bravo"] {
        assert_matches_fresh(&b.query(q), &root, q, 5);
    }
    fs::set_permissions(&note, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&note).is_err() {
        let err = b.query("bravo");
        assert_eq!(err, serde_json::json!({"error":"find-batch query failed"}));
        b.stdin = None;
        assert_eq!(b.child.wait().unwrap().code(), Some(1));
    }
    fs::set_permissions(&note, fs::Permissions::from_mode(0o600)).unwrap();
}
