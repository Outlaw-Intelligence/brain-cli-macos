//! BuildR22 — opt-in per-query canonical-path tie preference (`authority`).
//!
//! # The hint syntax (generic, reserved, documented here)
//!
//! A `find` query may carry an optional canonical-path preference hint using
//! the reserved sentinel:
//!
//! ```text
//! <query> |canonical=<vault-relative path>
//! ```
//!
//! Everything before the first `|canonical=` is the actual query (trimmed);
//! everything after it is the hint (trimmed). The hint names one vault-relative
//! candidate path. Among matches that tie on (tier, score) — e.g. two notes with
//! the identical exact title — the candidate whose relative path equals the hint
//! sorts first. The hint is a *pure tie-break*: it never reorders matches with
//! different tiers or scores, and with no hint the ordering is byte-identical to
//! the previous tier/score/path sort.
//!
//! # Safety properties pinned here
//!
//! - The hint is inert metadata. It is only compared, as an exact string,
//!   against the relative paths of already-collected eligible candidates. It is
//!   never used to open, read, or resolve a file, so traversal (`..`) or
//!   absolute-path hints cannot escape the vault — they match no candidate and
//!   change nothing (see `hint_abuse_*`).
//! - No hardcoded vault knowledge: the hint is supplied per query and matched
//!   generically against whatever eligible candidates exist.
//! - Without a hint, normal behavior is preserved exactly.
//! - Citations (1-based line, bounded snippet) remain valid for hinted results.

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
        .join("authority-fixtures")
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

/// Run `find <query> --json --limit <limit>` and return the parsed document.
fn find(vault: &Path, query: &str, limit: usize) -> serde_json::Value {
    let r = run(
        vault,
        &["--json", "find", query, "--limit", &limit.to_string()],
    );
    assert!(r.success, "find failed: {}", r.stderr);
    json(&r.stdout)
}

fn paths(doc: &serde_json::Value) -> Vec<String> {
    doc["results"]
        .as_array()
        .expect("results array")
        .iter()
        .map(|r| r["path"].as_str().expect("path str").to_string())
        .collect()
}

// Two notes with the identical exact title (same stem, same content) tie on
// (tier, score); only their paths differ. This is the ambiguous-title case the
// hint exists to disambiguate.
const DUP_CONTENT: &str = "# Architecture\n\nThe architecture pattern is fundamental.\n";

fn dup_title_vault(name: &str) -> PathBuf {
    let root = fixture(name);
    write("notes/alpha/architecture.md", DUP_CONTENT, &root);
    write("notes/beta/architecture.md", DUP_CONTENT, &root);
    root
}

// ---------------------------------------------------------------------------
// Ambiguous titles: the hint breaks the tie toward the canonical path.
// ---------------------------------------------------------------------------

#[test]
fn ambiguous_title_hint_prefers_canonical_path() {
    let root = dup_title_vault("auth_pref");
    // Both notes tie; default order is path-ascending (alpha before beta).
    let plain = find(&root, "architecture", 10);
    assert_eq!(plain["count"], 2);
    assert_eq!(
        paths(&plain),
        vec!["notes/alpha/architecture.md", "notes/beta/architecture.md"]
    );

    // The hint promotes beta above alpha despite the path tie-break.
    let hinted = find(
        &root,
        "architecture |canonical=notes/beta/architecture.md",
        10,
    );
    assert_eq!(hinted["count"], 2, "hint must not change the match count");
    assert_eq!(
        paths(&hinted),
        vec!["notes/beta/architecture.md", "notes/alpha/architecture.md"],
        "hinted canonical path must sort first among tied exact-title hits"
    );
}

#[test]
fn ambiguous_title_hint_works_for_heading_tie() {
    // Same title via an exact heading match (tier 2) rather than a filename.
    let root = fixture("auth_heading");
    let body = "# Shared Title\n\nbody text about relativity here\n";
    write("notes/one/shared.md", body, &root);
    write("notes/two/shared.md", body, &root);

    // Query the heading text; both notes tie on (tier, score).
    let plain = find(&root, "shared title", 10);
    assert_eq!(plain["count"], 2);
    let hinted = find(&root, "shared title |canonical=notes/two/shared.md", 10);
    assert_eq!(
        paths(&hinted)[0],
        "notes/two/shared.md",
        "hint must break a heading-tier tie too"
    );
}

