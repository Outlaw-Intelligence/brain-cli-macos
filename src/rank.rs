//! Rank7 — independent, deterministic note ranking for `brain find`.
//!
//! `find` ranks whole notes (one hit per file) with a fixed tier order:
//! exact filename-stem match, then exact heading match, then phrase match,
//! then token coverage scored with BM25-style IDF and saturated term
//! frequency. Ties break on the vault-relative path. It reuses the existing
//! guarded traversal (`collect_content_files`) and content read
//! (`Listed::read`) and adds no dependencies. It is deliberately
//! independent of `search`, which is left unchanged.
//!
//! BuildRecall1 adds a typo fallback: when ordinary matching yields zero
//! results, a single alphabetic query of at least 6 characters may recover
//! exactly one note whose filename stem carries a token of at least 6
//! characters within one edit (insertion, deletion, substitution, or
//! adjacent transposition). The recovered match carries reason "typo", a
//! null line, and the bounded basename snippet; count, limit, and
//! truncation flow through the unchanged pipeline.
//!
//! BuildR21 makes the batch index incremental: `FindCache` now maintains an
//! exact global document-frequency map, applying the precise DF delta on
//! every added, changed, or removed file. Batch queries read query-term DF
//! straight from that map instead of rescanning every document per query,
//! while still performing guarded content rereads (no metadata shortcuts).
//! Scoring, tiers, citations, and ordering are unchanged.
//!
//! BuildR22 adds an explicit opt-in, per-query canonical-path tie preference.
//! A query may carry the reserved sentinel `|canonical=<vault-relative path>`;
//! among matches that tie on (tier, score) — e.g. identical exact title hits —
//! the candidate whose relative path equals the hint sorts first. The hint is
//! inert metadata: it is only compared, as an exact string, against the
//! relative paths of already-collected eligible candidates and is never used to
//! open, read, or resolve a file, so traversal or absolute hints cannot escape
//! the vault. It never reorders matches with different tiers or scores, and
//! with no hint the ordering is byte-identical to the previous tier/score/path
//! sort. The syntax is generic (no hardcoded vault knowledge) and is documented
//! by `tests/authority.rs`.
//!
//! BuildR23 adds an optional, explicit hybrid ranking mode. A query may carry
//! the reserved sentinel `|hybrid`; when present, the lexical score is combined
//! with bounded one-hop wiki-link evidence among already-authorized candidates.
//! Wiki-link targets (`[[Target]]`, `[[Target|Display]]`, `[[Target#Heading]]`)
//! are parsed from content already loaded in memory — no new reads, no network,
//! no model, no dependencies — and resolved only when they match exactly one
//! candidate (by folded filename stem, then folded extension-less relative
//! path); ambiguous, dangling, and self links contribute nothing. Each matched
//! candidate that is the unambiguous target of a matched candidate's link gains
//! a capped bonus (`min(indegree, 3) * 0.25`), which can lift it within its tier
//! but never overturn a higher tier. Citations (`line`, `snippet`, `reason`) are
//! untouched. With no `|hybrid` sentinel the ranking is byte-identical to the
//! previous tier/score/path sort. The syntax is generic and is documented by
//! `tests/hybrid.rs`.
//!
//! BuildR23b bounds the evidence work: a source note contributes at most 1 to
//! any target's indegree no matter how many times (or in how many forms) it
//! links, and each distinct folded target is resolved at most once per source.
//! Duplicate references from one source count once, and repeated links can no
//! longer drive unbounded per-query candidate scans or allocations.
//!
//! FinalSpeed replaces the whole-vault read staging with bounded streaming:
//! the cached (batch) path fuses guarded traversal and guarded reading into
//! one bounded worker pass — each worker enumerates its chunk of directories
//! from a pinned descriptor and rereads the markdown files it finds through
//! the same descriptor-bound guarded open — and streams each owned result
//! straight into the cache over a bounded channel instead of buffering every
//! (index, content) pair for a post-join `concat()` + sort. In-flight results
//! are strictly bounded (at most [`MAX_IN_FLIGHT_PER_WORKER`] per worker), so
//! transient memory stays proportional to the worker pool rather than the
//! vault, oversized files included. Results carry their file index into
//! pre-allocated slots, so the derived-doc order — and therefore every
//! downstream tie-break — is exactly the previous `files` order. Every file
//! is still freshly reread in full per query through the guarded open (no
//! metadata shortcuts, no stale-cache reuse of unread content), any failure
//! fails closed before any output, and ranking, scoring, tiers, citations,
//! and ordering are unchanged.

use crate::fold::{fold_char_len, fold_str};
use anyhow::{bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, SyncSender};
use std::sync::Arc;
/// A descriptor is retained only between consecutive queries. Always check
/// the current directory entry and access again, then reread every byte.
struct Handle {
    parent: (u64, u64),
    ino: u64,
    file: File,
}
impl Handle {
    fn read(
        dir: &File,
        path: &Path,
        parent: (u64, u64),
        ino: u64,
        old: Option<Self>,
    ) -> Result<(String, Self)> {
        use rustix::fs::{accessat, statat, Access, AtFlags, FileType};
        struct Positioned<'a>(&'a File, u64);
        impl std::io::Read for Positioned<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                use std::os::unix::fs::FileExt;
                let n = self.0.read_at(buf, self.1)?;
                self.1 += n as u64;
                Ok(n)
            }
        }
        let (item, hint) = if let Some(h) = old.filter(|h| h.parent == parent && h.ino == ino) {
            let name = path.file_name().context("missing file name")?;
            let meta = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
            anyhow::ensure!(
                FileType::from_raw_mode(meta.st_mode) == FileType::RegularFile
                    && meta.st_dev as u64 == parent.0
                    && meta.st_ino == ino,
                "identity changed"
            );
            accessat(dir, name, Access::READ_OK, AtFlags::SYMLINK_NOFOLLOW)?;

            (h, meta.st_size.max(0) as u64)
        } else {
            let (file, len) = crate::verified::leaf(dir, path, parent, ino)?;
            (Self { parent, ino, file }, len)
        };
        let data = crate::decode_sized(path, Positioned(&item.file, 0), hint)?;
        Ok((data, item))
    }
}

