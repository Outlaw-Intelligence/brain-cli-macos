//! BuildR23 — optional explicit hybrid ranking mode (`hybrid`).
//!
//! # The sentinel syntax (generic, reserved, documented here)
//!
//! A `find` query may opt into hybrid ranking by carrying the reserved
//! sentinel:
//!
//! ```text
//! <query> |hybrid
//! ```
//!
//! The sentinel may appear anywhere in the query and may be combined with the
//! BuildR22 canonical hint (`<query> |hybrid |canonical=<path>` or in the other
//! order). Everything that is not a sentinel is the actual query (trimmed).
//!
//! # What hybrid mode does
//!
//! When `|hybrid` is present, the lexical score is combined with bounded
//! one-hop wiki-link evidence among already-authorized candidates:
//!
//! - Wiki-link targets (`[[Target]]`, `[[Target|Display]]`, `[[Target#Heading]]`,
//!   `[[Target#Heading|Display]]`) are parsed from content already loaded in
//!   memory. There are no new reads, no network, no model, and no dependencies.
//! - A target resolves to a candidate only when it matches exactly one candidate
//!   (by folded filename stem, then folded extension-less relative path).
//!   Ambiguous (multiple candidates), dangling (no candidate), and self links
//!   contribute nothing.
//! - Each matched candidate that is the unambiguous target of a matched
//!   candidate's link gains a capped bonus `min(indegree, 3) * 0.25`. The bonus
//!   can lift a candidate within its tier but never overturn a higher tier.
//! - Citations (`line`, `snippet`, `reason`) are untouched.
//!
//! # Safety / preservation properties pinned here
//!
//! - Without `|hybrid`, ranking is byte-identical to the previous
//!   tier/score/path sort (default preserved).
//! - The bonus is bounded: many links cannot produce unbounded lift.
//! - Cycles (A↔B) terminate and stay bounded.
//! - Isolated candidates (no links) are unaffected.
//! - The canonical hint still works alongside `|hybrid`.
//! - No hardcoded vault knowledge: links resolve generically against whatever
//!   eligible candidates exist.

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
        .join("hybrid-fixtures")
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

// ---------------------------------------------------------------------------
// Relevance lift: a candidate linked from a matched candidate rises.
// ---------------------------------------------------------------------------

// A, B, C all match "zebra" with identical lexical score (tf=1 each, tier 4).
// A links to C. In hybrid mode C gains a one-hop bonus and lifts to the top;
// in default mode all three tie and sort by path (a, b, c).
#[test]
fn hybrid_lifts_linked_candidate() {
    let root = fixture("lift");
    write("notes/a.md", "zebra\n\n[[c]]\n", &root);
    write("notes/b.md", "zebra\n", &root);
    write("notes/c.md", "zebra\n", &root);

    let default = find(&root, "zebra", 10);
    assert_eq!(
        paths(&default),
        vec!["notes/a.md", "notes/b.md", "notes/c.md"],
        "default order is path tie-break"
    );

    let hybrid = find(&root, "zebra |hybrid", 10);
    assert_eq!(
        paths(&hybrid),
        vec!["notes/c.md", "notes/a.md", "notes/b.md"],
        "hybrid lifts the linked candidate C to the top"
    );
}

// The lift is bounded: it reorders within the tier but never overturns a higher
// tier. A filename-tier (tier 1) match stays above a token-tier (tier 4) match
// even when the token-tier match has link evidence.
#[test]
fn hybrid_bonus_never_overturns_higher_tier() {
    let root = fixture("tier");
    // tier 1: exact filename-stem match on "zebra".
    write(
        "notes/zebra.md",
        "a different note about other things\n",
        &root,
    );
    // tier 4: token match on "zebra", linked from another matched doc.
    write(
        "notes/link.md",
        "zebra appears here. See [[zebra2]].\n",
        &root,
    );
    write("notes/zebra2.md", "zebra again\n", &root);

    let hybrid = find(&root, "zebra |hybrid", 10);
    let p = paths(&hybrid);
    // The filename-tier match (notes/zebra.md) must be first regardless of links.
    assert_eq!(
        p[0], "notes/zebra.md",
        "tier 1 filename match stays on top under hybrid: {p:?}"
    );
}

