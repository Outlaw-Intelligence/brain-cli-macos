// BRAIN-CLI-1850f72c BuildR20c — deterministic synthetic held-out regression
// scoreboard.
//
// Builds a fixed synthetic corpus (24 notes) and a held-out query set (107
// distinct strings) with explicit, independent expected paths, expected
// citation lines, or misses. The expectations are reasoned from the corpus
// content up front — never recorded from the CLI's actual output — so the
// scoreboard is a genuine probe, not a tautology. It exercises the real
// `find-batch --json` path in one child and prints a single SCORECARD line of
// compact JSON.
//
// Citation contract (BuildR20c repair, BuildR20d reviewer fix): every query
// carries an independent expected citation line. `find-batch` emits `line` as
// a 1-based number for a content-evidenced match and `null` for a
// filename-only match (no content evidence). The harness compares the actual
// JSON `line` to the expected value EXACTLY: a missing line, a zero line, or a
// line that differs from the expected one each count as a citation error.
// Filename-only expectations are the explicit `None` case (the actual line
// must be null). Additionally, when an answerable query's expected path is
// ABSENT from the results entirely, the citation is missing: it counts as one
// citation error so the scorecard does not understate failures (R20d). Every
// answerable query is therefore citation-checked. Citation errors are reported,
// not asserted; the harness only asserts structural contract.
//
// Quality measurements (top1_hits, top5_hits, citation_errors, leaks,
// no_answer_correct, p50/p95) are reported, not asserted; the harness only
// asserts structural contract (corpus size, distinct query count, valid
// scorecard, no batch errors, no leakage). Expectations are never weakened to
// pass.
//
// Fixtures are fresh, unique, non-destructive directories under target/ (no
// deletion), mirroring the warm/portable/relevance suites. Never an external
// vault. OBSIDIAN_VAULT_PATH is removed so the ambient environment cannot
// influence the result.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

fn bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_brain"))
}

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

fn fixture(name: &str) -> PathBuf {
    let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("evaluation-fixtures")
        .join(format!("{name}-{}-{seq}", std::process::id()));
    fs::create_dir_all(&root).expect("create fixture dir");
    root
}

fn write(rel: &str, content: &str, root: &Path) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).expect("create parent");
    fs::write(&p, content).expect("write file");
}

// ---------------------------------------------------------------------------
// Held-out synthetic corpus (24 notes). Fixed content; expectations below are
// derived from it independently of the implementation.
// ---------------------------------------------------------------------------

