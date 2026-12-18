// BRAIN-CLI-1850f72c GraphJSON — machine-readable graph output.
//
// Covers --json for graph, links, backlinks, orphans:
//   - graph: {nodes:[strings], edges:[{source,target}], unresolved:[{source,target}]}
//   - links/backlinks: {note, results:[strings], count}
//   - orphans: {results:[strings], count}
//   - sorted normalized vault-relative IDs matching human semantics
//   - aliases, unresolved links, duplicate links, isolated and empty cases
//   - both flag positions (--json before and after the subcommand)
//   - nonzero JSON errors on missing/ambiguous notes and traversal failures
//
// Fixtures are fresh, unique, non-destructive directories under target/
// (no deletion), mirroring the other suites' convention.

use std::fs;
use std::os::unix::fs::PermissionsExt;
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
        .join("graph-json-fixtures")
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

fn json(stdout: &str) -> serde_json::Value {
    serde_json::from_str(stdout)
        .unwrap_or_else(|e| panic!("stdout must be one JSON object ({e}): {stdout:?}"))
}

/// Basic vault:
///   a.md — links to b (twice, once aliased) and to ghost (unresolved)
///   b.md — links back to a
///   c.md — isolated (no links, no incoming)
fn basic_vault(name: &str) -> PathBuf {
    let root = fixture(name);
    write(
        "a.md",
        "see [[b]] and [[b|an alias]] and [[ghost]]\n",
        &root,
    );
    write("b.md", "back to [[a]]\n", &root);
    write("c.md", "no links here\n", &root);
    root
}

// ---------------------------------------------------------------------------
// graph
// ---------------------------------------------------------------------------

#[test]
fn graph_json_shape_aliases_unresolved_sorted() {
    let root = basic_vault("gj_graph");
    let r = run(&root, &["--json", "graph"]);
    assert!(r.success, "{}", r.stderr);
    let v = json(&r.stdout);

    // nodes: sorted vault-relative stems.
    assert_eq!(v["nodes"], serde_json::json!(["a", "b", "c"]));

    // edges: duplicate/aliased links deduped, sorted by (source, target).
    assert_eq!(
        v["edges"],
        serde_json::json!([
            {"source": "a", "target": "b"},
            {"source": "b", "target": "a"}
        ]),
        "duplicate and aliased links must dedup: {}",
        r.stdout
    );

    // unresolved: missing target captured with the normalized candidate.
    assert_eq!(
        v["unresolved"],
        serde_json::json!([{"source": "a", "target": "ghost"}]),
        "{}",
        r.stdout
    );
}