// ---------------------------------------------------------------------------
// Ambiguity: a link resolving to multiple candidates contributes nothing.
// ---------------------------------------------------------------------------

// A links to "shared", but two candidates share the stem "shared". The link is
// ambiguous, so neither gains a bonus and hybrid order equals default order.
#[test]
fn hybrid_ambiguous_link_contributes_nothing() {
    let root = fixture("ambig");
    write("notes/a.md", "zebra. See [[shared]].\n", &root);
    write("notes/b/shared.md", "zebra\n", &root);
    write("notes/c/shared.md", "zebra\n", &root);

    let default = find(&root, "zebra", 10);
    let hybrid = find(&root, "zebra |hybrid", 10);
    assert_eq!(
        paths(&hybrid),
        paths(&default),
        "ambiguous link must not change ranking"
    );
    // Sanity: all three matched.
    assert_eq!(default["count"], 3);
}

// A dangling link (target matches no candidate) contributes nothing.
#[test]
fn hybrid_dangling_link_contributes_nothing() {
    let root = fixture("dangling");
    write("notes/a.md", "zebra. See [[nonexistent]].\n", &root);
    write("notes/b.md", "zebra\n", &root);

    let default = find(&root, "zebra", 10);
    let hybrid = find(&root, "zebra |hybrid", 10);
    assert_eq!(
        paths(&hybrid),
        paths(&default),
        "dangling link must not change ranking"
    );
}

// A self link (a note linking to itself) contributes nothing to itself.
#[test]
fn hybrid_self_link_contributes_nothing() {
    let root = fixture("self");
    write("notes/a.md", "zebra. See [[a]].\n", &root);
    write("notes/b.md", "zebra\n", &root);

    let default = find(&root, "zebra", 10);
    let hybrid = find(&root, "zebra |hybrid", 10);
    assert_eq!(
        paths(&hybrid),
        paths(&default),
        "self link must not lift the note"
    );
}

// ---------------------------------------------------------------------------
// Cycles: A<->B mutual links terminate and stay bounded.
// ---------------------------------------------------------------------------

// A links to B and C; B links to A and C. The A<->B cycle must not hang or
// double-count unboundedly. C (linked from both) gains the larger bounded
// bonus and lifts to the top; A and B each gain one and tie by path.
#[test]
fn hybrid_cycle_terminates_and_stays_bounded() {
    let root = fixture("cycle");
    write("notes/a.md", "zebra. [[b]] [[c]]\n", &root);
    write("notes/b.md", "zebra. [[a]] [[c]]\n", &root);
    write("notes/c.md", "zebra\n", &root);

    let default = find(&root, "zebra", 10);
    assert_eq!(
        paths(&default),
        vec!["notes/a.md", "notes/b.md", "notes/c.md"]
    );

    let hybrid = find(&root, "zebra |hybrid", 10);
    assert_eq!(
        paths(&hybrid),
        vec!["notes/c.md", "notes/a.md", "notes/b.md"],
        "cycle: C (indegree 2) lifts; A and B (indegree 1 each) tie by path"
    );
}

// ---------------------------------------------------------------------------
// Isolation: candidates with no links are unaffected.
// ---------------------------------------------------------------------------

// A vault with no wiki links at all: hybrid mode must equal default mode.
#[test]
fn hybrid_isolated_vault_matches_default() {
    let root = fixture("isolated");
    write("notes/a.md", "zebra\n", &root);
    write("notes/b.md", "zebra\n", &root);
    write("notes/c.md", "zebra\n", &root);

    let default = find(&root, "zebra", 10);
    let hybrid = find(&root, "zebra |hybrid", 10);
    assert_eq!(
        paths(&hybrid),
        paths(&default),
        "no links => hybrid equals default"
    );
}

