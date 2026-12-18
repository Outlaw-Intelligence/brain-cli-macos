// BRAIN-CLI-1850f72c OSS17 — portable vault resolution.
//
// The CLI must not hardcode a personal default vault path or branding. It
// requires an explicit --vault or a nonempty OBSIDIAN_VAULT_PATH fallback
// (CLI wins), failing closed on empty/missing without touching the current
// directory or leaking vault paths. --help and the JSON error contract are
// preserved.
//
// Fixtures are fresh, unique, non-destructive directories under target/
// (no deletion), mirroring the warm suite's convention. Every run pins
// OBSIDIAN_VAULT_PATH explicitly (set or removed) so the ambient environment
// of the test harness cannot influence the result.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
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
        .join("portable-fixtures")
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

/// Run brain with an explicit OBSIDIAN_VAULT_PATH environment.
///
/// `vault_arg` is passed as `--vault <path>` when present. `env` is
/// `Some(value)` to set OBSIDIAN_VAULT_PATH for the child, `None` to remove
/// it. `cwd` optionally pins the child's working directory.
fn run_env(vault_arg: Option<&Path>, env: Option<&str>, args: &[&str], cwd: Option<&Path>) -> Run {
    let mut cmd = Command::new(bin());
    if let Some(v) = vault_arg {
        cmd.arg("--vault").arg(v);
    }
    cmd.args(args);
    match env {
        Some(v) => {
            cmd.env("OBSIDIAN_VAULT_PATH", v);
        }
        None => {
            cmd.env_remove("OBSIDIAN_VAULT_PATH");
        }
    }
    if let Some(c) = cwd {
        cmd.current_dir(c);
    }
    let out = cmd.output().expect("run brain");
    Run {
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        code: out.status.code(),
        success: out.status.success(),
    }
}

// ---------------------------------------------------------------------------
// Fail closed on missing / empty vault, without touching cwd or leaking paths
// ---------------------------------------------------------------------------

#[test]
fn missing_vault_fails_closed_without_cwd_fallback_or_path_leak() {
    // A valid vault exists and is also the child's cwd. With no --vault and no
    // env, the command must still fail: it must not fall back to the cwd.
    let root = fixture("missing_vault");
    write("notes/alpha.md", "# Alpha\n\nThe alpha note.\n", &root);
    let root_str = root.to_string_lossy().to_string();

    let r = run_env(None, None, &["--json", "list"], Some(&root));

    assert!(!r.success, "expected nonzero exit, got {:?}", r.code);
    assert!(r.code != Some(0), "expected nonzero exit code");
    // --json: exactly one generic, path-free JSON error object on stdout.
    let doc: serde_json::Value =
        serde_json::from_str(r.stdout.trim()).expect("stdout should be one JSON error object");
    assert!(doc.is_object(), "expected a JSON object, got: {}", r.stdout);
    let err = doc
        .get("error")
        .and_then(|v| v.as_str())
        .expect("error field");
    assert!(
        err.contains("vault"),
        "expected a vault-related error: {err}"
    );
    // No path leak anywhere.
    assert!(
        !err.contains(&root_str),
        "error leaked the vault path: {err}"
    );
    assert!(
        !r.stdout.contains(&root_str),
        "stdout leaked the vault path"
    );
    assert!(
        !r.stderr.contains(&root_str),
        "stderr leaked the vault path"
    );
    // No cwd fallback: the cwd was a valid vault, yet the run still failed.
}

#[test]
fn empty_vault_arg_fails_closed() {
    let root = fixture("empty_vault_arg");
    write("notes/alpha.md", "# Alpha\n", &root);
    let root_str = root.to_string_lossy().to_string();

    // --vault given but empty: fail closed, do not fall back to env or cwd.
    let r = run_env(Some(Path::new("")), None, &["--json", "list"], None);

    assert!(!r.success, "expected nonzero exit, got {:?}", r.code);
    let doc: serde_json::Value =
        serde_json::from_str(r.stdout.trim()).expect("stdout should be one JSON error object");
    let err = doc
        .get("error")
        .and_then(|v| v.as_str())
        .expect("error field");
    assert!(err.contains("vault"), "expected vault error: {err}");
    assert!(
        !err.contains(&root_str) && !r.stdout.contains(&root_str),
        "error leaked a path"
    );
    assert!(!r.stderr.contains(&root_str), "stderr leaked a path");
}

