//! Rank7 — independent, deterministic note ranking for `brain find`.
//!
//! `find` ranks whole notes (one hit per file) with a fixed tier order:
//! exact filename-stem match, then exact heading match, then phrase match,
//! then token coverage scored with BM25-style IDF and saturated term
//! frequency. Ties break on the vault-relative path. It reuses the existing
//! guarded traversal (`collect_content_files`) and content read
//! (`read_vault_content`) and adds no dependencies. It is deliberately
//! independent of `search`, which is left unchanged.

use crate::fold::{fold_char_len, fold_str};
use anyhow::{bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::{
    collect_content_files, collect_content_files_unsorted, read_vault_content, validate_vault,
};

/// Common English question words and function words ignored when ranking.
const STOPWORDS: &[&str] = &[
    "what", "where", "when", "why", "who", "whom", "whose", "which", "how", "the", "a", "an", "is",
    "are", "was", "were", "be", "do", "does", "did", "of", "to", "in", "on", "for", "with", "and",
    "or",
];

/// BM25 term-frequency saturation constant.
const K1: f64 = 1.2;

/// Parallel14: batch runs over vaults with at least this many files read
/// their guarded rereads with scoped threads instead of sequentially.
const PARALLEL_READ_THRESHOLD: usize = 256;
/// Parallel14: maximum number of contiguous read chunks per window.
const MAX_READ_CHUNKS: usize = 4;
/// Parallel14: maximum files per read window; bounds the extra memory of
/// the parallel read phase.
const READ_WINDOW_SIZE: usize = 512;

/// Maximum snippet length, in Unicode characters.
const SNIPPET_MAX_CHARS: usize = 200;

/// Casefold and split into maximal runs of Unicode alphanumeric characters.
fn tokenize(text: &str) -> Vec<String> {
    let lower = fold_str(text);
    lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Casefolded heading texts (lines whose first non-space characters are '#').
fn headings(content: &str) -> Vec<String> {
    content
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim_start();
            let hashes = trimmed.len() - trimmed.trim_start_matches('#').len();
            if hashes == 0 {
                return None;
            }
            let text = trimmed[hashes..].trim();
            if text.is_empty() {
                None
            } else {
                Some(fold_str(text))
            }
        })
        .collect()
}

/// A window of `content` centered on `center_char`, capped at
/// [`SNIPPET_MAX_CHARS`] Unicode characters and snapped to line boundaries so
/// it never includes unrelated lines. Returns at most one line when the hit
/// line fits; otherwise a centered multi-line window.
fn centered_snippet(content: &str, center_char: usize) -> String {
    let chars: Vec<char> = content.chars().collect();
    let total = chars.len();
    if total == 0 {
        return String::new();
    }
    let center = center_char.min(total.saturating_sub(1));

    // Fast path: the whole content fits in the cap.
    if total <= SNIPPET_MAX_CHARS {
        return content.to_string();
    }

    // Snap the window start to the beginning of the line containing `center`.
    let mut line_start = center;
    while line_start > 0 && chars[line_start - 1] != '\n' {
        line_start -= 1;
    }
    // Extend the end to the end of that same line (no trailing newline).
    let mut line_end = center;
    while line_end < total && chars[line_end] != '\n' {
        line_end += 1;
    }
    let line_len = line_end - line_start;
    if line_len <= SNIPPET_MAX_CHARS {
        return chars[line_start..line_end].iter().collect();
    }

    // The hit line alone exceeds the cap: take a centered char window, then
    // snap both edges to the nearest newlines so partial lines are dropped.
    let mut start = center.saturating_sub(SNIPPET_MAX_CHARS / 2);
    let mut end = (start + SNIPPET_MAX_CHARS).min(total);
    while start < end && chars[start] != '\n' {
        start += 1;
    }
    if start < end {
        start += 1; // skip the newline
    }
    while end > start && chars[end - 1] != '\n' {
        end -= 1;
    }
    if start >= end {
        // No complete line fits; fall back to a raw centered window.
        start = center.saturating_sub(SNIPPET_MAX_CHARS / 2);
        end = (start + SNIPPET_MAX_CHARS).min(total);
    }
    let mut out: String = chars[start..end].iter().collect();
    while out.ends_with('\n') || out.ends_with('\r') {
        out.pop();
    }
    out
}