// With one linked pair and one isolated note, the isolated note gains no bonus.
#[test]
fn hybrid_isolated_note_gets_no_bonus() {
    let root = fixture("isolated-note");
    write("notes/a.md", "zebra. [[b]]\n", &root); // links to B
    write("notes/b.md", "zebra\n", &root); // target of A's link
    write("notes/c.md", "zebra\n", &root); // isolated: no links in or out

    let hybrid = find(&root, "zebra |hybrid", 10);
    // B (indegree 1) lifts above A and C (indegree 0); A and C tie by path.
    assert_eq!(
        paths(&hybrid),
        vec!["notes/b.md", "notes/a.md", "notes/c.md"],
        "isolated C gets no bonus; B lifts"
    );
}

// ---------------------------------------------------------------------------
// Citation fidelity: line / snippet / reason are untouched by hybrid mode.
// ---------------------------------------------------------------------------

// A heading-tier match carries a 1-based line citation. Hybrid reordering must
// not corrupt the citation.
#[test]
fn hybrid_preserves_citations() {
    let root = fixture("citation");
    write(
        "notes/a.md",
        "# Zebra Heading\n\nzebra body text here.\n",
        &root,
    );
    write("notes/b.md", "zebra body. [[a]]\n", &root);

    let hybrid = find(&root, "zebra |hybrid", 10);
    for r in hybrid["results"].as_array().expect("results") {
        let line = r["line"].as_i64();
        // A heading match must cite a positive 1-based line; a token match may
        // cite a line or null, but never 0 or a negative number.
        if let Some(l) = line {
            assert!(l >= 1, "citation line must be >= 1, got {l}");
        }
        let snippet = r["snippet"].as_str().expect("snippet str");
        assert!(!snippet.is_empty(), "snippet must be non-empty");
    }
    // The heading match (notes/a.md) must still cite line 1.
    let a = hybrid["results"]
        .as_array()
        .expect("results")
        .iter()
        .find(|r| r["path"] == "notes/a.md")
        .expect("a.md present");
    assert_eq!(a["line"], 1, "heading match cites line 1");
}

// ---------------------------------------------------------------------------
// Default preservation and hint coexistence.
// ---------------------------------------------------------------------------

// Without the sentinel, hybrid mode is off and ranking is the default.
#[test]
fn no_sentinel_preserves_default_ranking() {
    let root = fixture("default");
    write("notes/a.md", "zebra\n\n[[c]]\n", &root);
    write("notes/b.md", "zebra\n", &root);
    write("notes/c.md", "zebra\n", &root);

    let plain = find(&root, "zebra", 10);
    assert_eq!(
        paths(&plain),
        vec!["notes/a.md", "notes/b.md", "notes/c.md"],
        "no sentinel => default path order"
    );
}

// The canonical hint and hybrid sentinel coexist: hybrid lifts C, and the
// canonical hint then breaks any remaining (tier, score) tie.
#[test]
fn hybrid_and_canonical_hint_coexist() {
    let root = fixture("coexist");
    // Two identical-title notes tie; one is linked so hybrid lifts it.
    write("notes/a.md", "zebra\n\n[[c]]\n", &root);
    write("notes/b.md", "zebra\n", &root);
    write("notes/c.md", "zebra\n", &root);

    // hybrid + canonical pointing at b: C lifts (link), then b wins the tie
    // between a and b if their scores tie.
    let doc = find(&root, "zebra |hybrid |canonical=notes/b.md", 10);
    let p = paths(&doc);
    assert_eq!(p[0], "notes/c.md", "hybrid lifts C to the top");
    // a and b tie on score after C; canonical hint puts b ahead of a.
    assert_eq!(p[1], "notes/b.md", "canonical hint breaks the a/b tie");
    assert_eq!(p[2], "notes/a.md");
}

