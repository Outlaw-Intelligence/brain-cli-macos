// BRAIN-CLI-1850f72c P1 — graph command regressions.
//
// Requirements under test:
//   - include isolated and leaf notes as nodes
//   - resolve aliases, heading/block fragments, optional .md extension,
//     exact vault paths and unique stems; never guess ambiguous stems
//   - missing note inputs fail nonzero; existing empty results succeed
//   - preserve boundary rules (excluded components pruned)
//   - deterministic (sorted) results
//
// Fixtures are fresh, unique, non-destructive directories under target/.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

fn bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_brain"))
}

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_fixture_dir(name: &str) -> PathBuf {
    let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("graph-fixtures")
        .join(format!("{name}-{}-{seq}", std::process::id()));
    fs::create_dir_all(&root).expect("create fixture dir");
    root
}

fn fixture(name: &str) -> PathBuf {
    unique_fixture_dir(name)
}

fn write(rel: &str, content: &str, root: &Path) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).expect("create parent");
    fs::write(&p, content).expect("write file");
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

/// Build the canonical fixture vault used by most tests.
fn canonical_vault(name: &str) -> PathBuf {
    let root = fixture(name);
    // isolated: no links in or out
    write("isolated.md", "# Isolated\nNo links here.\n", &root);
    // leaf: only incoming (from hub), no outgoing
    write("leaf.md", "# Leaf\nJust content.\n", &root);
    // hub: exercises every link form
    write(
        "hub.md",
        "# Hub\n\
         [[leaf]]\n\
         [[ops/index|alias display]]\n\
         [[deep/nested/target#heading]]\n\
         [[deep/nested/target#^blockid]]\n\
         [[isolated.md]]\n\
         [[ambiguous]]\n",
        &root,
    );
    write("ops/index.md", "# Index\nback to [[hub]].\n", &root);
    write("deep/nested/target.md", "# Target\ncontent.\n", &root);
    // ambiguous stem: two notes sharing the basename "ambiguous"
    write("ops/ambiguous.md", "# Ambig A\n", &root);
    write("deep/ambiguous.md", "# Ambig B\n", &root);
    root
}

// ---------------------------------------------------------------------------
// Node inclusion: isolated and leaf notes
// ---------------------------------------------------------------------------

#[test]
fn graph_includes_isolated_note() {
    let root = canonical_vault("isolated");
    let r = run(&root, &["graph"]);
    assert!(r.success, "graph should succeed: {}", r.stderr);
    assert!(
        r.stdout.contains("isolated"),
        "isolated note must appear as a node, stdout: {}",
        r.stdout
    );
}

#[test]
fn graph_includes_leaf_note() {
    let root = canonical_vault("leaf");
    let r = run(&root, &["graph"]);
    assert!(r.success, "graph should succeed: {}", r.stderr);
    // leaf has an incoming edge from hub and must be a node/target
    assert!(
        r.stdout.contains("hub -> leaf"),
        "leaf must appear as an edge target, stdout: {}",
        r.stdout
    );
}

// ---------------------------------------------------------------------------
// Link resolution
// ---------------------------------------------------------------------------

#[test]
fn graph_resolves_alias() {
    let root = canonical_vault("alias");
    let r = run(&root, &["graph"]);
    assert!(r.success);
    assert!(
        r.stdout.contains("hub -> ops/index"),
        "alias [[ops/index|alias display]] must resolve to ops/index, stdout: {}",
        r.stdout
    );
}

#[test]
fn graph_resolves_heading_and_block_fragments() {
    let root = canonical_vault("fragments");
    let r = run(&root, &["graph"]);
    assert!(r.success);
    // Both #heading and #^blockid must resolve to deep/nested/target, and the
    // raw fragment must NOT leak into the edge.
    assert!(
        r.stdout.contains("hub -> deep/nested/target"),
        "fragment links must resolve to the note, stdout: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains("target#heading") && !r.stdout.contains("target#^blockid"),
        "raw fragments must not appear in edges, stdout: {}",
        r.stdout
    );
}

