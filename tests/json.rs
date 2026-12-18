// BRAIN-CLI-1850f72c R1 — global `--json` machine-readable search output.
//
// Contract under test:
//   - `brain --json search <query>` emits a single JSON document on stdout
//     with: query, count (total matches found), truncated (accurate: true
//     only when more matches exist than the limit allows), and results[]
//     where each result carries vault-relative path, 1-based line number,
//     trimmed match text, and bounded context (null without --context).
//   - No terminal decorations, colors, or progress output in JSON mode.
//   - Zero matches are deterministic: valid JSON, count 0, empty results,
//     truncated false, exit 0.
//   - Errors exit nonzero and emit a JSON error object on stdout.
//   - Human (non-JSON) output is unchanged.
//
// Fixtures are fresh, unique, non-destructive directories under target/
// (no deletion), mirroring the search suite's convention.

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
        .join("json-fixtures")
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

/// Parse stdout as JSON, failing the test with the raw output on error.
fn json(stdout: &str) -> serde_json::Value {
    serde_json::from_str(stdout).unwrap_or_else(|e| {
        panic!("stdout is not valid JSON ({e}): {stdout:?}");
    })
}

/// A five-line note with the needle on the middle line (line 3).
fn five_line_note() -> &'static str {
    "alpha\nbeta\ngamma needle\ndelta\nepsilon\n"
}

// ---------------------------------------------------------------------------
// Basic shape: path, line, text, count, truncated
// ---------------------------------------------------------------------------

#[test]
fn json_search_emits_path_line_text_count() {
    let root = fixture("basic");
    write("a.md", five_line_note(), &root);

    let r = run(&root, &["--json", "search", "needle"]);
    assert!(r.success, "json search should succeed: {}", r.stderr);

    let v = json(&r.stdout);
    assert_eq!(v["query"], "needle", "query echoed: {}", r.stdout);
    assert_eq!(v["count"], 1, "exactly one match: {}", r.stdout);
    assert_eq!(v["truncated"], false, "not truncated: {}", r.stdout);

    let results = v["results"].as_array().expect("results array");
    assert_eq!(results.len(), 1, "one result: {}", r.stdout);
    let m = &results[0];
    assert_eq!(m["path"], "a.md", "vault-relative path: {}", r.stdout);
    assert_eq!(m["line"], 3, "1-based line number: {}", r.stdout);
    assert_eq!(
        m["text"], "gamma needle",
        "trimmed match text: {}",
        r.stdout
    );
    assert!(
        m.get("context").is_some_and(|c| c.is_null()),
        "context is null without --context: {}",
        r.stdout
    );
}

#[test]
fn json_search_nested_path_is_vault_relative() {
    let root = fixture("nested");
    write("Operations/INDEX.md", "see needle here\n", &root);

    let r = run(&root, &["--json", "search", "needle"]);
    assert!(r.success, "{}", r.stderr);
    let v = json(&r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["path"], "Operations/INDEX.md");
    assert_eq!(results[0]["line"], 1);
    assert_eq!(results[0]["text"], "see needle here");
}

// ---------------------------------------------------------------------------
// Bounded context
// ---------------------------------------------------------------------------

#[test]
fn json_context_is_bounded_and_numbered() {
    let root = fixture("ctx");
    write("a.md", five_line_note(), &root);

    let r = run(&root, &["--json", "search", "needle", "--context", "2"]);
    assert!(r.success, "{}", r.stderr);
    let v = json(&r.stdout);
    let results = v["results"].as_array().expect("results array");
    let ctx = &results[0]["context"];
    assert!(
        !ctx.is_null(),
        "context present with --context: {}",
        r.stdout
    );

    let before = ctx["before"].as_array().expect("before array");
    let after = ctx["after"].as_array().expect("after array");
    // Match on line 3, context 2 => lines 1..=5, match excluded from windows.
    assert_eq!(before.len(), 2, "two lines before: {}", r.stdout);
    assert_eq!(after.len(), 2, "two lines after: {}", r.stdout);
    assert_eq!(before[0]["line"], 1);
    assert_eq!(before[0]["text"], "alpha");
    assert_eq!(before[1]["line"], 2);
    assert_eq!(before[1]["text"], "beta");
    assert_eq!(after[0]["line"], 4);
    assert_eq!(after[0]["text"], "delta");
    assert_eq!(after[1]["line"], 5);
    assert_eq!(after[1]["text"], "epsilon");
}

#[test]
fn json_context_clips_at_file_boundaries() {
    let root = fixture("ctx_clip");
    // Needle on the FIRST line; context 1 must not invent a line above.
    write("a.md", "needle first\nsecond\nthird\n", &root);

    let r = run(&root, &["--json", "search", "needle", "--context", "1"]);
    assert!(r.success, "{}", r.stderr);
    let v = json(&r.stdout);
    let results = v["results"].as_array().expect("results array");
    let ctx = &results[0]["context"];
    assert!(
        ctx["before"].as_array().expect("before").is_empty(),
        "no lines above file start: {}",
        r.stdout
    );
    assert_eq!(ctx["after"].as_array().expect("after").len(), 1);
    assert_eq!(ctx["after"][0]["line"], 2);
}