/// Character offset of the first occurrence of `needle` (casefolded) in
/// `haystack`, or `None`.
fn find_char_offset(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    let h: Vec<char> = haystack.chars().collect();
    let n: Vec<char> = needle.chars().collect();
    if n.len() > h.len() {
        return None;
    }
    'outer: for i in 0..=(h.len() - n.len()) {
        for j in 0..n.len() {
            if h[i + j] != n[j] {
                continue 'outer;
            }
        }
        return Some(i);
    }
    None
}

/// Map an offset in `text.to_lowercase()` back to the corresponding offset in
/// the original `text`. Most characters lowercase to a single char, but some
/// expand (e.g. 'İ' U+0130 -> "i" + combining dot above, 2 chars), so a long
/// run of such characters before a hit would shift a naive lowercase offset.
/// Walks the original chars accumulating their lowercase lengths and returns
/// the index of the char that owns `lower_offset`.
fn fold_offset_to_original(text: &str, folded_offset: usize) -> usize {
    let mut folded_count = 0usize;
    for (orig_idx, ch) in text.chars().enumerate() {
        let len = fold_char_len(ch);
        if folded_count + len > folded_offset {
            return orig_idx;
        }
        folded_count += len;
    }
    text.chars().count()
}

/// Per-file match evidence used for ranking.
struct DocMatch {
    relative: String,
    tier: u8, // 1=filename 2=heading 3=phrase 4=token
    score: f64,
    line: Option<usize>, // 1-based best evidence line
    snippet: String,
    reason: &'static str,
}

/// Per-file derived data cached across batch queries.
///
/// `tf` is the FULL term-frequency map (every token, not just query terms)
/// so one cached entry serves any query; per-query scoring only ever looks
/// up query terms, which is bit-identical to the query-restricted map the
/// uncached path builds. `folded` is `fold_str(&content)`, precomputed for
/// phrase matching. `stem_tokens` and `head_tokens` are the ordered token
/// vectors of the folded stem and headings, precomputed at derivation so
/// tier 1/2 matching compares without retokenizing (Tokens15).
struct CachedDoc {
    relative: String,
    content: String,
    stem: String,
    heads: Vec<String>,
    folded: String,
    tf: HashMap<String, usize>,
    stem_tokens: Vec<String>,
    head_tokens: Vec<Vec<String>>,
}

impl CachedDoc {
    fn derive(vault: &Path, path: &Path, content: String) -> Self {
        let relative = path
            .strip_prefix(vault)
            .unwrap_or(path)
            .display()
            .to_string();
        let stem = path
            .file_stem()
            .map(|s| fold_str(&s.to_string_lossy()))
            .unwrap_or_default();
        let heads = headings(&content);
        let folded = fold_str(&content);
        let mut tf: HashMap<String, usize> = HashMap::new();
        for t in tokenize(&content) {
            *tf.entry(t).or_insert(0) += 1;
        }
        // Tokens15: precompute the ordered token vectors of the folded stem
        // and headings so tier 1/2 matching compares without retokenizing.
        let stem_tokens = tokenize(&stem);
        let head_tokens: Vec<Vec<String>> = heads.iter().map(|h| tokenize(h)).collect();
        CachedDoc {
            relative,
            content,
            stem,
            heads,
            folded,
            tf,
            stem_tokens,
            head_tokens,
        }
    }
}

/// Process-lifetime cache of per-file derived data for batch find.
///
/// Entries are keyed by vault path and reused only when the freshly read
/// content is byte-equal to the cached content; otherwise the entry is
/// replaced. Entries for files that disappear from the vault are dropped.
/// Nothing is persisted to disk; the cache lives only for the process.
#[derive(Default)]
pub struct FindCache {
    entries: HashMap<PathBuf, Arc<CachedDoc>>,
}

impl FindCache {
    /// Reuse the cached entry for `path` when `content` is byte-equal to
    /// the cached content; otherwise derive a fresh entry, cache it, and
    /// return it.
    fn get_or_insert(&mut self, vault: &Path, path: &Path, content: String) -> Arc<CachedDoc> {
        if let Some(entry) = self.entries.get(path) {
            if entry.content.as_bytes() == content.as_bytes() {
                return Arc::clone(entry);
            }
        }
        let doc = Arc::new(CachedDoc::derive(vault, path, content));
        self.entries.insert(path.to_path_buf(), Arc::clone(&doc));
        doc
    }

