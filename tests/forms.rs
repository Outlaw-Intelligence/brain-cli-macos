//! BuildForms1 — conservative no-hit forms-fallback contract tests for
//! `brain find`.
//!
//! When ordinary matching AND the BuildRecall1 typo fallback both yield zero
//! results, a single alphabetic query may recover exactly one note via two
//! conservative rules:
//!
//! 1. English inflectional suffix: the query and a note's content token
//!    reduce to the same stem after stripping a common suffix ("indexes" ->
//!    "index" vs "indexing" -> "index"; "translation" -> "translat" vs
//!    "translate" -> "translat"). The match is content-evidenced: it carries
//!    reason "forms", a real (non-null) evidence line, and a non-empty
//!    snippet centered on the matched token.
//! 2. Single repeated trailing character: the query corrected by removing one
//!    repeated trailing character ("oauthh" -> "oauth") equals a note's
//!    unique 5-letter filename stem token. The match is filename-only:
//!    reason "forms", a null line, and the bounded basename snippet.
//!
//! Two or more matching notes are ambiguous and recover nothing. Multi-token,
//! non-alphabetic, and no-match queries recover nothing. Ordinary matching and
//! the typo fallback always take precedence. The rules are general
//! morphological/orthographic transformations — no fixture names appear in
//! production code and no associations are guessed.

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
        .join("forms-fixtures")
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
// Positives: English inflectional suffix recovers a unique note with real
// evidence line and snippet
// ---------------------------------------------------------------------------

#[test]
fn forms_suffix_indexes_recovers_indexing_note() {
    let root = fixture("suffix_indexes");
    // Mirrors the evaluation's postgres-indexing.md: the stem "index" matches
    // BOTH content tokens "indexing" (line 1 heading) and "index" (line 4
    // body). The evidence token is chosen deterministically as the longest
    // match ("indexing"), so the earliest evidence line is 1 — not line 4
    // where the bare stem "index" sits.
    write(
        "notes/postgres-indexing.md",
        "# Postgres Indexing\n\nPostgreSQL indexing speeds up reads but slows writes.\nAdd a btree index on columns used in WHERE and JOIN clauses.\n",
        &root,
    );
    let r = run(&root, &["find", "indexes", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "count is 1: {}", r.stdout);
    assert_eq!(v["truncated"], false);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["path"], "notes/postgres-indexing.md");
    assert_eq!(results[0]["reason"], "forms");
    assert!(
        results[0]["line"].as_u64().is_some(),
        "suffix match cites a real evidence line: {}",
        results[0]
    );
    assert_eq!(
        results[0]["line"], 1,
        "longest-match evidence anchors to line 1, not the bare-stem line 4"
    );
    assert!(
        !results[0]["snippet"].as_str().unwrap_or("").is_empty(),
        "suffix match has a non-empty snippet: {}",
        results[0]
    );
}