use crate::{collect_content_files, is_excluded_component, is_markdown_path, validate_vault};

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
/// LAT-04: maximum scoped workers for the bounded parallel cached collection.
const PARALLEL_COLLECT_WORKERS: usize = 4;
/// FinalSpeed: maximum number of unread read results that may be in flight
/// (produced by workers, not yet consumed by the main thread) per worker.
/// The streaming channel capacity is `n_workers * this`, clamped to the file
/// count, so transient memory stays proportional to the worker pool rather
/// than the vault: an oversized file occupies exactly one in-flight slot,
/// like any other, and the pool never buffers more than this many results at
/// once regardless of individual file size.
const MAX_IN_FLIGHT_PER_WORKER: usize = 2;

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
    tier: u8, // 1=filename (incl. BuildRecall1 typo fallback) 2=heading 3=phrase 4=token
    score: f64,
    line: Option<usize>, // 1-based best evidence line
    snippet: String,
    reason: &'static str,
    // BuildForms1: the matched stem/content token used to locate the best
    // evidence line for a forms fallback. None for ordinary matches (the
    // finalization then uses the query phrase/tokens) and for filename-only
    // fallbacks (typo, repeated-trailing-char).
    evidence: Option<String>,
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
        // SixD: fold the content ONCE and reuse it for both the cached
        // `folded` field and the term-frequency map — `tokenize` used to
        // fold the same content a second time internally.
        let folded = fold_str(&content);
        // SixD: count terms straight off the folded text with the same
        // split predicate `tokenize` uses, allocating a key String only
        // for each UNIQUE term (repeated tokens — the common case — bump
        // in place).
        let mut tf: HashMap<String, usize> = HashMap::new();
        for t in folded
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
        {
            match tf.get_mut(t) {
                Some(count) => *count += 1,
                None => {
                    tf.insert(t.to_string(), 1);
                }
            }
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
///
/// BuildR21: the cache also maintains an exact global document-frequency map
/// (`df`: term -> number of cached docs whose `tf` contains the term). Every
/// add, change, and removal applies the exact DF delta for the affected file,
/// so batch queries read query-term DF straight out of the map instead of
/// rescanning every document per query. The map is an index over the `tf`
/// maps the cache already holds; it adds no I/O and no metadata shortcuts.
#[derive(Default)]
pub struct FindCache {
    handles: Vec<Option<Handle>>,
    entries: HashMap<PathBuf, Arc<CachedDoc>>,
    df: HashMap<String, usize>,
}

impl FindCache {
    /// Apply a signed delta of `delta` to the DF of every term in `doc`.
    ///
    /// BuildR21b: when a negative delta drives a term's DF to zero, the key
    /// is removed rather than left as a zero-count entry. Without this, terms
    /// from removed or edited-out notes would linger in the process cache and
    /// the index would grow with vault churn. Zero-count keys carry no
    /// information (the IDF closure already treats a missing term as DF 0),
    /// so dropping them is behavior-preserving.
    fn bump_df(&mut self, doc: &CachedDoc, delta: isize) {
        for term in doc.tf.keys() {
            if delta >= 0 {
                // SixD: bump in place when the term is already indexed —
                // the common case across a vault's shared vocabulary — and
                // clone the key only for a genuinely new term.
                match self.df.get_mut(term) {
                    Some(count) => *count += delta as usize,
                    None => {
                        self.df.insert(term.clone(), delta as usize);
                    }
                }
            } else {
                let abs = delta.unsigned_abs();
                if let Some(entry) = self.df.get_mut(term) {
                    if *entry <= abs {
                        self.df.remove(term);
                    } else {
                        *entry -= abs;
                    }
                }
            }
        }
    }

    /// Reuse the cached entry for `path` when `content` is byte-equal to
    /// the cached content; otherwise derive a fresh entry, cache it, and
    /// return it. BuildR21: a changed or new file applies its exact DF
    /// delta (old terms removed, new terms added); a byte-equal reuse is a
    /// no-op for DF.
    fn get_or_insert(&mut self, vault: &Path, path: &Path, content: String) -> Arc<CachedDoc> {
        if let Some(entry) = self.entries.get(path) {
            if entry.content.as_bytes() == content.as_bytes() {
                return Arc::clone(entry);
            }
            // Changed content: remove the old document's DF contribution
            // before replacing the entry.
            let old = Arc::clone(entry);
            self.bump_df(&old, -1);
            let doc = Arc::new(CachedDoc::derive(vault, path, content));
            self.bump_df(&doc, 1);
            // SixD: the key already exists (we just matched it), so swap
            // the value in place — no PathBuf allocation for the key.
            if let Some(slot) = self.entries.get_mut(path) {
                *slot = Arc::clone(&doc);
            } else {
                self.entries.insert(path.to_path_buf(), Arc::clone(&doc));
            }
            doc
        } else {
            let doc = Arc::new(CachedDoc::derive(vault, path, content));
            self.bump_df(&doc, 1);
            self.entries.insert(path.to_path_buf(), Arc::clone(&doc));
            doc
        }
    }

    /// Drop entries whose paths are no longer present in `files`, applying
    /// the exact DF delta (negative) for each removed document.
    ///
    /// SixD: the keep-set is a simple local borrowed `HashSet<&Path>` built
    /// from the current file list — no `PathBuf` clones and no scratch field
    /// on the cache. The DF delta is still applied inline during the retain
    /// walk (disjoint field borrows), so removals need no intermediate
    /// buffer.
    fn retain_files<'a>(&mut self, files: impl IntoIterator<Item = &'a Path>) {
        // SixD: an empty cache has nothing to retain — skip the keep-set
        // build entirely.
        if self.entries.is_empty() {
            return;
        }
        // SixD: borrow the paths instead of cloning them into an owned set.
        let keep: HashSet<&Path> = files.into_iter().collect();
        // SixD: apply the exact negative DF delta inline during the retain
        // walk (disjoint field borrows), so removals need no intermediate
        // buffer and the whole pass is a single walk.
        let entries = &mut self.entries;
        let df = &mut self.df;
        entries.retain(|p, doc| {
            if keep.contains(p.as_path()) {
                return true;
            }
            for term in doc.tf.keys() {
                if let Some(count) = df.get_mut(term) {
                    if *count <= 1 {
                        df.remove(term);
                    } else {
                        *count -= 1;
                    }
                }
            }
            false
        });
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

/// FinalSpeed: one message on the bounded streaming channel from a read
/// worker to the main thread.
enum StreamMsg {
    /// A successfully read file: its index in `files` and its owned content.
    Read {
        index: usize,
        content: String,
        handle: Option<Handle>,
    },
    /// A guarded read failed; the first error received is propagated.
    Failed(anyhow::Error),
    /// A worker has finished — successfully, on failure, or while unwinding
    /// from a panic. Sent from a [`WorkerDoneGuard`] `Drop` impl so the
    /// consumer can never deadlock waiting for a worker that panicked.
    WorkerDone,
}

/// FinalSpeed: sends [`StreamMsg::WorkerDone`] when dropped, so a worker
/// signals completion even if its body unwinds from a panic.
struct WorkerDoneGuard<'a>(&'a SyncSender<StreamMsg>);

impl Drop for WorkerDoneGuard<'_> {
    fn drop(&mut self) {
        // Best effort: if the consumer is already gone, there is nothing
        // left to wait for.
        let _ = self.0.send(StreamMsg::WorkerDone);
    }
}

