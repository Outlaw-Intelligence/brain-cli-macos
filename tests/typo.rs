//! BuildRecall1 — typo-fallback contract tests for `brain find`.
//!
//! When ordinary matching yields zero results, a single alphabetic query of
//! at least 6 characters may recover exactly one note whose filename stem
//! carries a token of at least 6 characters within one edit (insertion,
//! deletion, substitution, or adjacent transposition). The recovered match
//! carries reason "typo", a null line, and the bounded basename snippet.
//! Ambiguous, no-hit, short, multi-token, and non-alphabetic queries recover
//! nothing, and ordinary matching always takes precedence.

use std::path::{Path, PathBuf};
use std::process::Command;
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
        .join("typo-fixtures")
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
// Positives: one edit or adjacent transposition recovers a unique note
// ---------------------------------------------------------------------------

#[test]
fn typo_substitution_recovers_unique_note() {
    let root = fixture("typo_subst");
    write("architecture.md", "# Architecture\nbody text\n", &root);
    // "architecturx": one substitution (e -> x) of the stem token.
    let r = run(&root, &["find", "architecturx", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "count is 1: {}", r.stdout);
    assert_eq!(v["truncated"], false);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["path"], "architecture.md");
    assert_eq!(results[0]["reason"], "typo");
    assert!(
        results[0]["line"].is_null(),
        "typo match cites no line: {}",
        results[0]
    );
    assert_eq!(
        results[0]["snippet"], "architecture.md",
        "typo snippet is the bounded basename"
    );
}