// ---------------------------------------------------------------------------
// Absent hint: normal behavior is preserved exactly.
// ---------------------------------------------------------------------------

#[test]
fn absent_hint_preserves_normal_order() {
    let root = dup_title_vault("auth_absent");
    let a = find(&root, "architecture", 10);
    let b = find(&root, "architecture", 10);
    assert_eq!(a, b, "repeated no-hint queries must be deterministic");
    assert_eq!(
        paths(&a),
        vec!["notes/alpha/architecture.md", "notes/beta/architecture.md"],
        "no hint => path-ascending tie-break (unchanged behavior)"
    );
}

#[test]
fn hint_matching_no_candidate_is_inert() {
    let root = dup_title_vault("auth_nomatch");
    let plain = find(&root, "architecture", 10);
    // A well-formed hint that names no eligible candidate changes nothing.
    let hinted = find(&root, "architecture |canonical=notes/does-not-exist.md", 10);
    assert_eq!(hinted, plain, "a hint matching no candidate must be inert");
}

#[test]
fn empty_hint_is_treated_as_no_hint() {
    let root = dup_title_vault("auth_empty");
    let plain = find(&root, "architecture", 10);
    let hinted = find(&root, "architecture |canonical=", 10);
    assert_eq!(hinted, plain, "an empty hint must behave as no hint");
}

// ---------------------------------------------------------------------------
// Abuse: the hint is never a file path to read; traversal/absolute hints are
// inert and cannot escape the vault.
// ---------------------------------------------------------------------------

#[test]
fn hint_abuse_traversal_is_inert() {
    let root = dup_title_vault("auth_traversal");
    let plain = find(&root, "architecture", 10);
    // A traversal hint must not read anything outside the vault nor change the
    // result: it is only compared against eligible relative candidates.
    let hinted = find(&root, "architecture |canonical=../../etc/passwd", 10);
    assert_eq!(hinted, plain, "traversal hint must be inert");
    assert!(
        !paths(&hinted)
            .iter()
            .any(|p| p.contains("..") || p.contains("passwd")),
        "no traversal path may appear in results"
    );
}

#[test]
fn hint_abuse_absolute_path_is_inert() {
    let root = dup_title_vault("auth_absolute");
    let plain = find(&root, "architecture", 10);
    let hinted = find(&root, "architecture |canonical=/etc/passwd", 10);
    assert_eq!(hinted, plain, "absolute-path hint must be inert");
}

#[test]
fn hint_abuse_cannot_leak_external_file_content() {
    // Place a distinctive file OUTSIDE the vault and point a traversal hint at
    // it. Its content must never surface, proving the hint is not used to read.
    let root = fixture("auth_leak");
    write("notes/alpha/architecture.md", DUP_CONTENT, &root);
    write("notes/beta/architecture.md", DUP_CONTENT, &root);
    let outside = fixture("auth_leak_outside");
    let marker = "SUPER_SECRET_OUTSIDE_MARKER_XYZ";
    write("secret.md", &format!("# Secret\n{marker}\n"), &outside);
    let rel = outside.file_name().unwrap().to_str().unwrap();

    let hinted = find(
        &root,
        &format!("architecture |canonical=../{rel}/secret.md"),
        10,
    );
    let blob = hinted.to_string();
    assert!(
        !blob.contains(marker),
        "external file content must never be read via a traversal hint"
    );
    // And the result is still just the two in-vault notes.
    assert_eq!(hinted["count"], 2);
}

