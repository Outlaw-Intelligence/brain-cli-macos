//! Rank7 — `brain find QUERY --limit N` contract tests.
//!
//! `find` is an independent, deterministic note-ranking command. It must NOT
//! change `search`. These tests pin the JSON contract, the ranking tiers
//! (filename stem > heading > phrase > token/BM25), one-hit-per-file, the
//! 1-based best-evidence line (null for filename-only), the 200-Unicode-char
//! centered snippet, blank/punctuation rejection, and both `--json` positions.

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
        .join("rank-fixtures")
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
    code: Option<i32>,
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
        code: out.status.code(),
        success: out.status.success(),
    }
}

fn json(stdout: &str) -> serde_json::Value {
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout is not a single JSON document: {e}\nstdout={stdout}"))
}

// ---------------------------------------------------------------------------
// Ranking tiers
// ---------------------------------------------------------------------------

#[test]
fn find_filename_stem_ranks_first() {
    let root = fixture("rank_filename");
    // alpha.md: stem matches the query exactly (tier 1).
    write("alpha.md", "# Alpha\nbody text about other things\n", &root);
    // zebra.md: the searched term appears literally in the body, so it is a
    // phrase match (tier 3), not a bare token match.
    write(
        "zebra.md",
        "some notes mentioning alpha in passing\n",
        &root,
    );

    let r = run(&root, &["find", "alpha", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 2, "count is total before limit: {}", r.stdout);
    assert_eq!(v["truncated"], false);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["path"], "alpha.md");
    assert_eq!(results[0]["reason"], "filename");
    assert_eq!(results[1]["path"], "zebra.md");
    assert_eq!(results[1]["reason"], "phrase");
}

#[test]
fn find_heading_beats_phrase() {
    let root = fixture("rank_heading");
    // heading.md: exact heading match (tier 2).
    write("heading.md", "# Introduction\nbody\n", &root);
    // phrase.md: the query only appears mid-phrase (tier 3).
    write(
        "phrase.md",
        "this line has the introduction phrase inside it\n",
        &root,
    );

    let r = run(&root, &["find", "introduction", "--json"]);
    assert!(r.success);
    let v = json(&r.stdout);
    let results = v["results"].as_array().expect("results");
    assert_eq!(results[0]["path"], "heading.md");
    assert_eq!(results[0]["reason"], "heading");
    assert_eq!(results[0]["line"], 1, "heading evidence line is 1-based");
    assert_eq!(results[1]["path"], "phrase.md");
    assert_eq!(results[1]["reason"], "phrase");
}

#[test]
fn find_phrase_beats_token() {
    let root = fixture("rank_phrase");
    // phrase.md: full query phrase present (tier 3).
    write("phrase.md", "machine learning is great\n", &root);
    // token.md: only one query token present, no full phrase (tier 4).
    write("token.md", "learning machines are useful\n", &root);

    let r = run(&root, &["find", "machine learning", "--json"]);
    assert!(r.success);
    let v = json(&r.stdout);
    let results = v["results"].as_array().expect("results");
    assert_eq!(results[0]["path"], "phrase.md");
    assert_eq!(results[0]["reason"], "phrase");
    assert_eq!(results[1]["path"], "token.md");
    assert_eq!(results[1]["reason"], "token");
}

#[test]
fn find_one_hit_per_file() {
    let root = fixture("rank_onehit");
    // The query token appears on many lines; the file must appear once.
    write(
        "multi.md",
        "zebra one\nzebra two\nzebra three\nzebra four\n",
        &root,
    );
    let r = run(&root, &["find", "zebra", "--json"]);
    assert!(r.success);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "one hit per file: {}", r.stdout);
    let results = v["results"].as_array().expect("results");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["path"], "multi.md");
}

// ---------------------------------------------------------------------------
// line / snippet contract
// ---------------------------------------------------------------------------

#[test]
fn find_line_is_best_evidence_and_snippet_centered() {
    let root = fixture("rank_line");
    // Best evidence is line 3 (contains the query token); snippet must be the
    // hit line, not an unrelated line.
    write(
        "note.md",
        "unrelated first line\nunrelated second line\nzebra appears here\n",
        &root,
    );
    let r = run(&root, &["find", "zebra", "--json"]);
    assert!(r.success);
    let v = json(&r.stdout);
    let results = v["results"].as_array().expect("results");
    assert_eq!(results[0]["line"], 3, "best evidence line is 1-based");
    let snippet = results[0]["snippet"].as_str().expect("snippet str");
    assert!(
        snippet.contains("zebra appears here"),
        "snippet must contain the hit line: {snippet}"
    );
    assert!(
        !snippet.contains("unrelated"),
        "snippet must not include unrelated lines: {snippet}"
    );
}

