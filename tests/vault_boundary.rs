//! Integration tests for the read-only vault boundary (BRAIN-CLI-1850f72c v0.2 P0).
//!
//! All synthetic fixtures live under target/ (never a real vault).
//! Tests invoke the built binary via CARGO_BIN_EXE_brain.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

fn bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_brain"))
}

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Create a fresh, unique, non-destructive fixture directory under target/.
///
/// Each call returns a brand-new directory keyed by process id plus a monotonic
/// counter, so tests never delete or reuse a prior fixture and never collide
/// when run in parallel.
fn unique_fixture_dir(name: &str) -> PathBuf {
    let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("vault-boundary-fixtures")
        .join(format!("{name}-{}-{seq}", std::process::id()));
    fs::create_dir_all(&root).expect("create fixture dir");
    root
}

/// Create a unique fixture root under target/ for one test.
fn fixture(name: &str) -> PathBuf {
    unique_fixture_dir(name)
}

/// Write a file, creating parent dirs.
fn write(rel: &str, content: &str, root: &Path) -> PathBuf {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).expect("create parent");
    fs::write(&p, content).expect("write file");
    p
}

fn symlink(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).expect("symlink");
    #[cfg(not(unix))]
    {
        let _ = (target, link);
        panic!("symlink tests require unix");
    }
}

