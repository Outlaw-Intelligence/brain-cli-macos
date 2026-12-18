//! Speed10 — performance + contract-preservation tests for `brain find`.
//!
//! These tests pin the exact R9 ranking/JSON/Unicode contract that the
//! CPU-cost optimization must preserve, and add a latency guard on a large
//! synthetic vault. The optimization must NOT change any observable output.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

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
        .join("perf-rank-fixtures")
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

// ---------------------------------------------------------------------------
// Contract preservation: exact ranking, JSON shape, Unicode, snippets
// ---------------------------------------------------------------------------

/// A mixed vault exercising all four tiers. Pins the exact JSON output so any
/// behavioral drift from the optimization is caught.
///
/// Query is the two-token phrase "alpha beta" so tier 3 (phrase) and tier 4
/// (token) are distinguishable: a doc containing the full phrase is tier 3,
/// while a doc containing only one query token (never the phrase) is tier 4.
/// With a single-token query the two tiers collapse (phrase == token).
#[test]
fn perf_rank_preserves_exact_ranking_and_json() {
    let root = fixture("perf_contract");
    // Tier 1: filename stem token vector == query tokens ["alpha","beta"].
    write("alpha_beta.md", "unrelated content only\n", &root);
    // Tier 2: heading casefolds to the query phrase "alpha beta".
    write("gamma.md", "# Alpha Beta\nbody text\n", &root);
    // Tier 3: the full phrase "alpha beta" appears in the content.
    write(
        "delta.md",
        "notes mentioning alpha beta in passing\n",
        &root,
    );
    // Tier 4: contains query token "alpha" but never the phrase "alpha beta".
    write(
        "epsilon.md",
        "alpha appears here but not beta together\n",
        &root,
    );
    // No match at all.
    write("zeta.md", "completely unrelated content\n", &root);

    let r = run(&root, &["find", "alpha beta", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 4, "count is total before limit");
    assert_eq!(v["truncated"], false);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results.len(), 4);
    // Tier order: filename > heading > phrase > token.
    assert_eq!(results[0]["path"], "alpha_beta.md");
    assert_eq!(results[0]["reason"], "filename");
    assert_eq!(results[1]["path"], "gamma.md");
    assert_eq!(results[1]["reason"], "heading");
    assert_eq!(results[2]["path"], "delta.md");
    assert_eq!(results[2]["reason"], "phrase");
    assert_eq!(results[3]["path"], "epsilon.md");
    assert_eq!(results[3]["reason"], "token");
    // JSON shape: every result has exactly path/line/snippet/reason.
    for res in results {
        assert!(res.get("path").is_some());
        assert!(res.get("line").is_some());
        assert!(res.get("snippet").is_some());
        assert!(res.get("reason").is_some());
        assert_eq!(res.as_object().unwrap().len(), 4, "exactly 4 fields");
    }
}

/// Unicode casefold (ß -> ss) must still rank identically after optimization.
/// The file stem is deliberately unrelated to the query so the match can only
/// come from the casefolded heading — isolating tier 2 + the ß->ss fold.
#[test]
fn perf_rank_preserves_unicode_casefold() {
    let root = fixture("perf_unicode");
    // Query "STRASSE" casefolds to "strasse"; heading "Straße" casefolds to
    // "strasse" (ß -> ss), so the heading matches. Stem "unicode" does not.
    write("unicode.md", "# Straße\nbody text\n", &root);
    write("other.md", "nothing relevant\n", &root);

    let r = run(&root, &["find", "STRASSE", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["path"], "unicode.md");
    // The heading "Straße" casefolds to "strasse" == query_phrase -> tier 2.
    assert_eq!(results[0]["reason"], "heading");
}

/// Best-evidence line selection and 200-char snippet cap must be preserved.
#[test]
fn perf_rank_preserves_best_line_and_snippet_cap() {
    let root = fixture("perf_snippet");
    // A doc where the phrase appears on line 3; snippet must center there.
    let mut content = String::from("line one filler\nline two filler\n");
    content.push_str("the alpha phrase appears here\n");
    for i in 0..30 {
        content.push_str(&format!("filler line {i} to push past cap\n"));
    }
    write("long.md", &content, &root);

    let r = run(&root, &["find", "alpha", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results.len(), 1);
    // Best line is line 3 (contains the phrase).
    assert_eq!(results[0]["line"], 3, "best evidence line is 1-based");
    let snippet = results[0]["snippet"].as_str().expect("snippet string");
    assert!(snippet.chars().count() <= 200, "snippet <= 200 chars");
    assert!(snippet.contains("alpha"), "snippet centers on the hit");
}

/// Filename-only match: line is null, snippet is the (capped) basename.
#[test]
fn perf_rank_preserves_filename_only_null_line() {
    let root = fixture("perf_filename_only");
    // Stem matches query exactly; content has no query token -> filename tier,
    // no content evidence line.
    write("zebra.md", "unrelated content only\n", &root);

    let r = run(&root, &["find", "zebra", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["reason"], "filename");
    assert!(results[0]["line"].is_null(), "filename-only has null line");
    let snippet = results[0]["snippet"].as_str().expect("snippet");
    assert_eq!(snippet, "zebra.md", "snippet is the basename");
}

// ---------------------------------------------------------------------------
// Latency guard on a large synthetic vault
// ---------------------------------------------------------------------------

/// Build a large synthetic vault: many docs, long content, a query that matches
/// broadly so the ranking path (TF/DF + per-line evidence) is exercised hard.
fn build_large_vault(name: &str, n_docs: usize, lines_per_doc: usize) -> PathBuf {
    let root = fixture(name);
    for d in 0..n_docs {
        let mut content = String::new();
        content.push_str(&format!("# Heading {d}\n"));
        for l in 0..lines_per_doc {
            // Vary vocabulary so each doc has many unique tokens (stresses the
            // full-TF/DF path), while every doc contains the query token.
            content.push_str(&format!(
                "alpha token{d}_{l} filler{d}_{l} word{d}_{l} note{d}_{l} data{d}_{l}\n"
            ));
        }
        write(&format!("doc{d:04}.md"), &content, &root);
    }
    root
}

#[test]
fn perf_rank_large_vault_latency() {
    // 120 docs x 400 lines ~= 48k lines, ~240k tokens. The query "alpha"
    // matches every doc, so the unoptimized path tokenizes + folds every line
    // of every matched doc for evidence selection.
    let root = build_large_vault("perf_latency", 120, 400);

    // Warm-up run (page cache, allocator, binary load).
    let warm = run(&root, &["find", "alpha", "--json", "--limit", "5"]);
    assert!(warm.success, "warm-up find must exit 0: {}", warm.stderr);

    // Measured runs: take the best of 3 to reduce scheduler noise. Latency is
    // REPORTED, not asserted — wall-clock bounds are machine-dependent and
    // flaky. Correctness of the result is asserted above; the number below is
    // the observable for before/after comparison of the optimization.
    let mut best = f64::MAX;
    for _ in 0..3 {
        let start = Instant::now();
        let r = run(&root, &["find", "alpha", "--json", "--limit", "5"]);
        let elapsed = start.elapsed().as_secs_f64();
        assert!(r.success, "find must exit 0: {}", r.stderr);
        let v = json(&r.stdout);
        assert_eq!(v["count"], 120, "all docs match alpha");
        best = best.min(elapsed);
    }

    eprintln!("perf_rank_large_vault_latency: best={best:.3}s (reported, not gated)");
}