    /// Drop entries whose paths are no longer present in `files`.
    fn retain_files(&mut self, files: &[PathBuf]) {
        let keep: HashSet<&PathBuf> = files.iter().collect();
        self.entries.retain(|p, _| keep.contains(p));
    }
}

/// Run `brain find QUERY --limit N`.
pub fn cmd_find(vault: &Path, query: &str, limit: usize, json: bool) -> Result<()> {
    find_core(vault, query, limit, json, None)
}

/// Run one batch query against `vault`, reusing `cache` across queries.
///
/// Same validation, scoring, and JSON output as `cmd_find`; the only
/// difference is that per-file derived data is reused whenever the re-read
/// content is byte-equal to the cached content.
pub fn cmd_find_cached(
    vault: &Path,
    query: &str,
    limit: usize,
    json: bool,
    cache: &mut FindCache,
) -> Result<()> {
    find_core(vault, query, limit, json, Some(cache))
}

/// Parallel14: read `window` through the guarded `read_vault_content` in up
/// to `MAX_READ_CHUNKS` contiguous chunks using scoped threads, joining in
/// order so results stay aligned with `window`. Any read failure is
/// returned as Err (with the same context as the sequential path) so the
/// caller propagates it before producing any output.
fn read_window_parallel(window: &[PathBuf]) -> Result<Vec<String>> {
    let n_chunks = MAX_READ_CHUNKS.min(window.len());
    let chunk_size = window.len().div_ceil(n_chunks);
    let joined: Vec<Result<String>> = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(n_chunks);
        for chunk in window.chunks(chunk_size) {
            handles.push(s.spawn(move || {
                let mut contents = Vec::with_capacity(chunk.len());
                for path in chunk {
                    contents.push(read_vault_content(path));
                }
                contents
            }));
        }
        let mut out = Vec::with_capacity(window.len());
        for handle in handles {
            match handle.join() {
                Ok(contents) => out.extend(contents),
                Err(_) => bail!("find read worker panicked"),
            }
        }
        Ok(out)
    })?;
    let mut contents = Vec::with_capacity(window.len());
    for (path, result) in window.iter().zip(joined) {
        contents.push(result.with_context(|| format!("failed to read {}", path.display()))?);
    }
    Ok(contents)
}

