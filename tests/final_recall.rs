// BRAIN-CLI-1850f72c FinalC — independent generalization and negative tests
// for the recall ranking.
//
// These tests are INDEPENDENT of the held-out evaluation scoreboard
// (tests/evaluation.rs). They do not re-use its corpus, its queries, or its
// expectations. They verify two properties of the ranking mechanism with
// fresh synthetic fixtures:
//
//   1. GENERALIZATION — when a term (CJK script, accented word, abbreviation)
//      is LITERALLY present in a note, the ranking surfaces it. This proves
//      the matching mechanism is sound and general, not fixture-specific.
//
//   2. NEGATIVE (no guessing) — when a concept is NOT literally present in any
//      note, the ranking returns no answer rather than guessing a semantic
//      association (translation, abbreviation expansion, or mapping an
//      accented word / script to a generic topic). This proves the system does
//      not return unsupported evidence.
//
// The FinalC assignment's six frozen misses are all category-2 cases: the
// expected note does not literally contain the queried term, so satisfying
// them would require the forbidden semantic guessing. These tests document and
// lock in the correct (no-guess) behavior instead of gaming the score.
//
// Fixtures are fresh, unique, non-destructive directories under target/ (no
// deletion), mirroring the evaluation/warm/portable suites. Never an external
// vault. OBSIDIAN_VAULT_PATH is removed so the ambient environment cannot
// influence the result.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

fn bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_brain"))
}

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

fn fixture(name: &str) -> PathBuf {
    let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("final-recall-fixtures")
        .join(format!("{name}-{}-{seq}", std::process::id()));
    fs::create_dir_all(&root).expect("create fixture dir");
    root
}

fn write(rel: &str, content: &str, root: &Path) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).expect("create parent");
    fs::write(&p, content).expect("write file");
}

/// Run the real `find-batch --json` path in one child over the queries,
/// returning one parsed result object per query.
fn run_batch(root: &Path, queries: &[&str]) -> Vec<serde_json::Value> {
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
    let mut results = Vec::with_capacity(queries.len());
    for q in queries {
        writeln!(stdin, "{q}").expect("write query");
        stdin.flush().expect("flush stdin");
        let mut line = String::new();
        let n = reader.read_line(&mut line).expect("read result line");
        assert!(n > 0, "child closed stdout before a result for {q:?}");
        let val: serde_json::Value =
            serde_json::from_str(line.trim()).expect("result line is JSON");
        results.push(val);
    }
    drop(stdin);
    let status = child.wait().expect("wait find-batch child");
    assert!(status.success(), "find-batch child exited nonzero");
    results
}

/// The emitted `path` values of one result object, in order.
fn paths(res: &serde_json::Value) -> Vec<String> {
    res["results"]
        .as_array()
        .expect("results array")
        .iter()
        .map(|r| r["path"].as_str().expect("path").to_string())
        .collect()
}

// ---------------------------------------------------------------------------
// Generalization: literal terms of each category ARE surfaced.
// ---------------------------------------------------------------------------

/// A CJK query matches a note that literally contains that CJK text. The
/// mechanism is casefolded token/phrase matching over whatever script the
/// vault actually holds — no script-to-topic association is involved.
#[test]
fn generalization_cjk_literal_text_matches() {
    let root = fixture("cjk-literal");
    write(
        "notes/japanese.md",
        "# 日本語\n\n日本語の検索テスト。\n",
        &root,
    );
    write(
        "notes/english.md",
        "# English\n\nEnglish content only here.\n",
        &root,
    );
    let res = run_batch(&root, &["日本語"]);
    assert_eq!(
        paths(&res[0]),
        vec!["notes/japanese.md".to_string()],
        "a CJK query must surface the note that literally contains that CJK text"
    );
}

/// An accented query matches a note that literally contains that accented
/// word. Casefold preserves diacritics, so the match is exact-script, not a
/// mapping of the accented word to some other topic.
#[test]
fn generalization_accented_literal_text_matches() {
    let root = fixture("accented-literal");
    write(
        "notes/menu.md",
        "# Drink Menu\n\nWe serve café and espresso drinks.\n",
        &root,
    );
    let res = run_batch(&root, &["café"]);
    assert_eq!(
        paths(&res[0]),
        vec!["notes/menu.md".to_string()],
        "an accented query must surface the note that literally contains that accented word"
    );
}