#[test]
fn json_bare_context_means_one() {
    let root = fixture("ctx_bare");
    write("a.md", five_line_note(), &root);

    let bare = run(&root, &["--json", "search", "needle", "--context"]);
    let explicit = run(&root, &["--json", "search", "needle", "--context", "1"]);
    assert!(
        bare.success && explicit.success,
        "{} {}",
        bare.stderr,
        explicit.stderr
    );
    assert_eq!(
        bare.stdout, explicit.stdout,
        "bare --context must behave exactly like --context 1 in JSON mode"
    );
}

// ---------------------------------------------------------------------------
// Count and accurate truncated flag
// ---------------------------------------------------------------------------

#[test]
fn json_count_is_total_and_truncated_accurate() {
    let root = fixture("trunc");
    write("a.md", "needle one\nneedle two\n", &root);
    write("b.md", "needle three\nneedle four\n", &root);

    // 4 matches exist; limit 3 => count 4, truncated true, 3 results.
    let r = run(&root, &["--json", "search", "needle", "--limit", "3"]);
    assert!(r.success, "{}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 4,
        "count is the total matches found: {}",
        r.stdout
    );
    assert_eq!(
        v["truncated"], true,
        "truncated when more exist: {}",
        r.stdout
    );
    assert_eq!(v["results"].as_array().expect("results").len(), 3);

    // Exactly limit matches => truncated false (accuracy both ways).
    let r2 = run(&root, &["--json", "search", "needle", "--limit", "4"]);
    assert!(r2.success, "{}", r2.stderr);
    let v2 = json(&r2.stdout);
    assert_eq!(v2["count"], 4);
    assert_eq!(
        v2["truncated"], false,
        "exactly limit is not truncated: {}",
        r2.stdout
    );
    assert_eq!(v2["results"].as_array().expect("results").len(), 4);
}

#[test]
fn json_truncated_respects_tag_filter() {
    let root = fixture("trunc_tag");
    write("a.md", "---\ntags: active\n---\nneedle a\n", &root);
    write("b.md", "---\ntags: draft\n---\nneedle b\n", &root);

    // Only the tagged file counts; limit 1 => count 1, truncated false.
    let r = run(
        &root,
        &[
            "--json", "search", "needle", "--tag", "active", "--limit", "1",
        ],
    );
    assert!(r.success, "{}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "tag filter applied to count: {}", r.stdout);
    assert_eq!(
        v["truncated"], false,
        "no untagged matches leak in: {}",
        r.stdout
    );
    let results = v["results"].as_array().expect("results");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["path"], "a.md");
}

// ---------------------------------------------------------------------------
// Deterministic zero matches
// ---------------------------------------------------------------------------

#[test]
fn json_zero_matches_is_deterministic() {
    let root = fixture("zero");
    write("a.md", "alpha\nbeta\n", &root);
    write("b.md", "gamma\n", &root);

    let first = run(&root, &["--json", "search", "zzz-no-such-needle"]);
    let second = run(&root, &["--json", "search", "zzz-no-such-needle"]);
    assert!(first.success, "zero matches must exit 0: {}", first.stderr);
    assert_eq!(
        second.stdout, first.stdout,
        "zero-match output is deterministic"
    );

    let v = json(&first.stdout);
    assert_eq!(v["count"], 0);
    assert_eq!(v["truncated"], false);
    assert_eq!(v["results"].as_array().expect("results").len(), 0);
}

// ---------------------------------------------------------------------------
// No terminal decorations or progress in JSON mode
// ---------------------------------------------------------------------------

#[test]
fn json_stdout_has_no_decorations_or_progress() {
    let root = fixture("clean");
    write("a.md", five_line_note(), &root);

    let r = run(&root, &["--json", "search", "needle"]);
    assert!(r.success, "{}", r.stderr);

    // stdout must be pure JSON: no ANSI escapes, no spinner/bar characters,
    // no check/cross marks, no "files" progress text.
    assert!(
        !r.stdout.contains('\u{1b}'),
        "no ANSI escapes in JSON stdout"
    );
    for deco in ["✓", "✗", "⚠", "…", "#>", "files"] {
        assert!(
            !r.stdout.contains(deco),
            "decoration {deco:?} must not appear in JSON stdout: {}",
            r.stdout
        );
    }
    // Progress bar lives on stderr; JSON mode must not emit it there either.
    assert!(
        !r.stderr.contains("files") && !r.stderr.contains('\u{1b}'),
        "no progress output on stderr in JSON mode: {:?}",
        r.stderr
    );
    // And stdout must parse as exactly one JSON document (already proven by
    // json()), but double-check there is no trailing junk beyond whitespace.
    let trimmed = r.stdout.trim_end();
    assert!(trimmed.ends_with('}'), "stdout ends with the JSON object");
}

// ---------------------------------------------------------------------------
// Errors exit nonzero with a JSON error object
// ---------------------------------------------------------------------------

