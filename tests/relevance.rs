// BRAIN-CLI-1850f72c Product19 — held-out synthetic retrieval benchmark.
//
// Executable, offline integration tests over a fixed synthetic corpus. The
// corpus and queries are held out (fixed up front, not tuned to the
// implementation) and probe: natural queries with explicit citation
// paths/lines, duplicate filename stems disambiguated by content, Unicode,
// distractors, no-hit queries, and parity between `find` and `find-batch`.
// An ignored, reproducible warm-timing benchmark reports JSON metadata
// (corpus size, median, p95) without asserting any flaky threshold.
//
// Fixtures are fresh, unique, non-destructive directories under target/
// (no deletion), mirroring the warm/portable suites. Never an external
// vault. Every run pins OBSIDIAN_VAULT_PATH explicitly so the ambient
// environment of the test harness cannot influence the result.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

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
        .join("relevance-fixtures")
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

/// The held-out synthetic corpus. Fixed content and layout; every query in
/// this suite has a known expected result derived from it.
fn build_corpus(root: &Path) {
    write(
        "notes/alpha-launch.md",
        "# Alpha Launch\n\nThe alpha launch plan covers widgets and sprockets.\n",
        root,
    );
    write(
        "notes/beta-rollout.md",
        "# Beta Rollout\n\nThe beta rollout covers gadgets and gizmos.\n",
        root,
    );
    write(
        "notes/quarterly-report.md",
        "# Quarterly Report\n\nThe quarterly report summarizes the quarter.\n",
        root,
    );
    // Duplicate filename stem ("alpha-launch") with different content.
    write(
        "archive/alpha-launch.md",
        "# Alpha Launch Archive\n\nArchived alpha launch notes for gadgets only.\n",
        root,
    );
    // Unicode (CJK) note.
    write(
        "unicode/nihongo.md",
        "# 日本語\n\n日本語の検索テスト。\n",
        root,
    );
    // Distractor: shares a token with the alpha notes but is not relevant.
    write(
        "distractors/alpha-mention.md",
        "# Alpha Mention\n\nA passing mention of alpha in passing.\n",
        root,
    );
}

struct Run {
    stdout: String,
    stderr: String,
    success: bool,
}

/// Run `brain --vault <root> <args...>` with OBSIDIAN_VAULT_PATH removed and
/// optional stdin, so the ambient environment cannot influence the result.
fn run(root: &Path, args: &[&str], stdin: Option<&str>) -> Run {
    let mut cmd = Command::new(bin());
    cmd.arg("--vault").arg(root).args(args);
    cmd.env_remove("OBSIDIAN_VAULT_PATH");
    use std::io::Write;
    if let Some(input) = stdin {
        let mut child = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn brain");
        child
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(input.as_bytes())
            .expect("write stdin");
        let out = child.wait_with_output().expect("wait brain");
        Run {
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
            success: out.status.success(),
        }
    } else {
        let out = cmd.output().expect("run brain");
        Run {
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
            success: out.status.success(),
        }
    }
}

/// Run a single `find` query and parse the JSON result object.
fn find_json(root: &Path, query: &str) -> serde_json::Value {
    let r = run(root, &["--json", "find", query], None);
    assert!(r.success, "find {query:?} failed: {}", r.stderr);
    serde_json::from_str(r.stdout.trim()).expect("find stdout is one JSON object")
}

/// Run `find-batch` over newline-separated queries and parse one JSON object
/// per line.
fn find_batch_json(root: &Path, queries: &[&str]) -> Vec<serde_json::Value> {
    let mut input = String::new();
    for q in queries {
        input.push_str(q);
        input.push('\n');
    }
    let r = run(root, &["--json", "find-batch"], Some(&input));
    assert!(r.success, "find-batch failed: {}", r.stderr);
    r.stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("batch line is one JSON object"))
        .collect()
}

fn paths(doc: &serde_json::Value) -> Vec<String> {
    doc["results"]
        .as_array()
        .expect("results array")
        .iter()
        .map(|r| r["path"].as_str().expect("path string").to_string())
        .collect()
}

// ---------------------------------------------------------------------------
// Held-out retrieval probes
// ---------------------------------------------------------------------------