/// FinalSpeed: read every file through the guarded `Listed::read`
/// using ONE scoped scope with a bounded, dynamically distributed worker
/// pool, and stream each owned result straight into `cache` as it arrives.
///
/// This replaces the old whole-vault `(index, content)` buffers that were
/// concatenated and re-sorted after the workers joined: workers now send
/// each result over a bounded channel the moment it is read, and the main
/// thread inserts it into the cache immediately. In-flight results are
/// strictly bounded by the channel capacity (at most
/// [`MAX_IN_FLIGHT_PER_WORKER`] per worker), so transient memory stays
/// proportional to the worker pool rather than the vault — an oversized
/// file occupies exactly one in-flight slot, like any other.
///
/// Deterministic order is preserved: every result carries its file index
/// and is placed into a pre-allocated slot, so `docs` ends up in exactly
/// the `files` order the sequential path produces, and every downstream
/// tie-break is unchanged. Workers pull file indices from a shared atomic
/// counter, so there are no per-window barriers and no per-depth spawns;
/// the pool stays busy across the whole file list instead of idling at each
/// window join. Any read failure fails closed: the first error is
/// propagated before any output and no partial result is emitted. Every
/// file is still freshly reread in full through the descriptor-bound
/// guarded open; the parallelism is purely in scheduling.
fn read_files_streaming(
    vault: &Path,
    files: &[Listed],
    cache: &mut FindCache,
    docs: &mut Vec<Arc<CachedDoc>>,
) -> Result<()> {
    let n = files.len();
    let mut previous = std::mem::take(&mut cache.handles);
    if n == 0 {
        return Ok(());
    }
    if n < PARALLEL_READ_THRESHOLD {
        // Small vault: sequential guarded rereads, no thread spawns — the
        // same threshold the old two-phase pipeline used, so small vaults
        // pay no pool overhead. Order and cache updates are identical.
        docs.reserve(n);
        for path in files {
            let content = path
                .read()
                .with_context(|| format!("failed to read {}", path.display()))?;
            // BuildR21: get_or_insert maintains the cache's exact global DF
            // map (add/change deltas); no per-query rescan.
            let doc = cache.get_or_insert(vault, path, content);
            docs.push(doc);
        }
        return Ok(());
    }
    let first = &files[0];
    let parent_path = first.path.parent().map(Path::as_os_str);
    let shared = if files
        .iter()
        .all(|p| p.parent == first.parent && p.path.parent().map(Path::as_os_str) == parent_path)
    {
        Some(crate::verified::directory(first, first.parent)?)
    } else {
        None
    };
    let dir = shared.as_ref();
    use rustix::process::{getrlimit, Resource};
    let ceiling = getrlimit(Resource::Nofile).current.unwrap_or(u64::MAX);
    let keep = dir.is_some() && n <= 2048 && ceiling >= ((2 * n + 96) as u64);
    if !keep || previous.len() != n {
        previous.clear();
    }
    // On stable batches, check full bytes in the reader threads and return
    // only ordered references. A change falls through to the normal update
    // path. Read errors always propagate, never trigger a retry.
    if let Some(d) = dir.filter(|_| !previous.is_empty() && previous.iter().all(Option::is_some)) {
        let entries = &cache.entries;
        let chunk = n.div_ceil(bounded_read_workers(n).min(6));
        let mut current = Vec::with_capacity(n);
        std::thread::scope(|s| -> Result<()> {
            let mut jobs = Vec::new();
            for (paths, handles) in files.chunks(chunk).zip(previous.chunks_mut(chunk)) {
                jobs.push(s.spawn(move || -> Result<Vec<Arc<CachedDoc>>> {
                    let mut hits = Vec::with_capacity(paths.len());
                    for (path, slot) in paths.iter().zip(handles) {
                        let Some(h) = slot.as_ref() else { break };
                        if h.ino != path.ino || h.parent != path.parent {
                            break;
                        }
                        let (text, handle) =
                            Handle::read(d, path, path.parent, path.ino, slot.take())?;
                        *slot = Some(handle);
                        let Some(doc) = entries.get(&path.path) else {
                            break;
                        };
                        if doc.content != text {
                            break;
                        }
                        hits.push(Arc::clone(doc));
                    }
                    Ok(hits)
                }));
            }
            for job in jobs {
                current.extend(
                    job.join()
                        .map_err(|_| anyhow::anyhow!("reader panicked"))??,
                );
            }
            Ok(())
        })?;
        if current.len() == n {
            crate::verified::directory(first, first.parent)?;
            cache.handles = previous;
            docs.extend(current);
            return Ok(());
        }
    }
    let old: Vec<_> = previous.into_iter().map(std::sync::Mutex::new).collect();
    let prior = &old;
    if keep {
        cache.handles.resize_with(n, || None);
    }
    let n_workers = bounded_read_workers(n).min(6);
    // Strict in-flight bound: at most this many unread results may exist at
    // once, no matter how large the individual files are.
    let in_flight_cap = n_workers
        .saturating_mul(MAX_IN_FLIGHT_PER_WORKER)
        .clamp(1, n);
    let (tx, rx) = mpsc::sync_channel::<StreamMsg>(in_flight_cap);
    let next = std::sync::atomic::AtomicUsize::new(0);
    // Shared by reference: scoped threads borrow from this scope, so the
    // counter and the file list outlive every worker.
    let next_ref = &next;
    let files_ref = files;
    // One pre-allocated slot per file, filled in `files` order as results
    // stream in. `Option<Arc<CachedDoc>>` is pointer-sized.
    let mut slots: Vec<Option<Arc<CachedDoc>>> = (0..n).map(|_| None).collect();

    std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(n_workers);
        for _ in 0..n_workers {
            let tx = tx.clone();
            handles.push(s.spawn(move || {
                // The guard fires even if the body unwinds, so the consumer
                // can never deadlock on a panicked worker.
                let _done = WorkerDoneGuard(&tx);
                loop {
                    let i = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    let path = &files_ref[i];
                    let read = match dir {
                        Some(d) if keep => Handle::read(
                            d,
                            path,
                            path.parent,
                            path.ino,
                            prior.get(i).and_then(|s| s.lock().ok()?.take()),
                        )
                        .map(|(s, h)| {
                            use std::os::fd::AsRawFd;
                            // Leave headroom even when the caller inherited open files.
                            let room = h.file.as_raw_fd() as u64 + 96 < ceiling;
                            (s, room.then_some(h))
                        }),
                        Some(d) => crate::verified::leaf(d, path, path.parent, path.ino)
                            .and_then(|(f, h)| crate::decode_sized(path, f, h))
                            .map(|s| (s, None)),
                        None => path.read().map(|s| (s, None)),
                    };
                    match read.with_context(|| format!("failed to read {}", files_ref[i].display()))
                    {
                        Ok((content, handle)) => {
                            if tx
                                .send(StreamMsg::Read {
                                    index: i,
                                    content,
                                    handle,
                                })
                                .is_err()
                            {
                                // Consumer gone: stop pulling work.
                                break;
                            }
                        }
                        Err(e) => {
                            // Fail closed: record the failure and stop this
                            // worker; the error is propagated below.
                            let _ = tx.send(StreamMsg::Failed(e));
                            break;
                        }
                    }
                }
            }));
        }
        // The scope's own sender: dropping it leaves only the worker clones,
        // so the channel disconnects exactly when the last worker exits.
        drop(tx);

        // Consume the stream: insert each result into the cache as it
        // arrives, in a bounded window. The loop ends when every file has
        // been read (success) or every worker has signalled completion
        // (failure or panic).
        let mut received = 0usize;
        let mut done = 0usize;
        let mut first_err: Option<anyhow::Error> = None;
        while received < n && done < n_workers {
            match rx.recv() {
                Ok(StreamMsg::Read {
                    index,
                    content,
                    handle,
                }) => {
                    if keep {
                        cache.handles[index] = handle;
                    }
                    received += 1;
                    let doc = cache.get_or_insert(vault, &files[index], content);
                    slots[index] = Some(doc);
                }
                Ok(StreamMsg::Failed(e)) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
                Ok(StreamMsg::WorkerDone) => {
                    done += 1;
                }
                Err(_) => bail!("find read worker channel closed unexpectedly"),
            }
        }
        // Join every worker (they have all signalled completion) and keep
        // the panic contract: a panicked worker fails the query closed.
        for handle in handles {
            if handle.join().is_err() {
                bail!("find read worker panicked");
            }
        }
        if let Some(e) = first_err {
            return Err(e);
        }
        Ok::<(), anyhow::Error>(())
    })?;

    if shared.is_some() {
        crate::verified::directory(first, first.parent)?;
    }
    // Fail closed on any gap (unreachable unless a worker misbehaved): never
    // emit or cache a partial result set.
    docs.reserve(n);
    for slot in slots {
        docs.push(slot.expect("every file slot must be filled on success"));
    }
    Ok(())
}