struct Run {
    status: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(vault: &Path, args: &[&str]) -> Run {
    let out = Command::new(bin())
        .arg("--vault")
        .arg(vault)
        .args(args)
        .output()
        .expect("run brain");
    Run {
        status: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    }
}

fn assert_ok(run: &Run, ctx: &str) {
    assert_eq!(
        run.status,
        Some(0),
        "{ctx}: expected exit 0, got {:?}\nstdout:\n{}\nstderr:\n{}",
        run.status,
        run.stdout,
        run.stderr
    );
}

fn assert_err(run: &Run, ctx: &str) {
    assert_ne!(
        run.status,
        Some(0),
        "{ctx}: expected nonzero exit, got 0\nstdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert!(
        !run.stderr.trim().is_empty(),
        "{ctx}: expected a clear error message on stderr, got none"
    );
}

// ---------------------------------------------------------------------------
// Positive controls
// ---------------------------------------------------------------------------

#[test]
fn positive_read_regular_md() {
    let root = fixture("positive_read");
    write("Operations/INDEX.md", "# Index\nhello vault\n", &root);

    let r = run(&root, &["read", "Operations/INDEX.md"]);
    assert_ok(&r, "read regular md");
    assert!(
        r.stdout.contains("hello vault"),
        "stdout should contain content"
    );
}

#[test]
fn positive_list_and_search() {
    let root = fixture("positive_list");
    write("a.md", "alpha\n", &root);
    write("sub/b.md", "beta needle\n", &root);

    let r = run(&root, &["list"]);
    assert_ok(&r, "list");
    assert!(r.stdout.contains("a.md"), "list should include a.md");
    assert!(
        r.stdout.contains("sub/b.md"),
        "list should include sub/b.md"
    );

    let r = run(&root, &["search", "needle"]);
    assert_ok(&r, "search");
    assert!(
        r.stdout.contains("b.md"),
        "search should find needle in b.md"
    );
}

#[test]
fn positive_list_dir_filter() {
    let root = fixture("positive_dir");
    write("Operations/INDEX.md", "ops\n", &root);
    write("Personal/notes.md", "personal\n", &root);

    let r = run(&root, &["list", "--dir", "Operations"]);
    assert_ok(&r, "list --dir");
    assert!(r.stdout.contains("Operations/INDEX.md"));
    assert!(
        !r.stdout.contains("Personal/notes.md"),
        "dir filter should exclude other dirs"
    );
}

// ---------------------------------------------------------------------------
// Boundary: traversal / absolute / symlink / type / excluded
// ---------------------------------------------------------------------------

#[test]
fn reject_parent_traversal_read() {
    let root = fixture("reject_traversal");
    write("inside.md", "ok\n", &root);
    write("../outside.md", "secret\n", &root); // lands outside root

    let r = run(&root, &["read", "../outside.md"]);
    assert_err(&r, "read ../outside.md");
    assert!(
        !r.stdout.contains("secret"),
        "must not leak outside content"
    );
}

#[test]
fn reject_parent_traversal_dir_filter() {
    let root = fixture("reject_traversal_dir");
    write("inside/a.md", "ok\n", &root);

    let r = run(&root, &["list", "--dir", "../"]);
    assert_err(&r, "list --dir ../");
}

#[test]
fn reject_absolute_path() {
    let root = fixture("reject_absolute");
    let inside = write("inside.md", "absolute-but-synthetic\n", &root);

    // Pass a synthetic absolute path (still under target/). It must be rejected
    // because inputs must be vault-relative, even when the file exists.
    let abs = inside.display().to_string();
    let r = run(&root, &["read", &abs]);
    assert_err(&r, "read absolute path");
    assert!(
        !r.stdout.contains("absolute-but-synthetic"),
        "must not read via absolute path"
    );
}

#[test]
fn reject_symlink_file() {
    let root = fixture("reject_symlink_file");
    write("real.md", "real content\n", &root);

    // "Outside" target lives under target/ but outside this vault fixture root.
    let outside = fixture_sibling("reject_symlink_file", "secret.md");
    fs::write(&outside, "outside secret\n").expect("write outside target");
    symlink(&outside, &root.join("link.md"));

    let r = run(&root, &["read", "link.md"]);
    assert_err(&r, "read symlinked file");
    assert!(
        !r.stdout.contains("outside secret"),
        "must not follow symlink"
    );
}

#[test]
fn reject_symlink_dir_in_traversal() {
    let root = fixture("reject_symlink_dir");
    write("real/a.md", "real\n", &root);

    // Outside dir lives under target/ but outside this vault fixture root.
    let outside_dir = fixture_sibling_dir("reject_symlink_dir");
    fs::write(outside_dir.join("sneaky.md"), "sneaky\n").expect("write sneaky");
    symlink(&outside_dir, &root.join("linked_dir"));

    let r = run(&root, &["list"]);
    assert_ok(&r, "list with symlinked dir present");
    assert!(
        !r.stdout.contains("sneaky.md"),
        "traversal must not follow symlinked dir"
    );
}

/// A file under target/vault-boundary-fixtures/ but OUTSIDE the named vault root.
fn fixture_sibling(vault_name: &str, rel: &str) -> PathBuf {
    unique_fixture_dir(&format!("{vault_name}-sibling")).join(rel)
}

/// A dir under target/vault-boundary-fixtures/ but OUTSIDE the named vault root.
fn fixture_sibling_dir(vault_name: &str) -> PathBuf {
    unique_fixture_dir(&format!("{vault_name}-sibling-dir"))
}

#[test]
fn reject_missing_file() {
    let root = fixture("reject_missing");
    write("exists.md", "ok\n", &root);

    let r = run(&root, &["read", "nope.md"]);
    assert_err(&r, "read missing file");
}

#[test]
fn reject_wrong_type_read_dir_as_file() {
    let root = fixture("reject_wrong_type");
    write("adir/inside.md", "ok\n", &root);

    let r = run(&root, &["read", "adir"]);
    assert_err(&r, "read a directory as file");
}

#[test]
fn reject_wrong_type_dir_filter_points_at_file() {
    let root = fixture("reject_wrong_type_dir");
    write("file.md", "ok\n", &root);

    let r = run(&root, &["list", "--dir", "file.md"]);
    assert_err(&r, "list --dir pointing at a file");
}

#[test]
fn reject_non_md_read() {
    let root = fixture("reject_non_md");
    write("notes.txt", "plain text\n", &root);

    let r = run(&root, &["read", "notes.txt"]);
    assert_err(&r, "read non-md file");
}

#[test]
fn reject_excluded_component_in_input() {
    let root = fixture("reject_excluded_input");
    write(".git/config.md", "git internal\n", &root);
    write("normal.md", "ok\n", &root);

    let r = run(&root, &["read", ".git/config.md"]);
    assert_err(&r, "read path with excluded component");
    assert!(
        !r.stdout.contains("git internal"),
        "must not read excluded content"
    );
}

#[test]
fn reject_mixed_case_excluded_component_read() {
    let root = fixture("reject_mixed_case_excluded");
    write(".Obsidian/Note.md", "mixed case secret\n", &root);
    write("normal.md", "ok\n", &root);

    // Excluded-component matching must be ASCII case-insensitive, so a
    // mixed-case ".Obsidian" is rejected exactly like ".obsidian".
    let r = run(&root, &["read", ".Obsidian/Note.md"]);
    assert_err(&r, "read mixed-case excluded component");
    assert!(
        !r.stdout.contains("mixed case secret"),
        "must not read mixed-case excluded content"
    );
}

#[test]
fn prune_excluded_dirs_in_traversal() {
    let root = fixture("prune_excluded");
    write("keep.md", "keep\n", &root);
    write(".obsidian/workspace.md", "obsidian internal\n", &root);
    write("node_modules/pkg/readme.md", "npm internal\n", &root);
    write(".git/hooks/sample.md", "git internal\n", &root);

    let r = run(&root, &["list"]);
    assert_ok(&r, "list with excluded dirs");
    assert!(r.stdout.contains("keep.md"), "should include keep.md");
    assert!(!r.stdout.contains("workspace.md"), "must prune .obsidian");
    assert!(!r.stdout.contains("readme.md"), "must prune node_modules");
    assert!(!r.stdout.contains("sample.md"), "must prune .git");
}

#[test]
fn prune_mixed_case_excluded_dirs_in_traversal() {
    let root = fixture("prune_mixed_case");
    write("keep.md", "keep\n", &root);
    write(".Obsidian/workspace.md", "obsidian internal\n", &root);
    write(".GIT/hooks/sample.md", "git internal\n", &root);
    write("NODE_MODULES/pkg/readme.md", "npm internal\n", &root);

    // Traversal pruning must be ASCII case-insensitive too, so mixed-case
    // excluded directories are pruned exactly like their lowercase forms.
    let r = run(&root, &["list"]);
    assert_ok(&r, "list with mixed-case excluded dirs");
    assert!(r.stdout.contains("keep.md"), "should include keep.md");
    assert!(
        !r.stdout.contains("workspace.md"),
        "must prune mixed-case .Obsidian"
    );
    assert!(
        !r.stdout.contains("sample.md"),
        "must prune mixed-case .GIT"
    );
    assert!(
        !r.stdout.contains("readme.md"),
        "must prune mixed-case NODE_MODULES"
    );
}

#[test]
fn reject_missing_vault() {
    let root = fixture("missing_vault_root");
    let missing = root.join("does-not-exist");

    let r = run(&missing, &["list"]);
    assert_err(&r, "missing vault root");
}

#[test]
fn reject_vault_root_that_is_a_file() {
    let root = fixture("vault_root_file");
    let f = write("notavault.md", "x\n", &root);

    let r = run(&f, &["list"]);
    assert_err(&r, "vault root is a file");
}

#[test]
fn reject_symlink_vault_root() {
    let root = fixture("symlink_vault_root");
    write("inside.md", "ok\n", &root);

    // A symlink whose target is the real vault root. The vault root itself must
    // not be a symlink, even when it points at a legitimate directory.
    let link = unique_fixture_dir("symlink_vault_root_link").join("vault");
    symlink(&root, &link);

    let r = run(&link, &["read", "inside.md"]);
    assert_err(&r, "symlinked vault root");
    assert!(
        !r.stdout.contains("ok"),
        "must not read through a symlinked vault root"
    );
}

// ---------------------------------------------------------------------------
// Galaxy removal
// ---------------------------------------------------------------------------

#[test]
fn galaxy_command_removed() {
    let root = fixture("galaxy_removed");
    write("a.md", "# A\n[[b]]\n", &root);
    write("b.md", "# B\n", &root);

    let r = run(&root, &["galaxy"]);
    assert_err(&r, "galaxy command should be removed");
    // clap should report an unrecognized subcommand
    let combined = format!("{}{}", r.stdout, r.stderr);
    assert!(
        combined.to_lowercase().contains("unrecognized")
            || combined.to_lowercase().contains("invalid"),
        "expected clap to reject 'galaxy', got: {combined}"
    );
}

// ---------------------------------------------------------------------------
// Read-only: no writes to the vault
// ---------------------------------------------------------------------------

#[test]
fn commands_do_not_modify_vault() {
    let root = fixture("read_only");
    write("a.md", "alpha\n", &root);
    write("sub/b.md", "beta\n", &root);

    let before = snapshot(&root);

    let _ = run(&root, &["list"]);
    let _ = run(&root, &["read", "a.md"]);
    let _ = run(&root, &["search", "alpha"]);
    let _ = run(&root, &["stats"]);
    let _ = run(&root, &["frontmatter", "a.md"]);
    let _ = run(&root, &["links", "a.md"]);
    let _ = run(&root, &["backlinks", "a.md"]);
    let _ = run(&root, &["orphans"]);

    let after = snapshot(&root);
    assert_eq!(
        before, after,
        "vault contents must be unchanged (read-only)"
    );
}

fn snapshot(root: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    for entry in walkdir_simple(root) {
        let rel = entry
            .strip_prefix(root)
            .unwrap_or(&entry)
            .display()
            .to_string();
        let len = fs::metadata(&entry).map(|m| m.len()).unwrap_or(0);
        out.push((rel, len));
    }
    out.sort();
    out
}

fn walkdir_simple(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if let Ok(rd) = fs::read_dir(&dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    out.push(p);
                }
            }
        }
    }
    out
}