#[test]
fn hint_only_query_is_rejected() {
    // A query that is nothing but a hint has no actual query; it must be
    // rejected by the alphanumeric guard rather than silently matching.
    let root = dup_title_vault("auth_hintonly");
    let r = run(
        &root,
        &[
            "--json",
            "find",
            "|canonical=notes/alpha/architecture.md",
            "--limit",
            "10",
        ],
    );
    assert!(!r.success, "hint-only query must be rejected");
    // Under --json the rejection is emitted as an error document on stdout;
    // accept it on either stream so the test pins the behavior, not the channel.
    assert!(
        r.stdout.contains("alphanumeric") || r.stderr.contains("alphanumeric"),
        "rejection should mention the alphanumeric requirement, got stdout={} stderr={}",
        r.stdout,
        r.stderr
    );
}

// ---------------------------------------------------------------------------
// The hint is a tie-break only: it must not override score-based ranking.
// ---------------------------------------------------------------------------

#[test]
fn hint_does_not_override_score() {
    // Two tier-4 (token) matches with DIFFERENT scores. The hint names the
    // lower-scored one; it must NOT jump above the higher-scored match.
    let root = fixture("auth_score");
    write(
        "notes/a/physics.md",
        "# Physics\n\nquantum mechanics and lepton interactions\n",
        &root,
    );
    write(
        "notes/b/physics.md",
        "# Physics\n\nquantum mechanics only\n",
        &root,
    );

    let plain = find(&root, "quantum lepton", 10);
    assert_eq!(plain["count"], 2);
    let first_plain = paths(&plain)[0].clone();

    // Hint the lower-scored note (b). Order must be unchanged.
    let hinted = find(&root, "quantum lepton |canonical=notes/b/physics.md", 10);
    assert_eq!(
        paths(&hinted),
        vec![first_plain.clone(), "notes/b/physics.md".to_string()]
            .into_iter()
            .collect::<Vec<String>>(),
        "hint must not reorder matches with different scores"
    );
    assert_eq!(
        paths(&hinted)[0],
        first_plain,
        "higher-scored match stays first"
    );
}

// ---------------------------------------------------------------------------
// Valid citations: hinted results keep a real 1-based line and bounded snippet.
// ---------------------------------------------------------------------------

#[test]
fn valid_citations_preserved_with_hint() {
    let root = dup_title_vault("auth_cite");
    let hinted = find(
        &root,
        "architecture |canonical=notes/beta/architecture.md",
        10,
    );
    let top = &hinted["results"][0];
    assert_eq!(top["path"], "notes/beta/architecture.md");

    // A content-evidenced match must carry a 1-based line and a non-empty
    // snippet drawn from real content.
    let line = top["line"]
        .as_u64()
        .expect("line must be present for content match");
    assert!(line >= 1, "line must be 1-based, got {line}");
    let snippet = top["snippet"].as_str().expect("snippet string");
    assert!(!snippet.is_empty(), "snippet must be non-empty");
    assert!(
        snippet.to_lowercase().contains("architecture"),
        "snippet must evidence the query term, got {snippet:?}"
    );

    // The cited line must actually exist in the file and contain the term.
    let content = std::fs::read_to_string(root.join("notes/beta/architecture.md")).unwrap();
    let lines: Vec<&str> = content.lines().collect();
    assert!(
        (line as usize) <= lines.len(),
        "cited line {line} out of range ({} lines)",
        lines.len()
    );
    assert!(
        lines[line as usize - 1]
            .to_lowercase()
            .contains("architecture"),
        "cited line must contain the query term: {:?}",
        lines[line as usize - 1]
    );
}

#[test]
fn filename_only_typo_citation_still_null_line() {
    // The hint must not disturb the BuildRecall1 typo path's null-line
    // citation contract. A typo query with a hint that matches nothing stays a
    // null-line filename match.
    let root = fixture("auth_typo");
    write(
        "notes/postgres-indexing.md",
        "# Postgres Indexing\n\nbtree notes\n",
        &root,
    );
    let r = find(&root, "postgress |canonical=notes/nope.md", 10);
    assert_eq!(r["count"], 1);
    assert_eq!(r["results"][0]["path"], "notes/postgres-indexing.md");
    assert_eq!(r["results"][0]["reason"], "typo");
    assert!(
        r["results"][0]["line"].is_null(),
        "typo match keeps null line"
    );
}
