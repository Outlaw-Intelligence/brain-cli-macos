// BRAIN-CLI-1850f72c — search correctness regressions.
//
// Repairs `search --context N` so it displays the ACTUAL numbered surrounding
// lines, clipped at file boundaries. Bare `--context` means 1. Normal search
// (no context) and Unicode behaviour are preserved. The global match limit is
// enforced across files, including zero, with deterministic order.
//
// Fixtures are fresh, unique, non-destructive directories under target/ (no
// deletion), mirroring the boundary/unicode suites' convention.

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
        .join("search-fixtures")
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

/// A five-line note with the needle on the middle line (line 3).
fn five_line_note() -> &'static str {
    "alpha\nbeta\ngamma needle\ndelta\nepsilon\n"
}

// ---------------------------------------------------------------------------
// --context N displays actual numbered surrounding lines
// ---------------------------------------------------------------------------

#[test]
fn context_n_shows_numbered_surrounding_lines() {
    let root = fixture("ctx_n");
    write("a.md", five_line_note(), &root);

    let r = run(&root, &["search", "needle", "--context", "2"]);
    assert!(r.success, "search --context 2 should succeed: {}", r.stderr);
    // The match is on line 3; context 2 must show lines 1..=5.
    for expected in ["alpha", "beta", "gamma needle", "delta", "epsilon"] {
        assert!(
            r.stdout.contains(expected),
            "context 2 must show surrounding line {expected:?}, stdout: {}",
            r.stdout
        );
    }
    // Lines must be numbered (the match line number 3 must appear).
    assert!(
        r.stdout.contains('3'),
        "context output must include line numbers, stdout: {}",
        r.stdout
    );
}

#[test]
fn context_n_does_not_show_lines_beyond_window() {
    let root = fixture("ctx_n_window");
    // Needle on line 3 of 5; context 1 must NOT pull in lines 1 and 5.
    write("a.md", five_line_note(), &root);

    let r = run(&root, &["search", "needle", "--context", "1"]);
    assert!(r.success, "search --context 1 should succeed: {}", r.stderr);
    assert!(
        r.stdout.contains("beta") && r.stdout.contains("delta"),
        "context 1 must show immediate neighbours, stdout: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains("alpha") && !r.stdout.contains("epsilon"),
        "context 1 must not show lines outside the window, stdout: {}",
        r.stdout
    );
}

// ---------------------------------------------------------------------------
// Bare --context means 1
// ---------------------------------------------------------------------------

#[test]
fn bare_context_means_one() {
    let root = fixture("ctx_bare");
    write("a.md", five_line_note(), &root);

    let bare = run(&root, &["search", "needle", "--context"]);
    let explicit = run(&root, &["search", "needle", "--context", "1"]);
    assert!(
        bare.success,
        "bare --context should succeed: {}",
        bare.stderr
    );
    assert!(
        explicit.success,
        "--context 1 should succeed: {}",
        explicit.stderr
    );
    assert_eq!(
        bare.stdout, explicit.stdout,
        "bare --context must behave exactly like --context 1"
    );
    // One line of context around the line-3 match: beta + delta, not alpha/epsilon.
    assert!(bare.stdout.contains("beta") && bare.stdout.contains("delta"));
    assert!(!bare.stdout.contains("alpha") && !bare.stdout.contains("epsilon"));
}

// ---------------------------------------------------------------------------
// Clipping at file boundaries
// ---------------------------------------------------------------------------

#[test]
fn context_clips_at_file_start() {
    let root = fixture("ctx_start");
    // Needle on the FIRST line; context 1 must not invent a line above it.
    write("a.md", "needle first\nsecond\nthird\n", &root);

    let r = run(&root, &["search", "needle", "--context", "1"]);
    assert!(r.success, "search should succeed: {}", r.stderr);
    assert!(
        r.stdout.contains("needle first") && r.stdout.contains("second"),
        "must show match and the line below, stdout: {}",
        r.stdout
    );
    // No line numbered 0 (or negative) may appear.
    assert!(
        !r.stdout.contains("0|") && !r.stdout.contains(" 0 "),
        "must not show a line above the file start, stdout: {}",
        r.stdout
    );
}