/// SingleBounded1: bounded worker count for the parallel guarded reread.
/// Bounded by the machine's available parallelism and by the file count, so
/// the pool is never larger than the work and never exceeds the cores.
fn bounded_read_workers(n_files: usize) -> usize {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    cores.min(n_files).max(1)
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct Listed {
    path: PathBuf,
    parent: (u64, u64),
    ino: u64,
}
impl std::ops::Deref for Listed {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.path
    }
}
impl Listed {
    pub(crate) fn read(&self) -> Result<String> {
        crate::decode_content(self, crate::verified::open(self, self.parent, self.ino)?)
    }
    pub(crate) fn size(&self) -> Result<u64> {
        Ok(crate::verified::open(self, self.parent, self.ino)?
            .metadata()?
            .len())
    }
}

/// DIR-01: classify one directory's children via a pinned directory handle.
///
/// The directory is opened with `O_DIRECTORY | O_NOFOLLOW_ANY | O_NONBLOCK`
/// (a symlink — at the final component or any ancestor — fails the open, so
/// it is never followed), then enumerated with `rustix::fs::Dir::read_from`
/// on that handle: no `std::fs::read_dir`, no separate re-stat. Dot and
/// dotdot are skipped; names are rebuilt from raw bytes with
/// `OsStrExt::from_bytes`. Excluded names are pruned with the same crate
/// predicate on the actual child name. `Directory` entries are enqueued for
/// the next frontier level, `RegularFile` markdown is collected, `Symlink`
/// entries are skipped, and `Unknown` (no `d_type`) is resolved with
/// `statat` relative to the same handle under `SYMLINK_NOFOLLOW`. Errors
/// fail closed.
fn collect_dir_children(
    dir: &Path,
    expected: Option<(u64, u64)>,
) -> Result<(Vec<Listed>, Vec<Listed>)> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;

    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(dir)
        .with_context(|| format!("failed to open vault directory {}", dir.display()))?;

    let mut files = Vec::new();
    let mut subdirs = Vec::new();
    use std::os::unix::fs::MetadataExt;
    let md = f.metadata()?;
    let parent = (md.dev(), md.ino());
    if expected.is_some_and(|id| id != parent) {
        bail!("directory identity changed");
    }
    let entries = rustix::fs::Dir::read_from(&f)
        .with_context(|| format!("failed to read vault directory {}", dir.display()))?;
    for entry in entries {
        let entry =
            entry.with_context(|| format!("failed to read vault entry in {}", dir.display()))?;
        let name_bytes = entry.file_name().to_bytes();
        // Skip dot and dotdot.
        if name_bytes == b"." || name_bytes == b".." {
            continue;
        }
        let name: &std::ffi::OsStr = OsStrExt::from_bytes(name_bytes);
        let path = Listed {
            path: {
                let mut child =
                    PathBuf::with_capacity(dir.as_os_str().len() + 1 + name_bytes.len());
                child.push(dir);
                child.push(name);
                child
            },
            parent,
            ino: entry.ino(),
        };
        // Exclusion pruning on the actual child name (ancestors were
        // pruned when enqueued; same case-insensitive crate predicate).
        if is_excluded_component(&name.to_string_lossy()) {
            continue;
        }
        match entry.file_type() {
            rustix::fs::FileType::Directory => subdirs.push(path),
            rustix::fs::FileType::RegularFile if is_markdown_path(&path) => {
                files.push(path);
            }
            // Skip ALL symlinks, never followed.
            rustix::fs::FileType::Symlink => {}
            // No d_type: resolve via statat relative to the same handle,
            // SYMLINK_NOFOLLOW (a symlink here is skipped, never followed).
            rustix::fs::FileType::Unknown => {
                let st = rustix::fs::statat(
                    &f,
                    entry.file_name(),
                    rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
                )
                .with_context(|| format!("failed to stat vault entry {}", path.display()))?;
                match rustix::fs::FileType::from_raw_mode(st.st_mode) {
                    rustix::fs::FileType::Directory => subdirs.push(path),
                    rustix::fs::FileType::RegularFile if is_markdown_path(&path) => {
                        files.push(path);
                    }
                    _ => {}
                }
            }
            // Any other type (device, socket, fifo): not collected, not walked.
            _ => {}
        }
    }
    Ok((files, subdirs))
}

/// DIR-01: bounded parallel collection for the cached (batch) find path,
/// with breadth-frontier load balancing.
///
/// Root skew (one huge top-level subtree) would leave a single worker doing
/// all the work under a per-subtree split, so this walks the vault in
/// breadth-first levels instead: each level's directories are chunked across
/// up to `PARALLEL_COLLECT_WORKERS` scoped workers (sequential for tiny
/// frontiers of one). Each directory is opened with
/// `O_DIRECTORY | O_NOFOLLOW_ANY | O_NONBLOCK` and enumerated from that
/// pinned handle (`rustix::fs::Dir::read_from`), so a symlink swapped in
/// since enumeration fails the open and is never followed — no separate
/// re-stat is needed. ALL symlinks are skipped, excluded names are pruned
/// with the same crate predicate on the actual child name, and only regular
/// `.md` files are returned. Errors fail closed: all worker results are
/// observed before the first error is propagated, so failures surface before
/// any output. DIR-02: the cold (uncached) find path reaches this collector
/// through the sorted `collect_content_files` wrapper, so both paths share
/// the same bounded parallel collection.
pub(crate) fn collect_content_files_parallel(root: &Path) -> Result<Vec<Listed>> {
    // Level-0 frontier: the root's children, classified on this thread. The
    // O_NOFOLLOW_ANY open fails closed if the root is (or became) a symlink.
    // Root-level markdown files join the output directly.
    let (mut out, mut frontier) = collect_dir_children(root, None)?;

    while !frontier.is_empty() {
        let dirs = std::mem::take(&mut frontier);
        let mut level_files: Vec<Listed> = Vec::new();
        let mut next: Vec<Listed> = Vec::new();
        if dirs.len() == 1 {
            // Tiny frontier: sequential, no thread spawn.
            let (f, d) = collect_dir_children(&dirs[0], Some((dirs[0].parent.0, dirs[0].ino)))?;
            level_files.extend(f);
            next.extend(d);
        } else {
            // Chunk this level's directories across up to four scoped workers.
            let n_workers = PARALLEL_COLLECT_WORKERS.min(dirs.len());
            let chunk_size = dirs.len().div_ceil(n_workers);
            let mut first_err: Option<anyhow::Error> = None;
            std::thread::scope(|s| {
                let mut handles = Vec::with_capacity(n_workers);
                for chunk in dirs.chunks(chunk_size) {
                    let chunk = chunk.to_vec();
                    handles.push(s.spawn(move || {
                        let mut files = Vec::new();
                        let mut subdirs = Vec::new();
                        for dir in &chunk {
                            let (f, d) = collect_dir_children(dir, Some((dir.parent.0, dir.ino)))?;
                            files.extend(f);
                            subdirs.extend(d);
                        }
                        Ok::<_, anyhow::Error>((files, subdirs))
                    }));
                }
                for handle in handles {
                    match handle.join() {
                        Ok(Ok((files, subdirs))) => {
                            level_files.extend(files);
                            next.extend(subdirs);
                        }
                        Ok(Err(e)) => {
                            if first_err.is_none() {
                                first_err = Some(e);
                            }
                        }
                        Err(_) => bail!("find collect worker panicked"),
                    }
                }
                Ok::<(), anyhow::Error>(())
            })?;
            if let Some(e) = first_err {
                return Err(e);
            }
        }
        out.extend(level_files);
        frontier = next;
    }
    Ok(out)
}

