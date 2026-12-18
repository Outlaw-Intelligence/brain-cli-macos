// BRAIN-CLI-1850f72c P1 — Unicode search/highlight regressions.
//
// These tests reproduce the exit-101 panic in `highlight_match` when a search
// query contains (or matches across) characters whose `to_lowercase()` changes
// the UTF-8 byte length — e.g. Turkish capital İ (U+0130), which lowercases to
// "i" + U+0307 (2 bytes -> 3 bytes). The highlighter used byte offsets from the
// lowercased line to slice the ORIGINAL line, which is not a char boundary.
//
// Fixtures are fresh, unique, non-destructive directories under target/ (no
// deletion), mirroring the boundary suite's convention.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

fn bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_brain"))
}

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Create a fresh, unique, non-destructive fixture directory under target/.
fn unique_fixture_dir(name: &str) -> PathBuf {
    let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("unicode-fixtures")
        .join(format!("{name}-{}-{seq}", std::process::id()));
    fs::create_dir_all(&root).expect("create fixture dir");
    root
}

fn fixture(name: &str) -> PathBuf {
    unique_fixture_dir(name)
}

fn write(rel: &str, content: &str, root: &Path) -> PathBuf {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).expect("create parent");
    fs::write(&p, content).expect("write file");
    p
}

struct Run {
    stdout: String,
    stderr: String,
    code: Option<i32>,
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
        code: out.status.code(),
        success: out.status.success(),
    }
}

fn assert_no_panic(r: &Run, ctx: &str) {
    assert_ne!(
        r.code,
        Some(101),
        "{ctx}: search must not panic (exit 101). stderr: {}",
        r.stderr
    );
}

// ---------------------------------------------------------------------------
// Regression: Turkish dotted capital İ (U+0130) must not panic the highlighter
// ---------------------------------------------------------------------------

#[test]
fn search_unicode_query_dotted_i_does_not_panic() {
    let root = fixture("query_dotted_i");
    write("note.md", "İtest heading here\n", &root);

    // Query itself contains İ; lowercasing expands it (2 -> 3 bytes).
    let r = run(&root, &["search", "İtest"]);
    assert_no_panic(&r, "query İtest");
    assert!(r.success, "search should succeed, stderr: {}", r.stderr);
    assert!(
        r.stdout.contains("İtest heading here"),
        "match should be reported, stdout: {}",
        r.stdout
    );
}

#[test]
fn search_ascii_query_over_unicode_line_does_not_panic() {
    let root = fixture("ascii_query_unicode_line");
    // İ before the ASCII match shifts lowercased byte offsets past the line end.
    write("note.md", "İstanbul test\n", &root);

    let r = run(&root, &["search", "test"]);
    assert_no_panic(&r, "ascii query over unicode line");
    assert!(r.success, "search should succeed, stderr: {}", r.stderr);
    assert!(
        r.stdout.contains("İstanbul test"),
        "match should be reported, stdout: {}",
        r.stdout
    );
}

#[test]
fn search_repeated_dotted_i_does_not_panic() {
    let root = fixture("repeated_dotted_i");
    // Two İ before the match: lowercased offset lands inside the second İ.
    write("note.md", "İİtest\n", &root);

    let r = run(&root, &["search", "İtest"]);
    assert_no_panic(&r, "repeated dotted İ");
    assert!(r.success, "search should succeed, stderr: {}", r.stderr);
}

#[test]
fn search_context_flag_unicode_does_not_panic() {
    let root = fixture("context_unicode");
    write("note.md", "İtest heading here\n", &root);

    let r = run(&root, &["search", "İtest", "--context"]);
    assert_no_panic(&r, "context flag with unicode");
    assert!(
        r.success,
        "search --context should succeed, stderr: {}",
        r.stderr
    );
}

// ---------------------------------------------------------------------------
// Unicode query expansions: other multi-byte / case-expanding characters
// ---------------------------------------------------------------------------

#[test]
fn search_unicode_expansions_do_not_panic() {
    let root = fixture("unicode_expansions");
    write("note.md", "ẞ and ﬁ ligature and İ and ß and é\n", &root);

    // ß (U+00DF) and ﬁ (U+FB01) and é (U+00E9) exercise different folding paths.
    for q in ["ẞ", "ﬁ", "İ", "ß", "é", "STRAẞE"] {
        let r = run(&root, &["search", q]);
        assert_no_panic(&r, &format!("query {q:?}"));
        assert!(
            r.success,
            "query {q:?} should succeed, stderr: {}",
            r.stderr
        );
    }
}

// ---------------------------------------------------------------------------
// Positive ASCII control: ordinary search still works
// ---------------------------------------------------------------------------

#[test]
fn search_positive_ascii_still_works() {
    let root = fixture("positive_ascii");
    write("note.md", "hello world needle here\n", &root);
    write("other.md", "nothing relevant\n", &root);

    let r = run(&root, &["search", "needle"]);
    assert_no_panic(&r, "positive ascii");
    assert!(r.success, "search should succeed, stderr: {}", r.stderr);
    assert!(
        r.stdout.contains("hello world needle here"),
        "ascii match should be reported, stdout: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains("nothing relevant"),
        "non-matching line should not be reported, stdout: {}",
        r.stdout
    );
}

#[test]
fn search_positive_ascii_context_highlight() {
    let root = fixture("positive_ascii_context");
    write("note.md", "the needle is here\n", &root);

    let r = run(&root, &["search", "needle", "--context"]);
    assert_no_panic(&r, "positive ascii context");
    assert!(
        r.success,
        "search --context should succeed, stderr: {}",
        r.stderr
    );
    assert!(
        r.stdout.contains("the needle is here"),
        "context line should be shown, stdout: {}",
        r.stdout
    );
}
