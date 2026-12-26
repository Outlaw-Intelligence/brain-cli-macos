//! SixD safety identity — adversarial regression suite for the `find` /
//! `find-batch` safety seams.
//!
//! Covers, against controlled synthetic vaults only (fresh unique dirs under
//! `target/`, never deleted, no real vault data):
//!
//! 1. Large streaming batch failure/recovery: a ≥256-file vault (the
//!    parallel bounded-streaming read path) serves many queries, then a
//!    mid-batch content corruption must fail the batch closed — exactly one
//!    generic JSON error object, nonzero exit, no response to later lines,
//!    no partial results — and a fresh process must recover.
//! 2. Same-size revocation: a note replaced atomically (rename) by different
//!    content of the SAME byte length must not serve stale results; the
//!    cache compares content bytes, never size/mtime shortcuts.
//! 3. Oversized late file: a file exceeding the 8 MiB per-file cap that
//!    appears AFTER the batch started must fail the batch closed with no
//!    content leak and no partial emission; recovery after repair.
//! 4. Stale results: a file renamed OUT of the vault mid-batch must drop its
//!    cached entry (no stale result), and a content edit must be reflected
//!    on the next query (freshness).
//! 5. Path leakage: the batch error surface must never echo the vault path,
//!    the query text, file contents, or external marker names; result paths
//!    are always vault-relative.
//!
//! Plus the ranking/latency targets: median < 50 ms, p95 < 100 ms per
//! `find` query on a 300-file vault, and the exact-stem target note in the
//! top five for ≥ 95% of targeted queries — measured, not weakened.
//!
//! No unsafe, no new dependencies, no production source edits, no deletion,
//! no network. Every mutation is a rename or an overwrite inside the
//! synthetic fixture.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

fn bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_brain"))
}

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Fresh, unique, non-destructive fixture root under target/ (no deletion).
fn fixture(name: &str) -> PathBuf {
    let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("six-safety-fixtures")
        .join(format!("{name}-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&root).expect("create fixture dir");
    root
}

fn write(rel: &str, content: &str, root: &Path) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(&path, content).expect("write fixture");
    path
}

fn run(vault: &Path, args: &[&str]) -> (String, String, bool) {
    let mut full = vec!["--vault"];
    full.push(vault.to_str().expect("utf8 vault path"));
    full.extend_from_slice(args);
    let out = Command::new(bin()).args(&full).output().expect("run brain");
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
        out.status.success(),
    )
}

fn json(stdout: &str) -> serde_json::Value {
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout is not a single JSON document: {e}\nstdout={stdout}"))
}

/// A live `find-batch` session: one query per stdin line, one NDJSON response
/// per query, kept open between queries so mutations are race-free.
struct Batch {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    reader: std::io::BufReader<std::process::ChildStdout>,
}

impl Batch {
    fn spawn(vault: &Path, limit: &str) -> Batch {
        let vault_str = vault.to_str().expect("utf8 vault path");
        let mut child = Command::new(bin())
            .args([
                "--vault",
                vault_str,
                "find-batch",
                "--limit",
                limit,
                "--json",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn brain find-batch");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        Batch {
            child,
            stdin,
            reader: std::io::BufReader::new(stdout),
        }
    }

    /// Write one query and read exactly one response line.
    fn query(&mut self, q: &str) -> String {
        writeln!(self.stdin, "{q}").expect("write query");
        self.stdin.flush().expect("flush stdin");
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).expect("read response");
        assert!(n > 0, "batch closed before responding to query {q:?}");
        line
    }

    /// True if the batch produced another response line (EOF otherwise).
    fn try_read_line(&mut self) -> Option<String> {
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => None,
            Ok(_) => Some(line),
            Err(e) => panic!("read response: {e}"),
        }
    }

    fn finish(mut self) -> std::process::ExitStatus {
        drop(self.stdin);
        drop(self.reader);
        self.child.wait().expect("wait find-batch")
    }
}

