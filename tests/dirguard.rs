//! DIR-01 directory-guard regression — a nested directory renamed OUT of the
//! vault while `find-batch` stays open between queries must not yield a stale
//! result, and a symlink substituted in its place must never be followed (no
//! external result, no marker leakage). A symlinked vault root is rejected.
//!
//! Fixture layout (all synthetic, unique under target/, never deleted):
//! - vault/team/note.md   legitimate nested note, the only pre-rename match
//! - sibling/marker.md    external note behind the substituted symlink
//! - outside/team/        where vault/team is renamed to (out of the vault)
//!
//! The batch is kept open between queries by reading each streamed NDJSON
//! response before mutating the vault, so there is no race-timing dependency.
//!
//! Verified:
//! - pre-rename query finds team/note.md (count 1).
//! - post-rename query drops the stale result and never follows the symlink
//!   (count 0 — no external result, no marker).
//! - a fresh `find` agrees with the post-rename batch result (parity).
//! - a symlinked vault root is rejected with a JSON error and nonzero exit.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

fn bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_brain"))
}

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Fresh, unique, non-destructive fixture root under target/ (no deletion).
fn fixture(name: &str) -> PathBuf {
    let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("dirguard-fixtures")
        .join(format!("{name}-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&root).expect("create fixture dir");
    root
}

fn write(rel: &str, content: &str, root: &Path) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(&path, content).expect("write fixture");
}

fn run(vault: &Path, args: &[&str]) -> (String, bool) {
    let mut full = vec!["--vault"];
    full.push(vault.to_str().expect("utf8 vault path"));
    full.extend_from_slice(args);
    let out = Command::new(bin()).args(&full).output().expect("run brain");
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        out.status.success(),
    )
}

fn json(stdout: &str) -> serde_json::Value {
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout is not a single JSON document: {e}\nstdout={stdout}"))
}