#[test]
fn typo_insertion_recovers_unique_note() {
    let root = fixture("typo_insert");
    write("architecture.md", "# Architecture\nbody text\n", &root);
    // "architectures": one insertion (trailing s) of the stem token.
    let r = run(&root, &["find", "architectures", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "count is 1: {}", r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["path"], "architecture.md");
    assert_eq!(results[0]["reason"], "typo");
    assert!(results[0]["line"].is_null());
}

#[test]
fn typo_deletion_recovers_unique_note() {
    let root = fixture("typo_delete");
    // Content must not contain the query as a substring, or ordinary phrase
    // matching would fire before the fallback.
    write("architecture.md", "# Design\nbody text\n", &root);
    // "architectur": one deletion (trailing e) of the stem token.
    let r = run(&root, &["find", "architectur", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "count is 1: {}", r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["path"], "architecture.md");
    assert_eq!(results[0]["reason"], "typo");
    assert!(results[0]["line"].is_null());
}

#[test]
fn typo_transposition_recovers_unique_note() {
    let root = fixture("typo_transpose");
    write("architecture.md", "# Architecture\nbody text\n", &root);
    // "archetecture": adjacent transposition of the i/t at positions 4-5.
    let r = run(&root, &["find", "archetecture", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "count is 1: {}", r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["path"], "architecture.md");
    assert_eq!(results[0]["reason"], "typo");
    assert!(results[0]["line"].is_null());
}

#[test]
fn typo_recovers_note_in_subdirectory() {
    let root = fixture("typo_subdir");
    write("notes/kubernetes.md", "# Kubernetes\nbody text\n", &root);
    // "kubernetess": one insertion (trailing s) of the stem token.
    let r = run(&root, &["find", "kubernetess", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "count is 1: {}", r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["path"], "notes/kubernetes.md");
    assert_eq!(results[0]["reason"], "typo");
    assert!(results[0]["line"].is_null());
}

#[test]
fn typo_snippet_is_bounded_basename() {
    let root = fixture("typo_bounded");
    // A 250-char stem; the typo snippet must be the basename capped at 200
    // Unicode chars, exactly like the filename-only fallback.
    let long = "z".repeat(250);
    write(&format!("{long}.md"), "# Long\nbody text\n", &root);
    // One substitution (first char z -> y) of the 250-char stem token.
    let query = format!("y{}", "z".repeat(249));
    let r = run(&root, &["find", &query, "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "count is 1: {}", r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["reason"], "typo");
    let snippet = results[0]["snippet"].as_str().expect("snippet str");
    assert_eq!(
        snippet.chars().count(),
        200,
        "snippet is the basename capped at 200 Unicode chars, got {}",
        snippet.chars().count()
    );
    assert!(
        snippet.starts_with('z'),
        "snippet is the basename: {snippet}"
    );
}

// ---------------------------------------------------------------------------
// Negatives: ambiguous, no-hit, short, multi-token, non-alphabetic
// ---------------------------------------------------------------------------

#[test]
fn typo_ambiguous_is_no_hit() {
    let root = fixture("typo_ambiguous");
    // "melody.md" stem token "melody"; "pleody.md" stem token "pleody".
    write("melody.md", "# Melody\nbody text\n", &root);
    write("pleody.md", "# Pleody\nbody text\n", &root);
    // "mleody" is one adjacent transposition from "melody" AND one
    // substitution from "pleody": two matching notes, so nothing recovers.
    let r = run(&root, &["find", "mleody", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 0,
        "ambiguous typo recovers nothing: {}",
        r.stdout
    );
    assert_eq!(v["truncated"], false);
    assert_eq!(v["results"].as_array().expect("results").len(), 0);
}

#[test]
fn typo_no_hit_is_count_zero() {
    let root = fixture("typo_nohit");
    write("architecture.md", "# Architecture\nbody text\n", &root);
    // "quantumflux" is far from every stem token: no recovery.
    let r = run(&root, &["find", "quantumflux", "--json"]);
    assert!(r.success, "no hits must still exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 0, "no-hit typo stays zero: {}", r.stdout);
    assert_eq!(v["truncated"], false);
    assert_eq!(v["results"].as_array().expect("results").len(), 0);
}

#[test]
fn typo_short_query_is_no_hit() {
    let root = fixture("typo_short");
    // Content must not contain the query as a substring, or ordinary phrase
    // matching would fire before the fallback.
    write("zebras.md", "# Animals\nunrelated words here\n", &root);
    // "zebra" is one deletion from the stem token "zebras", but the query is
    // only 5 chars (< 6), so the fallback does not apply.
    let r = run(&root, &["find", "zebra", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 0, "short query recovers nothing: {}", r.stdout);
}

#[test]
fn typo_short_stem_token_is_no_hit() {
    let root = fixture("typo_shorttoken");
    write("zebra.md", "# Zebra\nunrelated words here\n", &root);
    // "zebraq" is one insertion from the stem token "zebra", but that token
    // is only 5 chars (< 6), so the fallback does not apply.
    let r = run(&root, &["find", "zebraq", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 0,
        "short stem token recovers nothing: {}",
        r.stdout
    );
}

#[test]
fn typo_multi_token_query_is_no_hit() {
    let root = fixture("typo_multitoken");
    write("pipeline.md", "# Pipeline\nbody text\n", &root);
    // Two tokens: the fallback only applies to a single-token query.
    let r = run(&root, &["find", "pipelin extra", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 0,
        "multi-token query recovers nothing: {}",
        r.stdout
    );
}

#[test]
fn typo_non_alphabetic_query_is_no_hit() {
    let root = fixture("typo_nonalpha");
    write("architecture.md", "# Architecture\nbody text\n", &root);
    // "arch1tect" contains a digit: not a single alphabetic query.
    let r = run(&root, &["find", "arch1tect", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 0,
        "non-alphabetic query recovers nothing: {}",
        r.stdout
    );
}

// ---------------------------------------------------------------------------
// Precedence and output parity
// ---------------------------------------------------------------------------

#[test]
fn ordinary_matching_takes_precedence_over_typo() {
    let root = fixture("typo_precedence");
    // The query token appears literally in the content, so ordinary matching
    // yields a phrase match and the typo fallback never runs.
    write("zebra.md", "the zebrs pattern\n", &root);
    let r = run(&root, &["find", "zebrs", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "count is 1: {}", r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["path"], "zebra.md");
    assert_eq!(
        results[0]["reason"], "phrase",
        "ordinary match wins over the typo fallback"
    );
    assert!(
        results[0]["line"].is_number(),
        "ordinary match cites its evidence line: {}",
        results[0]
    );
}

#[test]
fn typo_human_output_shows_reason_and_path() {
    let root = fixture("typo_human");
    write("architecture.md", "# Architecture\nbody text\n", &root);
    let r = run(&root, &["find", "architecturx"]);
    assert!(r.success, "human find must exit 0: {}", r.stderr);
    assert!(
        r.stdout.contains("architecture.md"),
        "human output lists the recovered path: {}",
        r.stdout
    );
    assert!(
        r.stdout.contains("[typo]"),
        "human output marks the typo reason: {}",
        r.stdout
    );
}

// BuildRecall2 regression (output regression): `human find <q> --limit 0` printed
// "No matches" even though the JSON count was 1, because emit_human gated on
// the post-limit slice instead of the total count.
#[test]
fn human_limit_zero_reports_total_and_shown_zero() {
    let root = fixture("typo_limit0");
    write("architecture.md", "# Design\nbody text\n", &root);
    // The typo fallback recovers exactly one note (count 1).
    let r = run(&root, &["find", "architecturx", "--limit", "0"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    assert!(
        r.stdout.contains("Found 1 note(s)"),
        "limit 0 with a positive count reports the total: {}",
        r.stdout
    );
    assert!(
        r.stdout.contains("(showing 0 of 1)"),
        "limit 0 reports shown 0 of the total: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains("No matches"),
        "limit 0 with a positive count must not claim no matches: {}",
        r.stdout
    );
    // JSON parity: the count is still 1 at limit 0.
    let j = run(&root, &["find", "architecturx", "--limit", "0", "--json"]);
    assert!(j.success, "json find must exit 0: {}", j.stderr);
    let v = json(&j.stdout);
    assert_eq!(v["count"], 1, "JSON count is 1 at limit 0: {}", j.stdout);
}

// The true no-hit case (count 0) must still print "No matches", including at
// limit 0 — the fix must not turn genuine misses into false positives.
#[test]
fn human_true_no_hit_still_reports_no_matches() {
    let root = fixture("typo_nohit_human");
    write("architecture.md", "# Design\nbody text\n", &root);
    let r = run(&root, &["find", "quantumflux", "--limit", "0"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    assert!(
        r.stdout.contains("No matches found"),
        "true no-hit still reports no matches: {}",
        r.stdout
    );
}
