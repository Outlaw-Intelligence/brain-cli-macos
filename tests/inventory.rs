// BRAIN-CLI-1850f72c R5 — `--json` for list, stats, and read.
//
// Contract under test:
//   - `list --json` emits {results:[{path}], count} with sorted vault-relative
//     paths. With `--sizes`, each result also carries `size_bytes` (exact file
//     size in bytes); without `--sizes`, `size_bytes` is absent. `--dir` is
//     preserved (filters the listing).
//   - `stats --json` emits {total_files, total_bytes, directories} and is
//     deterministic (identical across runs).
//   - `read --json` emits {path, content} with exact UTF-8 content including
//     the trailing newline, even with `-n` (numbers are a human-only
//     decoration; JSON content is never decorated).
//   - Shared guarded IO: sizes come from the same nofollow-any handle path as
//     content reads.
//   - Traversal and missing paths exit nonzero with a JSON error object.
//   - Both flag positions (`--json` before and after the subcommand).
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
        .join("inventory-fixtures")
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

/// A three-level vault: a.md at root, sub/b.md, sub/deep/c.md.
fn three_level_vault(name: &str) -> PathBuf {
    let root = fixture(name);
    write("a.md", "alpha\n", &root);
    write("sub/b.md", "beta beta\n", &root);
    write("sub/deep/c.md", "gamma\n", &root);
    root
}

// ---------------------------------------------------------------------------
// list --json
// ---------------------------------------------------------------------------