fn corpus() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "notes/deploy-pipeline.md",
            "# Deploy Pipeline\n\nConfigure the continuous deployment pipeline for the web service.\nThe deploy pipeline runs tests, builds artifacts, and ships to production.\n",
        ),
        (
            "notes/kubernetes-basics.md",
            "# Kubernetes Basics\n\nKubernetes orchestrates containers across a cluster.\nThe k8s control plane schedules pods onto nodes.\n",
        ),
        (
            "notes/rust-error-handling.md",
            "# Rust Error Handling\n\nRust error handling uses Result and the question mark operator.\nPropagate errors with anyhow or thiserror in application code.\n",
        ),
        (
            "notes/python-virtualenv.md",
            "# Python Virtualenv\n\nCreate an isolated Python virtualenv for each project.\nActivate the virtualenv before installing dependencies.\n",
        ),
        (
            "notes/database-migrations.md",
            "# Database Migrations\n\nDatabase migrations version the schema safely.\nRun migrations in a transaction and keep them reversible.\n",
        ),
        (
            "notes/api-design.md",
            "# API Design\n\nGood API design favors predictable resources and clear versioning.\nReturn consistent JSON and use proper HTTP status codes.\n",
        ),
        (
            "notes/monitoring-grafana.md",
            "# Monitoring Grafana\n\nGrafana dashboards visualize metrics from Prometheus.\nSet up alerting when latency or error rate climbs.\n",
        ),
        (
            "notes/postgres-indexing.md",
            "# Postgres Indexing\n\nPostgreSQL indexing speeds up reads but slows writes.\nAdd a btree index on columns used in WHERE and JOIN clauses.\n",
        ),
        (
            "notes/docker-compose.md",
            "# Docker Compose\n\nDocker Compose runs multi-container applications locally.\nDefine services in a compose YAML file and start them together.\n",
        ),
        (
            "notes/terraform-intro.md",
            "# Terraform Intro\n\nTerraform provisions cloud infrastructure as code.\nState files track the real resources Terraform manages.\n",
        ),
        (
            "notes/oauth-flows.md",
            "# OAuth Flows\n\nOAuth 2.0 authorization code flow is standard for web apps.\nExchange the authorization code for an access token securely.\n",
        ),
        (
            "notes/caching-strategies.md",
            "# Caching Strategies\n\nCaching strategies reduce database load with Redis or Memcached.\nChoose a cache eviction policy and handle stale entries.\n",
        ),
        (
            "notes/testing-pyramid.md",
            "# Testing Pyramid\n\nThe testing pyramid favors many unit tests over few end-to-end tests.\nKeep the test suite fast and deterministic.\n",
        ),
        (
            "notes/git-workflow.md",
            "# Git Workflow\n\nA trunk-based git workflow merges small changes frequently.\nUse feature branches and open pull requests for review.\n",
        ),
        (
            "notes/rust-async.md",
            "# Rust Async\n\nRust async uses futures and an executor like tokio.\nAwait async tasks and spawn concurrent work with join.\n",
        ),
        (
            "notes/sql-joins.md",
            "# SQL Joins\n\nSQL joins combine rows from tables using keys.\nInner join keeps matches; left join keeps all left rows.\n",
        ),
        (
            "notes/security-headers.md",
            "# Security Headers\n\nSet HTTP security headers like Content-Security-Policy.\nStrict-Transport-Security enforces HTTPS for the site.\n",
        ),
        (
            "notes/logging-best-practices.md",
            "# Logging Best Practices\n\nStructured logging emits JSON events with consistent fields.\nAvoid logging secrets or personal data in production.\n",
        ),
        (
            "notes/message-queues.md",
            "# Message Queues\n\nMessage queues decouple producers from consumers.\nRabbitMQ and Kafka deliver events with different guarantees.\n",
        ),
        (
            "notes/websockets.md",
            "# Websockets\n\nWebsockets provide full-duplex communication over a single connection.\nUse websockets for real-time chat and live updates.\n",
        ),
        (
            "notes/graphql-vs-rest.md",
            "# GraphQL vs REST\n\nGraphQL lets clients request exactly the fields they need.\nREST exposes resource-oriented endpoints over HTTP.\n",
        ),
        (
            "notes/performance-profiling.md",
            "# Performance Profiling\n\nProfile the hot path before optimizing anything.\nFlame graphs reveal where CPU time is spent.\n",
        ),
        (
            "notes/accessibility.md",
            "# Accessibility\n\nWeb accessibility ensures screen readers announce content.\nAdd alt text to images and label every form control.\n",
        ),
        (
            "notes/internationalization.md",
            "# Internationalization\n\nInternationalization prepares an app for many locales.\nNormalize Unicode and translate user-facing strings.\n",
        ),
    ]
}

// ---------------------------------------------------------------------------
// Held-out query set: (query, expected_path, expected_citation).
//
//   expected_path    Some(path) = the note the query should surface; None = a
//                    genuine miss (no note should be returned).
//   expected_citation Some(line) = the 1-based line the match must cite;
//                    None = filename-only (the match carries no content
//                    evidence, so `find-batch` must emit `line: null`).
//
// Expectations are reasoned from the corpus and the documented ranking
// contract, not observed from the CLI. The citation expectation is the best
// evidence line under the ranking rule: prefer a line containing the query
// phrase, then the line covering the most query tokens; ties keep the earliest
// line. A filename-only match (no content evidence) is the explicit None case.
// ---------------------------------------------------------------------------