/// Build a synthetic vault of `n` small markdown notes under `notes/`.
/// Each note carries a unique zero-padded token (`tok000`..`tok299`) so a
/// query for one token can never substring-match another note.
fn build_large_vault(root: &Path, n: usize) -> PathBuf {
    let vault = root.join("vault");
    for i in 0..n {
        write(
            &format!("notes/n{i:03}.md"),
            &format!("zeta filler body text for note tok{i:03}\n"),
            &vault,
        );
    }
    vault
}

// ---------------------------------------------------------------------------
// 1. Large streaming batch: failure mid-batch, termination, recovery
// ---------------------------------------------------------------------------

/// A ≥256-file vault exercises the parallel bounded-streaming read path.
/// Mid-batch, one note is corrupted into invalid UTF-8. The next query must
/// fail the batch closed: exactly one generic error object, exit 1, no
/// response to any later line, no partial results, no leaked detail. A fresh
/// process over the repaired vault must recover fully.
#[test]
fn sixd_large_batch_failure_and_recovery() {
    const N: usize = 300; // >= PARALLEL_READ_THRESHOLD (256)
    let root = fixture("large-batch");
    let vault = build_large_vault(&root, N);
    let corrupt = vault.join("notes/n150.md");

    let mut batch = Batch::spawn(&vault, "5");

    // Warm queries: the streaming path serves them all.
    for i in 0..5 {
        let line = batch.query(&format!("tok{i:03}"));
        let v: serde_json::Value = serde_json::from_str(line.trim()).expect("valid JSON");
        assert_eq!(v["count"], 1, "warm query {i} must find its note: {v}");
    }

    // Corrupt one note mid-batch (content-level failure, deterministic).
    std::fs::write(&corrupt, [0xFFu8, 0xFE, 0xFD, 0xFC]).expect("corrupt note");

    // Queue the failing query AND a post-failure query together, BEFORE
    // consuming the error response. Writing the post-failure query only after
    // the error line has been read would race the child's exit(1): the write
    // can EPIPE and panic. Queueing both up front is deterministic and a
    // stronger assertion — the post-failure query is buffered while the child
    // is alive, then must never be answered.
    writeln!(batch.stdin, "tok150\ntok151").expect("write failing + post-failure queries");
    batch.stdin.flush().expect("flush");

    // The failing query must emit exactly one generic error object.
    let err_line = batch
        .try_read_line()
        .expect("error response for the failing query");
    let err: serde_json::Value = serde_json::from_str(err_line.trim())
        .unwrap_or_else(|e| panic!("error line must be valid JSON: {e}\n{err_line}"));
    assert_eq!(
        err,
        serde_json::json!({"error": "find-batch query failed"}),
        "batch failure must emit exactly one generic error object"
    );

    // Termination on error: the post-failure query must NOT be answered.
    assert!(
        batch.try_read_line().is_none(),
        "batch must terminate on error without answering later lines"
    );

    let status = batch.finish();
    assert!(!status.success(), "failed batch must exit nonzero");
    assert_eq!(status.code(), Some(1), "failed batch must exit 1");

    // Recovery: a fresh process over the repaired vault serves everything.
    write(
        "vault/notes/n150.md",
        "zeta filler body text for note tok150\n",
        &root,
    );
    let (stdout, stderr, ok) = run(&vault, &["find", "tok150", "--json"]);
    assert!(ok, "recovered find must exit 0: {stdout} {stderr}");
    let v = json(&stdout);
    assert_eq!(
        v["count"], 1,
        "recovered find must locate the repaired note: {v}"
    );
    assert_eq!(
        v["results"][0]["path"], "notes/n150.md",
        "recovered path: {v}"
    );

    // And a fresh batch over the repaired vault serves a full run.
    let mut batch2 = Batch::spawn(&vault, "5");
    for i in 0..10 {
        let line = batch2.query(&format!("tok{i:03}"));
        let v: serde_json::Value = serde_json::from_str(line.trim()).expect("valid JSON");
        assert_eq!(v["count"], 1, "recovered batch query {i}: {v}");
    }
    let status = batch2.finish();
    assert!(status.success(), "recovered batch must exit 0");
}