#[test]
fn list_json_shape_sorted_relative_paths() {
    let root = three_level_vault("list_shape");
    let r = run(&root, &["--json", "list"]);
    assert!(r.success, "list --json must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 3, "count must be 3: {}", r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results.len(), 3);
    let paths: Vec<&str> = results
        .iter()
        .map(|x| x["path"].as_str().unwrap())
        .collect();
    // Sorted vault-relative paths.
    let mut sorted = paths.clone();
    sorted.sort();
    assert_eq!(paths, sorted, "paths must be sorted: {paths:?}");
    assert_eq!(paths, vec!["a.md", "sub/b.md", "sub/deep/c.md"]);
    // Without --sizes, size_bytes must be absent.
    for x in results {
        assert!(
            x.get("size_bytes").is_none(),
            "size_bytes must be absent without --sizes: {x}"
        );
    }
}

#[test]
fn list_json_sizes_includes_exact_size_bytes() {
    let root = three_level_vault("list_sizes");
    let r = run(&root, &["list", "--sizes", "--json"]);
    assert!(r.success, "list --sizes --json must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 3);
    let results = v["results"].as_array().expect("results array");
    let expected = [
        ("a.md", "alpha\n".len()),
        ("sub/b.md", "beta beta\n".len()),
        ("sub/deep/c.md", "gamma\n".len()),
    ];
    for (path, size) in expected {
        let entry = results
            .iter()
            .find(|x| x["path"].as_str() == Some(path))
            .unwrap_or_else(|| panic!("missing {path} in {results:?}"));
        assert_eq!(
            entry["size_bytes"].as_u64(),
            Some(size as u64),
            "size_bytes for {path} must be exact"
        );
    }
}

#[test]
fn list_json_preserves_dir_filter() {
    let root = three_level_vault("list_dir");
    let r = run(&root, &["--json", "list", "--dir", "sub"]);
    assert!(r.success, "list --json --dir must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    let results = v["results"].as_array().expect("results array");
    let paths: Vec<&str> = results
        .iter()
        .map(|x| x["path"].as_str().unwrap())
        .collect();
    // Only files under sub/ (relative paths still vault-relative).
    assert_eq!(
        paths,
        vec!["sub/b.md", "sub/deep/c.md"],
        "dir filter: {paths:?}"
    );
    assert_eq!(v["count"], 2);
}

// ---------------------------------------------------------------------------
// stats --json
// ---------------------------------------------------------------------------

#[test]
fn stats_json_deterministic_and_exact() {
    let root = three_level_vault("stats_det");
    let r1 = run(&root, &["--json", "stats"]);
    assert!(r1.success, "stats --json must exit 0: {}", r1.stderr);
    let r2 = run(&root, &["stats", "--json"]);
    assert_eq!(r1.stdout, r2.stdout, "stats --json must be deterministic");
    let v = json(&r1.stdout);
    assert_eq!(v["total_files"], 3);
    let expected_bytes = ("alpha\n".len() + "beta beta\n".len() + "gamma\n".len()) as u64;
    assert_eq!(v["total_bytes"], expected_bytes);
    // Directories: root (""), sub, sub/deep -> 3 distinct directories.
    assert_eq!(v["directories"], 3, "directories count: {}", r1.stdout);
}

// ---------------------------------------------------------------------------
// read --json
// ---------------------------------------------------------------------------

#[test]
fn read_json_exact_content_including_newline() {
    let root = fixture("read_exact");
    let content = "line one\nline two\n12345\n";
    write("a.md", content, &root);
    let r = run(&root, &["--json", "read", "a.md"]);
    assert!(r.success, "read --json must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["path"], "a.md");
    assert_eq!(
        v["content"].as_str(),
        Some(content),
        "content must be exact UTF-8 including trailing newline"
    );
}

#[test]
fn read_json_numbers_flag_does_not_decorate_content() {
    let root = fixture("read_numbers");
    let content = "one\ntwo\nthree\n";
    write("a.md", content, &root);
    let r = run(&root, &["read", "a.md", "-n", "--json"]);
    assert!(r.success, "read -n --json must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["content"].as_str(),
        Some(content),
        "numbers are human-only; JSON content must stay exact"
    );
}

// ---------------------------------------------------------------------------
// flag positions and errors
// ---------------------------------------------------------------------------

#[test]
fn json_flag_works_before_and_after_subcommand() {
    let root = three_level_vault("flag_pos");
    for args in [
        vec!["--json", "list"],
        vec!["list", "--json"],
        vec!["--json", "stats"],
        vec!["stats", "--json"],
        vec!["--json", "read", "a.md"],
        vec!["read", "a.md", "--json"],
    ] {
        let r = run(&root, &args);
        assert!(r.success, "{args:?} must exit 0: {}", r.stderr);
        // stdout must parse as a single JSON object.
        assert!(
            json(&r.stdout).is_object(),
            "{args:?} must emit a JSON object"
        );
    }
}

#[test]
fn read_json_missing_file_is_nonzero_json_error() {
    let root = fixture("read_missing");
    write("a.md", "x\n", &root);
    let r = run(&root, &["--json", "read", "nope.md"]);
    assert!(!r.success, "missing file must exit nonzero");
    assert_ne!(r.code, Some(101), "must not panic: {}", r.stderr);
    let v = json(&r.stdout);
    assert!(
        v["error"].as_str().is_some(),
        "must emit JSON error: {}",
        r.stdout
    );
}

#[test]
fn traversal_is_nonzero_json_error() {
    let root = fixture("traversal");
    write("a.md", "x\n", &root);
    // read with a traversal path
    let r = run(&root, &["--json", "read", "../../etc/passwd"]);
    assert!(!r.success, "traversal read must exit nonzero");
    let v = json(&r.stdout);
    assert!(
        v["error"].as_str().is_some(),
        "traversal read JSON error: {}",
        r.stdout
    );
    // list --dir with a traversal path
    let r2 = run(&root, &["--json", "list", "--dir", "../.."]);
    assert!(!r2.success, "traversal list --dir must exit nonzero");
    let v2 = json(&r2.stdout);
    assert!(
        v2["error"].as_str().is_some(),
        "traversal list JSON error: {}",
        r2.stdout
    );
}

// ---------------------------------------------------------------------------
// human output unchanged
// ---------------------------------------------------------------------------

#[test]
fn human_output_unchanged() {
    let root = three_level_vault("human_parity");
    // list human: paths on stdout, count on stderr
    let r = run(&root, &["list"]);
    assert!(r.success);
    assert!(r.stdout.contains("a.md"), "list human stdout: {}", r.stdout);
    assert!(r.stdout.contains("sub/b.md"));
    assert!(
        r.stderr.contains("3 files"),
        "list human stderr: {}",
        r.stderr
    );
    // stats human
    let r = run(&root, &["stats"]);
    assert!(r.success);
    assert!(
        r.stdout.contains("Total files:"),
        "stats human: {}",
        r.stdout
    );
    assert!(r.stdout.contains("Total size:"));
    // read human: exact content, no decoration
    let r = run(&root, &["read", "a.md"]);
    assert!(r.success);
    assert_eq!(r.stdout, "alpha\n", "read human must print exact content");
}