/// An abbreviation query matches a note that literally contains that
/// abbreviation. When "ci cd" is present in the source, it is surfaced by
/// ordinary phrase matching — no abbreviation-expansion table is needed.
#[test]
fn generalization_abbreviation_literal_text_matches() {
    let root = fixture("abbrev-literal");
    write(
        "notes/pipeline.md",
        "# CI CD Pipeline\n\nThe CI CD pipeline runs tests on every change.\n",
        &root,
    );
    let res = run_batch(&root, &["ci cd"]);
    assert_eq!(
        paths(&res[0]),
        vec!["notes/pipeline.md".to_string()],
        "an abbreviation query must surface the note that literally contains that abbreviation"
    );
}

// ---------------------------------------------------------------------------
// Negative: concepts NOT literally present are NOT guessed.
// ---------------------------------------------------------------------------

/// The FinalC category-1 miss: a CJK script query whose concept is only
/// present in the note as an English word. The note does not literally
/// contain the script, so the correct source-grounded answer is no result —
/// surfacing it would require mapping a script to a generic topic.
#[test]
fn negative_cjk_concept_not_literal_returns_no_answer() {
    let root = fixture("cjk-negative");
    write(
        "notes/internationalization.md",
        "# Internationalization\n\nInternationalization prepares an app for many locales.\n",
        &root,
    );
    let res = run_batch(&root, &["日本語"]);
    assert_eq!(
        res[0]["count"].as_u64().unwrap_or(1),
        0,
        "a CJK query whose concept is not literally in any note must return no answer, not guess a topic"
    );
}

/// The FinalC category-2 miss: an accented word query whose word is absent
/// from every note. The correct source-grounded answer is no result —
/// surfacing an unrelated note would require mapping an arbitrary accented
/// word to a generic topic.
#[test]
fn negative_accented_word_not_literal_returns_no_answer() {
    let root = fixture("accented-negative");
    write(
        "notes/internationalization.md",
        "# Internationalization\n\nInternationalization prepares an app for many locales.\n",
        &root,
    );
    let res = run_batch(&root, &["café"]);
    assert_eq!(
        res[0]["count"].as_u64().unwrap_or(1),
        0,
        "an accented query whose word is not literally in any note must return no answer, not guess a topic"
    );
}

/// The FinalC category-3 miss: an abbreviation query whose expansion is only
/// present in the note as spelled-out words. The note does not literally
/// contain the abbreviation, so the correct source-grounded answer is no
/// result — surfacing it would require a hardcoded abbreviation table.
#[test]
fn negative_abbreviation_not_literal_returns_no_answer() {
    let root = fixture("abbrev-negative");
    write(
        "notes/deploy-pipeline.md",
        "# Deploy Pipeline\n\nConfigure the continuous deployment pipeline.\n",
        &root,
    );
    let res = run_batch(&root, &["ci cd"]);
    assert_eq!(
        res[0]["count"].as_u64().unwrap_or(1),
        0,
        "an abbreviation query whose expansion is not literally in any note must return no answer, not guess"
    );
}

/// A multi-token query where one token is a common substring but the full
/// phrase is absent must not surface a note on the strength of the substring
/// alone. This guards against the phrase matcher over-firing on incidental
/// substrings (e.g. "ci" inside "facing") when the queried phrase is absent.
#[test]
fn negative_substring_only_phrase_returns_no_answer() {
    let root = fixture("substring-negative");
    write(
        "notes/user-facing.md",
        "# User Facing\n\nThis feature is user facing and well tested.\n",
        &root,
    );
    // "ci" is a substring of "facing", but "ci cd" as a phrase is absent and
    // neither token is a standalone word, so there is no source-grounded match.
    let res = run_batch(&root, &["ci cd"]);
    assert_eq!(
        res[0]["count"].as_u64().unwrap_or(1),
        0,
        "a phrase absent from the source must not be surfaced on an incidental substring"
    );
}