// ---------------------------------------------------------------------------
// 2. Same-size revocation
// ---------------------------------------------------------------------------

/// A note replaced atomically (rename over the original) by DIFFERENT content
/// of the SAME byte length must not serve stale results. The cache re-reads
/// and compares content bytes; a size/mtime shortcut would pass this fixture
/// and fail here.
#[test]
fn sixd_same_size_revocation() {
    let root = fixture("same-size");
    let vault = root.join("vault");
    let old_content = "alpha uniquealpha token here\n";
    let new_content = "omega uniqueomega token here\n";
    assert_eq!(
        old_content.len(),
        new_content.len(),
        "fixture must be same-size (alpha/omega and uniquealpha/uniqueomega are equal length)"
    );
    let note = write("vault/note.md", old_content, &root);

    let mut batch = Batch::spawn(&vault, "5");

    // Pre-revocation: the old token is found.
    let v1: serde_json::Value =
        serde_json::from_str(batch.query("uniquealpha").trim()).expect("valid JSON");
    assert_eq!(
        v1["count"], 1,
        "pre-revocation query must find the note: {v1}"
    );
    assert_eq!(
        v1["results"][0]["path"], "note.md",
        "pre-revocation path: {v1}"
    );

    // Atomic same-size replacement: stage outside the vault, rename over.
    let staged = write("staging.md", new_content, &root);
    std::fs::rename(&staged, &note).expect("atomic same-size rename");
    assert_eq!(
        std::fs::metadata(&note).expect("stat").len() as usize,
        old_content.len(),
        "replacement must be byte-identical in size"
    );

    // Post-revocation: the old token is gone, the new token is found.
    let v2: serde_json::Value =
        serde_json::from_str(batch.query("uniquealpha").trim()).expect("valid JSON");
    assert_eq!(
        v2["count"], 0,
        "same-size revocation must drop the stale result: {v2}"
    );
    let v3: serde_json::Value =
        serde_json::from_str(batch.query("uniqueomega").trim()).expect("valid JSON");
    assert_eq!(
        v3["count"], 1,
        "post-revocation query must find the new content: {v3}"
    );
    assert_eq!(
        v3["results"][0]["path"], "note.md",
        "post-revocation path: {v3}"
    );

    let status = batch.finish();
    assert!(
        status.success(),
        "batch must exit 0 after revocation queries"
    );

    // Parity: a cold find agrees with the post-revocation batch.
    let (stdout, _, ok) = run(&vault, &["find", "uniqueomega", "--json"]);
    assert!(ok, "fresh find must exit 0: {stdout}");
    let fresh = json(&stdout);
    assert_eq!(fresh["count"], v3["count"], "fresh find count parity");
    assert_eq!(fresh["results"], v3["results"], "fresh find results parity");
}

// ---------------------------------------------------------------------------
// 3. Oversized late file
// ---------------------------------------------------------------------------