#[test]
fn graph_resolves_md_extension() {
    let root = canonical_vault("mdext");
    let r = run(&root, &["graph"]);
    assert!(r.success);
    assert!(
        r.stdout.contains("hub -> isolated"),
        "[[isolated.md]] must resolve to isolated, stdout: {}",
        r.stdout
    );
    assert!(
        !r.stdout.contains("isolated.md"),
        ".md extension must be stripped, stdout: {}",
        r.stdout
    );
}

#[test]
fn graph_resolves_exact_path_and_unique_stem() {
    let root = canonical_vault("paths");
    let r = run(&root, &["graph"]);
    assert!(r.success);
    // exact vault path link
    assert!(r.stdout.contains("hub -> deep/nested/target"));
    // unique stem link: [[leaf]] resolves to leaf.md
    assert!(r.stdout.contains("hub -> leaf"));
}

#[test]
fn graph_never_guesses_ambiguous_stem() {
    let root = canonical_vault("ambiguous");
    let r = run(&root, &["graph"]);
    assert!(r.success);
    // [[ambiguous]] matches two notes (ops/ambiguous, deep/ambiguous): must not
    // be guessed into an edge.
    assert!(
        !r.stdout.contains("hub -> ops/ambiguous") && !r.stdout.contains("hub -> deep/ambiguous"),
        "ambiguous stem must not be guessed into an edge, stdout: {}",
        r.stdout
    );
}

// ---------------------------------------------------------------------------
// Missing note inputs fail nonzero vs existing empty results success
// ---------------------------------------------------------------------------

#[test]
fn graph_missing_note_input_fails_nonzero() {
    let root = canonical_vault("missing_input");
    let r = run(&root, &["graph", "does/not/exist.md"]);
    assert_ne!(r.code, Some(0), "missing note input must fail nonzero");
    assert!(!r.success, "missing note input must not succeed");
}

#[test]
fn graph_ambiguous_note_input_fails_nonzero() {
    let root = canonical_vault("ambiguous_input");
    // "ambiguous" resolves to two notes -> cannot guess -> must fail nonzero.
    let r = run(&root, &["graph", "ambiguous"]);
    assert_ne!(r.code, Some(0), "ambiguous note input must fail nonzero");
}

#[test]
fn graph_existing_note_input_succeeds() {
    let root = canonical_vault("existing_input");
    let r = run(&root, &["graph", "ops/index.md"]);
    assert!(
        r.success,
        "existing note input should succeed: {}",
        r.stderr
    );
}

#[test]
fn graph_empty_vault_succeeds_with_empty_results() {
    let root = fixture("empty_vault");
    let r = run(&root, &["graph"]);
    assert!(
        r.success,
        "empty vault must succeed (empty results), stderr: {}",
        r.stderr
    );
    assert_eq!(r.code, Some(0));
}

// ---------------------------------------------------------------------------
// Determinism
// ---------------------------------------------------------------------------

#[test]
fn graph_output_is_deterministic() {
    let root = canonical_vault("determinism");
    let a = run(&root, &["graph"]);
    let b = run(&root, &["graph"]);
    assert!(a.success && b.success);
    assert_eq!(a.stdout, b.stdout, "graph output must be deterministic");
}

// ---------------------------------------------------------------------------
// Boundary preservation
// ---------------------------------------------------------------------------

#[test]
fn graph_prunes_excluded_components() {
    let root = fixture("boundary");
    write("real.md", "# Real\nlinks to [[other]].\n", &root);
    write("other.md", "# Other\n", &root);
    write(".obsidian/secret.md", "# Secret\nshould be pruned\n", &root);
    write("node_modules/dep.md", "# Dep\nshould be pruned\n", &root);

    let r = run(&root, &["graph"]);
    assert!(r.success, "graph should succeed: {}", r.stderr);
    assert!(
        !r.stdout.contains("secret") && !r.stdout.contains("dep"),
        "excluded components must be pruned from the graph, stdout: {}",
        r.stdout
    );
    assert!(r.stdout.contains("real"), "real note must appear");
    assert!(r.stdout.contains("other"), "real note must appear");
}