// The sentinel order does not matter: canonical first, then hybrid.
#[test]
fn sentinel_order_is_irrelevant() {
    let root = fixture("order");
    write("notes/a.md", "zebra\n\n[[c]]\n", &root);
    write("notes/b.md", "zebra\n", &root);
    write("notes/c.md", "zebra\n", &root);

    let h_first = find(&root, "zebra |hybrid |canonical=notes/b.md", 10);
    let c_first = find(&root, "zebra |canonical=notes/b.md |hybrid", 10);
    assert_eq!(
        paths(&h_first),
        paths(&c_first),
        "sentinel order is irrelevant"
    );
}

// A hybrid-only query (no actual query text) is rejected by the alphanumeric
// guard, exactly like a canonical-only query.
#[test]
fn hybrid_only_query_is_rejected() {
    let root = fixture("hybrid-only");
    write("notes/a.md", "zebra\n", &root);
    let r = run(&root, &["--json", "find", "|hybrid", "--limit", "5"]);
    assert!(!r.success, "hybrid-only query must be rejected");
    let combined = format!("{}{}", r.stdout, r.stderr);
    assert!(
        combined.contains("alphanumeric"),
        "expected alphanumeric rejection, got: {combined}"
    );
}

// The actual query is what gets matched: the sentinel is stripped before
// tokenizing, so "zebra |hybrid" matches on "zebra" only.
#[test]
fn sentinel_is_stripped_from_actual_query() {
    let root = fixture("strip");
    write("notes/a.md", "zebra\n", &root);
    write("notes/b.md", "hybrid\n", &root);

    // If the sentinel were not stripped, "hybrid" would match notes/b.md.
    let doc = find(&root, "zebra |hybrid", 10);
    let p = paths(&doc);
    assert_eq!(p, vec!["notes/a.md"], "only the actual query is matched");
}

// ---------------------------------------------------------------------------
// BuildR23b — duplicate references from one source count once, and the
// per-source evidence work is bounded (deduped) rather than per-occurrence.
// ---------------------------------------------------------------------------

// CTO finding: one source repeating the same link must not over-weight a
// target, and the lexical tie must actually reverse under hybrid. Two
// distinct sources link to z once each (indegree 2); one source repeats
// [[a]] five times (indegree 1 after dedup). Lexically a < z, so the plain
// (non-hybrid) order is a then z. Hybrid must reverse that: distinct sources
// beating repeated links puts z first. Without dedup the five repeats would
// cap at indegree 3 (bonus 0.75) and a would still lead, hiding the defect.
#[test]
fn duplicate_links_from_one_source_count_once() {
    let root = fixture("dedup");
    write("notes/s1.md", "zebra [[z]]\n", &root);
    write("notes/s2.md", "zebra [[z]]\n", &root);
    write(
        "notes/s3.md",
        "zebra [[a]] [[a]] [[a]] [[a]] [[a]]\n",
        &root,
    );
    write("notes/z.md", "zebra\n", &root);
    write("notes/a.md", "zebra\n", &root);

    // Plain order: lexical tie-break by path puts a before z.
    let plain = find(&root, "zebra", 10);
    let pp = paths(&plain);
    let a_plain = pp.iter().position(|x| x == "notes/a.md").expect("a");
    let z_plain = pp.iter().position(|x| x == "notes/z.md").expect("z");
    assert!(
        a_plain < z_plain,
        "plain order is lexical (a before z): {pp:?}"
    );

    // Hybrid order: distinct sources (z indegree 2) beat repeated links
    // (a indegree 1 after dedup), reversing the lexical tie.
    let doc = find(&root, "zebra |hybrid", 10);
    let p = paths(&doc);
    let z_pos = p.iter().position(|x| x == "notes/z.md").expect("z");
    let a_pos = p.iter().position(|x| x == "notes/a.md").expect("a");
    assert!(
        z_pos < a_pos,
        "distinct sources beat repeated links (z indegree 2 > a indegree 1): {p:?}"
    );
}