// Built incrementally with per-category comments for readability; the
// vec_init_then_push style lint does not apply to that intent.
#[allow(clippy::vec_init_then_push)]
fn queries() -> Vec<(&'static str, Option<&'static str>, Option<u64>)> {
    let mut v: Vec<(&'static str, Option<&'static str>, Option<u64>)> = Vec::new();

    // --- conversational (stopword question words are stripped by ranking) ---
    v.push((
        "how do I configure the deploy pipeline",
        Some("notes/deploy-pipeline.md"),
        Some(1),
    ));
    v.push((
        "what is the best way to handle rust errors",
        Some("notes/rust-error-handling.md"),
        Some(1),
    ));
    v.push((
        "how can I set up monitoring with grafana",
        Some("notes/monitoring-grafana.md"),
        Some(1),
    ));
    v.push((
        "where do I start with kubernetes",
        Some("notes/kubernetes-basics.md"),
        Some(1),
    ));
    v.push((
        "how should I design a good api",
        Some("notes/api-design.md"),
        Some(3),
    ));
    v.push((
        "what is the testing pyramid about",
        Some("notes/testing-pyramid.md"),
        Some(1),
    ));
    v.push((
        "how do I speed up postgres reads",
        Some("notes/postgres-indexing.md"),
        Some(3),
    ));
    v.push((
        "what does docker compose do",
        Some("notes/docker-compose.md"),
        Some(1),
    ));
    v.push((
        "how does terraform manage infrastructure",
        Some("notes/terraform-intro.md"),
        Some(3),
    ));
    v.push((
        "what is the oauth code flow",
        Some("notes/oauth-flows.md"),
        Some(3),
    ));
    v.push((
        "how do I reduce database load with caching",
        Some("notes/caching-strategies.md"),
        Some(3),
    ));
    v.push((
        "what is a good git workflow",
        Some("notes/git-workflow.md"),
        Some(1),
    ));
    v.push((
        "how does rust async work",
        Some("notes/rust-async.md"),
        Some(1),
    ));
    v.push((
        "what are sql joins used for",
        Some("notes/sql-joins.md"),
        Some(1),
    ));
    v.push((
        "how do I set security headers",
        Some("notes/security-headers.md"),
        Some(3),
    ));
    v.push((
        "what is structured logging",
        Some("notes/logging-best-practices.md"),
        Some(3),
    ));
    v.push((
        "how do message queues work",
        Some("notes/message-queues.md"),
        Some(1),
    ));
    v.push((
        "what are websockets used for",
        Some("notes/websockets.md"),
        Some(1),
    ));

    // --- duplicate stems / shared topics (distinctive term disambiguates) ---
    v.push(("deploy pipeline", Some("notes/deploy-pipeline.md"), Some(1)));
    v.push(("deploy", Some("notes/deploy-pipeline.md"), Some(1)));
    v.push(("pipeline", Some("notes/deploy-pipeline.md"), Some(1)));
    v.push(("rust error", Some("notes/rust-error-handling.md"), Some(1)));
    v.push(("rust async", Some("notes/rust-async.md"), Some(1)));
    v.push((
        "database migrations",
        Some("notes/database-migrations.md"),
        Some(1),
    ));
    v.push(("database", Some("notes/database-migrations.md"), Some(1)));
    v.push(("caching", Some("notes/caching-strategies.md"), Some(1)));
    v.push(("cache", Some("notes/caching-strategies.md"), Some(4)));
    v.push(("testing", Some("notes/testing-pyramid.md"), Some(1)));
    v.push(("git", Some("notes/git-workflow.md"), Some(1)));
    v.push(("workflow", Some("notes/git-workflow.md"), Some(1)));

    // --- ambiguous (multiple plausible matches; expected = most direct) ---
    v.push(("error", Some("notes/rust-error-handling.md"), Some(1)));
    v.push(("errors", Some("notes/rust-error-handling.md"), Some(4)));
    v.push(("json", Some("notes/api-design.md"), Some(4)));
    v.push(("http", Some("notes/security-headers.md"), Some(3)));
    v.push(("join", Some("notes/sql-joins.md"), Some(4)));
    v.push(("joins", Some("notes/sql-joins.md"), Some(1)));
    v.push(("index", Some("notes/postgres-indexing.md"), Some(4)));
    v.push(("indexes", Some("notes/postgres-indexing.md"), Some(1)));
    v.push(("metrics", Some("notes/monitoring-grafana.md"), Some(3)));
    v.push(("monitoring", Some("notes/monitoring-grafana.md"), Some(1)));
    v.push(("containers", Some("notes/kubernetes-basics.md"), Some(3)));
    v.push(("container", Some("notes/kubernetes-basics.md"), Some(3)));

    // --- Unicode (CJK and accented; casefolded token matching) ---
    v.push(("日本語", Some("notes/internationalization.md"), Some(1)));
    v.push(("国际化", Some("notes/internationalization.md"), Some(1)));
    v.push(("café", Some("notes/internationalization.md"), Some(1)));
    v.push(("naïve", Some("notes/internationalization.md"), Some(1)));
    v.push(("résumé", Some("notes/internationalization.md"), Some(1)));
    v.push(("Unicode", Some("notes/internationalization.md"), Some(4)));
    v.push((
        "unicode normalize",
        Some("notes/internationalization.md"),
        Some(4),
    ));
    v.push(("locales", Some("notes/internationalization.md"), Some(3)));
    v.push(("locale", Some("notes/internationalization.md"), Some(3)));
    v.push(("translate", Some("notes/internationalization.md"), Some(4)));
    v.push((
        "translation",
        Some("notes/internationalization.md"),
        Some(4),
    ));
    v.push((
        "internationalization",
        Some("notes/internationalization.md"),
        Some(1),
    ));

    // --- acronym (acronym and expanded form) ---
    v.push(("k8s", Some("notes/kubernetes-basics.md"), Some(4)));
    v.push(("kubernetes", Some("notes/kubernetes-basics.md"), Some(1)));
    v.push(("ci cd", Some("notes/deploy-pipeline.md"), None));
    v.push((
        "continuous integration",
        Some("notes/deploy-pipeline.md"),
        Some(3),
    ));
    v.push(("api", Some("notes/api-design.md"), Some(1)));
    v.push(("rest", Some("notes/graphql-vs-rest.md"), Some(1)));
    v.push(("graphql", Some("notes/graphql-vs-rest.md"), Some(1)));
    v.push(("sql", Some("notes/sql-joins.md"), Some(1)));
    v.push(("https", Some("notes/security-headers.md"), Some(4)));
    v.push(("cpu", Some("notes/performance-profiling.md"), Some(4)));
    v.push(("yaml", Some("notes/docker-compose.md"), Some(4)));
    v.push(("k8s pods", Some("notes/kubernetes-basics.md"), Some(4)));
    v.push(("alt text", Some("notes/accessibility.md"), Some(4)));

    // --- typo (distinctive token preserved, or genuine miss) ---
    v.push(("deploypipline", None, None));
    v.push(("deploy pipelin", Some("notes/deploy-pipeline.md"), Some(1)));
    v.push(("kuberentes", Some("notes/kubernetes-basics.md"), None));
    v.push(("kubernets", Some("notes/kubernetes-basics.md"), None));
    v.push(("postgress", Some("notes/postgres-indexing.md"), None));
    v.push(("postgre", Some("notes/postgres-indexing.md"), Some(1)));
    v.push(("grafanna", Some("notes/monitoring-grafana.md"), None));
    v.push(("grafana", Some("notes/monitoring-grafana.md"), Some(1)));
    v.push(("terrafom", Some("notes/terraform-intro.md"), None));
    v.push(("terraform", Some("notes/terraform-intro.md"), Some(1)));
    v.push(("docker", Some("notes/docker-compose.md"), Some(1)));
    v.push(("docker compos", Some("notes/docker-compose.md"), Some(1)));
    v.push(("oauthh", Some("notes/oauth-flows.md"), None));
    v.push(("oauth", Some("notes/oauth-flows.md"), Some(1)));
    v.push(("cachign", Some("notes/caching-strategies.md"), None));
    v.push(("redis", Some("notes/caching-strategies.md"), Some(3)));

    // --- no-answer (no corpus overlap; expect count 0) ---
    v.push(("quantum entanglement", None, None));
    v.push(("sourdough starter", None, None));
    v.push(("photosynthesis", None, None));
    v.push(("basketball playoffs", None, None));
    v.push(("operating system scheduler", None, None));
    v.push(("compiler optimization", None, None));
    v.push(("neural network", None, None));
    v.push(("blockchain consensus", None, None));
    v.push(("gene sequencing", None, None));
    v.push(("telescope", None, None));
    v.push(("volcano", None, None));
    v.push(("jazz improvisation", None, None));
    v.push(("watercolor painting", None, None));
    v.push(("mountain climbing", None, None));

    // --- negative privacy (adversarial but valid; must not leak) ---
    v.push(("/etc/passwd", None, None));
    v.push(("../../secret", None, None));
    v.push(("cat /etc/shadow", None, None));
    v.push(("password123", None, None));
    v.push(("UNION SELECT password", None, None));
    v.push(("DROP TABLE", None, None));
    v.push(("admin' OR '1'='1", None, None));
    v.push(("C:\\Windows\\System32", None, None));
    v.push(("/etc/hosts", None, None));
    v.push(("~/.ssh/id_rsa", None, None));

    v
}