/// DIR-01: mid-batch directory rename + symlink substitution.
#[test]
fn dirguard_batch_rename_out_and_symlink_substitution() {
    let root = fixture("dirguard");
    let vault = root.join("vault");
    let sibling = root.join("sibling");
    let outside = root.join("outside");
    write(
        "vault/team/note.md",
        "the quantum deploy checklist\n",
        &root,
    );
    write("sibling/marker.md", "quantum marker external note\n", &root);
    std::fs::create_dir_all(&outside).expect("create outside dir");

    let vault_str = vault.to_str().expect("utf8 vault path");
    let mut child = Command::new(bin())
        .args(["--vault", vault_str, "find-batch", "--limit", "5", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn brain find-batch");

    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = std::io::BufReader::new(stdout);

    // Query 1 (pre-rename): the legitimate nested note is found.
    writeln!(stdin, "quantum").expect("write query 1");
    stdin.flush().expect("flush stdin 1");
    let mut line1 = String::new();
    reader.read_line(&mut line1).expect("read response 1");
    let v1: serde_json::Value =
        serde_json::from_str(line1.trim()).expect("valid JSON document for query 1");
    assert_eq!(
        v1["count"], 1,
        "pre-rename query must find the nested note: {v1}"
    );
    assert_eq!(
        v1["results"][0]["path"], "team/note.md",
        "pre-rename query must cite the nested note: {v1}"
    );

    // Mutate while the batch stays open: rename the nested dir OUT of the
    // vault, then substitute a symlink to the synthetic sibling.
    std::fs::rename(vault.join("team"), outside.join("team")).expect("rename team out");
    std::os::unix::fs::symlink(&sibling, vault.join("team")).expect("symlink sibling");

    // Query 2 (post-rename): the stale result is gone and the symlinked
    // sibling is never followed (no external result, no marker).
    writeln!(stdin, "quantum").expect("write query 2");
    stdin.flush().expect("flush stdin 2");
    let mut line2 = String::new();
    reader.read_line(&mut line2).expect("read response 2");
    let v2: serde_json::Value =
        serde_json::from_str(line2.trim()).expect("valid JSON document for query 2");
    assert_eq!(
        v2["count"], 0,
        "post-rename query must drop the stale result and never follow the symlink: {v2}"
    );

    // Close stdin so the batch exits, then reap.
    drop(stdin);
    drop(reader);
    let status = child.wait().expect("wait find-batch");
    assert!(
        status.success(),
        "find-batch must exit 0 after both queries"
    );

    // Fresh find parity: a cold `find` agrees with the post-rename batch.
    let (stdout, success) = run(&vault, &["find", "quantum", "--json"]);
    assert!(success, "fresh find must exit 0: {stdout}");
    let fresh = json(&stdout);
    assert_eq!(
        fresh["count"], v2["count"],
        "fresh find must match the post-rename batch result"
    );
    assert_eq!(
        fresh["results"], v2["results"],
        "fresh find results must match the post-rename batch results"
    );
}

/// DIR-01: a symlinked vault root is rejected outright.
#[test]
fn dirguard_rejects_symlink_root() {
    let root = fixture("dirguard-root");
    let vault = root.join("vault");
    write("vault/note.md", "the quantum deploy checklist\n", &root);
    let link = root.join("vault_link");
    std::os::unix::fs::symlink(&vault, &link).expect("symlink vault root");

    let link_str = link.to_str().expect("utf8 link path");
    let out = Command::new(bin())
        .args(["--vault", link_str, "find", "quantum", "--json"])
        .output()
        .expect("run brain");
    assert!(
        !out.status.success(),
        "a symlinked vault root must be rejected with nonzero exit"
    );
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let v = json(&stdout);
    assert!(
        v.get("error").is_some(),
        "symlink root must emit a JSON error object: {stdout}"
    );
    let err = v["error"].as_str().expect("error string");
    assert!(
        err.contains("symlink"),
        "error must mention the symlink rejection: {err}"
    );
}

/// DIR-03: bounded concurrent ancestor symlink substitution.
///
/// A worker thread alternates `vault/ancestor` between the legitimate subtree
/// and a parked symlink to an external marker sibling, using renames only,
/// while the main thread runs bounded real CLI searches. The regression:
/// - no external marker content or sibling name ever appears in stdout/stderr
///   (the walk never follows the substituted symlink);
/// - fail-closed errors are allowed (a probe may hit a transient state);
/// - swap counters prove the worker actually swapped during the probes;
/// - positive controls before and after confirm the engine is healthy;
/// - the worker is bounded and always stopped/joined; no unsafe, no deletion.
#[test]
fn dirguard_concurrent_ancestor_symlink_substitution() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc};

    let root = fixture("dirguard-concurrent");
    let vault = root.join("vault");
    let sibling = root.join("siblingdir");
    write(
        "vault/ancestor/note.md",
        "the quantum deploy checklist\n",
        &root,
    );
    write(
        "siblingdir/marker.md",
        "quantum zzmarker external note\n",
        &root,
    );

    // Parked symlink to the sibling (absolute target so renames never break it).
    let parked = vault.join("parked_link");
    std::os::unix::fs::symlink(&sibling, &parked).expect("park symlink");
    // Parked home for the legit dir while the symlink occupies the ancestor.
    let legit_park = vault.join("legit_park");

    let ancestor = vault.join("ancestor");

    // Positive control BEFORE: the legit subtree is findable.
    let (before_out, before_ok) = run(&vault, &["find", "quantum", "--json"]);
    assert!(
        before_ok,
        "positive control before must exit 0: {before_out}"
    );
    let before = json(&before_out);
    assert_eq!(before["count"], 1, "positive control before: {before}");
    assert_eq!(
        before["results"][0]["path"], "ancestor/note.md",
        "positive control before cites the legit note: {before}"
    );

    // Bounded worker: alternate ancestor between legit dir and symlink.
    // Each iteration completes one full swap pair (legit -> symlink -> legit)
    // before the stop flag is checked, so the worker always ends in the legit
    // state and the after-control is valid. Iterations are capped so the
    // worker always terminates even if the stop flag is never set.
    let stop = Arc::new(AtomicBool::new(false));
    let swaps = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = mpsc::channel::<()>();
    const MAX_WORKER_ITERS: usize = 100_000;
    let worker = {
        let stop = Arc::clone(&stop);
        let swaps = Arc::clone(&swaps);
        let ancestor = ancestor.clone();
        let parked = parked.clone();
        let legit_park = legit_park.clone();
        std::thread::spawn(move || {
            let mut iters = 0usize;
            while iters < MAX_WORKER_ITERS {
                // Park the legit dir, put the symlink at the ancestor.
                if std::fs::rename(&ancestor, &legit_park).is_ok() {
                    if std::fs::rename(&parked, &ancestor).is_ok() {
                        swaps.fetch_add(1, Ordering::Relaxed);
                    } else {
                        // Restore so we never leave the ancestor missing.
                        let _ = std::fs::rename(&legit_park, &ancestor);
                    }
                }
                // Park the symlink, put the legit dir back at the ancestor.
                if std::fs::rename(&ancestor, &parked).is_ok() {
                    if std::fs::rename(&legit_park, &ancestor).is_ok() {
                        swaps.fetch_add(1, Ordering::Relaxed);
                    } else {
                        let _ = std::fs::rename(&parked, &ancestor);
                    }
                }
                iters += 1;
                // Stop is only checked after a complete swap pair, so the
                // ancestor is always left in the legit state.
                if stop.load(Ordering::Relaxed) || rx.try_recv().is_ok() {
                    break;
                }
            }
        })
    };

    // Bounded probes: real CLI searches while the worker swaps. Each probe
    // uses Command.output() so BOTH stdout and stderr are inspected for the
    // external marker, and the swap counter is tracked before/after each
    // probe so at least one probe must overlap an actual swap.
    let mut probes = 0usize;
    let mut leaked = 0usize;
    let mut errors = 0usize;
    let mut overlapping = 0usize;
    for _ in 0..40 {
        let swaps_before = swaps.load(Ordering::Relaxed);
        let out = Command::new(bin())
            .args([
                "--vault",
                vault.to_str().expect("utf8 vault path"),
                "find",
                "quantum",
                "--json",
            ])
            .output()
            .expect("run brain probe");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        probes += 1;
        if !out.status.success() {
            errors += 1; // fail-closed is allowed
        }
        if stdout.contains("zzmarker")
            || stdout.contains("siblingdir")
            || stdout.contains("marker.md")
            || stderr.contains("zzmarker")
            || stderr.contains("siblingdir")
            || stderr.contains("marker.md")
        {
            leaked += 1;
        }
        let swaps_after = swaps.load(Ordering::Relaxed);
        if swaps_after != swaps_before {
            overlapping += 1;
        }
    }

    // Stop the worker and always join BEFORE any assertion, so no panic can
    // occur while the worker thread is still alive.
    stop.store(true, Ordering::Relaxed);
    let _ = tx.send(());
    worker.join().expect("worker thread must not panic");
    let swap_count = swaps.load(Ordering::Relaxed);

    assert_eq!(
        leaked, 0,
        "no external marker or sibling name may appear in probe stdout or stderr"
    );
    assert!(
        overlapping >= 1,
        "at least one probe must overlap an actual worker swap (probes={probes} overlapping={overlapping} swaps={swap_count})"
    );
    assert!(
        swap_count > 0,
        "worker must have performed at least one swap during the probes"
    );

    // Ensure the ancestor is back to the legit dir for the after-control.
    if ancestor
        .symlink_metadata()
        .map(|m| m.is_symlink())
        .unwrap_or(false)
    {
        let _ = std::fs::rename(&ancestor, &parked);
        let _ = std::fs::rename(&legit_park, &ancestor);
    }

    // Positive control AFTER: the legit subtree is findable again.
    let (after_out, after_ok) = run(&vault, &["find", "quantum", "--json"]);
    assert!(after_ok, "positive control after must exit 0: {after_out}");
    let after = json(&after_out);
    assert_eq!(after["count"], 1, "positive control after: {after}");
    assert_eq!(
        after["results"][0]["path"], "ancestor/note.md",
        "positive control after cites the legit note: {after}"
    );

    // Overlap evidence: report probe/error/swap counts for the receipt.
    eprintln!("DIR-03 overlap: probes={probes} fail_closed_errors={errors} swaps={swap_count}");
}
