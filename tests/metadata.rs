// BRAIN-CLI-1850f72c Fix2 — metadata guard regressions.
//
// Covers:
//   - `list --sizes` and `stats` report exact sizes of regular files.
//   - Sizes must come from the same guarded regular-file handle used for
//     content reads (O_NOFOLLOW_ANY | O_NONBLOCK, fstat on the handle, no
//     content load), so a path swapped to a symlink between scan and stat
//     fails closed instead of following the swap.
//   - Symlinked files never contribute to `list --sizes` or `stats` totals.
//
// Direct unit tests of the guarded metadata helper — including the
// fs::metadata-follows-symlink vs guarded-refuses contrast — live in
// src/main.rs (guard_open_tests), since the helper is private.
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
        .join("metadata-fixtures")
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
        success: out.status.success(),
    }
}

// ---------------------------------------------------------------------------
// Exact sizes for regular files
// ---------------------------------------------------------------------------

#[test]
fn list_sizes_reports_exact_regular_file_sizes() {
    let root = fixture("sizes_exact");
    write("a.md", "alpha\n", &root); // 6 bytes
    write("sub/b.md", "beta\nbeta\n", &root); // 10 bytes

    let r = run(&root, &["list", "--sizes"]);
    assert!(r.success, "{}", r.stderr);
    assert!(r.stdout.contains("a.md"), "{}", r.stdout);
    assert!(
        r.stdout.contains("6 B"),
        "exact 6-byte size for a.md: {}",
        r.stdout
    );
    assert!(r.stdout.contains("sub/b.md"), "{}", r.stdout);
    assert!(
        r.stdout.contains("10 B"),
        "exact 10-byte size for sub/b.md: {}",
        r.stdout
    );
}

#[test]
fn stats_total_size_matches_sum_of_regular_files() {
    let root = fixture("stats_exact");
    write("a.md", "alpha\n", &root); // 6 bytes
    write("sub/b.md", "beta\nbeta\n", &root); // 10 bytes

    let r = run(&root, &["stats"]);
    assert!(r.success, "{}", r.stderr);
    assert!(r.stdout.contains("Total files: 2"), "{}", r.stdout);
    assert!(
        r.stdout.contains("16 B"),
        "total size must be the exact 16-byte sum: {}",
        r.stdout
    );
}

// ---------------------------------------------------------------------------
// Symlinked files never contribute sizes (fail closed)
// ---------------------------------------------------------------------------

#[test]
fn list_sizes_and_stats_exclude_symlinked_files() {
    let root = fixture("sizes_symlink");
    write("real.md", "alpha\n", &root); // 6 bytes
    symlink(root.join("real.md"), root.join("link.md")).expect("symlink");

    let rl = run(&root, &["list", "--sizes"]);
    assert!(rl.success, "{}", rl.stderr);
    assert!(rl.stdout.contains("real.md"), "{}", rl.stdout);
    assert!(
        !rl.stdout.contains("link.md"),
        "symlinked file must not be listed: {}",
        rl.stdout
    );
    assert!(
        rl.stdout.contains("6 B"),
        "only the real file's size: {}",
        rl.stdout
    );

    let rs = run(&root, &["stats"]);
    assert!(rs.success, "{}", rs.stderr);
    assert!(
        rs.stdout.contains("Total files: 1"),
        "symlink must not count as a file: {}",
        rs.stdout
    );
    assert!(
        rs.stdout.contains("6 B"),
        "only the real file's size in the total: {}",
        rs.stdout
    );
}
