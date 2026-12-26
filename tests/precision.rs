//! FP-TYPO-02 precision tests — the trimmed single-alphabetic-word guard
//! gates BOTH the typo and forms fallbacks before either runs.
//!
//! Fixture vault:
//! - secrets.md: stem "secrets", body deliberately unrelated (no "secret"
//!   token in content), so only fallback paths can ever recover it.
//! - logging.md: body contains "secrets", giving ordinary phrase matching a
//!   legitimate positive while the token "secret" never matches its content.
//!
//! Verified through both `find --json` and `find-batch --json` (the cached
//! path):
//! - `../../secret` and `secret!` recover nothing (the guard disqualifies
//!   the raw query before either fallback runs).
//! - alphabetic `secret` still matches logging.md through ordinary phrase
//!   matching (the guard does not break ordinary matching).
//! - unrelated exact: `secrets` exactly matches the secrets.md stem (tier 1
//!   filename) despite its unrelated body.
//! - valid typo: `secretss` still recovers secrets.md via the typo fallback.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

fn bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_brain"))
}

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Fresh, unique, non-destructive fixture dir under target/ (no deletion).
fn fixture(name: &str) -> PathBuf {
    let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("precision-fixtures")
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

/// Build the FP-TYPO-02 fixture vault (see module docs).
fn precision_vault(name: &str) -> PathBuf {
    let root = fixture(name);
    write("secrets.md", "# Notes\nbody text\n", &root);
    write(
        "logging.md",
        "# Logging\nthe secrets rotation schedule\n",
        &root,
    );
    root
}

struct Run {
    stdout: String,
    stderr: String,
    success: bool,
}

fn run(vault: &Path, args: &[&str]) -> Run {
    let mut full = vec!["--vault"];
    full.push(vault.to_str().expect("utf8 vault path"));
    full.extend_from_slice(args);
    let out = Command::new(bin()).args(&full).output().expect("run brain");
    Run {
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        success: out.status.success(),
    }
}

fn json(stdout: &str) -> serde_json::Value {
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout is not a single JSON document: {e}\nstdout={stdout}"))
}

/// Run `find-batch --limit 5 --json` with one query per stdin line; returns
/// one parsed JSON document per query, in order.
fn run_batch(vault: &Path, queries: &[&str]) -> Vec<serde_json::Value> {
    let mut child = Command::new(bin())
        .args([
            "--vault",
            vault.to_str().expect("utf8 vault path"),
            "find-batch",
            "--limit",
            "5",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn brain find-batch");
    {
        let mut stdin = child.stdin.take().expect("stdin");
        for q in queries {
            writeln!(stdin, "{q}").expect("write query");
        }
    }
    let out = child.wait_with_output().expect("wait brain");
    assert!(
        out.status.success(),
        "find-batch must exit 0: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    // One streamed JSON document per query; parse the value sequence.
    serde_json::Deserializer::from_str(&stdout)
        .into_iter::<serde_json::Value>()
        .map(|r| r.expect("valid JSON document per query"))
        .collect()
}

// ---------------------------------------------------------------------------
// Negatives: the guard disqualifies non-word queries before either fallback
// ---------------------------------------------------------------------------

#[test]
fn traversal_query_recovers_nothing() {
    let root = precision_vault("traversal");
    // FP-TYPO-02 repro: "../../secret" tokenizes to "secret" and used to
    // recover secrets.md via the typo fallback. The guard now disqualifies
    // the raw query (path characters) before either fallback runs.
    let r = run(&root, &["find", "../../secret", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 0,
        "traversal query recovers nothing: {}",
        r.stdout
    );
    assert_eq!(v["truncated"], false);
    assert_eq!(v["results"].as_array().expect("results").len(), 0);
}

#[test]
fn punctuated_query_recovers_nothing() {
    let root = precision_vault("punctuated");
    // "secret!" carries punctuation: the guard disqualifies it for both
    // fallbacks, and ordinary matching finds nothing (content has "secrets",
    // not the phrase "secret!").
    let r = run(&root, &["find", "secret!", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 0,
        "punctuated query recovers nothing: {}",
        r.stdout
    );
    assert_eq!(v["results"].as_array().expect("results").len(), 0);
}

// ---------------------------------------------------------------------------
// Positives: ordinary matching, unrelated exact stem, and valid typo
// ---------------------------------------------------------------------------

#[test]
fn alphabetic_secret_matches_ordinary_phrase() {
    let root = precision_vault("alpha");
    // "secret" is a single alphabetic word: ordinary phrase matching still
    // fires on logging.md (its body contains "secrets"), proving the guard
    // change does not break ordinary matching.
    let r = run(&root, &["find", "secret", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 1,
        "alphabetic secret matches logging.md: {}",
        r.stdout
    );
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["path"], "logging.md");
    assert_eq!(results[0]["reason"], "phrase");
}

#[test]
fn unrelated_exact_stem_match() {
    let root = precision_vault("exact");
    // "secrets" exactly matches the secrets.md stem (tier 1 filename) even
    // though its body is unrelated; logging.md also phrase-matches ("secrets"
    // in body) at tier 3, so the exact stem match must sort first.
    let r = run(&root, &["find", "secrets", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 2, "secrets matches stem + phrase: {}", r.stdout);
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["path"], "secrets.md");
    assert_eq!(results[0]["reason"], "filename");
    assert_eq!(results[1]["path"], "logging.md");
    assert_eq!(results[1]["reason"], "phrase");
}

#[test]
fn valid_typo_still_recovers() {
    let root = precision_vault("validtypo");
    // "secretss" is a single alphabetic word one insertion from the stem
    // "secrets": the typo fallback still recovers secrets.md (ordinary
    // matching finds nothing — no content contains "secretss").
    let r = run(&root, &["find", "secretss", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 1,
        "valid typo recovers secrets.md: {}",
        r.stdout
    );
    let results = v["results"].as_array().expect("results array");
    assert_eq!(results[0]["path"], "secrets.md");
    assert_eq!(results[0]["reason"], "typo");
    assert!(
        results[0]["line"].is_null(),
        "typo match cites no line: {}",
        results[0]
    );
}

// ---------------------------------------------------------------------------
// find-batch parity: the cached path must gate the fallbacks identically
// ---------------------------------------------------------------------------

#[test]
fn find_batch_guards_traversal_and_punctuation() {
    let root = precision_vault("batch_neg");
    let docs = run_batch(&root, &["../../secret", "secret!"]);
    assert_eq!(docs.len(), 2, "one JSON document per query: {}", docs.len());
    assert_eq!(
        docs[0]["count"], 0,
        "batch traversal recovers nothing: {}",
        docs[0]
    );
    assert_eq!(
        docs[1]["count"], 0,
        "batch punctuated recovers nothing: {}",
        docs[1]
    );
}

#[test]
fn find_batch_preserves_positive_and_typo() {
    let root = precision_vault("batch_pos");
    let docs = run_batch(&root, &["secret", "secrets", "secretss"]);
    assert_eq!(docs.len(), 3, "one JSON document per query: {}", docs.len());
    // "secret": ordinary phrase match on logging.md.
    assert_eq!(docs[0]["count"], 1, "batch alphabetic secret: {}", docs[0]);
    assert_eq!(docs[0]["results"][0]["path"], "logging.md");
    assert_eq!(docs[0]["results"][0]["reason"], "phrase");
    // "secrets": exact stem match sorts first.
    assert_eq!(docs[1]["count"], 2, "batch exact stem: {}", docs[1]);
    assert_eq!(docs[1]["results"][0]["path"], "secrets.md");
    assert_eq!(docs[1]["results"][0]["reason"], "filename");
    // "secretss": valid typo recovery through the cached path.
    assert_eq!(docs[2]["count"], 1, "batch valid typo: {}", docs[2]);
    assert_eq!(docs[2]["results"][0]["path"], "secrets.md");
    assert_eq!(docs[2]["results"][0]["reason"], "typo");
}

// ---------------------------------------------------------------------------
// CycleA3: isolated single-file vaults (FP-TYPO-02 forms/typo separation)
//
// The CycleA3 brief asked to prove, in isolation, that a secrets.md-only
// vault recovers `secret` via the typo fallback and a logging.md-only vault
// recovers it via the forms fallback, with `../../secret` / `secret!` zero.
//
// EMPIRICAL FINDING (discrepancy with the brief, verified against the binary
// before writing these tests): the logging.md-only vault does NOT yield reason
// "forms" for query `secret` — it yields "phrase". `secret` is a substring of
// `secrets` in the body, so ordinary phrase matching (tier 3) fires before the
// fallback block is reached. More generally `secret` can never reach the forms
// fallback: every content token that strip-matches `secret` contains `secret`
// as a substring, so phrase matching always wins first. The forms fallback is
// only observable with an INFLECTED query against BASE content (query
// `secrets` vs a body containing `secret`), proven in
// `forms_only_needs_inflected_query` below.
// ---------------------------------------------------------------------------

fn isolated_vault(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = fixture(name);
    for (rel, content) in files {
        write(rel, content, &root);
    }
    root
}

#[test]
fn isolated_secrets_vault_typo_and_guards() {
    // secrets.md ONLY, unrelated body: `secret` must recover via the typo
    // fallback, and the guard must zero the traversal / punctuated queries.
    let root = isolated_vault("iso_secrets", &[("secrets.md", "# Notes\nbody text\n")]);

    // CLI (find --json).
    let r = run(&root, &["find", "secret", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 1,
        "isolated secrets vault: secret -> typo: {}",
        r.stdout
    );
    assert_eq!(v["results"][0]["path"], "secrets.md");
    assert_eq!(v["results"][0]["reason"], "typo");

    for q in ["../../secret", "secret!"] {
        let r = run(&root, &["find", q, "--json"]);
        assert!(r.success, "find must exit 0: {}", r.stderr);
        let v = json(&r.stdout);
        assert_eq!(
            v["count"], 0,
            "isolated secrets vault: {q} recovers nothing: {}",
            r.stdout
        );
    }

    // Batch (find-batch --json), same vault.
    let docs = run_batch(&root, &["secret", "../../secret", "secret!"]);
    assert_eq!(docs.len(), 3, "one JSON document per query: {}", docs.len());
    assert_eq!(
        docs[0]["count"], 1,
        "batch isolated secrets: secret -> typo: {}",
        docs[0]
    );
    assert_eq!(docs[0]["results"][0]["path"], "secrets.md");
    assert_eq!(docs[0]["results"][0]["reason"], "typo");
    assert_eq!(
        docs[1]["count"], 0,
        "batch isolated secrets: ../../secret zero: {}",
        docs[1]
    );
    assert_eq!(
        docs[2]["count"], 0,
        "batch isolated secrets: secret! zero: {}",
        docs[2]
    );
}

#[test]
fn isolated_logging_vault_phrase_and_guards() {
    // logging.md ONLY, body contains "secrets". The brief expected `secret`
    // to recover via the forms fallback here; empirically it recovers via
    // ORDINARY PHRASE matching, because `secret` is a substring of `secrets`.
    // This test pins the ACTUAL behavior (phrase) and the guard zeros.
    let root = isolated_vault(
        "iso_logging",
        &[("logging.md", "# Logging\nthe secrets rotation schedule\n")],
    );

    // CLI (find --json).
    let r = run(&root, &["find", "secret", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 1,
        "isolated logging vault: secret matches: {}",
        r.stdout
    );
    assert_eq!(v["results"][0]["path"], "logging.md");
    // ACTUAL reason is "phrase", NOT "forms" (see module comment above).
    assert_eq!(
        v["results"][0]["reason"], "phrase",
        "secret phrase-matches 'secrets' in body: {}",
        r.stdout
    );

    for q in ["../../secret", "secret!"] {
        let r = run(&root, &["find", q, "--json"]);
        assert!(r.success, "find must exit 0: {}", r.stderr);
        let v = json(&r.stdout);
        assert_eq!(
            v["count"], 0,
            "isolated logging vault: {q} recovers nothing: {}",
            r.stdout
        );
    }

    // Batch (find-batch --json), same vault.
    let docs = run_batch(&root, &["secret", "../../secret", "secret!"]);
    assert_eq!(docs.len(), 3, "one JSON document per query: {}", docs.len());
    assert_eq!(
        docs[0]["count"], 1,
        "batch isolated logging: secret matches: {}",
        docs[0]
    );
    assert_eq!(docs[0]["results"][0]["path"], "logging.md");
    assert_eq!(
        docs[0]["results"][0]["reason"], "phrase",
        "batch: secret is phrase, not forms: {}",
        docs[0]
    );
    assert_eq!(
        docs[1]["count"], 0,
        "batch isolated logging: ../../secret zero: {}",
        docs[1]
    );
    assert_eq!(
        docs[2]["count"], 0,
        "batch isolated logging: secret! zero: {}",
        docs[2]
    );
}

#[test]
fn forms_only_needs_inflected_query() {
    // The genuine forms-only observable: an INFLECTED query (`secrets`) against
    // BASE content (`secret`). `secrets` is not a substring of the body, so no
    // ordinary tier fires; the typo fallback misses (stem "logging" is far);
    // the forms suffix rule matches (strip("secrets") == strip("secret")).
    //
    // NOTE: this vault deliberately does NOT assert the guard zeros — with the
    // bare token `secret` in the body, `../../secret` and `secret!` tokenize to
    // `secret` and ordinary token matching fires (count 1, reason "token").
    // Guard-zeros are proven in the two isolated vaults above, whose bodies do
    // not contain the bare token `secret`.
    let root = isolated_vault(
        "iso_forms",
        &[("logging.md", "# Logging\nthe secret rotation schedule\n")],
    );

    // CLI (find --json).
    let r = run(&root, &["find", "secrets", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(
        v["count"], 1,
        "forms-only: inflected query recovers base content: {}",
        r.stdout
    );
    assert_eq!(v["results"][0]["path"], "logging.md");
    assert_eq!(
        v["results"][0]["reason"], "forms",
        "inflected query hits the forms fallback: {}",
        r.stdout
    );

    // Batch (find-batch --json), same vault.
    let docs = run_batch(&root, &["secrets"]);
    assert_eq!(docs.len(), 1, "one JSON document per query: {}", docs.len());
    assert_eq!(docs[0]["count"], 1, "batch forms-only: {}", docs[0]);
    assert_eq!(docs[0]["results"][0]["path"], "logging.md");
    assert_eq!(
        docs[0]["results"][0]["reason"], "forms",
        "batch: inflected query hits forms: {}",
        docs[0]
    );
}

// ---------------------------------------------------------------------------
// EVIDENCE-01: citation fidelity for previously-unsupported multilingual and
// short-token inputs. Test-only; no engine edits; no baseline claims.
//
// Fixture design (grounded by probing the binary before writing assertions):
// - The title carries NO literal. A literal repeated in the title would be
//   cited at the title line (first occurrence wins), hijacking the citation
//   away from the body supporting line.
// - Each literal appears exactly once, on its own body line (the supporting
//   line), distinct from the title.
// - Decoys are near-misses that do NOT contain any queried literal as a
//   substring ("cafe" lacks the acute accent; "日本" is a proper prefix of
//   "日本語"), so they must never be cited.
//
// Verified for both the cold path (find --json) and the cached batch path
// (find-batch --json): correct document, exact 1-based line, and evidence
// snippet.
// ---------------------------------------------------------------------------

#[test]
fn evidence_citation_fidelity_multilingual_and_short_tokens() {
    let root = isolated_vault(
        "evidence01",
        &[(
            "evidence.md",
            "# Multilingual evidence fixtures\n\
             \n\
             Locale note: 日本語 support confirmed.\n\
             Locale note: 国际化 support confirmed.\n\
             Accent note: café culture confirmed.\n\
             Accent note: naïve detail confirmed.\n\
             Accent note: résumé summary confirmed.\n\
             Short note: ci token confirmed.\n\
             Short note: cd token confirmed.\n\
             Decoy: cafe without accent is a near miss.\n\
             Decoy: 日本 partial is not the full literal.\n",
        )],
    );

    // (literal, expected 1-based supporting line, expected evidence snippet).
    // Lines: 1 title, 2 blank, 3 日本語, 4 国际化, 5 café, 6 naïve, 7 résumé,
    // 8 ci, 9 cd, 10-11 decoys.
    let cases: &[(&str, usize, &str)] = &[
        ("日本語", 3, "Locale note: 日本語 support confirmed."),
        ("国际化", 4, "Locale note: 国际化 support confirmed."),
        ("café", 5, "Accent note: café culture confirmed."),
        ("naïve", 6, "Accent note: naïve detail confirmed."),
        ("résumé", 7, "Accent note: résumé summary confirmed."),
        ("ci", 8, "Short note: ci token confirmed."),
        ("cd", 9, "Short note: cd token confirmed."),
    ];

    // Cold path: find --json, one query at a time.
    for (literal, line, snippet) in cases {
        let r = run(&root, &["find", literal, "--json"]);
        assert!(r.success, "find must exit 0: {}", r.stderr);
        let v = json(&r.stdout);
        assert_eq!(
            v["count"], 1,
            "cold {literal}: exactly one citation expected: {}",
            r.stdout
        );
        assert_eq!(
            v["results"][0]["path"], "evidence.md",
            "cold {literal}: document"
        );
        assert_eq!(
            v["results"][0]["line"], *line,
            "cold {literal}: exact 1-based supporting line: {}",
            r.stdout
        );
        assert_eq!(
            v["results"][0]["snippet"], *snippet,
            "cold {literal}: evidence snippet: {}",
            r.stdout
        );
    }

    // Cached batch path: find-batch --json, all literals in one run.
    let queries: Vec<&str> = cases.iter().map(|(l, _, _)| *l).collect();
    let docs = run_batch(&root, &queries);
    assert_eq!(docs.len(), cases.len(), "one JSON document per query");
    for (doc, (literal, line, snippet)) in docs.iter().zip(cases) {
        assert_eq!(doc["count"], 1, "batch {literal}: {}", doc);
        assert_eq!(
            doc["results"][0]["path"], "evidence.md",
            "batch {literal}: document"
        );
        assert_eq!(
            doc["results"][0]["line"], *line,
            "batch {literal}: exact 1-based supporting line: {}",
            doc
        );
        assert_eq!(
            doc["results"][0]["snippet"], *snippet,
            "batch {literal}: evidence snippet: {}",
            doc
        );
    }
}

// ---------------------------------------------------------------------------
// EVIDENCE-01 correction: "ci cd" is ONE quoted phrase query, not two separate
// literals. Isolated fixture workflow.md: heading "Build automation", blank,
// then the supporting line "Use ci cd to ship." on line 3. The phrase appears
// only on that body line (distinct from the heading), so the citation must be
// workflow.md / line 3 / the exact line snippet. Verified cold and batch.
// ---------------------------------------------------------------------------

#[test]
fn evidence_ci_cd_phrase_citation() {
    let root = isolated_vault(
        "workflow_cicd",
        &[("workflow.md", "# Build automation\n\nUse ci cd to ship.\n")],
    );

    // Cold path: find --json.
    let r = run(&root, &["find", "ci cd", "--json"]);
    assert!(r.success, "find must exit 0: {}", r.stderr);
    let v = json(&r.stdout);
    assert_eq!(v["count"], 1, "cold 'ci cd': one citation: {}", r.stdout);
    assert_eq!(
        v["results"][0]["path"], "workflow.md",
        "cold 'ci cd': document"
    );
    assert_eq!(
        v["results"][0]["line"], 3,
        "cold 'ci cd': exact 1-based line: {}",
        r.stdout
    );
    assert_eq!(
        v["results"][0]["snippet"], "Use ci cd to ship.",
        "cold 'ci cd': evidence snippet: {}",
        r.stdout
    );

    // Cached batch path: find-batch --json.
    let docs = run_batch(&root, &["ci cd"]);
    assert_eq!(docs.len(), 1, "one JSON document per query");
    assert_eq!(docs[0]["count"], 1, "batch 'ci cd': {}", docs[0]);
    assert_eq!(
        docs[0]["results"][0]["path"], "workflow.md",
        "batch 'ci cd': document"
    );
    assert_eq!(
        docs[0]["results"][0]["line"], 3,
        "batch 'ci cd': exact 1-based line: {}",
        docs[0]
    );
    assert_eq!(
        docs[0]["results"][0]["snippet"], "Use ci cd to ship.",
        "batch 'ci cd': evidence snippet: {}",
        docs[0]
    );
}