#[test]
fn empty_env_fails_closed() {
    let root = fixture("empty_env");
    write("notes/alpha.md", "# Alpha\n", &root);

    // No --vault, OBSIDIAN_VAULT_PATH set to empty: fail closed.
    let r = run_env(None, Some(""), &["--json", "list"], None);

    assert!(!r.success, "expected nonzero exit, got {:?}", r.code);
    let doc: serde_json::Value =
        serde_json::from_str(r.stdout.trim()).expect("stdout should be one JSON error object");
    let err = doc
        .get("error")
        .and_then(|v| v.as_str())
        .expect("error field");
    assert!(err.contains("vault"), "expected vault error: {err}");
}

#[test]
fn missing_vault_human_error_is_plain_stderr_not_json() {
    let root = fixture("human_error");
    write("notes/alpha.md", "# Alpha\n", &root);
    let root_str = root.to_string_lossy().to_string();

    // Without --json, a missing vault keeps the plain human error on stderr
    // and emits no JSON on stdout.
    let r = run_env(None, None, &["list"], None);

    assert!(!r.success, "expected nonzero exit, got {:?}", r.code);
    assert!(
        r.stderr.contains("vault"),
        "expected a human vault error on stderr: {}",
        r.stderr
    );
    assert!(
        r.stdout.trim().is_empty(),
        "expected no stdout for the human error path, got: {}",
        r.stdout
    );
    assert!(
        !r.stderr.contains(&root_str),
        "stderr leaked the vault path: {}",
        r.stderr
    );
}

// ---------------------------------------------------------------------------
// Explicit configuration: env fallback works, CLI wins
// ---------------------------------------------------------------------------

#[test]
fn env_fallback_is_used_when_vault_arg_absent() {
    let root = fixture("env_fallback");
    write("notes/alpha.md", "# Alpha\n\nThe alpha note.\n", &root);

    // No --vault; OBSIDIAN_VAULT_PATH points at the fixture.
    let r = run_env(
        None,
        Some(&root.to_string_lossy()),
        &["--json", "list"],
        None,
    );

    assert!(r.success, "expected success, got: {}{}", r.stdout, r.stderr);
    assert!(
        r.stdout.contains("alpha.md"),
        "expected alpha.md in output: {}",
        r.stdout
    );
}

#[test]
fn cli_vault_wins_over_env() {
    let vault_a = fixture("cli_wins_a");
    write("notes/alpha.md", "# Alpha\n\nThe alpha note.\n", &vault_a);
    let vault_b = fixture("cli_wins_b");
    write("notes/bravo.md", "# Bravo\n\nThe bravo note.\n", &vault_b);

    // --vault points at vault_a (alpha); env points at vault_b (bravo).
    // CLI must win, so the listing shows alpha and not bravo.
    let r = run_env(
        Some(&vault_a),
        Some(&vault_b.to_string_lossy()),
        &["--json", "list"],
        None,
    );

    assert!(r.success, "expected success, got: {}{}", r.stdout, r.stderr);
    assert!(
        r.stdout.contains("alpha.md"),
        "expected alpha.md (CLI vault), got: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains("bravo.md"),
        "env vault leaked into output: {}",
        r.stdout
    );
}

// ---------------------------------------------------------------------------
// --help preserved and free of personal paths / branding
// ---------------------------------------------------------------------------

#[test]
fn help_works_and_has_no_personal_path_or_branding() {
    // --help must work without any vault configured.
    let r = run_env(None, None, &["--help"], None);

    assert!(r.success, "expected --help to succeed: {}", r.stderr);
    // The new explicit-vault interface is documented.
    assert!(r.stdout.contains("--vault"), "help missing --vault");
    assert!(
        r.stdout.contains("OBSIDIAN_VAULT_PATH"),
        "help missing OBSIDIAN_VAULT_PATH"
    );
    // No absolute personal home path is baked into the help text.
    assert!(
        !r.stdout.contains("/Users/"),
        "help leaked an absolute personal path"
    );
    // The generic about text replaced the branded one.
    assert!(
        r.stdout.contains("markdown vault"),
        "help missing generic about text: {}",
        r.stdout
    );
}
