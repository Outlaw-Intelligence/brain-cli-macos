// BRAIN-CLI-1850 bound-3 — verified::open identity regressions.
//
// Covers:
//   - Positive: the original file opens when the expected parent
//     (dev, ino) and file inode match, and the returned handle reads back
//     the exact fixture content.
//   - Hard link: a link sharing the original file inode but living under a
//     different parent directory is rejected (parent mismatch wins over
//     inode match).
//   - Wrong inode: a path under the expected parent whose inode differs
//     from the expected file inode is rejected.
//   - Symlink: a symlink whose resolved target matches parent + inode is
//     rejected (the check must not follow the link).
//
// Fixtures are fresh, unique, non-destructive directories under target/
// (no deletion), mirroring the other suites' convention.
//
// Uses the same verified-open implementation as the CLI.

#[path = "../src/verified.rs"]
mod verified;

use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Create a fresh, unique, non-destructive fixture directory under target/.
fn unique_fixture_dir(name: &str) -> PathBuf {
    let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("identity-fixtures")
        .join(format!("{name}-{}-{seq}", std::process::id()));
    fs::create_dir_all(root.parent().unwrap()).expect("create parent");
    fs::create_dir(&root).expect("fresh fixture");
    root
}

/// (dev, ino) of a path via stat (follows symlinks).
fn stat_ids(path: &Path) -> (u64, u64) {
    let md = fs::metadata(path).expect("stat");
    (md.dev(), md.ino())
}

/// ino of a path via stat (follows symlinks).
fn stat_ino(path: &Path) -> u64 {
    fs::metadata(path).expect("stat").ino()
}

fn write_file(path: &Path, content: &str) {
    fs::write(path, content).expect("write fixture file");
}

#[test]
fn open_accepts_original_file() {
    let root = unique_fixture_dir("original");
    let file = root.join("note.md");
    write_file(&file, "identity positive fixture\n");

    let (parent_dev, parent_ino) = stat_ids(&root);
    let file_ino = stat_ino(&file);

    let mut handle =
        verified::open(&file, (parent_dev, parent_ino), file_ino).expect("original file must open");
    let mut buf = String::new();
    handle.read_to_string(&mut buf).expect("read handle");
    assert_eq!(buf, "identity positive fixture\n");
}

#[test]
fn open_rejects_hardlink_with_different_parent() {
    let root = unique_fixture_dir("hardlink");
    let dir_a = root.join("a");
    let dir_b = root.join("b");
    fs::create_dir_all(&dir_a).expect("create a");
    fs::create_dir_all(&dir_b).expect("create b");

    let original = dir_a.join("note.md");
    write_file(&original, "hardlink fixture\n");
    let link = dir_b.join("note.md");
    fs::hard_link(&original, &link).expect("hard link");

    // Fixture sanity: the link really does share the original file inode,
    // so any rejection below is a parent-mismatch rejection.
    assert_eq!(stat_ino(&original), stat_ino(&link));

    // Expected parent is dir_a, but the link lives under dir_b.
    let (parent_dev, parent_ino) = stat_ids(&dir_a);
    let file_ino = stat_ino(&original);
    let result = verified::open(&link, (parent_dev, parent_ino), file_ino);
    assert!(
        result.is_err(),
        "hard link under a different parent must be rejected"
    );
}

#[test]
fn open_rejects_wrong_file_inode() {
    let root = unique_fixture_dir("wrong-ino");
    let wanted = root.join("wanted.md");
    let decoy = root.join("decoy.md");
    write_file(&wanted, "wanted fixture\n");
    write_file(&decoy, "decoy fixture\n");

    let (parent_dev, parent_ino) = stat_ids(&root);
    let wanted_ino = stat_ino(&wanted);

    // The path sits under the expected parent, but the file there is the
    // decoy, whose inode differs from the expected one.
    let result = verified::open(&decoy, (parent_dev, parent_ino), wanted_ino);
    assert!(result.is_err(), "mismatched file inode must be rejected");
}

#[test]
fn open_rejects_symlink() {
    let root = unique_fixture_dir("symlink");
    let target = root.join("target.md");
    write_file(&target, "symlink fixture target\n");
    let link = root.join("link.md");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");

    // Fixture sanity: following the link lands on the expected file, so a
    // stat-based check would see matching parent + inode.
    assert_eq!(stat_ino(&target), stat_ino(&link));

    // The path itself is a symlink and must be rejected without following.
    let (parent_dev, parent_ino) = stat_ids(&root);
    let file_ino = stat_ino(&target);
    let result = verified::open(&link, (parent_dev, parent_ino), file_ino);
    assert!(result.is_err(), "symlink must be rejected");
}