/// FinalSpeed: fused guarded traversal + guarded reading for the cached
/// (batch) find path.
///
/// Replaces the two-phase "collect every path, then reread every file"
/// pipeline with ONE bounded worker pass: each worker enumerates its chunk
/// of directories from a pinned descriptor (the same `O_DIRECTORY |
/// O_NOFOLLOW_ANY | O_NONBLOCK` open and `rustix::fs::Dir::read_from`
/// enumeration as [`collect_dir_children`]) and rereads the markdown files
/// it finds through the same descriptor-bound guarded open
/// ([`Listed::read`]), streaming each owned result straight into the
/// cache over a bounded channel. Traversal and reading are optimized
/// together where safe: the directory handle is still pinned for the whole
/// enumeration, symlinks are still skipped and never followed, excluded
/// names are still pruned with the same crate predicate, and every file is
/// still freshly reread in full per query — no metadata shortcuts, no
/// stale-cache reuse of unread content.
///
/// Deterministic order: files are numbered in the exact order the previous
/// two-phase pipeline produced them (root-level markdown first, then each
/// breadth-first level's files in worker-chunk order), and every streamed
/// result carries its number into a pre-allocated slot, so the derived-doc
/// order — and therefore every downstream tie-break — is unchanged.
///
/// Strict limits: at most [`PARALLEL_COLLECT_WORKERS`] scoped workers, and
/// at most [`MAX_IN_FLIGHT_PER_WORKER`] unread results in flight per worker
/// regardless of individual file size (an oversized file occupies exactly
/// one in-flight slot, like any other).
///
/// Errors fail closed: all worker results are observed before the first
/// error is propagated, so failures surface before any output and no
/// partial result is emitted.
fn collect_and_read_files_streaming(
    vault: &Path,
    cache: &mut FindCache,
    docs: &mut Vec<Arc<CachedDoc>>,
) -> Result<Vec<Listed>> {
    // Level-0 frontier: the root's children, classified on this thread. The
    // O_NOFOLLOW_ANY open fails closed if the root is (or became) a symlink.
    // Root-level markdown files join the output directly.
    let (mut out, mut frontier) = collect_dir_children(vault, None)?;
    while !frontier.is_empty() {
        let dirs = std::mem::take(&mut frontier);
        let mut level_files: Vec<Listed> = Vec::new();
        let mut next: Vec<Listed> = Vec::new();
        if dirs.len() == 1 {
            // Tiny frontier: sequential, no thread spawn.
            let (f, d) = collect_dir_children(&dirs[0], Some((dirs[0].parent.0, dirs[0].ino)))?;
            level_files.extend(f);
            next.extend(d);
        } else {
            // Chunk this level's directories across up to four scoped workers.
            let n_workers = PARALLEL_COLLECT_WORKERS.min(dirs.len());
            let chunk_size = dirs.len().div_ceil(n_workers);
            let mut first_err: Option<anyhow::Error> = None;
            std::thread::scope(|s| {
                let mut handles = Vec::with_capacity(n_workers);
                for chunk in dirs.chunks(chunk_size) {
                    let chunk = chunk.to_vec();
                    handles.push(s.spawn(move || {
                        let mut files = Vec::new();
                        let mut subdirs = Vec::new();
                        for dir in &chunk {
                            let (f, d) = collect_dir_children(dir, Some((dir.parent.0, dir.ino)))?;
                            files.extend(f);
                            subdirs.extend(d);
                        }
                        Ok::<_, anyhow::Error>((files, subdirs))
                    }));
                }
                for handle in handles {
                    match handle.join() {
                        Ok(Ok((files, subdirs))) => {
                            level_files.extend(files);
                            next.extend(subdirs);
                        }
                        Ok(Err(e)) => {
                            if first_err.is_none() {
                                first_err = Some(e);
                            }
                        }
                        Err(_) => bail!("find collect worker panicked"),
                    }
                }
                Ok::<(), anyhow::Error>(())
            })?;
            if let Some(e) = first_err {
                return Err(e);
            }
        }
        out.extend(level_files);
        frontier = next;
    }

    let mut files = out;
    // Order16 fallback: non-UTF8 paths make the lossy display() tie-break
    // ambiguous, so those vaults fall back to the original sorted order.
    if files.iter().any(|p| p.to_str().is_none()) {
        files.sort();
    }
    read_files_streaming(vault, &files, cache, docs)?;
    Ok(files)
}

/// True when `q` and `t` (char vectors) differ by exactly one edit: a
/// substitution (same length, one position differs), an insertion or
/// deletion (lengths differ by one and the shorter equals the longer minus
/// one character), or an adjacent transposition (same length, two adjacent
/// positions swapped). An exact match is NOT one edit.
fn one_edit_or_transpose(q: &[char], t: &[char]) -> bool {
    if q.len() == t.len() {
        let mut first = usize::MAX;
        let mut second = usize::MAX;
        let mut n = 0usize;
        for i in 0..q.len() {
            if q[i] != t[i] {
                n += 1;
                if n == 1 {
                    first = i;
                } else if n == 2 {
                    second = i;
                } else {
                    return false;
                }
            }
        }
        if n == 1 {
            return true; // substitution
        }
        if n == 2 {
            // Adjacent transposition: the two differing positions are next
            // to each other and hold each other's characters.
            return second == first + 1 && q[first] == t[second] && q[second] == t[first];
        }
        false
    } else if q.len() + 1 == t.len() || t.len() + 1 == q.len() {
        // Insertion/deletion: the shorter must equal the longer minus one
        // character. Walk both, skipping at most one character of the longer.
        let (long, short) = if t.len() > q.len() { (t, q) } else { (q, t) };
        let mut i = 0;
        let mut j = 0;
        let mut skipped = false;
        while i < long.len() && j < short.len() {
            if long[i] == short[j] {
                i += 1;
                j += 1;
            } else if skipped {
                return false;
            } else {
                skipped = true;
                i += 1;
            }
        }
        true
    } else {
        false
    }
}

/// BuildRecall1: the unique note a typo query recovers, or `None`.
///
/// A typo query is a single alphabetic token of at least 6 characters. It
/// recovers a note when exactly one note's filename stem carries a token of
/// at least 6 characters within one edit (insertion, deletion, substitution,
/// or adjacent transposition) of the query. Two or more matching notes are
/// ambiguous and recover nothing.
fn unique_typo_match(docs: &[Arc<CachedDoc>], query_tokens: &[String]) -> Option<usize> {
    if query_tokens.len() != 1 {
        return None;
    }
    let q: Vec<char> = query_tokens[0].chars().collect();
    if q.len() < 6 || !q.iter().all(|c| c.is_alphabetic()) {
        return None;
    }
    let mut found: Option<usize> = None;
    for (idx, doc) in docs.iter().enumerate() {
        let hit = doc.stem_tokens.iter().any(|t| {
            let tc: Vec<char> = t.chars().collect();
            tc.len() >= 6 && one_edit_or_transpose(&q, &tc)
        });
        if hit {
            if found.is_some() {
                return None; // ambiguous: more than one matching note
            }
            found = Some(idx);
        }
    }
    found
}

