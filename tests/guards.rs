// BRAIN-CLI-1850f72c Fix1 — guard regressions.
//
// Covers:
//   - Context saturation: `--context 18446744073709551615` (usize::MAX) must
//     saturate both window bounds in HUMAN mode too, returning the complete
//     small file with the matched line intact (the JSON twin lives in
//     tests/json.rs).
//   - Guarded content reads: vault content is opened with O_NOFOLLOW_ANY +
//     O_NONBLOCK and read from the same handle. CLI-level regressions: a
//     symlinked intermediate component is rejected nonzero (no content leak),
//     in both human and JSON modes, while normal notes read fine.
//
// Fixtures are fresh, unique, non-destructive directories under target/
// (no deletion), mirroring the other suites' convention.

use std::fs;
use std::os::unix::fs::symlink;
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
        .join("guard-fixtures")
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
// Context saturation in human mode
// ---------------------------------------------------------------------------

#[test]
fn human_context_max_value_returns_complete_file() {
    let root = fixture("human_ctx_max");
    write("a.md", five_line_note(), &root);

    let r = run(
        &root,
        &["search", "needle", "--context", "18446744073709551615"],
    );
    assert!(
        r.success,
        "max context must not panic or fail: {}",
        r.stderr
    );
    // The complete small file is shown, matched line included.
    for expected in ["alpha", "beta", "gamma needle", "delta", "epsilon"] {
        assert!(
            r.stdout.contains(expected),
            "max context must show {expected:?}, stdout: {}",
            r.stdout
        );
    }
    // The matched line itself must be present and marked as the match.
    assert!(
        r.stdout.contains("gamma needle"),
        "matched line must not be lost, stdout: {}",
        r.stdout
    );
}

// ---------------------------------------------------------------------------
// Guarded reads: symlinked intermediate component rejected, normal note fine
// ---------------------------------------------------------------------------

#[test]
fn read_through_symlinked_intermediate_component_fails() {
    let root = fixture("symlink_intermediate");
    // Real directory with a note, plus a symlink pointing at it.
    write("real/note.md", "guarded secret content\n", &root);
    symlink(root.join("real"), root.join("link")).expect("symlink");

    let r = run(&root, &["read", "link/note.md"]);
    assert!(
        !r.success,
        "read through symlinked intermediate component must fail nonzero"
    );
    assert_ne!(r.code, Some(101), "must not panic: {}", r.stderr);
    assert!(
        !r.stdout.contains("guarded secret content"),
        "must not leak content through symlink: {}",
        r.stdout
    );
}

#[test]
fn json_read_through_symlinked_intermediate_fails_with_json_error() {
    let root = fixture("symlink_intermediate_json");
    write("real/note.md", "guarded secret content\n", &root);
    symlink(root.join("real"), root.join("link")).expect("symlink");

    let r = run(&root, &["--json", "read", "link/note.md"]);
    assert!(
        !r.success,
        "json read through symlinked intermediate must fail nonzero"
    );
    assert_ne!(r.code, Some(101), "must not panic: {}", r.stderr);
    let v: serde_json::Value = serde_json::from_str(&r.stdout)
        .unwrap_or_else(|e| panic!("stdout must be JSON ({e}): {:?}", r.stdout));
    assert!(v["error"].is_string(), "JSON error object: {}", r.stdout);
    assert!(
        !r.stdout.contains("guarded secret content"),
        "must not leak content: {}",
        r.stdout
    );
}

#[test]
fn search_skips_symlinked_directory_content() {
    let root = fixture("symlink_search");
    write("real/note.md", "needle inside real\n", &root);
    // A symlinked directory must never contribute matches (walkdir prunes it;
    // the guarded open is the second line of defense).
    symlink(root.join("real"), root.join("link")).expect("symlink");

    let r = run(&root, &["--json", "search", "needle"]);
    assert!(r.success, "{}", r.stderr);
    let v: serde_json::Value = serde_json::from_str(&r.stdout).expect("JSON");
    let results = v["results"].as_array().expect("results");
    // The real file matches exactly once; the symlinked path must not appear.
    assert_eq!(results.len(), 1, "only the real file matches: {}", r.stdout);
    assert_eq!(results[0]["path"], "real/note.md");
    for m in results {
        let p = m["path"].as_str().expect("path string");
        assert!(
            !p.starts_with("link"),
            "symlinked path must not appear: {p}"
        );
    }
}

#[test]
fn normal_note_reads_via_guarded_path() {
    let root = fixture("normal_note");
    write("sub/note.md", "plain guarded read\n", &root);

    // Human read still works through the guarded open.
    let r = run(&root, &["read", "sub/note.md"]);
    assert!(r.success, "normal read must succeed: {}", r.stderr);
    assert_eq!(r.stdout, "plain guarded read\n");

    // JSON search still finds it.
    let rj = run(&root, &["--json", "search", "guarded"]);
    assert!(rj.success, "{}", rj.stderr);
    let v: serde_json::Value = serde_json::from_str(&rj.stdout).expect("JSON");
    assert_eq!(v["count"], 1);
    assert_eq!(v["results"][0]["path"], "sub/note.md");
}