#[test]
fn find_filename_only_line_null_snippet_filename() {
    let root = fixture("rank_filenameonly");
    // Stem matches the query but the content has zero query tokens.
    write(
        "epsilon.md",
        "# Something else\ncompletely different words\n",
        &root,
    );
    let r = run(&root, &["find", "epsilon", "--json"]);
    assert!(r.success);
    let v = json(&r.stdout);
    let results = v["results"].as_array().expect("results");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["path"], "epsilon.md");
    assert_eq!(results[0]["reason"], "filename");
    assert!(
        results[0]["line"].is_null(),
        "filename-only line must be null: {}",
        results[0]
    );
    let snippet = results[0]["snippet"].as_str().expect("snippet");
    assert!(
        snippet.contains("epsilon"),
        "filename-only snippet is the filename: {snippet}"
    );
}

#[test]
fn find_snippet_max_200_unicode_chars() {
    let root = fixture("rank_snippetlen");
    // A very long hit line; the snippet must be capped at 200 Unicode chars.
    let long = "z".repeat(500);
    write("long.md", &format!("{long}\n"), &root);
    let r = run(&root, &["find", "z", "--json"]);
    assert!(r.success);
    let v = json(&r.stdout);
    let results = v["results"].as_array().expect("results");
    let snippet = results[0]["snippet"].as_str().expect("snippet");
    assert!(
        snippet.chars().count() <= 200,
        "snippet must be <= 200 Unicode chars, got {}",
        snippet.chars().count()
    );
}

// ---------------------------------------------------------------------------
// count / truncated / limit
// ---------------------------------------------------------------------------

#[test]
fn find_count_is_total_before_limit_and_truncated() {
    let root = fixture("rank_count");
    for i in 0..8 {
        write(&format!("n{i}.md"), &format!("zebra note {i}\n"), &root);
    }
    // limit 3 -> count is still 8, truncated true, only 3 results.
    let r = run(&root, &["find", "zebra", "--limit", "3", "--json"]);
    assert!(r.success);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 8, "count is total before limit: {}", r.stdout);
    assert_eq!(v["truncated"], true);
    assert_eq!(v["results"].as_array().expect("results").len(), 3);
}

#[test]
fn find_default_limit_is_5() {
    let root = fixture("rank_defaultlimit");
    for i in 0..8 {
        write(&format!("n{i}.md"), &format!("zebra note {i}\n"), &root);
    }
    let r = run(&root, &["find", "zebra", "--json"]);
    assert!(r.success);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 8);
    assert_eq!(
        v["results"].as_array().expect("results").len(),
        5,
        "default limit is 5"
    );
    assert_eq!(v["truncated"], true);
}

