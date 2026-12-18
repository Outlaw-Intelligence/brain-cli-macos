// BRAIN-CLI-1850f72c Pre6 — `--json` for frontmatter.
//
// Contract under test:
//   - `frontmatter --json` emits {path, present, raw}.
//   - `raw` is the exact UTF-8 YAML between standalone `---` lines,
//     including internal and trailing line endings. It is raw text, not
//     parsed YAML.
//   - Absent frontmatter: present=false, raw=null.
//   - Empty frontmatter (`---\n---`): present=true, raw="".
//   - The opening `---` must be the first line, optionally preceded by a
//     UTF-8 BOM. CRLF line endings are supported. The closing `---` may be
//     at EOF. An indented `---` is not a delimiter.
//   - Unclosed frontmatter exits nonzero with a JSON error and leaks no body.
//   - Both flag positions; vault-relative path; existing guarded IO.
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
        .join("frontmatter-fixtures")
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

// ---------------------------------------------------------------------------
// present / absent / empty
// ---------------------------------------------------------------------------

#[test]
fn frontmatter_json_present_raw_exact() {
    let root = fixture("fm_present");
    let yaml = "title: Test\ntags: [a, b]\n";
    write("a.md", &format!("---\n{yaml}---\n# Body\n"), &root);
    let r = run(&root, &["--json", "frontmatter", "a.md"]);
    assert!(r.success, "frontmatter --json must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["path"], "a.md");
    assert_eq!(v["present"], true);
    assert_eq!(
        v["raw"].as_str(),
        Some(yaml),
        "raw must be exact YAML including trailing line ending"
    );
}

#[test]
fn frontmatter_json_absent_is_false_null() {
    let root = fixture("fm_absent");
    write("a.md", "# Title\nbody text\n", &root);
    let r = run(&root, &["--json", "frontmatter", "a.md"]);
    assert!(r.success, "absent frontmatter must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["path"], "a.md");
    assert_eq!(v["present"], false);
    assert!(
        v["raw"].is_null(),
        "raw must be null when absent: {}",
        r.stdout
    );
}

#[test]
fn frontmatter_json_empty_is_true_empty_string() {
    let root = fixture("fm_empty");
    write("a.md", "---\n---\nbody\n", &root);
    let r = run(&root, &["--json", "frontmatter", "a.md"]);
    assert!(r.success, "empty frontmatter must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["present"], true);
    assert_eq!(
        v["raw"].as_str(),
        Some(""),
        "empty frontmatter raw must be empty string"
    );
}

// ---------------------------------------------------------------------------
// BOM, CRLF, closing at EOF, indented delimiter
// ---------------------------------------------------------------------------

#[test]
fn frontmatter_json_bom_opening_supported() {
    let root = fixture("fm_bom");
    // UTF-8 BOM followed by frontmatter.
    write("a.md", "\u{FEFF}---\ntitle: Bom\n---\nbody\n", &root);
    let r = run(&root, &["--json", "frontmatter", "a.md"]);
    assert!(r.success, "BOM frontmatter must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["present"], true,
        "BOM opening must be detected: {}",
        r.stdout
    );
    assert_eq!(v["raw"].as_str(), Some("title: Bom\n"), "raw excludes BOM");
}

#[test]
fn frontmatter_json_crlf_preserved() {
    let root = fixture("fm_crlf");
    write("a.md", "---\r\ntitle: Crlf\r\n---\r\nbody\r\n", &root);
    let r = run(&root, &["--json", "frontmatter", "a.md"]);
    assert!(r.success, "CRLF frontmatter must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["present"], true);
    assert_eq!(
        v["raw"].as_str(),
        Some("title: Crlf\r\n"),
        "raw must preserve CRLF line endings exactly"
    );
}

#[test]
fn frontmatter_json_closing_at_eof() {
    let root = fixture("fm_eof");
    // Closing --- is the last line, no trailing newline.
    write("a.md", "---\ntitle: Eof\n---", &root);
    let r = run(&root, &["--json", "frontmatter", "a.md"]);
    assert!(r.success, "closing at EOF must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["present"], true,
        "closing at EOF must be detected: {}",
        r.stdout
    );
    assert_eq!(v["raw"].as_str(), Some("title: Eof\n"));
}

#[test]
fn frontmatter_json_indented_delimiter_is_not_closing() {
    let root = fixture("fm_indented");
    // The indented --- is YAML content, not a closing delimiter.
    write("a.md", "---\na: 1\n  ---\nb: 2\n---\nbody\n", &root);
    let r = run(&root, &["--json", "frontmatter", "a.md"]);
    assert!(r.success, "indented delimiter must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["present"], true);
    assert_eq!(
        v["raw"].as_str(),
        Some("a: 1\n  ---\nb: 2\n"),
        "indented --- must not close the block"
    );
}

// ---------------------------------------------------------------------------
// errors
// ---------------------------------------------------------------------------

#[test]
fn frontmatter_json_unclosed_is_error_no_body_leak() {
    let root = fixture("fm_unclosed");
    let secret = "SUPER_SECRET_BODY_MARKER";
    write("a.md", &format!("---\na: 1\n{secret}\n"), &root);
    let r = run(&root, &["--json", "frontmatter", "a.md"]);
    assert!(!r.success, "unclosed frontmatter must exit nonzero");
    assert_ne!(r.code, Some(101), "must not panic: {}", r.stderr);
    let v = json(&r.stdout);
    assert!(
        v["error"].as_str().is_some(),
        "must emit JSON error: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains(secret),
        "error must not leak body content: {}",
        r.stdout
    );
}

#[test]
fn frontmatter_json_missing_file_is_error() {
    let root = fixture("fm_missing");
    write("a.md", "x\n", &root);
    let r = run(&root, &["--json", "frontmatter", "nope.md"]);
    assert!(!r.success, "missing file must exit nonzero");
    assert_ne!(r.code, Some(101), "must not panic: {}", r.stderr);
    let v = json(&r.stdout);
    assert!(
        v["error"].as_str().is_some(),
        "must emit JSON error: {}",
        r.stdout
    );
}

// ---------------------------------------------------------------------------
// flag positions and relative path
// ---------------------------------------------------------------------------

#[test]
fn frontmatter_json_both_flag_positions() {
    let root = fixture("fm_flagpos");
    write("a.md", "---\ntitle: X\n---\nbody\n", &root);
    for args in [
        vec!["--json", "frontmatter", "a.md"],
        vec!["frontmatter", "a.md", "--json"],
    ] {
        let r = run(&root, &args);
        assert!(r.success, "{args:?} must exit 0: {}", r.stderr);
        let v = json(&r.stdout);
        assert_eq!(v["present"], true, "{args:?}: {}", r.stdout);
    }
}

#[test]
fn frontmatter_json_relative_path() {
    let root = fixture("fm_relpath");
    write("sub/deep/note.md", "---\ntitle: Deep\n---\nbody\n", &root);
    let r = run(&root, &["--json", "frontmatter", "sub/deep/note.md"]);
    assert!(r.success, "nested path must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["path"], "sub/deep/note.md", "path must be vault-relative");
    assert_eq!(v["present"], true);
}

// ---------------------------------------------------------------------------
// human output unchanged
// ---------------------------------------------------------------------------

#[test]
fn frontmatter_human_unchanged() {
    let root = fixture("fm_human");
    write("a.md", "---\ntitle: Human\ntag: demo\n---\nbody\n", &root);
    let r = run(&root, &["frontmatter", "a.md"]);
    assert!(r.success);
    assert!(
        r.stdout.contains("Frontmatter for a.md:"),
        "human header unchanged: {}",
        r.stdout
    );
    assert!(
        r.stdout.contains("title: Human"),
        "human key output: {}",
        r.stdout
    );
    assert!(
        r.stdout.contains("tag: demo"),
        "human key output: {}",
        r.stdout
    );
    // Absent frontmatter human path.
    write("b.md", "no frontmatter here\n", &root);
    let r = run(&root, &["frontmatter", "b.md"]);
    assert!(r.success);
    assert!(
        r.stdout.contains("No frontmatter found in b.md"),
        "human absent output: {}",
        r.stdout
    );
}

// ---------------------------------------------------------------------------
// Fix6 regressions — human path must share the strict Pre6 extractor.
//
// R5 Security/COO finding: an unclosed `---` followed by body lines made the
// human frontmatter command parse and print the body, exiting zero. The human
// path must now reject unclosed frontmatter nonzero without echoing the note,
// and must honour BOM / CRLF / closing-at-EOF / indented-delimiter rules.
// ---------------------------------------------------------------------------

#[test]
fn frontmatter_human_unclosed_is_error_no_body_leak() {
    let root = fixture("fm_human_unclosed");
    let secret = "PRIVATE_FIXTURE";
    // Unclosed frontmatter: opening --- then body lines, no closing ---.
    write(
        "a.md",
        &format!("---\ntitle: sample\nbody: {secret}\n"),
        &root,
    );
    let r = run(&root, &["frontmatter", "a.md"]);
    assert!(
        !r.success,
        "human unclosed frontmatter must exit nonzero, got success: {}",
        r.stdout
    );
    assert_ne!(r.code, Some(101), "must not panic: {}", r.stderr);
    assert!(
        !r.stdout.contains(secret) && !r.stderr.contains(secret),
        "human unclosed frontmatter must not echo body: stdout={} stderr={}",
        r.stdout,
        r.stderr
    );
    assert!(
        !r.stdout.contains("title: sample"),
        "human unclosed frontmatter must not echo frontmatter keys: {}",
        r.stdout
    );
}

#[test]
fn frontmatter_human_bom_opening_supported() {
    let root = fixture("fm_human_bom");
    // UTF-8 BOM before the opening delimiter must still be detected.
    write("a.md", "\u{FEFF}---\ntitle: Bom\n---\nbody\n", &root);
    let r = run(&root, &["frontmatter", "a.md"]);
    assert!(r.success, "human BOM frontmatter must exit 0: {}", r.stderr);
    assert!(
        r.stdout.contains("Frontmatter for a.md:"),
        "BOM frontmatter must be detected in human path: {}",
        r.stdout
    );
    assert!(
        r.stdout.contains("title: Bom"),
        "BOM frontmatter key must print: {}",
        r.stdout
    );
}

#[test]
fn frontmatter_human_indented_delimiter_not_closing() {
    let root = fixture("fm_human_indented");
    // The indented --- is YAML content, not a closing delimiter, so both
    // keys must print (the lenient trim-based parser stopped at it).
    write("a.md", "---\na: 1\n  ---\nb: 2\n---\nbody\n", &root);
    let r = run(&root, &["frontmatter", "a.md"]);
    assert!(r.success, "indented delimiter must exit 0: {}", r.stderr);
    assert!(
        r.stdout.contains("a: 1"),
        "first key must print: {}",
        r.stdout
    );
    assert!(
        r.stdout.contains("b: 2"),
        "indented --- must not close the block; second key must print: {}",
        r.stdout
    );
}

#[test]
fn frontmatter_human_crlf_and_eof_valid() {
    let root = fixture("fm_human_crlf_eof");
    // CRLF line endings and a closing --- at EOF (no trailing newline).
    write("a.md", "---\r\ntitle: Crlf\r\n---", &root);
    let r = run(&root, &["frontmatter", "a.md"]);
    assert!(
        r.success,
        "human CRLF/EOF frontmatter must exit 0: {}",
        r.stderr
    );
    assert!(
        r.stdout.contains("title: Crlf"),
        "CRLF/EOF frontmatter key must print: {}",
        r.stdout
    );
}