#[test]
fn json_error_exits_nonzero_with_json_error() {
    let root = fixture("err");
    write("a.md", "needle\n", &root);

    // Missing vault => nonzero exit, JSON error on stdout, no panic.
    let missing = root.join("does-not-exist");
    let r = run(&missing, &["--json", "search", "needle"]);
    assert!(!r.success, "missing vault must fail nonzero");
    assert_ne!(r.code, Some(101), "must not panic: {}", r.stderr);
    let v = json(&r.stdout);
    assert!(v["error"].is_string(), "JSON error object: {}", r.stdout);
    assert!(
        v.get("results").is_none(),
        "no results on error: {}",
        r.stdout
    );
}

#[test]
fn json_error_bad_dir_exits_nonzero() {
    let root = fixture("err_dir");
    write("a.md", "needle\n", &root);

    let r = run(&root, &["--json", "search", "needle", "--dir", "../escape"]);
    assert!(!r.success, "traversal dir must fail nonzero");
    assert_ne!(r.code, Some(101), "must not panic: {}", r.stderr);
    let v = json(&r.stdout);
    assert!(v["error"].is_string(), "JSON error object: {}", r.stdout);
}

// ---------------------------------------------------------------------------
// Human output preserved
// ---------------------------------------------------------------------------

#[test]
fn human_search_output_unchanged_without_json_flag() {
    let root = fixture("human");
    write("a.md", five_line_note(), &root);

    let r = run(&root, &["search", "needle"]);
    assert!(r.success, "{}", r.stderr);
    // Human output keeps its decorations and summary line.
    assert!(
        r.stdout.contains("gamma needle"),
        "match shown: {}",
        r.stdout
    );
    assert!(
        r.stderr.contains("1 matches"),
        "human summary on stderr: {}",
        r.stderr
    );
    // stdout must NOT be JSON.
    assert!(
        serde_json::from_str::<serde_json::Value>(&r.stdout).is_err(),
        "human stdout is not JSON: {}",
        r.stdout
    );
}

#[test]
fn json_flag_is_global_before_subcommand() {
    let root = fixture("global");
    write("a.md", "needle\n", &root);

    // --json before the subcommand (global flag position).
    let r = run(&root, &["--json", "search", "needle"]);
    assert!(r.success, "{}", r.stderr);
    assert!(json(&r.stdout)["results"].is_array());

    // --json after the subcommand must also work (clap global args).
    let r2 = run(&root, &["search", "needle", "--json"]);
    assert!(r2.success, "--json after subcommand: {}", r2.stderr);
    assert!(json(&r2.stdout)["results"].is_array());
}

// ---------------------------------------------------------------------------
// Fix1: maximum context value must not lose the matched line (saturation)
// ---------------------------------------------------------------------------

#[test]
fn json_context_max_value_returns_complete_file() {
    let root = fixture("ctx_max");
    write("a.md", five_line_note(), &root);

    // usize::MAX context: both window bounds must saturate, so the complete
    // small file is returned and the matched line is never lost.
    let r = run(
        &root,
        &[
            "--json",
            "search",
            "needle",
            "--context",
            "18446744073709551615",
        ],
    );
    assert!(
        r.success,
        "max context must not panic or fail: {}",
        r.stderr
    );
    let v = json(&r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results.len(), 1);
    let m = &results[0];
    assert_eq!(m["line"], 3, "matched line reported: {}", r.stdout);
    assert_eq!(
        m["text"], "gamma needle",
        "matched line not lost: {}",
        r.stdout
    );

    let ctx = &m["context"];
    let before = ctx["before"].as_array().expect("before array");
    let after = ctx["after"].as_array().expect("after array");
    // Whole 5-line file: lines 1-2 before, lines 4-5 after.
    assert_eq!(before.len(), 2, "complete file before window: {}", r.stdout);
    assert_eq!(after.len(), 2, "complete file after window: {}", r.stdout);
    assert_eq!(before[0]["text"], "alpha");
    assert_eq!(before[1]["text"], "beta");
    assert_eq!(after[0]["text"], "delta");
    assert_eq!(after[1]["text"], "epsilon");
}

// ---------------------------------------------------------------------------
// Fix1/Pre6: frontmatter now has positive JSON coverage in tests/frontmatter.rs;
// this test asserts the missing-file error path for `--json frontmatter`.
// ---------------------------------------------------------------------------

#[test]
fn json_frontmatter_missing_file_is_error() {
    let root = fixture("json_frontmatter_missing");
    write("a.md", "needle\n", &root);

    let args = vec!["--json", "frontmatter", "nope.md"];
    let r = run(&root, &args);
    assert!(
        !r.success,
        "--json {:?} must exit nonzero, got success",
        &args[1..]
    );
    assert_ne!(r.code, Some(101), "must not panic: {}", r.stderr);
    let v = json(&r.stdout);
    assert!(
        v["error"].is_string(),
        "--json {:?} must emit JSON error object, got: {}",
        &args[1..],
        r.stdout
    );
}