// Distinct sources each contribute one: two sources linking to c give it
// indegree 2, which still lifts it above an unlinked note.
#[test]
fn distinct_sources_each_count_once() {
    let root = fixture("distinct");
    write("notes/s1.md", "zebra [[c]]\n", &root);
    write("notes/s2.md", "zebra [[c]]\n", &root);
    write("notes/c.md", "zebra\n", &root);
    write("notes/u.md", "zebra\n", &root);

    let doc = find(&root, "zebra |hybrid", 10);
    let p = paths(&doc);
    let c_pos = p.iter().position(|x| x == "notes/c.md").expect("c");
    let u_pos = p.iter().position(|x| x == "notes/u.md").expect("u");
    assert!(
        c_pos < u_pos,
        "two distinct sources lift c above unlinked u: {p:?}"
    );
}

// The score cap is exercised with DISTINCT sources (repeated links no longer
// reach the cap after BuildR23b). "z" has indegree 4 and "a" indegree 3; both
// cap at 3, so they tie and path order puts a (notes/a.md) before z
// (notes/z.md). Without the cap, z's indegree-4 bonus would put z first.
#[test]
fn hybrid_bonus_cap_with_distinct_sources() {
    let root = fixture("cap");
    for i in 1..=4 {
        write(&format!("notes/s{i}.md"), "zebra [[z]]\n", &root);
    }
    for i in 1..=3 {
        write(&format!("notes/g{i}.md"), "zebra [[a]]\n", &root);
    }
    write("notes/z.md", "zebra\n", &root);
    write("notes/a.md", "zebra\n", &root);

    let doc = find(&root, "zebra |hybrid", 20);
    let p = paths(&doc);
    let a_pos = p.iter().position(|x| x == "notes/a.md").expect("a");
    let z_pos = p.iter().position(|x| x == "notes/z.md").expect("z");
    assert!(
        a_pos < z_pos,
        "cap ties indegree 4 and 3 at 3; path order a<z: {p:?}"
    );
}

// BuildLink2 — mixed-case and Unicode-equivalent link forms must fold to the
// same normalized target and dedup per source, with the ranking reversing
// under hybrid. Two distinct sources link to z (as [[z]] and [[Z]]); one
// source links to ss via three equivalent forms ([[ß]], [[ss]], [[SS]]) that
// all casefold to "ss" (ß → "ss", S → s). Lexically ss < z, so plain order is
// ss then z. Hybrid must reverse it: distinct sources (z indegree 2) beat the
// single source's three equivalent forms (ss indegree 1 after dedup). Without
// per-source dedup the three forms would cap at indegree 3 (bonus 0.75) and
// ss would still lead, hiding the defect.
#[test]
fn mixed_case_and_unicode_equivalents_dedup_with_reversal() {
    let root = fixture("unicode-dedup");
    write("notes/s1.md", "zebra [[z]]\n", &root);
    write("notes/s2.md", "zebra [[Z]]\n", &root);
    write("notes/s3.md", "zebra [[ß]] [[ss]] [[SS]]\n", &root);
    write("notes/z.md", "zebra\n", &root);
    write("notes/ss.md", "zebra\n", &root);

    // Plain order: lexical tie-break by path puts ss before z.
    let plain = find(&root, "zebra", 10);
    let pp = paths(&plain);
    let ss_plain = pp.iter().position(|x| x == "notes/ss.md").expect("ss");
    let z_plain = pp.iter().position(|x| x == "notes/z.md").expect("z");
    assert!(
        ss_plain < z_plain,
        "plain order is lexical (ss before z): {pp:?}"
    );

    // Hybrid order: distinct sources (z indegree 2) beat the single source's
    // three equivalent forms (ss indegree 1 after dedup), reversing the tie.
    let doc = find(&root, "zebra |hybrid", 10);
    let p = paths(&doc);
    let z_pos = p.iter().position(|x| x == "notes/z.md").expect("z");
    let ss_pos = p.iter().position(|x| x == "notes/ss.md").expect("ss");
    assert!(
        z_pos < ss_pos,
        "mixed-case/Unicode equivalents dedup per source (z indegree 2 > ss indegree 1): {p:?}"
    );
}