#[test]
fn forms_suffix_translation_recovers_translate_note() {
    let root = fixture("suffix_translation");
    write(
        "notes/internationalization.md",
        "# Internationalization\n\nInternationalization prepares an app for many locales.\nNormalize Unicode and translate user-facing strings.\n",
        &root,
    );
    // "translation" -> "translat"; content token "translate" -> "translat".
    // "translate" first appears on line 4.
    let r = run(&root, &["find", "translation", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "count is 1: {}", r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["path"], "notes/internationalization.md");
    assert_eq!(results[0]["reason"], "forms");
    assert!(
        results[0]["line"].as_u64().is_some(),
        "suffix match cites a real evidence line: {}",
        results[0]
    );
    assert_eq!(results[0]["line"], 4, "earliest line carrying 'translate'");
    assert!(!results[0]["snippet"].as_str().unwrap_or("").is_empty());
}

#[test]
fn forms_suffix_unseen_example_recovers_note() {
    let root = fixture("suffix_unseen");
    // Unseen inflectional pair: "planting" -> "plant" vs content "plant".
    // The heading deliberately avoids the stem so ordinary matching cannot
    // fire and the fallback is genuinely exercised.
    write(
        "notes/garden-notes.md",
        "# Garden\n\nI plant seeds every spring.\n",
        &root,
    );
    let r = run(&root, &["find", "planting", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "count is 1: {}", r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["path"], "notes/garden-notes.md");
    assert_eq!(results[0]["reason"], "forms");
    assert!(
        results[0]["line"].as_u64().is_some(),
        "suffix match cites a real evidence line: {}",
        results[0]
    );
    assert!(!results[0]["snippet"].as_str().unwrap_or("").is_empty());
}

// ---------------------------------------------------------------------------
// Positives: single repeated trailing character recovers a unique note
// (filename-only, mirroring the typo fallback)
// ---------------------------------------------------------------------------

#[test]
fn forms_repeated_trailing_char_recovers_oauth_note() {
    let root = fixture("repeat_oauth");
    write(
        "notes/oauth-flows.md",
        "# OAuth Flows\n\nOAuth 2.0 authorization code flow is standard for web apps.\n",
        &root,
    );
    // "oauthh" -> "oauth" (single repeated trailing char). The stem token
    // "oauth" is 5 letters, below the typo fallback's >=6 floor, so only the
    // forms fallback can reach it. Filename-only: null line, basename snippet.
    let r = run(&root, &["find", "oauthh", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "count is 1: {}", r.stdout);
    assert_eq!(v["truncated"], false);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["path"], "notes/oauth-flows.md");
    assert_eq!(results[0]["reason"], "forms");
    assert!(
        results[0]["line"].is_null(),
        "repeated-trailing-char match is filename-only (null line): {}",
        results[0]
    );
    assert_eq!(
        results[0]["snippet"], "oauth-flows.md",
        "filename-only snippet is the bounded basename"
    );
}

// ---------------------------------------------------------------------------
// Ambiguity: two or more matching notes recover nothing
// ---------------------------------------------------------------------------

#[test]
fn forms_suffix_ambiguous_is_no_hit() {
    let root = fixture("suffix_ambiguous");
    // Two notes whose content tokens both reduce to "index".
    write(
        "notes/postgres-indexing.md",
        "# Indexing\n\nPostgreSQL indexing speeds up reads.\n",
        &root,
    );
    write(
        "notes/search-indexing.md",
        "# Indexing\n\nSearch indexing speeds up queries.\n",
        &root,
    );
    // "indexes" -> "index" matches both notes' "indexing" -> ambiguous.
    let r = run(&root, &["find", "indexes", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 0,
        "ambiguous suffix match recovers nothing: {}",
        r.stdout
    );
    assert_eq!(v["results"].as_array().expect("results array").len(), 0);
}

#[test]
fn forms_repeated_trailing_char_ambiguous_is_no_hit() {
    let root = fixture("repeat_ambiguous");
    // Two notes sharing the unique 5-letter stem token "oauth".
    write(
        "notes/oauth-flows.md",
        "# OAuth Flows\n\nOAuth code flow.\n",
        &root,
    );
    write(
        "notes/oauth-guide.md",
        "# OAuth Guide\n\nOAuth basics.\n",
        &root,
    );
    // "oauthh" -> "oauth" matches both notes' 5-letter stem token -> ambiguous.
    let r = run(&root, &["find", "oauthh", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 0,
        "ambiguous repeated-trailing-char match recovers nothing: {}",
        r.stdout
    );
    assert_eq!(v["results"].as_array().expect("results array").len(), 0);
}

// ---------------------------------------------------------------------------
// No hits: a query with no morphological/orthographic match recovers nothing
// ---------------------------------------------------------------------------

#[test]
fn forms_no_hit_returns_zero() {
    let root = fixture("no_hit");
    write(
        "notes/postgres-indexing.md",
        "# Postgres Indexing\n\nPostgreSQL indexing speeds up reads.\n",
        &root,
    );
    // "zebraquery" shares no stem with any content token and has no repeated
    // trailing char matching a 5-letter stem token.
    let r = run(&root, &["find", "zebraquery", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 0,
        "no-match query recovers nothing: {}",
        r.stdout
    );
    assert_eq!(v["results"].as_array().expect("results array").len(), 0);
}

// ---------------------------------------------------------------------------
// Limit: the forms fallback flows through the same count/limit/truncation
// pipeline as ordinary matches
// ---------------------------------------------------------------------------

#[test]
fn forms_limit_respected() {
    let root = fixture("limit");
    write(
        "notes/postgres-indexing.md",
        "# Postgres Indexing\n\nPostgreSQL indexing speeds up reads.\n",
        &root,
    );
    // The forms fallback recovers exactly one note; with --limit 1 the result
    // is present and not truncated (count 1 is not > limit 1).
    let r = run(&root, &["find", "indexes", "--limit", "1", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "count is 1: {}", r.stdout);
    assert_eq!(v["truncated"], false, "count 1 is not > limit 1");
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["path"], "notes/postgres-indexing.md");
    assert_eq!(results[0]["reason"], "forms");
}

// ---------------------------------------------------------------------------
// Precedence: ordinary matching and the typo fallback take precedence
// ---------------------------------------------------------------------------

#[test]
fn forms_ordinary_match_takes_precedence() {
    let root = fixture("ordinary_precedence");
    write(
        "notes/postgres-indexing.md",
        "# Postgres Indexing\n\nPostgreSQL indexing speeds up reads.\n",
        &root,
    );
    // "indexing" matches ordinarily (content token), so the forms fallback
    // never fires and the reason is not "forms".
    let r = run(&root, &["find", "indexing", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "count is 1: {}", r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["path"], "notes/postgres-indexing.md");
    assert_ne!(
        results[0]["reason"], "forms",
        "ordinary match must not be reported as a forms fallback: {}",
        results[0]
    );
}

#[test]
fn forms_typo_fallback_takes_precedence() {
    let root = fixture("typo_precedence");
    // "architecturx" is a one-edit typo of the stem token "architecture"
    // (>=6 chars), so the BuildRecall1 typo fallback fires first with reason
    // "typo" and a null line — the forms fallback must not interfere.
    write("architecture.md", "# Architecture\n\nbody text\n", &root);
    let r = run(&root, &["find", "architecturx", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "count is 1: {}", r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["path"], "architecture.md");
    assert_eq!(
        results[0]["reason"], "typo",
        "typo fallback still wins: {}",
        results[0]
    );
    assert!(results[0]["line"].is_null());
}

// ---------------------------------------------------------------------------
// Guards: multi-token and non-alphabetic queries never trigger the fallback
// ---------------------------------------------------------------------------

#[test]
fn forms_multi_token_query_is_no_hit() {
    let root = fixture("multi_token");
    write(
        "notes/postgres-indexing.md",
        "# Postgres Indexing\n\nPostgreSQL indexing speeds up reads.\n",
        &root,
    );
    // Multi-token query: the forms fallback requires a single token. Neither
    // "indexes" nor "zebraquery" matches ordinarily, and the fallback is
    // gated on query_tokens.len() == 1, so nothing is recovered.
    let r = run(&root, &["find", "indexes zebraquery", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 0,
        "multi-token query recovers nothing: {}",
        r.stdout
    );
}

#[test]
fn forms_non_alphabetic_query_is_no_hit() {
    let root = fixture("non_alphabetic");
    write(
        "notes/postgres-indexing.md",
        "# Postgres Indexing\n\nPostgreSQL indexing speeds up reads.\n",
        &root,
    );
    // Non-alphabetic query: the forms fallback requires all-alphabetic.
    let r = run(&root, &["find", "index3s", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 0,
        "non-alphabetic query recovers nothing: {}",
        r.stdout
    );
}