fn find_core(
    vault: &Path,
    query: &str,
    limit: usize,
    json: bool,
    mut cache: Option<&mut FindCache>,
) -> Result<()> {
    // Reject blank or punctuation-only queries (no alphanumeric characters).
    if !query.chars().any(|c| c.is_alphanumeric()) {
        bail!("find query must contain at least one alphanumeric character");
    }

    validate_vault(vault)?;

    // Order16: cached batch find skips the collection sort — the final match
    // sort already breaks ties by path (tier/score/relative), so collection
    // order cannot affect output. Non-UTF8 paths make the lossy display()
    // tie-break ambiguous, so those vaults fall back to the original sorted
    // order. Ordinary find keeps the sorted collection unchanged.
    let files = if cache.is_some() {
        let mut files = collect_content_files_unsorted(vault)?;
        if files.iter().any(|p| p.to_str().is_none()) {
            files.sort();
        }
        files
    } else {
        collect_content_files(vault)?
    };

    let query_tokens = tokenize(query);
    // Deduplicated, stopword-free query tokens (first-occurrence order).
    let mut content_tokens: Vec<String> = Vec::new();
    for t in &query_tokens {
        if !STOPWORDS.contains(&t.as_str()) && !content_tokens.contains(t) {
            content_tokens.push(t.clone());
        }
    }
    // Ordered, stopword-free query tokens preserving duplicates and order —
    // used for exact stem/heading comparison after stripping question words.
    let query_exact: Vec<String> = query_tokens
        .iter()
        .filter(|t| !STOPWORDS.contains(&t.as_str()))
        .cloned()
        .collect();
    let query_phrase = fold_str(query.trim());

    // Read every file once; keep contents so snippets can be built later.
    // With a cache (batch mode), per-file derived data is reused across
    // queries whenever the re-read content is byte-equal to the cached
    // content; without a cache (ordinary find) every doc is derived fresh.
    let mut docs: Vec<Arc<CachedDoc>> = Vec::new();
    let mut df: HashMap<String, usize> = HashMap::new();
    // Parallel14: batch runs over large vaults parallelize the guarded
    // rereads (the dominant cost, R13 p95 134ms): windows of up to
    // READ_WINDOW_SIZE files are read in up to MAX_READ_CHUNKS contiguous
    // chunks via scoped threads and joined in order. Read failures are
    // propagated before any output; cache updates, DF counting, and
    // scoring stay sequential. Ordinary find keeps the streaming loop.
    if cache.is_some() && files.len() >= PARALLEL_READ_THRESHOLD {
        for window in files.chunks(READ_WINDOW_SIZE) {
            let contents = read_window_parallel(window)?;
            if let Some(c) = cache.as_mut() {
                for (path, content) in window.iter().zip(contents) {
                    let doc = c.get_or_insert(vault, path, content);
                    // Cache12: DF counts query terms only — every consumer
                    // of `df` (idf, BM25 score) only ever queries
                    // `content_tokens`, so scores, tiers and ordering stay
                    // bit-identical to the pre-cache path.
                    for t in content_tokens.iter() {
                        if doc.tf.contains_key(t) {
                            *df.entry(t.clone()).or_insert(0) += 1;
                        }
                    }
                    docs.push(doc);
                }
            }
        }
    } else {
        for path in &files {
            let content = read_vault_content(path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            let doc = if let Some(c) = cache.as_mut() {
                c.get_or_insert(vault, path, content)
            } else {
                Arc::new(CachedDoc::derive(vault, path, content))
            };
            // Cache12: DF counts query terms only — every consumer of `df`
            // (idf, BM25 score) only ever queries `content_tokens`, so scores,
            // tiers and ordering stay bit-identical to the pre-cache path.
            for t in content_tokens.iter() {
                if doc.tf.contains_key(t) {
                    *df.entry(t.clone()).or_insert(0) += 1;
                }
            }
            docs.push(doc);
        }
    }
    // Drop cache entries for files that are no longer in the vault.
    if let Some(c) = cache {
        c.retain_files(&files);
    }

    let n_docs = docs.len() as f64;
    // BM25-style IDF: rarer tokens weigh more.
    let idf = |t: &str| -> f64 {
        let d = *df.get(t).unwrap_or(&0) as f64;
        (1.0 + (n_docs - d + 0.5) / (d + 0.5)).ln()
    };

    let mut matches: Vec<(usize, DocMatch)> = Vec::new();
    for (doc_idx, doc) in docs.iter().enumerate() {
        // Tier 1: exact filename-stem match. Literal exact match is preserved;
        // additionally the question-word-stripped query tokens must exactly
        // equal the stem's tokens as an ordered vector (duplicates preserved).
        // Tokens15: the stem's token vector is precomputed at derivation.
        let filename_match = (!query_phrase.is_empty() && doc.stem == query_phrase)
            || (!query_exact.is_empty() && doc.stem_tokens == query_exact);
        // Tier 2: exact heading match (literal or ordered token vector).
        // Tokens15: heading token vectors are precomputed at derivation.
        let heading_match =
            doc.heads.iter().zip(doc.head_tokens.iter()).any(|(h, ht)| {
                *h == query_phrase || (!query_exact.is_empty() && ht == &query_exact)
            });
        // Tier 3: the query phrase appears in the content.
        let phrase_match = !query_phrase.is_empty() && doc.folded.contains(&query_phrase);
        // Tier 4: any non-stopword query token appears.
        let token_match = content_tokens.iter().any(|t| doc.tf.contains_key(t));

        let (tier, reason): (u8, &'static str) = if filename_match {
            (1, "filename")
        } else if heading_match {
            (2, "heading")
        } else if phrase_match {
            (3, "phrase")
        } else if token_match {
            (4, "token")
        } else {
            continue; // no match for this file
        };

        // BM25-style score with saturated term frequency over query tokens.
        let mut score = 0.0f64;
        for t in &content_tokens {
            if let Some(&f) = doc.tf.get(t) {
                let tf = f as f64;
                score += idf(t) * (tf * (K1 + 1.0)) / (tf + K1);
            }
        }

        // Top11: best-line tokenization and snippet construction are deferred
        // until after the global sort and limit (see below), so they run only
        // for the top-K results instead of every matched doc. Only the cheap
        // tier/score/reason are computed here; line/snippet are placeholders.
        matches.push((
            doc_idx,
            DocMatch {
                relative: doc.relative.clone(),
                tier,
                score,
                line: None,
                snippet: String::new(),
                reason,
            },
        ));
    }

    // Deterministic order: tier asc, score desc, path asc.
    matches.sort_by(|a, b| {
        a.1.tier
            .cmp(&b.1.tier)
            .then(
                b.1.score
                    .partial_cmp(&a.1.score)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(a.1.relative.cmp(&b.1.relative))
    });

    let count = matches.len();
    let truncated = count > limit;

    // Top11: best-line tokenization and snippet construction run HERE, after
    // the global sort and limit, so they execute only for the top-K results
    // instead of every matched doc. Doc contents are reused from the in-memory
    // `docs` (no re-reads). Count, truncation, tie-breaks and the null
    // filename fallback are unchanged, so the emitted JSON is identical.
    let mut final_matches: Vec<DocMatch> = Vec::with_capacity(limit.min(count));
    for (doc_idx, mut dm) in matches.into_iter().take(limit) {
        let doc = &docs[doc_idx];
        // Best evidence line: prefer a line containing the phrase, then the
        // line covering the most query tokens; ties keep the earliest line.
        let mut best_line: Option<usize> = None;
        let mut best_key = (0u8, 0usize);
        for (idx, line) in doc.content.lines().enumerate() {
            let line_folded = fold_str(line);
            let has_phrase = !query_phrase.is_empty() && line_folded.contains(&query_phrase);
            let line_toks = tokenize(line);
            let hits = content_tokens
                .iter()
                .filter(|t| line_toks.contains(t))
                .count();
            let key = (has_phrase as u8, hits);
            if key > best_key {
                best_key = key;
                best_line = Some(idx + 1);
            }
        }

        // Snippet + line: filename-only matches have no content evidence.
        // The snippet is built from the best line ONLY, centered on that
        // line's local phrase or token offset — never from the whole document.
        let (line, snippet) = match best_line {
            Some(ln) => {
                let line_text = doc.content.lines().nth(ln - 1).unwrap_or("");
                let line_folded = fold_str(line_text);
                // Offsets are found in the casefolded line; map them back to
                // the original line using per-scalar casefold lengths so long
                // runs of expanding characters do not shift the snippet center.
                let local_center = find_char_offset(&line_folded, &query_phrase)
                    .or_else(|| {
                        content_tokens
                            .iter()
                            .find_map(|t| find_char_offset(&line_folded, t))
                    })
                    .map(|lo| fold_offset_to_original(line_text, lo))
                    .unwrap_or(0);
                (Some(ln), centered_snippet(line_text, local_center))
            }
            None => {
                let basename = doc.relative.rsplit('/').next().unwrap_or(&doc.relative);
                (None, basename.chars().take(200).collect())
            }
        };
        dm.line = line;
        dm.snippet = snippet;
        final_matches.push(dm);
    }

    if json {
        emit_json(&final_matches, count, truncated, limit)?;
    } else {
        emit_human(&final_matches, count, limit);
    }
    Ok(())
}

fn emit_json(matches: &[DocMatch], count: usize, truncated: bool, limit: usize) -> Result<()> {
    let results: Vec<serde_json::Value> = matches
        .iter()
        .take(limit)
        .map(|m| {
            serde_json::json!({
                "path": m.relative,
                "line": m.line,
                "snippet": m.snippet,
                "reason": m.reason,
            })
        })
        .collect();
    let doc = serde_json::json!({
        "count": count,
        "results": results,
        "truncated": truncated,
    });
    let s = serde_json::to_string(&doc).context("failed to serialize JSON output")?;
    println!("{s}");
    Ok(())
}

fn emit_human(matches: &[DocMatch], count: usize, limit: usize) {
    if matches.is_empty() {
        println!("No matches found for find query.");
        return;
    }
    println!("Found {count} note(s):");
    for m in matches.iter().take(limit) {
        match m.line {
            Some(ln) => println!("{}:{}  [{}]", m.relative, ln, m.reason),
            None => println!("{}  [{}]", m.relative, m.reason),
        }
        println!("  {}", m.snippet);
    }
    if count > limit {
        println!("(showing {limit} of {count})");
    }
}