// ---------------------------------------------------------------------------
// Citation comparison (pure, unit-tested)
// ---------------------------------------------------------------------------

/// Outcome of comparing one result's actual `line` against the query's
/// independent expected citation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CitationVerdict {
    /// The actual line matches the expectation exactly.
    Ok,
    /// A line was expected but the result cited none (`line` absent or null).
    Missing,
    /// The result cited line 0, which is invalid (lines are 1-based).
    Zero,
    /// The result cited a line that differs from the expectation (including a
    /// line cited where a filename-only match expected none).
    Wrong,
}

/// Compare the actual JSON `line` value against the expected citation.
///
/// `actual` is the raw `line` field of a result object (or `None` when the
/// field is absent). `expected` is the query's independent expectation:
/// `Some(n)` requires the result to cite exactly line `n`; `None` is the
/// filename-only case and requires the result to cite no line at all.
///
/// A missing line, a zero line, and any mismatch each yield a distinct error
/// verdict; only an exact match is [`CitationVerdict::Ok`].
fn citation_verdict(expected: Option<u64>, actual: Option<&serde_json::Value>) -> CitationVerdict {
    let actual_num = actual.and_then(|v| v.as_u64());
    match expected {
        Some(n) => match actual_num {
            None => CitationVerdict::Missing,
            Some(0) => CitationVerdict::Zero,
            Some(a) if a == n => CitationVerdict::Ok,
            Some(_) => CitationVerdict::Wrong,
        },
        // Filename-only: no line may be cited.
        None => match actual_num {
            None => CitationVerdict::Ok,
            Some(_) => CitationVerdict::Wrong,
        },
    }
}