#[test]
fn natural_query_cites_expected_path_and_line() {
    let root = fixture("natural_query");
    build_corpus(&root);

    // "alpha launch plan" is a phrase that appears only in the body of
    // notes/alpha-launch.md (line 3). It must rank first with that citation.
    let doc = find_json(&root, "alpha launch plan");
    let results = doc["results"].as_array().expect("results array");
    assert!(!results.is_empty(), "expected at least one result");
    let top = &results[0];
    assert_eq!(
        top["path"].as_str(),
        Some("notes/alpha-launch.md"),
        "unexpected top path: {top}"
    );
    assert_eq!(
        top["line"].as_u64(),
        Some(3),
        "unexpected citation line: {top}"
    );
    assert_eq!(
        top["reason"].as_str(),
        Some("phrase"),
        "unexpected reason: {top}"
    );
}

#[test]
fn duplicate_stems_disambiguate_by_content() {
    let root = fixture("duplicate_stems");
    build_corpus(&root);

    // Both alpha-launch files share a stem; a stem-exact query surfaces both.
    let doc = find_json(&root, "alpha launch");
    let p = paths(&doc);
    assert!(
        p.contains(&"notes/alpha-launch.md".to_string())
            && p.contains(&"archive/alpha-launch.md".to_string()),
        "expected both duplicate-stem files, got: {p:?}"
    );

    // A content term unique to one of them disambiguates: only the notes/
    // copy mentions "widgets", so it is the sole result.
    let doc = find_json(&root, "widgets");
    assert_eq!(
        doc["count"].as_u64(),
        Some(1),
        "expected exactly one disambiguated result: {doc}"
    );
    assert_eq!(
        doc["results"][0]["path"].as_str(),
        Some("notes/alpha-launch.md"),
        "content did not disambiguate the duplicate stems: {doc}"
    );
}

#[test]
fn unicode_query_matches_unicode_note() {
    let root = fixture("unicode");
    build_corpus(&root);

    // A CJK query must match the CJK note and cite a line in it.
    let doc = find_json(&root, "日本語");
    assert!(
        doc["count"].as_u64().unwrap_or(0) >= 1,
        "expected a Unicode match: {doc}"
    );
    let top = &doc["results"][0];
    assert_eq!(
        top["path"].as_str(),
        Some("unicode/nihongo.md"),
        "unexpected top path for Unicode query: {top}"
    );
    assert!(
        top["line"].as_u64().unwrap_or(0) >= 1,
        "expected a citation line for the Unicode match: {top}"
    );
}

#[test]
fn distractor_does_not_outrank_relevant_note() {
    let root = fixture("distractor");
    build_corpus(&root);

    // The distractor shares the token "alpha" but is not the alpha launch
    // note. The relevant note must still rank above it.
    let doc = find_json(&root, "alpha launch plan");
    let p = paths(&doc);
    let relevant = p
        .iter()
        .position(|x| x == "notes/alpha-launch.md")
        .expect("relevant note missing");
    let distractor = p
        .iter()
        .position(|x| x == "distractors/alpha-mention.md")
        .expect("distractor missing");
    assert!(
        relevant < distractor,
        "distractor outranked the relevant note: {p:?}"
    );
}

#[test]
fn no_hit_query_returns_empty_count() {
    let root = fixture("no_hit");
    build_corpus(&root);

    // A query with no overlap against the corpus must return count 0 and no
    // results, for both find and find-batch.
    let doc = find_json(&root, "zzzznotaterm");
    assert_eq!(doc["count"].as_u64(), Some(0), "expected count 0: {doc}");
    assert_eq!(
        doc["results"].as_array().expect("results").len(),
        0,
        "expected empty results: {doc}"
    );

    let batch = find_batch_json(&root, &["zzzznotaterm"]);
    assert_eq!(batch.len(), 1, "expected one batch result");
    assert_eq!(
        batch[0]["count"].as_u64(),
        Some(0),
        "expected batch count 0"
    );
}