#[test]
fn graph_json_empty_vault() {
    let root = fixture("gj_graph_empty");
    let r = run(&root, &["--json", "graph"]);
    assert!(r.success, "{}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["nodes"], serde_json::json!([]));
    assert_eq!(v["edges"], serde_json::json!([]));
    assert_eq!(v["unresolved"], serde_json::json!([]));
}

#[test]
fn graph_json_missing_note_arg_fails_with_json_error() {
    let root = basic_vault("gj_graph_missing");
    let r = run(&root, &["--json", "graph", "nope"]);
    assert!(!r.success, "missing note must fail nonzero");
    let v = json(&r.stdout);
    assert!(v["error"].is_string(), "JSON error object: {}", r.stdout);
}

#[test]
fn graph_json_ambiguous_note_arg_fails_with_json_error() {
    let root = fixture("gj_graph_ambig");
    write("x/one.md", "first\n", &root);
    write("y/one.md", "second\n", &root);
    let r = run(&root, &["--json", "graph", "one"]);
    assert!(!r.success, "ambiguous note must fail nonzero");
    let v = json(&r.stdout);
    assert!(v["error"].is_string(), "JSON error object: {}", r.stdout);
}

// ---------------------------------------------------------------------------
// links / backlinks
// ---------------------------------------------------------------------------

#[test]
fn links_json_shape_aliases_and_duplicates_deduped() {
    let root = basic_vault("gj_links");
    let r = run(&root, &["--json", "links", "a"]);
    assert!(r.success, "{}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["note"], serde_json::json!("a"));
    // [[b]] and [[b|an alias]] dedup to one; [[ghost]] is unresolved, not a result.
    assert_eq!(v["results"], serde_json::json!(["b"]));
    assert_eq!(v["count"], serde_json::json!(1));
}

#[test]
fn links_json_accepts_path_and_extension_forms() {
    let root = fixture("gj_links_forms");
    write("x/one.md", "links to [[y]]\n", &root);
    write("x/y.md", "target\n", &root);

    // Exact vault-relative path form.
    let r = run(&root, &["--json", "links", "x/one"]);
    assert!(r.success, "{}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["note"], serde_json::json!("x/one"));
    assert_eq!(v["results"], serde_json::json!(["x/y"]));

    // .md extension is stripped by normalization.
    let r2 = run(&root, &["--json", "links", "x/one.md"]);
    assert!(r2.success, "{}", r2.stderr);
    assert_eq!(json(&r2.stdout)["note"], serde_json::json!("x/one"));
}

#[test]
fn links_json_missing_note_fails_with_json_error() {
    let root = basic_vault("gj_links_missing");
    let r = run(&root, &["--json", "links", "nope"]);
    assert!(!r.success, "missing note must fail nonzero");
    let v = json(&r.stdout);
    assert!(v["error"].is_string(), "JSON error object: {}", r.stdout);
}

#[test]
fn links_json_ambiguous_note_fails_with_json_error() {
    let root = fixture("gj_links_ambig");
    write("x/one.md", "first\n", &root);
    write("y/one.md", "second\n", &root);
    let r = run(&root, &["--json", "links", "one"]);
    assert!(!r.success, "ambiguous note must fail nonzero");
    let v = json(&r.stdout);
    assert!(v["error"].is_string(), "JSON error object: {}", r.stdout);
}

#[test]
fn backlinks_json_shape_and_isolated_note() {
    let root = basic_vault("gj_backlinks");

    // b has one backlink (a).
    let r = run(&root, &["--json", "backlinks", "b"]);
    assert!(r.success, "{}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["note"], serde_json::json!("b"));
    assert_eq!(v["results"], serde_json::json!(["a"]));
    assert_eq!(v["count"], serde_json::json!(1));

    // c is isolated: empty results, count 0, still exit 0.
    let r2 = run(&root, &["--json", "backlinks", "c"]);
    assert!(r2.success, "isolated note must succeed: {}", r2.stderr);
    let v2 = json(&r2.stdout);
    assert_eq!(v2["note"], serde_json::json!("c"));
    assert_eq!(v2["results"], serde_json::json!([]));
    assert_eq!(v2["count"], serde_json::json!(0));
}

#[test]
fn backlinks_json_missing_note_fails_with_json_error() {
    let root = basic_vault("gj_backlinks_missing");
    let r = run(&root, &["--json", "backlinks", "nope"]);
    assert!(!r.success, "missing note must fail nonzero");
    let v = json(&r.stdout);
    assert!(v["error"].is_string(), "JSON error object: {}", r.stdout);
}

// ---------------------------------------------------------------------------
// orphans
// ---------------------------------------------------------------------------

#[test]
fn orphans_json_shape_isolated_notes() {
    let root = basic_vault("gj_orphans");
    let r = run(&root, &["--json", "orphans"]);
    assert!(r.success, "{}", r.stderr);
    let v = json(&r.stdout);
    // Only c has no incoming links; a and b are linked to.
    assert_eq!(v["results"], serde_json::json!(["c"]));
    assert_eq!(v["count"], serde_json::json!(1));
}

#[test]
fn orphans_json_empty_vault() {
    let root = fixture("gj_orphans_empty");
    let r = run(&root, &["--json", "orphans"]);
    assert!(r.success, "{}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["results"], serde_json::json!([]));
    assert_eq!(v["count"], serde_json::json!(0));
}

// ---------------------------------------------------------------------------
// Flag positions and traversal errors
// ---------------------------------------------------------------------------

#[test]
fn json_flag_works_before_and_after_subcommand() {
    let root = basic_vault("gj_positions");
    for args in [
        vec!["--json", "graph"],
        vec!["graph", "--json"],
        vec!["--json", "links", "a"],
        vec!["links", "a", "--json"],
        vec!["--json", "backlinks", "b"],
        vec!["backlinks", "b", "--json"],
        vec!["--json", "orphans"],
        vec!["orphans", "--json"],
    ] {
        let r = run(&root, &args);
        assert!(r.success, "{:?} must succeed: {}", &args, r.stderr);
        // stdout must be exactly one JSON object (parseable, no noise).
        let v: serde_json::Value = serde_json::from_str(&r.stdout).unwrap_or_else(|e| {
            panic!(
                "{:?} must emit one JSON object ({e}): {:?}",
                &args, r.stdout
            )
        });
        assert!(v.is_object(), "{:?} must emit a JSON object", &args);
    }
}

#[test]
fn traversal_error_fails_with_json_error() {
    let root = fixture("gj_traversal");
    write("a.md", "see [[b]]\n", &root);
    write("b.md", "target\n", &root);
    write("locked/secret.md", "hidden\n", &root);

    // Make the subdirectory unreadable: traversal must fail closed.
    let locked = root.join("locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod 000");

    let r = run(&root, &["--json", "graph"]);
    // Restore permissions before asserting (fixture stays non-destructive).
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("chmod restore");

    assert!(!r.success, "traversal failure must fail nonzero");
    let v = json(&r.stdout);
    assert!(v["error"].is_string(), "JSON error object: {}", r.stdout);
    assert!(
        !r.stdout.contains("hidden"),
        "must not leak content: {}",
        r.stdout
    );
}