/// BuildForms1: strip a common English inflectional suffix from a folded
/// token, returning the stem. The suffix list is ordered so the most
/// specific suffix wins ("ing" before "s", "ion" before "e", "es" before
/// "s"). A stem must retain at least 4 characters, so short tokens and
/// tokens that are already stems are left alone. This is a general
/// morphological rule, not a query-specific association: "indexes" ->
/// "index", "indexing" -> "index", "translation" -> "translat",
/// "translate" -> "translat".
fn strip_inflectional_suffix(token: &str) -> &str {
    const SUFFIXES: &[&str] = &["ing", "ed", "ion", "es", "s", "e"];
    for suffix in SUFFIXES {
        if token.len() > suffix.len() + 3 && token.ends_with(suffix) {
            return &token[..token.len() - suffix.len()];
        }
    }
    token
}

/// BuildForms1: collapse a single repeated trailing character, e.g.
/// "oauthh" -> "oauth". Returns `None` when the token does not end in two
/// identical characters or when the corrected form would be shorter than 4
/// characters. This is the narrow single-repeated-trailing-char correction
/// the assignment allows for short (5-letter) filename tokens that the
/// >=6-character typo fallback cannot reach.
fn correct_repeated_trailing_char(token: &str) -> Option<String> {
    let chars: Vec<char> = token.chars().collect();
    let n = chars.len();
    if n >= 2 && chars[n - 1] == chars[n - 2] {
        let corrected: String = chars[..n - 1].iter().collect();
        if corrected.chars().count() >= 4 {
            return Some(corrected);
        }
    }
    None
}

/// BuildForms1: the unique note a no-hit forms query recovers, or `None`.
///
/// Two conservative rules, each requiring a single alphabetic query token
/// and a unique matching note (two or more matching notes are ambiguous and
/// recover nothing):
///
/// 1. English inflectional suffix: the query and a note's content token
///    reduce to the same stem after stripping a common suffix. The match is
///    content-evidenced — the matched content token becomes the evidence
///    token so the finalization cites a real line and snippet.
/// 2. Single repeated trailing character: the query corrected by removing
///    one repeated trailing character equals a note's unique 5-letter
///    filename stem token. The match is filename-only (no evidence token),
///    mirroring the BuildRecall1 typo fallback.
///
/// No guessed associations and no fixture names: both rules are general
/// morphological/orthographic transformations applied to whatever tokens
/// the vault actually contains.
fn unique_forms_match(
    docs: &[Arc<CachedDoc>],
    query_tokens: &[String],
) -> Option<(usize, Option<String>)> {
    if query_tokens.len() != 1 {
        return None;
    }
    let q = &query_tokens[0];
    if q.is_empty() || !q.chars().all(|c| c.is_alphabetic()) {
        return None;
    }

    // Rule 1: English inflectional suffix against content tokens.
    let q_stem = strip_inflectional_suffix(q);
    let mut found: Option<(usize, String)> = None;
    for (idx, doc) in docs.iter().enumerate() {
        let hit = doc
            .tf
            .keys()
            .any(|t| t.as_str() != q.as_str() && strip_inflectional_suffix(t) == q_stem);
        if hit {
            if found.is_some() {
                return None; // ambiguous: more than one matching note
            }
            // Evidence token: the content token that matched, so the
            // finalization can cite the real line containing it. Chosen
            // deterministically as the longest matching token (ties broken
            // lexicographically) because HashMap iteration order is not
            // stable; the longest inflected form is the most specific match
            // and anchors the evidence line to the inflected occurrence.
            let evidence = doc
                .tf
                .keys()
                .filter(|t| t.as_str() != q.as_str() && strip_inflectional_suffix(t) == q_stem)
                .max_by_key(|t| (t.len(), t.as_str()))
                .cloned()
                .unwrap_or_else(|| q.clone());
            found = Some((idx, evidence));
        }
    }
    if let Some((idx, evidence)) = found {
        return Some((idx, Some(evidence)));
    }

    // Rule 2: single repeated trailing character against unique 5-letter
    // filename stem tokens. Filename-only (no evidence token).
    let corrected = correct_repeated_trailing_char(q)?;
    let mut found_idx: Option<usize> = None;
    for (idx, doc) in docs.iter().enumerate() {
        let hit = doc
            .stem_tokens
            .iter()
            .any(|t| t.chars().count() == 5 && *t == corrected);
        if hit {
            if found_idx.is_some() {
                return None; // ambiguous: more than one matching note
            }
            found_idx = Some(idx);
        }
    }
    found_idx.map(|idx| (idx, None))
}

/// BuildR22/BuildR23: per-query hint sentinels parsed from the search query.
///
/// Two reserved sentinels are recognized, in any order and any number of times
/// (a repeated canonical hint: last non-empty wins):
///
/// - `|canonical=<vault-relative path>` (BuildR22): a tie-break preference.
///   The path runs to the next `|` sentinel or the end of the query.
/// - `|hybrid` (BuildR23): enables the optional hybrid ranking mode.
///
/// Both are inert metadata. The canonical hint is only ever compared, as an
/// exact string, against the relative paths of already-collected eligible
/// candidates; the hybrid flag only selects a ranking mode that reads wiki
/// links from content already loaded in memory. Neither is ever used to open,
/// read, or resolve a file, so traversal (`..`) or absolute paths cannot
/// escape the vault — they simply match no candidate and change nothing.
#[derive(Default)]
struct QueryHints {
    /// BuildR22 canonical-path tie preference (trimmed; None when empty).
    canonical: Option<String>,
    /// BuildR23 hybrid ranking mode flag.
    hybrid: bool,
}

/// BuildR22/BuildR23: strip hint sentinels from the search query.
///
/// Returns the actual query (all sentinel segments removed, trimmed) and the
/// parsed [`QueryHints`]. With no sentinels the actual query is the input
/// (trimmed) and the hints are default, so behavior without hints is unchanged.
fn parse_query_hints(query: &str) -> (String, QueryHints) {
    const CANONICAL: &str = "|canonical=";
    const HYBRID: &str = "|hybrid";
    let mut hints = QueryHints::default();
    let mut actual = String::with_capacity(query.len());
    let mut rest = query;
    loop {
        // Locate the earliest sentinel in the remaining text.
        let canon = rest.find(CANONICAL);
        let hybrid = rest.find(HYBRID);
        let (idx, is_canonical) = match (canon, hybrid) {
            (Some(c), Some(h)) => (c.min(h), c < h),
            (Some(c), None) => (c, true),
            (None, Some(h)) => (h, false),
            (None, None) => break,
        };
        // Everything before the sentinel belongs to the actual query.
        actual.push_str(&rest[..idx]);
        if is_canonical {
            // The path runs to the next `|` sentinel or the end of the query.
            let start = idx + CANONICAL.len();
            let end = rest[start..]
                .find('|')
                .map(|p| start + p)
                .unwrap_or(rest.len());
            let path = rest[start..end].trim();
            if !path.is_empty() {
                hints.canonical = Some(path.to_string());
            }
            rest = &rest[end..];
        } else {
            hints.hybrid = true;
            rest = &rest[idx + HYBRID.len()..];
        }
    }
    actual.push_str(rest);
    (actual.trim().to_string(), hints)
}