#[test]
fn find_and_find_batch_agree() {
    let root = fixture("parity");
    build_corpus(&root);

    let queries = ["alpha launch plan", "beta rollout", "widgets"];
    let batch = find_batch_json(&root, &queries);
    assert_eq!(
        batch.len(),
        queries.len(),
        "expected one result per query: {batch:?}"
    );
    for (q, b) in queries.iter().zip(batch.iter()) {
        let single = find_json(&root, q);
        assert_eq!(
            b["count"].as_u64(),
            single["count"].as_u64(),
            "count mismatch for {q:?}"
        );
        assert_eq!(paths(b), paths(&single), "path order mismatch for {q:?}");
    }
}

// ---------------------------------------------------------------------------
// Ignored, reproducible warm-timing benchmark (reports metadata; no threshold)
// ---------------------------------------------------------------------------

/// Run one `find-batch --json` child, writing each query to stdin (flushed)
/// and reading one result line per query, returning per-query wall-clock
/// milliseconds. The single child keeps the in-process cache warm across
/// queries, so this measures the real batch path rather than a cold process.
fn find_batch_timed(root: &Path, queries: &[&str]) -> Vec<f64> {
    use std::io::{BufRead, Write};
    let mut child = Command::new(bin())
        .arg("--vault")
        .arg(root)
        .args(["--json", "find-batch"])
        .env_remove("OBSIDIAN_VAULT_PATH")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn find-batch");
    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = std::io::BufReader::new(stdout);
    let mut times = Vec::with_capacity(queries.len());
    for q in queries {
        let start = Instant::now();
        writeln!(stdin, "{q}").expect("write query");
        stdin.flush().expect("flush stdin");
        let mut line = String::new();
        let n = reader.read_line(&mut line).expect("read result line");
        assert!(n > 0, "child closed stdout before a result for {q:?}");
        times.push(start.elapsed().as_secs_f64() * 1000.0);
        let _: serde_json::Value = serde_json::from_str(line.trim()).expect("result line is JSON");
    }
    drop(stdin); // signal EOF so the child exits
    let status = child.wait().expect("wait find-batch child");
    assert!(status.success(), "find-batch child exited nonzero");
    times
}

/// Reproducible warm-timing benchmark over the real `find-batch --json` path.
/// Ignored by default; run explicitly:
///
///   cargo test --offline --locked --test relevance \
///       find_batch_warm_benchmark -- --ignored --nocapture
///
/// For each corpus size (256 and 1024 notes) it runs one `find-batch --json`
/// child, writing each query to stdin (flushed) and reading one result line
/// per query, so the in-process cache is warm across queries within the single
/// child — not merely an OS-warm file cache. The first query is excluded as
/// the cold pass that derives every file. Reports p50/p95 per corpus size as
/// JSON metadata and asserts no timing threshold, so it cannot be flaky.
#[test]
#[ignore]
fn find_batch_warm_benchmark() {
    for notes in [256usize, 1024] {
        let root = fixture(&format!("find_batch_warm_{notes}"));
        for i in 0..notes {
            write(
                &format!("notes/note-{i:04}.md"),
                &format!(
                    "# Note {i:04}\n\nThe note {i:04} covers topic {} and term {}.\n",
                    i % 16,
                    i % 7
                ),
                &root,
            );
        }

        // Fixed held-out query set; zero-padded so each query targets one note.
        let queries: Vec<String> = (0..32)
            .map(|i| format!("note {:04}", i * (notes / 32)))
            .collect();
        let query_refs: Vec<&str> = queries.iter().map(|s| s.as_str()).collect();

        let mut times = find_batch_timed(&root, &query_refs);
        // Exclude the first (cold) query: it derives every file.
        let warm = &mut times[1..];
        warm.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let p50 = warm[warm.len() / 2];
        let p95_idx = (((warm.len() as f64) * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(warm.len() - 1);
        let p95 = warm[p95_idx];

        let meta = serde_json::json!({
            "benchmark": "find-batch-warm",
            "corpus_size": notes,
            "query_count": query_refs.len(),
            "excluded_cold_queries": 1,
            "p50_ms": (p50 * 1000.0).round() / 1000.0,
            "p95_ms": (p95 * 1000.0).round() / 1000.0,
            "note": "real find-batch --json in one child; in-process cache warm across queries; first (cold) query excluded; no threshold asserted",
        });
        println!(
            "FIND_BATCH_WARM_JSON {}",
            serde_json::to_string(&meta).expect("serialize meta")
        );
    }
}