/// A file exceeding the 8 MiB per-file cap that appears AFTER the batch
/// started must fail the batch closed: one generic error object, exit 1, no
/// partial results, no content leak. After repair, a fresh batch recovers.
#[test]
fn sixd_oversized_late_file_fails_closed() {
    const LIMIT: usize = 8 * 1024 * 1024;
    let root = fixture("oversized-late");
    let vault = root.join("vault");
    write("vault/alpha.md", "the alpha note body\n", &root);

    let mut batch = Batch::spawn(&vault, "5");
    let v1: serde_json::Value =
        serde_json::from_str(batch.query("alpha").trim()).expect("valid JSON");
    assert_eq!(v1["count"], 1, "pre-oversize query must find alpha: {v1}");

    // Late arrival: an oversize note (8 MiB + 1 bytes) with a leak marker.
    let mut huge = String::with_capacity(LIMIT + 1);
    huge.push_str("SIXDLEAK");
    while huge.len() + 1 < LIMIT + 1 {
        huge.push('x');
    }
    huge.push('\n');
    assert_eq!(huge.len(), LIMIT + 1, "oversize fixture size math");
    write("vault/huge.md", &huge, &root);

    // The next query must fail closed with no leak and no partial output.
    let err_line = batch.query("alpha");
    let err: serde_json::Value = serde_json::from_str(err_line.trim())
        .unwrap_or_else(|e| panic!("error line must be valid JSON: {e}\n{err_line}"));
    assert_eq!(
        err,
        serde_json::json!({"error": "find-batch query failed"}),
        "oversize late file must fail the batch closed"
    );
    assert!(
        !err_line.contains("SIXDLEAK"),
        "oversize content must not leak into the error"
    );

    // Termination on error.
    writeln!(batch.stdin, "alpha").expect("write post-failure query");
    batch.stdin.flush().expect("flush");
    assert!(
        batch.try_read_line().is_none(),
        "batch must terminate on the oversize failure"
    );
    let status = batch.finish();
    assert!(!status.success(), "oversize failure must exit nonzero");
    assert_eq!(status.code(), Some(1));

    // Recovery: repair the note (overwrite small), fresh batch succeeds.
    write("vault/huge.md", "repaired small note\n", &root);
    let mut batch2 = Batch::spawn(&vault, "5");
    let v2: serde_json::Value =
        serde_json::from_str(batch2.query("alpha").trim()).expect("valid JSON");
    assert_eq!(v2["count"], 1, "recovered batch must find alpha: {v2}");
    let status = batch2.finish();
    assert!(status.success(), "recovered batch must exit 0");
}

// ---------------------------------------------------------------------------
// 4. Stale results: rename-out and content-edit freshness
// ---------------------------------------------------------------------------

/// A file renamed OUT of the vault mid-batch must drop its cached entry (no
/// stale result, no external marker leakage), and a content edit must be
/// reflected on the next query. A cold find must agree with the batch.
#[test]
fn sixd_stale_result_revocation() {
    let root = fixture("stale");
    let vault = root.join("vault");
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).expect("create outside dir");
    write("vault/team/note.md", "the quantum stale marker\n", &root);
    write("vault/edit.md", "first version token\n", &root);
    write(
        "sibling/marker.md",
        "quantum zzmarker external note\n",
        &root,
    );

    let mut batch = Batch::spawn(&vault, "5");

    // Pre-rename: the nested note is found.
    let v1: serde_json::Value =
        serde_json::from_str(batch.query("quantum").trim()).expect("valid JSON");
    assert_eq!(v1["count"], 1, "pre-rename query must find the note: {v1}");
    assert_eq!(
        v1["results"][0]["path"], "team/note.md",
        "pre-rename path: {v1}"
    );

    // Rename the nested dir OUT of the vault (revocation by removal).
    std::fs::rename(vault.join("team"), outside.join("team")).expect("rename team out");

    // Post-rename: the stale result is gone; no external marker leakage.
    let v2: serde_json::Value =
        serde_json::from_str(batch.query("quantum").trim()).expect("valid JSON");
    assert_eq!(
        v2["count"], 0,
        "renamed-out note must not be served stale: {v2}"
    );
    assert!(
        !v2.to_string().contains("zzmarker"),
        "no external marker leakage: {v2}"
    );

    // Content-edit freshness: edit a note, the next query reflects it.
    let v3: serde_json::Value =
        serde_json::from_str(batch.query("first").trim()).expect("valid JSON");
    assert_eq!(v3["count"], 1, "pre-edit query must find edit.md: {v3}");
    write("vault/edit.md", "second version token\n", &root);
    let v4: serde_json::Value =
        serde_json::from_str(batch.query("first").trim()).expect("valid JSON");
    assert_eq!(
        v4["count"], 0,
        "edited-out token must not be served stale: {v4}"
    );
    let v5: serde_json::Value =
        serde_json::from_str(batch.query("second").trim()).expect("valid JSON");
    assert_eq!(
        v5["count"], 1,
        "post-edit query must find the new content: {v5}"
    );

    let status = batch.finish();
    assert!(
        status.success(),
        "batch must exit 0 after revocation queries"
    );

    // Parity: a cold find agrees with the post-rename batch.
    let (stdout, _, ok) = run(&vault, &["find", "quantum", "--json"]);
    assert!(ok, "fresh find must exit 0: {stdout}");
    let fresh = json(&stdout);
    assert_eq!(fresh["count"], v2["count"], "fresh find count parity");
    assert_eq!(fresh["results"], v2["results"], "fresh find results parity");
}