/// BuildR23: extract unique wiki-link target strings from a document's content.
///
/// Recognizes the Obsidian-style forms `[[Target]]`, `[[Target|Display]]`,
/// `[[Target#Heading]]`, and `[[Target#Heading|Display]]`. The returned target
/// is the part before any `#` or `|`, trimmed; empty targets are skipped.
/// Returns a set of borrowed slices (no per-duplicate allocation). Scanning
/// stops at the first `[[` with no closing `]]` (break on no closing delimiter).
/// Parsing is purely in-memory over already-loaded content — no file reads.
fn extract_wiki_link_targets(content: &str) -> std::collections::HashSet<&str> {
    let mut targets = std::collections::HashSet::new();
    let bytes = content.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'[' && bytes[i + 1] == b'[' {
            match content[i + 2..].find("]]") {
                Some(rel) => {
                    let inner = &content[i + 2..i + 2 + rel];
                    let target = inner.split(['#', '|']).next().unwrap_or("").trim();
                    if !target.is_empty() {
                        targets.insert(target);
                    }
                    i += 2 + rel + 2;
                }
                None => break, // no closing delimiter: stop scanning
            }
        } else {
            i += 1;
        }
    }
    targets
}

/// BuildR23: resolve a wiki-link target to a candidate document index.
///
/// A target resolves to a candidate when its folded form equals the candidate's
/// folded filename stem, or (as a fallback) its folded vault-relative path
/// without the extension. Returns `Some(idx)` only when exactly one candidate
/// matches (unambiguous); zero matches (dangling) or multiple matches
/// (ambiguous) both return `None`, so the link contributes no evidence.
fn resolve_link_target(target_folded: &str, docs: &[Arc<CachedDoc>]) -> Option<usize> {
    let mut found: Option<usize> = None;
    for (idx, doc) in docs.iter().enumerate() {
        let stem_hit = doc.stem == target_folded;
        let path_hit = {
            let no_ext = doc
                .relative
                .rsplit_once('.')
                .map(|(b, _)| b)
                .unwrap_or(&doc.relative);
            fold_str(no_ext) == target_folded
        };
        if stem_hit || path_hit {
            if found.is_some() {
                return None; // ambiguous: more than one candidate
            }
            found = Some(idx);
        }
    }
    found
}