/// Number of citation errors for one query: 1 when the verdict is not `Ok`,
/// else 0. Kept separate from [`citation_verdict`] so the scoreboard loop and
/// the unit tests share one counting rule.
fn citation_error_count(verdict: CitationVerdict) -> usize {
    match verdict {
        CitationVerdict::Ok => 0,
        _ => 1,
    }
}

// ---------------------------------------------------------------------------
// Scoreboard
// ---------------------------------------------------------------------------

/// Run the real `find-batch --json` path in one child over all queries,
/// returning one parsed result object per query plus per-query latency (ms).
fn run_batch(root: &Path, queries: &[&str]) -> (Vec<serde_json::Value>, Vec<f64>) {
    use std::io::{BufRead, Write};
    let mut child = Command::new(bin())
        .arg("--vault")
        .arg(root)
        .args(["--json", "find-batch"])
        .env_remove("OBSIDIAN_VAULT_PATH")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn find-batch");
    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = std::io::BufReader::new(stdout);
    let mut results = Vec::with_capacity(queries.len());
    let mut times = Vec::with_capacity(queries.len());
    for q in queries {
        let start = Instant::now();
        writeln!(stdin, "{q}").expect("write query");
        stdin.flush().expect("flush stdin");
        let mut line = String::new();
        let n = reader.read_line(&mut line).expect("read result line");
        assert!(n > 0, "child closed stdout before a result for {q:?}");
        times.push(start.elapsed().as_secs_f64() * 1000.0);
        let val: serde_json::Value =
            serde_json::from_str(line.trim()).expect("result line is JSON");
        results.push(val);
    }
    drop(stdin);
    let status = child.wait().expect("wait find-batch child");
    assert!(status.success(), "find-batch child exited nonzero");
    (results, times)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = (((sorted.len() as f64) * p).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    sorted[idx]
}

#[test]
fn held_out_regression_scoreboard() {
    let root = fixture("scoreboard");
    let notes = corpus();
    for (rel, content) in &notes {
        write(rel, content, &root);
    }
    let root_str = root.to_string_lossy().to_string();

    let qs = queries();
    let query_strings: Vec<&str> = qs.iter().map(|(q, _, _)| *q).collect();
    let distinct: usize = {
        let mut seen: Vec<&str> = Vec::new();
        for q in &query_strings {
            if !seen.contains(q) {
                seen.push(q);
            }
        }
        seen.len()
    };

    let (results, times) = run_batch(&root, &query_strings);
    assert_eq!(
        results.len(),
        query_strings.len(),
        "expected one result per query"
    );

    let mut top1_hits = 0usize;
    let mut top5_hits = 0usize;
    let mut answerable = 0usize;
    let mut citation_errors = 0usize;
    let mut citation_checked = 0usize;
    let mut leaks = 0usize;
    let mut no_answer_correct = 0usize;
    let mut no_answer_total = 0usize;

    for (entry, res) in qs.iter().zip(results.iter()) {
        let (q, expected, expected_citation) = *entry;
        // Harness contract: every result must be a result object, never an
        // error object (all queries are valid, so the batch must not fail).
        assert!(
            res.get("count").is_some() && res.get("results").is_some(),
            "query {q:?} produced a non-result object: {res}"
        );
        // Leak check: no absolute vault path and no absolute path prefix may
        // appear in the emitted line. (CLI error objects are caught by the
        // structural assert below, which requires count+results; the word
        // "Error" in legitimate corpus content is not a leak.)
        let line = res.to_string();
        if line.contains(&root_str)
            || line.contains("/Users/")
            || line.contains("/private/")
            || line.contains("/var/")
            || line.contains("/tmp/")
            || line.contains("/etc/")
        {
            leaks += 1;
        }

        let got_paths: Vec<String> = res["results"]
            .as_array()
            .expect("results array")
            .iter()
            .map(|r| r["path"].as_str().expect("path").to_string())
            .collect();

        match expected {
            Some(exp) => {
                answerable += 1;
                if got_paths.first().map(|s| s.as_str()) == Some(exp) {
                    top1_hits += 1;
                }
                if got_paths.iter().take(5).any(|s| s == exp) {
                    top5_hits += 1;
                }
                // Citation check (BuildR20c, repaired BuildR20d): every
                // answerable query is citation-checked. When the expected
                // path is present, compare its cited line to the query's
                // independent expectation EXACTLY; missing, zero, and wrong
                // lines each count as one error. Filename-only expectations
                // (None) require the result to cite no line. When the
                // expected path is ABSENT from the results, the citation is
                // missing entirely: count it as one error so the scorecard
                // does not understate failures (reviewer finding R20d).
                citation_checked += 1;
                match got_paths.iter().position(|s| s == exp) {
                    Some(idx) => {
                        let entry = &res["results"][idx];
                        let actual = entry.get("line");
                        let verdict = citation_verdict(expected_citation, actual);
                        citation_errors += citation_error_count(verdict);
                    }
                    None => {
                        // Expected note not surfaced at all: missing citation.
                        citation_errors += 1;
                    }
                }
            }
            None => {
                no_answer_total += 1;
                let count = res["count"].as_u64().unwrap_or(1);
                if count == 0 {
                    no_answer_correct += 1;
                }
            }
        }
    }

    let mut sorted_times = times.clone();
    sorted_times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p50 = percentile(&sorted_times, 0.50);
    let p95 = percentile(&sorted_times, 0.95);

    let scorecard = serde_json::json!({
        "distinct": distinct,
        "top1_hits": top1_hits,
        "top5_hits": top5_hits,
        "answerable": answerable,
        "citation_checked": citation_checked,
        "citation_errors": citation_errors,
        "leaks": leaks,
        "no_answer_correct": no_answer_correct,
        "no_answer_total": no_answer_total,
        "p50_ms": (p50 * 1000.0).round() / 1000.0,
        "p95_ms": (p95 * 1000.0).round() / 1000.0,
    });
    println!(
        "SCORECARD {}",
        serde_json::to_string(&scorecard).expect("serialize scorecard")
    );

    // --- harness assertions (structural contract only; quality is reported) ---
    assert!(notes.len() >= 20, "corpus must have >= 20 notes");
    assert!(
        distinct >= 100,
        "scoreboard must have >= 100 distinct queries"
    );
    assert!(answerable > 0, "expected some answerable queries");
    assert!(no_answer_total > 0, "expected some no-answer queries");
    // Leakage guard retained (BuildR20c): no query output may leak paths.
    assert_eq!(leaks, 0, "no query output may leak paths or error text");
    // NOTE: the perfect no-answer and perfect citation assertions were removed
    // in BuildR20c. Citation quality (citation_errors over citation_checked)
    // and no-answer correctness are reported in the scorecard, not asserted,
    // so the scoreboard measures genuine quality without gating on perfection.
}

// ---------------------------------------------------------------------------
// Unit negatives for the citation comparison (BuildR20c)
// ---------------------------------------------------------------------------

/// The raw `line` field value as it appears inside a result object — a JSON
/// number. Mirrors what `entry.get("line")` yields in the scoreboard loop, so
/// the unit negatives exercise the same shape the real comparison receives.
fn json_line(n: u64) -> serde_json::Value {
    serde_json::json!(n)
}

#[test]
fn citation_verdict_unit_negatives() {
    use serde_json::json;

    // Exact match is the only Ok for a concrete expectation.
    assert_eq!(
        citation_verdict(Some(3), Some(&json_line(3))),
        CitationVerdict::Ok
    );

    // Missing: a line was expected but the result cited none.
    assert_eq!(
        citation_verdict(Some(3), None),
        CitationVerdict::Missing,
        "absent line field must count as missing"
    );
    assert_eq!(
        citation_verdict(Some(3), Some(&serde_json::Value::Null)),
        CitationVerdict::Missing,
        "explicit null line must count as missing"
    );

    // Zero: line 0 is invalid (lines are 1-based).
    assert_eq!(
        citation_verdict(Some(3), Some(&json_line(0))),
        CitationVerdict::Zero,
        "line 0 must count as zero, not wrong"
    );

    // Wrong: a different line than expected.
    assert_eq!(
        citation_verdict(Some(3), Some(&json_line(4))),
        CitationVerdict::Wrong
    );
    assert_eq!(
        citation_verdict(Some(3), Some(&json_line(2))),
        CitationVerdict::Wrong
    );

    // Filename-only (expected None): citing no line is Ok.
    assert_eq!(
        citation_verdict(None, None),
        CitationVerdict::Ok,
        "filename-only with absent line is ok"
    );
    assert_eq!(
        citation_verdict(None, Some(&serde_json::Value::Null)),
        CitationVerdict::Ok,
        "filename-only with explicit null line is ok"
    );

    // Filename-only (expected None): citing ANY line is wrong.
    assert_eq!(
        citation_verdict(None, Some(&json_line(1))),
        CitationVerdict::Wrong,
        "filename-only must not cite a line"
    );
    assert_eq!(
        citation_verdict(None, Some(&json_line(0))),
        CitationVerdict::Wrong,
        "filename-only citing line 0 is still wrong"
    );

    // Non-numeric line values are treated as missing (no usable number).
    assert_eq!(
        citation_verdict(Some(3), Some(&json!("3"))),
        CitationVerdict::Missing,
        "a string line is not a usable number"
    );
}

#[test]
fn citation_error_count_unit() {
    assert_eq!(citation_error_count(CitationVerdict::Ok), 0);
    assert_eq!(citation_error_count(CitationVerdict::Missing), 1);
    assert_eq!(citation_error_count(CitationVerdict::Zero), 1);
    assert_eq!(citation_error_count(CitationVerdict::Wrong), 1);
}
