// BRAIN-CLI-1850f72c FinishE — practical CLI agent integration, verified through
// the actual executable against an isolated synthetic fixture.
//
// Contract under test (the FinishE agent seam):
//   - JSON line framing: `brain --json find-batch` reads one query per stdin
//     line and writes exactly one single-line JSON object per query to stdout,
//     flushed per response, in order.
//   - Natural questions: question-word/stopword-laden queries still rank the
//     right note inside the top five (95% top-five target; this suite asserts
//     100% on its deterministic question set).
//   - Correct source citation: every find result carries a vault-relative
//     path, a 1-based line that actually contains the matched text, a bounded
//     snippet, and a reason tier.
//   - Error handling: bad queries, missing --json, and bad vaults fail closed
//     with a single JSON error object and nonzero exit; a failing batch line
//     stops the batch without processing later lines.
//   - Graph / exact-search interop: `graph --json` nodes are exactly the stems
//     `find` resolves at its exact tier, and `search --json` cites the same
//     path+line `find` cites.
//   - Freshness/privacy guards: a long-lived batch reflects vault edits
//     between queries (no stale cache), and error output never echoes the
//     vault path or query content.
//
// Latency targets (median <50ms, p95 <100ms per batch query) are measured and
// printed, not hard-asserted, mirroring the latency suite's convention; a
// generous hang guard is asserted instead. Fixtures are fresh, unique,
// non-destructive directories under target/ (no deletion).

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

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
        .join("six-integration-fixtures")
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
        let mut si = child.stdin.take().expect("stdin");
        si.write_all(stdin_text.as_bytes()).expect("write stdin");
    }
    let out = child.wait_with_output().expect("wait brain");
    Run {
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        code: out.status.code(),
        success: out.status.success(),
    }
}

/// Parse stdout as a single JSON document, failing with the raw output.
fn json(stdout: &str) -> serde_json::Value {
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout is not a single JSON document ({e}): {stdout:?}"))
}

/// The synthetic FinishE fixture vault: 12 notes, two resolved wikilinks, one
/// unresolved link, and enough keyword spread for natural-question ranking.
fn build_vault(name: &str) -> PathBuf {
    let root = fixture(name);
    write(
        "Release Policy.md",
        "# Release Policy\n\n## Release Policy\n\nThe release policy defines the freeze window before each launch.\nBuilds are frozen 48 hours before release day.\n",
        &root,
    );
    write(
        "Backup Schedule.md",
        "# Backup Schedule\n\nThe backup schedule runs nightly at 02:00.\nRetention is 30 days for full backups.\n",
        &root,
    );
    write(
        "On-Call Rotation.md",
        "# On-Call Rotation\n\nThe on-call rotation swaps every Tuesday.\nEscalation follows the on-call rotation chart.\n",
        &root,
    );
    write(
        "Incident Runbook.md",
        "# Incident Runbook\n\nFollow the incident runbook when paging fires.\nSee [[Release Policy]] and [[Backup Schedule]].\n",
        &root,
    );
    write(
        "Meeting Notes.md",
        "# Meeting Notes\n\nWeekly meeting notes cover roadmap and blockers.\n",
        &root,
    );
    write(
        "Book Club.md",
        "# Book Club\n\nBook club meets thursday to discuss the current chapter.\n",
        &root,
    );
    write(
        "Grocery List.md",
        "# Grocery List\n\nMilk, eggs, bread, coffee.\n",
        &root,
    );
    write(
        "Reading Queue.md",
        "# Reading Queue\n\nBooks to read: compilers, databases, networking.\n",
        &root,
    );
    write(
        "Travel Plans.md",
        "# Travel Plans\n\nFlight, hotel, and itinerary for the offsite.\n",
        &root,
    );
    write(
        "Recipe Index.md",
        "# Recipe Index\n\nSoup, salad, and dessert ideas for the week.\n",
        &root,
    );
    write(
        "Garden Notes.md",
        "# Garden Notes\n\nTomatoes, basil, and compost tips.\n",
        &root,
    );
    write(
        "Draft Note.md",
        "# Draft Note\n\nUnfinished draft linking to [[Nonexistent Target]].\n",
        &root,
    );
    root
}