// ---------------------------------------------------------------------------
// Correction 2/2 — repair the EXISTING links/backlinks/orphans commands onto
// the shared resolved graph (no parallel legacy logic).
//
// Fixture: A.md contains [[B#Hi|alias]]; Ops/B.md is empty; Alone.md is empty.
//   links A.md        -> reports Ops/B   (alias + #fragment resolved, full path)
//   backlinks Ops/B.md-> reports A
//   orphans           -> includes A and Alone, NOT Ops/B
//   links/backlinks Missing.md -> nonzero; existing empty -> success
// ---------------------------------------------------------------------------

fn correction_vault(name: &str) -> PathBuf {
    let root = fixture(name);
    write("A.md", "# A\n[[B#Hi|alias]]\n", &root);
    write("Ops/B.md", "", &root); // empty note
    write("Alone.md", "", &root); // empty note, no links in or out
    root
}

#[test]
fn links_reports_resolved_full_path() {
    let root = correction_vault("corr_links");
    let r = run(&root, &["links", "A.md"]);
    assert!(r.success, "links A.md should succeed: {}", r.stderr);
    assert!(
        r.stdout.contains("Ops/B"),
        "links A.md must report resolved full path Ops/B, stdout: {}",
        r.stdout
    );
}

#[test]
fn backlinks_reports_source() {
    let root = correction_vault("corr_backlinks");
    let r = run(&root, &["backlinks", "Ops/B.md"]);
    assert!(r.success, "backlinks Ops/B.md should succeed: {}", r.stderr);
    assert!(
        r.stdout.contains("A"),
        "backlinks Ops/B.md must report source A, stdout: {}",
        r.stdout
    );
}

#[test]
fn orphans_includes_unlinked_excludes_linked() {
    let root = correction_vault("corr_orphans");
    let r = run(&root, &["orphans"]);
    assert!(r.success, "orphans should succeed: {}", r.stderr);
    assert!(r.stdout.contains("Alone"), "Alone must be an orphan");
    assert!(
        !r.stdout.contains("Ops/B"),
        "Ops/B has an incoming link, must NOT be an orphan, stdout: {}",
        r.stdout
    );
    // "Alone" contains "A", so match the orphan line for A specifically.
    assert!(
        r.stdout.lines().any(|l| l.trim() == "A"),
        "A must be an orphan, stdout: {}",
        r.stdout
    );
}

#[test]
fn links_missing_note_fails_nonzero() {
    let root = correction_vault("corr_links_missing");
    let r = run(&root, &["links", "Missing.md"]);
    assert_ne!(r.code, Some(0), "links Missing.md must fail nonzero");
    assert!(!r.success, "links Missing.md must not succeed");
}

#[test]
fn backlinks_missing_note_fails_nonzero() {
    let root = correction_vault("corr_backlinks_missing");
    let r = run(&root, &["backlinks", "Missing.md"]);
    assert_ne!(r.code, Some(0), "backlinks Missing.md must fail nonzero");
    assert!(!r.success, "backlinks Missing.md must not succeed");
}

#[test]
fn links_existing_empty_succeeds() {
    let root = correction_vault("corr_links_empty");
    // Ops/B.md exists but has no outgoing links -> success (empty results).
    let r = run(&root, &["links", "Ops/B.md"]);
    assert!(
        r.success,
        "links on existing note with no links must succeed: {}",
        r.stderr
    );
    assert_eq!(r.code, Some(0));
}

#[test]
fn backlinks_existing_empty_succeeds() {
    let root = correction_vault("corr_backlinks_empty");
    // Alone.md exists but has no incoming links -> success (empty results).
    let r = run(&root, &["backlinks", "Alone.md"]);
    assert!(
        r.success,
        "backlinks on existing note with no backlinks must succeed: {}",
        r.stderr
    );
    assert_eq!(r.code, Some(0));
}