#[test]
fn context_clips_at_file_end() {
    let root = fixture("ctx_end");
    // Needle on the LAST line; context 1 must not invent a line below it.
    write("a.md", "first\nsecond\nneedle last\n", &root);

    let r = run(&root, &["search", "needle", "--context", "1"]);
    assert!(r.success, "search should succeed: {}", r.stderr);
    assert!(
        r.stdout.contains("second") && r.stdout.contains("needle last"),
        "must show match and the line above, stdout: {}",
        r.stdout
    );
    // The file has exactly 3 lines; nothing numbered 4 may appear.
    assert!(
        !r.stdout.contains("4|"),
        "must not show a line past the file end, stdout: {}",
        r.stdout
    );
}

// ---------------------------------------------------------------------------
// Global match limit across multiple files, including zero
// ---------------------------------------------------------------------------

#[test]
fn limit_is_global_across_files() {
    let root = fixture("limit_global");
    write("a.md", "needle one\nneedle two\n", &root);
    write("b.md", "needle three\nneedle four\n", &root);

    // 4 matches exist; limit 3 must show only the first three (a.md x2, b.md x1).
    let r = run(&root, &["search", "needle", "--limit", "3"]);
    assert!(r.success, "search should succeed: {}", r.stderr);
    assert!(r.stdout.contains("needle one"), "first match shown");
    assert!(r.stdout.contains("needle two"), "second match shown");
    assert!(r.stdout.contains("needle three"), "third match shown");
    assert!(
        !r.stdout.contains("needle four"),
        "fourth match must be cut by the global limit, stdout: {}",
        r.stdout
    );
}

#[test]
fn limit_zero_shows_no_matches() {
    let root = fixture("limit_zero");
    write("a.md", "needle here\n", &root);
    write("b.md", "another needle\n", &root);

    let r = run(&root, &["search", "needle", "--limit", "0"]);
    assert!(r.success, "search --limit 0 should succeed: {}", r.stderr);
    assert!(
        !r.stdout.contains("needle here") && !r.stdout.contains("another needle"),
        "limit 0 must show no match content, stdout: {}",
        r.stdout
    );
}

// ---------------------------------------------------------------------------
// Deterministic order
// ---------------------------------------------------------------------------

#[test]
fn search_order_is_deterministic() {
    let root = fixture("deterministic");
    write("a.md", "needle a1\nneedle a2\n", &root);
    write("b.md", "needle b1\n", &root);
    write("c.md", "needle c1\nneedle c2\nneedle c3\n", &root);

    let first = run(&root, &["search", "needle"]);
    let second = run(&root, &["search", "needle"]);
    assert!(first.success && second.success);
    assert_eq!(
        first.stdout, second.stdout,
        "repeated searches must produce identical output"
    );
    // Files are visited in sorted order: a.md before b.md before c.md.
    let pos_a = first.stdout.find("needle a1").expect("a1 present");
    let pos_b = first.stdout.find("needle b1").expect("b1 present");
    let pos_c = first.stdout.find("needle c1").expect("c1 present");
    assert!(
        pos_a < pos_b && pos_b < pos_c,
        "matches must be file-sorted"
    );
}

// ---------------------------------------------------------------------------
// Normal search (no context) and Unicode are preserved
// ---------------------------------------------------------------------------

#[test]
fn normal_search_without_context_shows_only_match_line() {
    let root = fixture("no_context");
    write("a.md", five_line_note(), &root);

    let r = run(&root, &["search", "needle"]);
    assert!(r.success, "plain search should succeed: {}", r.stderr);
    assert!(
        r.stdout.contains("gamma needle"),
        "match line must be shown, stdout: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains("alpha") && !r.stdout.contains("epsilon"),
        "plain search must not show surrounding lines, stdout: {}",
        r.stdout
    );
}

#[test]
fn unicode_search_with_context_does_not_panic() {
    let root = fixture("unicode_ctx");
    write("a.md", "İstanbul\nneedle line\nAnkara\n", &root);

    let r = run(&root, &["search", "needle", "--context", "1"]);
    assert_ne!(r.code, Some(101), "must not panic, stderr: {}", r.stderr);
    assert!(r.success, "unicode + context should succeed: {}", r.stderr);
    assert!(
        r.stdout.contains("needle line"),
        "match must be shown, stdout: {}",
        r.stdout
    );
}