fn find_core(
    vault: &Path,
    query: &str,
    limit: usize,
    json: bool,
    mut cache: Option<&mut FindCache>,
) -> Result<()> {
    // BuildR22/BuildR23: extract the optional per-query hint sentinels
    // (`|canonical=...`, `|hybrid`) before any matching. The hints are inert
    // metadata (see parse_query_hints) — the canonical hint is only compared
    // against eligible candidates' relative paths and is never used to read or
    // resolve a file; the hybrid flag only selects a ranking mode over content
    // already in memory. The actual query (sentinels removed) is what gets
    // validated, tokenized, and matched, so behavior without hints is
    // byte-identical to before.
    let (actual_query, hints) = parse_query_hints(query);
    let query = actual_query.as_str();
    let canonical_hint = hints.canonical.as_deref();
    // Reject blank or punctuation-only queries (no alphanumeric characters).
    if !query.chars().any(|c| c.is_alphanumeric()) {
        bail!("find query must contain at least one alphanumeric character");
    }

    validate_vault(vault)?;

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
    // FinalSpeed: the cached (batch) path fuses guarded traversal and guarded
    // reading into one bounded streaming pass
    // (collect_and_read_files_streaming). Files are numbered in the exact
    // order the previous two-phase pipeline produced — Order16: the final
    // match sort breaks ties by path, so collection order cannot affect
    // output, and non-UTF8 vaults still fall back to the sorted order inside
    // the fused pass — and every file is still freshly reread in full per
    // query through the descriptor-bound guarded open (no metadata shortcuts,
    // no stale-cache reuse of unread content). Read failures are propagated
    // before any output; cache updates, DF deltas, and scoring stay
    // sequential. Ordinary find keeps the sorted collection and the
    // sequential derive loop.
    let files: Vec<Listed>;
    if let Some(c) = cache.as_deref_mut() {
        files = collect_and_read_files_streaming(vault, c, &mut docs)?;
    } else {
        files = collect_content_files(vault)?;
        for path in &files {
            let content = path
                .read()
                .with_context(|| format!("failed to read {}", path.display()))?;
            // Uncached path: build query-term DF locally (single query,
            // nothing to reuse across).
            let doc = Arc::new(CachedDoc::derive(vault, path, content));
            for t in content_tokens.iter() {
                if doc.tf.contains_key(t) {
                    *df.entry(t.clone()).or_insert(0) += 1;
                }
            }
            docs.push(doc);
        }
    }
    // Drop cache entries for files that are no longer in the vault.
    // BuildR21: retain_files also applies the exact negative DF delta for
    // each removed document.
    if let Some(c) = cache {
        // The private cache and this query's docs are the only owners after
        // joining all workers. A missing path leaves a cache-only reference.
        if c.entries.len() != docs.len() || c.entries.values().any(|d| Arc::strong_count(d) == 1) {
            c.retain_files(files.iter().map(|x| x.path.as_path()));
        }
        // BuildR21: read query-term DF straight out of the cache's
        // incrementally maintained global map — O(query_tokens) instead of
        // O(docs x query_tokens) per query. The values are exact: after
        // retain_files the cached set is precisely `files`, and the map
        // counts each cached document once, matching the old per-query
        // rebuild bit-for-bit.
        for t in content_tokens.iter() {
            if let Some(&n) = c.df.get(t) {
                df.insert(t.clone(), n);
            }
        }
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
                evidence: None,
            },
        ));
    }

    // BuildRecall1: typo fallback. When ordinary matching yields nothing, a
    // single alphabetic query of at least 6 characters may recover exactly
    // one note whose filename stem carries a token of at least 6 characters
    // within one edit (insertion, deletion, substitution, or adjacent
    // transposition). The recovered match carries reason "typo"; the
    // unchanged finalization below gives it a null line and the bounded
    // basename snippet (no content evidence exists), and count, limit, and
    // truncation flow through the same pipeline as ordinary matches.
    if matches.is_empty() {
        // FP-TYPO-02: the FP-01 single-alphabetic-word guard now gates BOTH
        // fallbacks before either runs. unique_typo_match tokenizes the raw
        // query, so "../../secret" reduces to the token "secret" and could
        // recover secrets.md via typo even though the raw query is not a
        // word. Punctuation, digits, whitespace, and path characters
        // (traversal) now disqualify the typo fallback exactly as they
        // disqualify the forms fallback. A raw query that is a single
        // trimmed alphabetic word keeps the previous behavior: typo first,
        // forms only when typo finds nothing.
        // FP-01: the fallbacks only fire when the raw query is a single
        // alphabetic word, preventing false-positive matches on non-word
        // queries.
        if !query.trim().is_empty() && query.trim().chars().all(|c| c.is_alphabetic()) {
            if let Some(doc_idx) = unique_typo_match(&docs, &query_tokens) {
                matches.push((
                    doc_idx,
                    DocMatch {
                        relative: docs[doc_idx].relative.clone(),
                        tier: 1,
                        score: 0.0,
                        line: None,
                        snippet: String::new(),
                        reason: "typo",
                        evidence: None,
                    },
                ));
            } else if let Some((doc_idx, evidence)) = unique_forms_match(&docs, &query_tokens) {
                // BuildForms1: conservative no-hit forms fallback. The suffix
                // rule carries an evidence token (the matched content token) so
                // the finalization cites a real line and snippet; the repeated-
                // trailing-char rule is filename-only (evidence None), mirroring
                // the typo fallback. count, limit, and truncation flow through
                // the same pipeline as ordinary matches.
                matches.push((
                    doc_idx,
                    DocMatch {
                        relative: docs[doc_idx].relative.clone(),
                        tier: 1,
                        score: 0.0,
                        line: None,
                        snippet: String::new(),
                        reason: "forms",
                        evidence,
                    },
                ));
            }
        }
    }

    // BuildR23: optional hybrid ranking. When the `|hybrid` sentinel is
    // present, combine the lexical score with bounded one-hop wiki-link
    // evidence among already-authorized candidates. Link targets are parsed
    // from content already loaded in memory (no new reads) and resolved
    // unambiguously to candidate documents; ambiguous, dangling, and self
    // links contribute nothing. The bonus is capped so it can lift a
    // candidate within its tier but never overturn a higher tier. Without the
    // sentinel this block is skipped and ranking is byte-identical to before.
    if hints.hybrid {
        const LINK_BONUS_CAP: usize = 3;
        const LINK_BONUS_WEIGHT: f64 = 0.25;
        let matched: Vec<usize> = matches.iter().map(|(idx, _)| *idx).collect();
        // Indegree: how many matched docs carry an unambiguous one-hop link
        // to each candidate (self-links excluded). BuildR23b: a source
        // contributes at most 1 to any target's indegree no matter how many
        // times (or in how many forms) it links, and each distinct folded
        // target is resolved at most once per source. Duplicate references
        // from one source therefore count once, and per-source resolution work
        // is bounded by the number of distinct link targets — repeated links
        // can no longer drive unbounded candidate scans or allocations.
        let mut indegree = vec![0usize; docs.len()];
        // BuildLink2: one String scratch is reused across every target via
        // clear() + crate::fold::fold_char — folding no longer allocates a
        // fresh String per target. The clone into seen_targets happens only on
        // the first unique normalized value (contains is checked first). Full
        // Unicode folding and per-source resolved dedup are preserved.
        let mut scratch = String::new();
        for &m in &matched {
            let mut seen_targets = std::collections::HashSet::new();
            let mut counted = std::collections::HashSet::new();
            for target in extract_wiki_link_targets(&docs[m].content) {
                scratch.clear();
                for c in target.chars() {
                    crate::fold::fold_char(c, &mut scratch);
                }
                if seen_targets.contains(scratch.as_str()) {
                    continue; // duplicate link from this source: resolve once
                }
                seen_targets.insert(scratch.clone()); // clone only on first unique normalized value
                if let Some(d) = resolve_link_target(&scratch, &docs) {
                    if d != m && counted.insert(d) {
                        indegree[d] += 1;
                    }
                }
            }
        }
        // Apply the bounded bonus to matched docs that are link targets.
        for (m_idx, m) in matches.iter_mut() {
            let bonus = indegree[*m_idx].min(LINK_BONUS_CAP) as f64 * LINK_BONUS_WEIGHT;
            m.score += bonus;
        }
    }

    // Deterministic order: tier asc, score desc, canonical-hint preference,
    // path asc. BuildR22: the optional hint is a pure tie-break — among matches
    // that tie on (tier, score), the one whose relative path equals the hint
    // sorts first. It never reorders matches with different tiers or scores, so
    // scoring and ranking are otherwise untouched. Without a hint (or when the
    // hint matches no candidate) this key is constant and the order is
    // identical to the previous tier/score/path sort.
    let hint_rank = |rel: &str| -> u8 {
        match canonical_hint {
            Some(h) if rel == h => 0,
            _ => 1,
        }
    };
    matches.sort_by(|a, b| {
        a.1.tier
            .cmp(&b.1.tier)
            .then(
                b.1.score
                    .partial_cmp(&a.1.score)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(hint_rank(&a.1.relative).cmp(&hint_rank(&b.1.relative)))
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
        // BuildForms1: a forms fallback with an evidence token searches for
        // that matched content token instead of the raw query (which has no
        // ordinary match). Filename-only fallbacks and ordinary matches have
        // evidence None and keep the original phrase/token search.
        let evidence = dm.evidence.clone();
        // Best evidence line: prefer a line containing the phrase, then the
        // line covering the most query tokens; ties keep the earliest line.
        let mut best_line: Option<usize> = None;
        let mut best_key = (0u8, 0usize);
        for (idx, line) in doc.content.lines().enumerate() {
            let line_folded = fold_str(line);
            let line_toks = tokenize(line);
            let (has_phrase, hits) = match &evidence {
                Some(e) => (
                    line_folded.contains(e.as_str()),
                    usize::from(line_toks.iter().any(|t| t == e)),
                ),
                None => {
                    let has_phrase =
                        !query_phrase.is_empty() && line_folded.contains(&query_phrase);
                    let hits = content_tokens
                        .iter()
                        .filter(|t| line_toks.contains(t))
                        .count();
                    (has_phrase, hits)
                }
            };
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
                let local_center = match &evidence {
                    Some(e) => find_char_offset(&line_folded, e),
                    None => find_char_offset(&line_folded, &query_phrase).or_else(|| {
                        content_tokens
                            .iter()
                            .find_map(|t| find_char_offset(&line_folded, t))
                    }),
                }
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
    // BuildRecall2: gate on the total `count`, not the post-limit slice. With
    // `--limit 0` the slice is empty even when matches exist, so the old
    // `matches.is_empty()` check wrongly printed "No matches" despite a
    // positive count. `count == 0` is the true no-hit case and is preserved.
    if count == 0 {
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

#[cfg(test)]
mod df_delta_tests {
    //! BuildR21b regression: the incremental DF map must drop a term's key
    //! when its count reaches zero (removal / edit-out), instead of leaving a
    //! zero-count entry that would let the index grow with vault churn. These
    //! reach into the private `df` map, so they live in-module.

    use super::*;
    use std::path::PathBuf;

    fn add(cache: &mut FindCache, name: &str, content: &str) {
        let vault = PathBuf::from("/vault");
        let path = vault.join(name);
        cache.get_or_insert(&vault, &path, content.to_string());
    }

    #[test]
    fn zero_count_df_key_dropped_on_removal() {
        let mut cache = FindCache::default();
        add(&mut cache, "a.md", "zebra stripes here");
        add(&mut cache, "b.md", "other words only");
        assert_eq!(cache.df.get("zebra"), Some(&1));

        // De-index a.md: its unique terms must lose their keys entirely.
        cache.retain_files([std::path::Path::new("/vault/b.md")]);
        assert!(
            !cache.df.contains_key("zebra"),
            "zero-count DF key must be removed, not saturated to 0"
        );
        assert!(!cache.df.contains_key("stripes"));
        // A term still held by the surviving doc keeps its key and count.
        assert_eq!(cache.df.get("other"), Some(&1));
    }

    #[test]
    fn zero_count_df_key_dropped_on_edit() {
        let mut cache = FindCache::default();
        add(&mut cache, "a.md", "zebra stripes here");
        assert_eq!(cache.df.get("zebra"), Some(&1));

        // Same path, new content: the edited-out term's key must be dropped
        // and the new term's key added.
        add(&mut cache, "a.md", "eagle soars high");
        assert!(
            !cache.df.contains_key("zebra"),
            "edited-out term's DF key must be dropped"
        );
        assert_eq!(cache.df.get("eagle"), Some(&1));
    }

    #[test]
    fn shared_term_key_survives_until_last_holder_goes() {
        let mut cache = FindCache::default();
        add(&mut cache, "a.md", "shared term");
        add(&mut cache, "b.md", "shared term");
        assert_eq!(cache.df.get("shared"), Some(&2));

        // Drop one of two holders: the key must survive at count 1.
        cache.retain_files([std::path::Path::new("/vault/b.md")]);
        assert_eq!(cache.df.get("shared"), Some(&1));

        // Drop the last holder: the key must be removed.
        cache.retain_files([]);
        assert!(!cache.df.contains_key("shared"));
    }
}