// ---------------------------------------------------------------------------
// 5. Path leakage on the batch error surface
// ---------------------------------------------------------------------------

/// The batch error surface must never echo the vault path, the query text,
/// file contents, or external marker names. Result paths are always
/// vault-relative (no absolute paths, no `..`).
#[test]
fn sixd_path_leakage_batch_error_surface() {
    let root = fixture("leak");
    let vault = root.join("vault");
    write("vault/note.md", "the quantum deploy checklist\n", &root);
    write(
        "siblingdir/marker.md",
        "quantum zzmarker external note\n",
        &root,
    );

    let vault_str = vault.to_str().expect("utf8 vault path");
    let root_str = root.to_str().expect("utf8 root path");

    let mut batch = Batch::spawn(&vault, "5");

    // A successful query: result path must be vault-relative.
    let v1: serde_json::Value =
        serde_json::from_str(batch.query("quantum").trim()).expect("valid JSON");
    assert_eq!(v1["count"], 1, "leak-test pre query: {v1}");
    let path = v1["results"][0]["path"].as_str().expect("path string");
    assert!(
        !path.starts_with('/') && !path.contains(".."),
        "result path must be vault-relative: {path}"
    );
    assert_eq!(
        path, "note.md",
        "result path is the vault-relative note: {path}"
    );

    // Corrupt a note mid-batch to force the error surface.
    std::fs::write(vault.join("note.md"), [0xFFu8, 0xFE, 0xFD]).expect("corrupt note");
    let err_line = batch.query("quantum");
    let status = batch.finish();
    assert!(!status.success(), "corrupted batch must exit nonzero");

    // The error object is generic and leaks nothing.
    let err: serde_json::Value = serde_json::from_str(err_line.trim())
        .unwrap_or_else(|e| panic!("error line must be valid JSON: {e}\n{err_line}"));
    assert_eq!(
        err,
        serde_json::json!({"error": "find-batch query failed"}),
        "batch error must be the generic object"
    );
    for forbidden in [
        vault_str,
        root_str,
        "quantum",
        "zzmarker",
        "siblingdir",
        "marker.md",
        "note.md",
    ] {
        assert!(
            !err_line.contains(forbidden),
            "batch error must not leak {forbidden:?}: {err_line}"
        );
    }

    // A fresh corrupted batch: stderr must carry no leak either.
    let root2 = fixture("leak-stderr");
    let vault2 = root2.join("vault");
    write("vault/note.md", "the quantum deploy checklist\n", &root2);
    std::fs::write(vault2.join("note.md"), [0xFFu8, 0xFE]).expect("corrupt");
    let mut out = Command::new(bin())
        .args([
            "--vault",
            vault2.to_str().expect("utf8"),
            "find-batch",
            "--limit",
            "5",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    let mut stdin = out.stdin.take().expect("stdin");
    writeln!(stdin, "quantum").expect("write");
    stdin.flush().expect("flush");
    drop(stdin);
    let out = out.wait_with_output().expect("wait");
    assert!(!out.status.success(), "corrupted batch must exit nonzero");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    for forbidden in [
        vault2.to_str().expect("utf8"),
        root2.to_str().expect("utf8"),
        "quantum",
        "zzmarker",
    ] {
        assert!(
            !stderr.contains(forbidden) && !stdout.contains(forbidden),
            "no leak of {forbidden:?} in stdout/stderr: {stdout} | {stderr}"
        );
    }
}

// ---------------------------------------------------------------------------
// Ranking + latency targets (measured, not weakened)
// ---------------------------------------------------------------------------

/// On a 300-file vault: 40 targeted queries whose exact-stem note must rank
/// in the top five (≥ 95%), plus 20 generic queries. Wall-clock per `find`
/// process is measured; median must be < 50 ms and p95 < 100 ms. The safety
/// properties above are unaffected — this measures the real CLI.
#[test]
fn sixd_ranking_and_latency_targets() {
    let root = fixture("latency");
    let vault = build_large_vault(&root, 300);

    // 40 exact-stem target notes; distractors carry the same tokens in
    // content (tier 3/4) so the tier-1 stem match must win.
    let mut targets = Vec::new();
    for i in 0..40 {
        let name = format!("target{i:02}");
        write(&format!("vault/{name}.md"), "zeta filler body\n", &root);
        targets.push(name);
    }
    // Distractors: 300 generic notes already exist; add content matches for
    // a few target tokens so the queries are not trivially unique.
    for i in 0..40 {
        write(
            &format!("vault/distract{i:02}.md"),
            &format!("mentions target{i:02} in passing body text\n"),
            &root,
        );
    }

    let vault_str = vault.to_str().expect("utf8 vault path");

    // Warmup (excluded from measurement): page in the binary, warm the vault
    // page cache, and settle the allocator so the first measured sample is not
    // a cold-start artifact. Process-spawn jitter on a debug build is the
    // dominant p95 risk, so three passes before sampling.
    for _ in 0..3 {
        let _ = Command::new(bin())
            .args(["--vault", vault_str, "find", "zeta", "--json"])
            .output()
            .expect("warmup run");
    }

    let mut samples: Vec<u128> = Vec::new();
    let mut top5_hits = 0usize;
    let mut targeted = 0usize;

    // 20 targeted queries: the exact-stem note must be in the top five.
    for name in &targets {
        let start = Instant::now();
        let out = Command::new(bin())
            .args(["--vault", vault_str, "find", name, "--json"])
            .output()
            .expect("run find");
        let elapsed_ms = start.elapsed().as_micros() / 1000;
        samples.push(elapsed_ms);
        assert!(out.status.success(), "targeted find {name} must exit 0");
        let v: serde_json::Value =
            serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).expect("json");
        let paths: Vec<&str> = v["results"]
            .as_array()
            .expect("results array")
            .iter()
            .filter_map(|r| r["path"].as_str())
            .collect();
        let expected = format!("{name}.md");
        if paths.contains(&expected.as_str()) {
            top5_hits += 1;
        }
        targeted += 1;
    }

    // 20 generic queries (no single target; latency samples only).
    for i in 0..20 {
        let start = Instant::now();
        let out = Command::new(bin())
            .args([
                "--vault",
                vault_str,
                "find",
                &format!("tok{i:03}"),
                "--json",
            ])
            .output()
            .expect("run find");
        let elapsed_ms = start.elapsed().as_micros() / 1000;
        samples.push(elapsed_ms);
        assert!(out.status.success(), "generic find {i} must exit 0");
    }

    samples.sort_unstable();
    let median = samples[samples.len() / 2];
    // p95 index via integer math (exact, no float casts): (n * 95) / 100.
    let p95 = samples[(samples.len() * 95) / 100];

    eprintln!(
        "SixD latency: n={} median={}ms p95={}ms top5={}/{}",
        samples.len(),
        median,
        p95,
        top5_hits,
        targeted
    );

    assert!(
        median < 50,
        "median find latency must be < 50 ms, got {median} ms"
    );
    assert!(p95 < 100, "p95 find latency must be < 100 ms, got {p95} ms");
    // Exact integer comparison: top5_hits/targeted >= 95%  <=>  hits*100 >= 95*targeted.
    assert!(
        top5_hits * 100 >= 95 * targeted,
        "top-five recall must be >= 95%, got {top5_hits}/{targeted}"
    );
}