/// Natural questions an agent would actually ask, with the note each must
/// rank inside the top five.
const QUESTIONS: &[(&str, &str)] = &[
    ("what is the release policy", "Release Policy.md"),
    ("where do I find the backup schedule", "Backup Schedule.md"),
    ("how does the on-call rotation work", "On-Call Rotation.md"),
    ("when is the incident runbook used", "Incident Runbook.md"),
    ("what do we discuss at book club", "Book Club.md"),
    ("what are the meeting notes for", "Meeting Notes.md"),
    ("how long is backup retention", "Backup Schedule.md"),
    ("who covers the on-call rotation", "On-Call Rotation.md"),
];

/// A long-lived `find-batch` process driven one query at a time, so framing,
/// streaming, freshness, and per-query latency can all be observed.
struct Batch {
    child: Child,
    stdin: Option<ChildStdin>,
    reader: BufReader<ChildStdout>,
    finished: bool,
}

impl Batch {
    fn spawn(vault: &Path, limit: usize) -> Batch {
        let mut child = Command::new(bin())
            .arg("--vault")
            .arg(vault.to_str().expect("utf8 vault path"))
            .args(["--json", "find-batch", "--limit", &limit.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn find-batch");
        let stdin = child.stdin.take().expect("batch stdin");
        let stdout = child.stdout.take().expect("batch stdout");
        Batch {
            child,
            stdin: Some(stdin),
            reader: BufReader::new(stdout),
            finished: false,
        }
    }

    /// Write one query, flush, and read exactly one result line. Returns the
    /// parsed response and the round-trip duration. The batch flushes stdout
    /// after every response, so this returns as soon as the query is answered.
    fn query(&mut self, q: &str) -> (serde_json::Value, Duration) {
        let start = Instant::now();
        let stdin = self.stdin.as_mut().expect("batch stdin still open");
        writeln!(stdin, "{q}").expect("write query to batch");
        stdin.flush().expect("flush batch stdin");
        let mut line = String::new();
        let n = self
            .reader
            .read_line(&mut line)
            .expect("read batch result line");
        assert!(n > 0, "batch closed stdout before answering {q:?}");
        let v = serde_json::from_str(line.trim())
            .unwrap_or_else(|e| panic!("batch result is not JSON: {e}\nline={line}"));
        (v, start.elapsed())
    }

    /// Close stdin (EOF) and return the exit status.
    fn finish(mut self) -> std::process::ExitStatus {
        self.stdin = None;
        self.finished = true;
        self.child.wait().expect("wait find-batch")
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        self.stdin = None;
        if !self.finished {
            let _ = self.child.wait();
        }
    }
}

fn median_ms(mut xs: Vec<f64>) -> f64 {
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = xs.len();
    if n == 0 {
        return 0.0;
    }
    if n % 2 == 1 {
        xs[n / 2]
    } else {
        (xs[n / 2 - 1] + xs[n / 2]) / 2.0
    }
}

fn p95_ms(mut xs: Vec<f64>) -> f64 {
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = xs.len();
    if n == 0 {
        return 0.0;
    }
    // Nearest-rank p95.
    let idx = ((0.95 * n as f64).ceil() as usize)
        .saturating_sub(1)
        .min(n - 1);
    xs[idx]
}

// ---------------------------------------------------------------------------
// JSON line framing: one query in, exactly one single-line JSON object out,
// flushed per response, in order.
// ---------------------------------------------------------------------------

#[test]
fn find_batch_streams_one_json_object_per_query_line() {
    let root = build_vault("framing");

    let mut batch = Batch::spawn(&root, 5);
    let queries = [
        "what is the release policy",
        "backup schedule",
        "meeting notes",
    ];
    for q in queries {
        let (v, _) = batch.query(q);
        assert!(v.is_object(), "response must be a JSON object: {v}");
        assert!(v["count"].is_number(), "count must be a number: {v}");
        assert!(v["results"].is_array(), "results must be an array: {v}");
        assert!(
            v["truncated"].is_boolean(),
            "truncated must be a boolean: {v}"
        );
    }
    let status = batch.finish();
    assert!(
        status.success(),
        "find-batch must exit 0 after EOF: {status}"
    );
}

// ---------------------------------------------------------------------------
// Natural questions: top-five ranking + measured latency against the
// median <50ms / p95 <100ms targets (printed, hang-guarded).
// ---------------------------------------------------------------------------

#[test]
fn natural_questions_rank_the_right_note_in_top_five() {
    let root = build_vault("questions");

    let mut batch = Batch::spawn(&root, 5);
    let mut latencies: Vec<f64> = Vec::new();
    let mut hits = 0usize;
    for (q, expected) in QUESTIONS {
        let (v, dt) = batch.query(q);
        latencies.push(dt.as_secs_f64() * 1000.0);
        let results = v["results"].as_array().expect("results array");
        assert!(
            results.len() <= 5,
            "limit 5 must cap results for {q:?}: {}",
            v
        );
        let paths: Vec<&str> = results
            .iter()
            .map(|r| r["path"].as_str().unwrap_or(""))
            .collect();
        assert!(
            v["count"].as_u64().unwrap_or(0) >= 1,
            "question {q:?} must match at least one note: {v}"
        );
        if paths.contains(expected) {
            hits += 1;
        } else {
            panic!("question {q:?} must rank {expected:?} in the top five, got {paths:?}");
        }
    }

    // No-hit determinism: a query with no overlap is valid JSON, count 0.
    let (v, _) = batch.query("quantum flux capacitor");
    assert_eq!(v["count"], 0, "no-hit query must report count 0: {v}");
    assert!(v["results"].as_array().unwrap().is_empty());
    assert_eq!(v["truncated"], false);
    let status = batch.finish();
    assert!(status.success(), "find-batch must exit 0: {status}");

    assert_eq!(hits, QUESTIONS.len(), "every question must hit top five");

    let n_queries = latencies.len();
    let med = median_ms(latencies.clone());
    let p95 = p95_ms(latencies);
    println!(
        "FinishE batch latency over {} queries: median {:.2}ms p95 {:.2}ms (targets: median <50ms, p95 <100ms)",
        n_queries, med, p95
    );
    // Hang guard only — the <50ms/<100ms targets are reported above, not
    // hard-asserted, mirroring the latency suite's no-timing convention.
    assert!(med < 500.0, "median batch latency regressed: {med:.2}ms");
    assert!(p95 < 1000.0, "p95 batch latency regressed: {p95:.2}ms");
}

// ---------------------------------------------------------------------------
// Correct source citation: path, 1-based line that really contains the match,
// bounded snippet, reason tier.
// ---------------------------------------------------------------------------

#[test]
fn find_citations_point_at_real_source_lines() {
    let root = build_vault("citations");

    // Phrase-tier citation: the cited line must contain the phrase.
    let r = run(&root, &["--json", "find", "freeze window"]);
    assert!(r.success, "find failed: {}", r.stderr);
    let v = json(&r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert!(!results.is_empty(), "expected a match: {v}");
    let top = &results[0];
    assert_eq!(top["path"], "Release Policy.md", "top citation: {v}");
    assert_eq!(top["reason"], "phrase", "reason tier: {v}");

    let line = top["line"].as_u64().expect("1-based line number");
    assert!(line >= 1, "line numbers are 1-based: {v}");
    let content = fs::read_to_string(root.join("Release Policy.md")).expect("read fixture");
    let lines: Vec<&str> = content.lines().collect();
    assert!(
        (line as usize) <= lines.len(),
        "cited line {} out of bounds ({} lines): {v}",
        line,
        lines.len()
    );
    let cited = lines[line as usize - 1].to_lowercase();
    assert!(
        cited.contains("freeze window"),
        "cited line must contain the matched phrase: {cited:?}"
    );

    let snippet = top["snippet"].as_str().expect("snippet string");
    assert!(!snippet.is_empty(), "snippet must not be empty: {v}");
    assert!(
        snippet.chars().count() <= 200,
        "snippet must stay bounded at 200 chars: {}",
        snippet.chars().count()
    );
    assert!(
        snippet.to_lowercase().contains("freeze window"),
        "snippet must carry the evidence: {snippet:?}"
    );

    // Exact stem tier: a question-shaped query resolving to the filename.
    let r = run(&root, &["--json", "find", "release policy"]);
    assert!(r.success, "find failed: {}", r.stderr);
    let v = json(&r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["path"], "Release Policy.md", "exact stem: {v}");
    assert_eq!(results[0]["reason"], "filename", "exact stem tier: {v}");
}

// ---------------------------------------------------------------------------
// Error handling: fail closed with one JSON error object, nonzero exit, no
// leakage of query content or vault paths.
// ---------------------------------------------------------------------------

#[test]
fn find_batch_error_fails_closed_and_does_not_leak() {
    let root = build_vault("errors");

    // A bad query line stops the batch: the valid earlier query still gets
    // its response line, then exactly one error object, exit 1, later lines
    // unprocessed, no echo of the query or the vault path.
    let r = run_stdin(&root, &["--json", "find-batch"], "alpha\n!!!\nbravo\n");
    assert!(!r.success, "bad query must exit nonzero");
    assert_eq!(r.code, Some(1), "exit code must be 1: {}", r.stderr);
    let lines: Vec<&str> = r.stdout.lines().collect();
    assert_eq!(
        lines.len(),
        2,
        "one response for the valid query plus one error line; later queries unprocessed: {:?}",
        r.stdout
    );
    let v = json(lines[1]);
    assert_eq!(v["error"], "find-batch query failed", "error object: {v}");
    assert!(
        !r.stdout.contains("!!!"),
        "error output must not echo the query: {:?}",
        r.stdout
    );
    assert!(
        !r.stdout.contains(root.to_str().unwrap()),
        "error output must not echo the vault path: {:?}",
        r.stdout
    );

    // find-batch without --json is rejected with a JSON error object.
    let r = run_stdin(&root, &["find-batch"], "alpha\n");
    assert!(!r.success, "find-batch without --json must fail");
    let v = json(&r.stdout);
    assert!(
        v["error"].as_str().unwrap_or("").contains("--json"),
        "error must mention --json: {v}"
    );

    // A punctuation-only query fails closed in single find mode too.
    let r = run(&root, &["--json", "find", "!!!"]);
    assert!(!r.success, "punctuation-only query must fail");
    let v = json(&r.stdout);
    assert!(v["error"].is_string(), "error object expected: {v}");

    // A missing vault fails closed with a JSON error object. The path is
    // unique per run and never created (validate_vault fails before any I/O).
    let missing = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join(format!(
            "six-integration-no-such-vault-{}",
            std::process::id()
        ));
    let out = Command::new(bin())
        .arg("--vault")
        .arg(&missing)
        .args(["--json", "find", "alpha"])
        .output()
        .expect("run brain");
    assert!(!out.status.success(), "missing vault must exit nonzero");
    let v = serde_json::from_slice::<serde_json::Value>(&out.stdout)
        .unwrap_or_else(|e| panic!("missing-vault stdout is not JSON ({e})"));
    assert!(v["error"].is_string(), "error object expected: {v}");
}

// ---------------------------------------------------------------------------
// Graph / exact-search interop: graph nodes are the stems find resolves at
// its exact tier; search cites the same path+line find cites.
// ---------------------------------------------------------------------------

#[test]
fn graph_json_interoperates_with_exact_find() {
    let root = build_vault("graph-interop");

    let r = run(&root, &["--json", "graph"]);
    assert!(r.success, "graph failed: {}", r.stderr);
    let v = json(&r.stdout);
    let nodes: Vec<&str> = v["nodes"]
        .as_array()
        .expect("nodes array")
        .iter()
        .map(|n| n.as_str().unwrap_or(""))
        .collect();
    for expected in [
        "Release Policy",
        "Backup Schedule",
        "On-Call Rotation",
        "Incident Runbook",
        "Draft Note",
    ] {
        assert!(nodes.contains(&expected), "node {expected:?} missing: {v}");
    }
    let edges: Vec<(String, String)> = v["edges"]
        .as_array()
        .expect("edges array")
        .iter()
        .map(|e| {
            (
                e["source"].as_str().unwrap_or("").to_string(),
                e["target"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    assert!(
        edges.contains(&("Incident Runbook".to_string(), "Release Policy".to_string())),
        "resolved edge missing: {edges:?}"
    );
    assert!(
        edges.contains(&(
            "Incident Runbook".to_string(),
            "Backup Schedule".to_string()
        )),
        "resolved edge missing: {edges:?}"
    );
    let unresolved: Vec<(String, String)> = v["unresolved"]
        .as_array()
        .expect("unresolved array")
        .iter()
        .map(|e| {
            (
                e["source"].as_str().unwrap_or("").to_string(),
                e["target"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    assert!(
        unresolved.contains(&("Draft Note".to_string(), "Nonexistent Target".to_string())),
        "unresolved link must be reported, not guessed: {unresolved:?}"
    );

    // Exact-tier interop: every graph node stem resolves via find's exact
    // filename tier to that same note.
    for node in ["Backup Schedule", "On-Call Rotation", "Meeting Notes"] {
        let r = run(&root, &["--json", "find", node]);
        assert!(r.success, "find {node:?} failed: {}", r.stderr);
        let v = json(&r.stdout);
        let results = v["results"].as_array().expect("results array");
        assert_eq!(
            results[0]["path"],
            format!("{node}.md"),
            "graph node {node:?} must resolve exactly: {v}"
        );
        assert_eq!(results[0]["reason"], "filename", "exact tier: {v}");
    }

    // Reverse direction: a find citation's stem is a graph node.
    let r = run(&root, &["--json", "find", "release policy"]);
    let v = json(&r.stdout);
    let path = v["results"][0]["path"].as_str().expect("path");
    let stem = path.trim_end_matches(".md");
    assert!(nodes.contains(&stem), "citation stem {stem:?} not a node");

    // A graph note argument that does not resolve fails closed.
    let r = run(&root, &["--json", "graph", "Nonexistent Note"]);
    assert!(!r.success, "unresolvable graph note must fail");
    let v = json(&r.stdout);
    assert!(v["error"].is_string(), "error object expected: {v}");
}

#[test]
fn search_json_agrees_with_find_citations() {
    let root = build_vault("search-interop");

    let s = run(&root, &["--json", "search", "freeze window"]);
    assert!(s.success, "search failed: {}", s.stderr);
    let sv = json(&s.stdout);
    assert!(
        sv["count"].as_u64().unwrap_or(0) >= 1,
        "search must match: {sv}"
    );
    let sres = sv["results"]
        .as_array()
        .expect("results array")
        .iter()
        .find(|r| r["path"] == "Release Policy.md")
        .unwrap_or_else(|| panic!("search must cite Release Policy.md: {sv}"));

    let f = run(&root, &["--json", "find", "freeze window"]);
    assert!(f.success, "find failed: {}", f.stderr);
    let fv = json(&f.stdout);
    let ftop = &fv["results"][0];
    assert_eq!(ftop["path"], sres["path"], "path agreement");
    assert_eq!(ftop["line"], sres["line"], "line agreement");
}

// ---------------------------------------------------------------------------
// Freshness: a long-lived batch reflects vault edits between queries — the
// latency targets are never met by serving stale cache.
// ---------------------------------------------------------------------------

#[test]
fn batch_reflects_vault_edits_between_queries() {
    let root = build_vault("freshness");

    let mut batch = Batch::spawn(&root, 5);
    let (v, _) = batch.query("zebra stripes");
    assert_eq!(v["count"], 0, "term absent before the edit: {v}");

    write(
        "Zebra Notes.md",
        "# Zebra Notes\n\nzebra stripes migration plan.\n",
        &root,
    );

    let (v, _) = batch.query("zebra stripes");
    assert!(
        v["count"].as_u64().unwrap_or(0) >= 1,
        "batch must see the new note on the next query: {v}"
    );
    assert_eq!(
        v["results"][0]["path"], "Zebra Notes.md",
        "new note must rank: {v}"
    );
    let status = batch.finish();
    assert!(status.success(), "find-batch must exit 0: {status}");
}
