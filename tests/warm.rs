// BRAIN-CLI-1850f72c Frame13 — find-batch error contract + Unicode parity.
//
// Frame13 RED (CTO + Security): a failing query in the middle of a batch
// ("alpha", "!!!", "bravo") used to emit only alpha's result plus a plain
// stderr message. The contract now is: exactly one safe JSON error object
// on stdout for the failing query, flush, then exit nonzero without
// processing later lines — never echoing the query, file contents, or
// vault paths.
//
// Fixtures are fresh, unique, non-destructive directories under target/
// (no deletion), mirroring the unicode suite's convention.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

fn bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_brain"))
}

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Create a fresh, unique, non-destructive fixture directory under target/.
fn fixture(name: &str) -> PathBuf {
    let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("warm-fixtures")
        .join(format!("{name}-{}-{seq}", std::process::id()));
    fs::create_dir_all(&root).expect("create fixture dir");
    root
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

/// Run brain with `stdin_text` piped to stdin (find-batch reads queries
/// from stdin, one per line).
fn run_stdin(vault: &Path, args: &[&str], stdin_text: &str) -> Run {
    let mut child = Command::new(bin())
        .arg("--vault")
        .arg(vault)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn brain");
    {
        let mut sin = child.stdin.take().expect("stdin pipe");
        sin.write_all(stdin_text.as_bytes()).expect("write stdin");
    }
    let out = child.wait_with_output().expect("wait brain");
    Run {
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        code: out.status.code(),
        success: out.status.success(),
    }
}

// ---------------------------------------------------------------------------
// Frame13: failing query emits one safe JSON error object and stops the batch
// ---------------------------------------------------------------------------

#[test]
fn frame13_failing_query_emits_json_error_and_stops_batch() {
    let root = fixture("frame13_error");
    write("notes/alpha.md", "# Alpha\n\nThe alpha note.\n", &root);
    write("notes/bravo.md", "# Bravo\n\nThe bravo note.\n", &root);

    // RED scenario: alpha (ok), !!! (fails: no alphanumeric), bravo (never run).
    let r = run_stdin(&root, &["--json", "find-batch"], "alpha\n!!!\nbravo\n");

    // Fail closed: nonzero exit.
    assert_eq!(r.code, Some(1), "must exit 1, stderr: {}", r.stderr);

    let lines: Vec<&str> = r.stdout.lines().collect();
    // Exactly two responses: alpha's result, then one JSON error object.
    assert_eq!(
        lines.len(),
        2,
        "expected 2 stdout lines (result + error), got: {:?}",
        lines
    );

    // Line 1: alpha's find JSON.
    let first: serde_json::Value = serde_json::from_str(lines[0]).expect("line 1 is JSON");
    assert_eq!(
        first["count"],
        serde_json::json!(1),
        "alpha should match once"
    );
    assert!(
        first["results"][0]["path"]
            .as_str()
            .unwrap_or("")
            .contains("alpha"),
        "alpha result should reference the alpha note"
    );

    // Line 2: one safe JSON error object.
    let err: serde_json::Value = serde_json::from_str(lines[1]).expect("line 2 is JSON");
    assert!(
        err.get("error").and_then(|e| e.as_str()).is_some(),
        "error object must carry an error string: {err}"
    );

    // bravo was never processed: no result for it anywhere in stdout.
    assert!(
        !r.stdout.contains("bravo"),
        "bravo must not be processed after the failure, stdout: {}",
        r.stdout
    );

    // Safety: the error must not echo the failing query, file contents,
    // or vault paths.
    assert!(
        !r.stdout.contains("!!!"),
        "failing query must not be echoed, stdout: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains(root.to_str().unwrap()),
        "vault path must not be echoed, stdout: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains("alpha note") && !r.stdout.contains("bravo note"),
        "file contents must not be echoed, stdout: {}",
        r.stdout
    );

    // The error is reported exactly once, on stdout — no plain stderr.
    assert!(
        r.stderr.is_empty(),
        "stderr must be empty, got: {}",
        r.stderr
    );
}

#[test]
fn frame13_first_line_failure_emits_only_error_object() {
    let root = fixture("frame13_first");
    write("notes/alpha.md", "# Alpha\n\nThe alpha note.\n", &root);

    // A failure on the very first line: only the error object, exit 1.
    let r = run_stdin(&root, &["--json", "find-batch"], "!!!\nalpha\n");
    assert_eq!(r.code, Some(1), "must exit 1, stderr: {}", r.stderr);
    let lines: Vec<&str> = r.stdout.lines().collect();
    assert_eq!(
        lines.len(),
        1,
        "expected only the error object, got: {:?}",
        lines
    );
    let err: serde_json::Value = serde_json::from_str(lines[0]).expect("JSON");
    assert!(err.get("error").and_then(|e| e.as_str()).is_some());
    assert!(
        !r.stdout.contains("alpha"),
        "later lines must not be processed"
    );
    assert!(
        r.stderr.is_empty(),
        "stderr must be empty, got: {}",
        r.stderr
    );
}

// ---------------------------------------------------------------------------
// Unicode batch parity: cached batch output is byte-identical to plain find
// ---------------------------------------------------------------------------

#[test]
fn unicode_batch_matches_individual_find() {
    let root = fixture("unicode_parity");
    write(
        "notes/cjk.md",
        "# 中文标题\n\n这是一篇关于搜索的中文笔记。\n",
        &root,
    );
    write(
        "notes/turkish.md",
        "# İstanbul\n\nThe Turkish capital İ is special.\n",
        &root,
    );
    write("notes/cafe.md", "# Café\n\nUn café au lait.\n", &root);

    let queries = ["中文", "İstanbul", "café"];

    // Batch: one process, warm cache across queries.
    let stdin_text = format!("{}\n", queries.join("\n"));
    let batch = run_stdin(&root, &["--json", "find-batch"], &stdin_text);
    assert!(
        batch.success,
        "batch must succeed, stderr: {}",
        batch.stderr
    );
    let batch_lines: Vec<&str> = batch.stdout.lines().collect();
    assert_eq!(batch_lines.len(), queries.len(), "one response per query");

    // Parity: each batch line is byte-identical to the individual find JSON.
    for (q, line) in queries.iter().zip(batch_lines.iter()) {
        let single = run(&root, &["--json", "find", q]);
        assert!(
            single.success,
            "find {q:?} must succeed, stderr: {}",
            single.stderr
        );
        assert_eq!(
            *line,
            single.stdout.trim_end(),
            "batch line for {q:?} must equal individual find JSON"
        );
    }

    // Determinism: a second cold-cache batch run is byte-identical.
    let batch2 = run_stdin(&root, &["--json", "find-batch"], &stdin_text);
    assert!(batch2.success);
    assert_eq!(
        batch2.stdout, batch.stdout,
        "batch runs must be deterministic"
    );
}