#[test]
fn find_no_hits_is_empty_count_zero() {
    let root = fixture("rank_nohits");
    write("a.md", "nothing relevant here\n", &root);
    let r = run(&root, &["find", "quantumflux", "--json"]);
    assert!(r.success, "no hits must still exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 0);
    assert_eq!(v["truncated"], false);
    assert_eq!(v["results"].as_array().expect("results").len(), 0);
}

// ---------------------------------------------------------------------------
// Query validation
// ---------------------------------------------------------------------------

#[test]
fn find_blank_query_is_json_error() {
    let root = fixture("rank_blank");
    write("a.md", "content\n", &root);
    let r = run(&root, &["find", "", "--json"]);
    assert!(!r.success, "blank query must exit nonzero");
    assert_ne!(r.code, Some(101), "must not panic: {}", r.stderr);
    let v = json(&r.stdout);
    assert!(
        v["error"].is_string(),
        "blank query JSON error: {}",
        r.stdout
    );
}

#[test]
fn find_punctuation_query_is_json_error() {
    let root = fixture("rank_punct");
    write("a.md", "content\n", &root);
    let r = run(&root, &["find", "!!!???", "--json"]);
    assert!(!r.success, "punctuation query must exit nonzero");
    assert_ne!(r.code, Some(101), "must not panic: {}", r.stderr);
    let v = json(&r.stdout);
    assert!(
        v["error"].is_string(),
        "punctuation JSON error: {}",
        r.stdout
    );
}

// ---------------------------------------------------------------------------
// Flag positions + human output
// ---------------------------------------------------------------------------

#[test]
fn find_json_both_flag_positions() {
    let root = fixture("rank_flagpos");
    write("a.md", "zebra content\n", &root);
    // --json before the subcommand.
    let r1 = run(&root, &["--json", "find", "zebra"]);
    assert!(r1.success);
    let v1 = json(&r1.stdout);
    // --json after the subcommand.
    let r2 = run(&root, &["find", "zebra", "--json"]);
    assert!(r2.success);
    let v2 = json(&r2.stdout);
    assert_eq!(v1, v2, "both --json positions must agree");
    assert_eq!(v1["count"], 1);
}

#[test]
fn find_human_output_lists_ranked_paths() {
    let root = fixture("rank_human");
    write("alpha.md", "# Alpha\nbody\n", &root);
    write("zebra.md", "mentions alpha here\n", &root);
    let r = run(&root, &["find", "alpha"]);
    assert!(r.success, "human find must exit 0: {}", r.stderr);
    assert!(
        r.stdout.contains("alpha.md"),
        "human output lists the filename match: {}",
        r.stdout
    );
    assert!(
        r.stdout.contains("zebra.md"),
        "human output lists the token match: {}",
        r.stdout
    );
}

#[test]
fn find_does_not_change_search() {
    let root = fixture("rank_search_unchanged");
    write("a.md", "zebra content\n", &root);
    // search must keep its own contract (text/context), unaffected by find.
    let r = run(&root, &["search", "zebra", "--json"]);
    assert!(r.success);
    let v = json(&r.stdout);
    assert!(v["query"].is_string(), "search keeps query field");
    assert!(v["results"].is_array());
    assert!(
        v["results"][0]["text"].is_string(),
        "search keeps text field"
    );
}

#[test]
fn find_question_words_stripped_for_exact_match() {
    let root = fixture("rank_question");
    // Stem is exactly "alpha"; the query wraps it in question words.
    write("alpha.md", "# Alpha\nbody text\n", &root);
    let r = run(&root, &["find", "where is the alpha?", "--json"]);
    assert!(r.success, "question query must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 1,
        "question query matches the stem: {}",
        r.stdout
    );
    let results = v["results"].as_array().expect("results");
    assert_eq!(results[0]["path"], "alpha.md");
    assert_eq!(results[0]["reason"], "filename");
}

#[test]
fn find_literal_term_after_cjk_still_found() {
    let root = fixture("rank_termboundary");
    // A literal term embedded after 512 Chinese characters must still be
    // found, and the snippet must stay centered on the term (term boundary).
    let cjk = "中".repeat(512);
    write("cafe.md", &format!("{cjk}cafébanana\n"), &root);
    let r = run(&root, &["find", "cafébanana", "--json"]);
    assert!(r.success, "embedded literal must be found: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "literal after CJK must match: {}", r.stdout);
    let results = v["results"].as_array().expect("results");
    let snippet = results[0]["snippet"].as_str().expect("snippet");
    assert!(
        snippet.contains("cafébanana"),
        "snippet must contain the literal term: {snippet}"
    );
    assert!(
        snippet.chars().count() <= 200,
        "snippet must stay within 200 Unicode chars: {}",
        snippet.chars().count()
    );
}

#[test]
fn find_snippet_offset_survives_expanding_lowercase_run() {
    let root = fixture("rank_unicodeoffset");
    // 'İ' lowercases to two chars (i + combining dot above). A long run of
    // them before the hit inflates the lowercased-line offset; the snippet
    // center must map back to the original line so the hit stays in view.
    let prefix = "İ".repeat(150);
    let line = format!("{prefix}alpha target{}x\n", "x".repeat(100));
    write("istnote.md", &line, &root);
    let r = run(&root, &["find", "alpha", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "hit must be found: {}", r.stdout);
    let results = v["results"].as_array().expect("results");
    let snippet = results[0]["snippet"].as_str().expect("snippet");
    assert!(
        snippet.contains("alpha"),
        "snippet must contain the hit despite the İ run: {snippet}"
    );
    assert!(
        snippet.chars().count() <= 200,
        "snippet must stay within 200 Unicode chars: {}",
        snippet.chars().count()
    );
}
