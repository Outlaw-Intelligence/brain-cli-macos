use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use colored::Colorize;
use indicatif::{ProgressBar, ProgressStyle};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

mod fold;
mod rank;
mod verified;

/// Component names that are never part of the readable vault surface.
///
/// These are matched as whole path components (exact name), consistently for
/// explicit file/dir inputs and for directory traversal (where they are pruned).
const EXCLUDED_COMPONENTS: &[&str] = &[
    ".obsidian",
    "node_modules",
    ".venv",
    ".git",
    ".smart-env",
    ".cursor",
    "__pycache__",
    ".pytest_cache",
    "dist-info",
    ".Trash",
];

#[derive(Parser)]
#[command(name = "brain")]
#[command(about = "Fast CLI for a markdown vault")]
#[command(version = "0.1.0")]
struct Cli {
    /// Path to the vault (or set OBSIDIAN_VAULT_PATH; required)
    #[arg(long, global = true)]
    vault: Option<String>,

    /// Emit machine-readable JSON output (search, graph, links, backlinks, orphans, list, stats, read, frontmatter, find, find-batch)
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// List all markdown files in the vault
    List {
        /// Filter by directory (e.g. "Operations")
        #[arg(long)]
        dir: Option<String>,

        /// Show file sizes
        #[arg(long)]
        sizes: bool,
    },
    /// Read a note by vault-relative path
    Read {
        /// Vault-relative path (e.g. "Operations/INDEX.md")
        path: String,

        /// Show line numbers
        #[arg(long, short = 'n')]
        numbers: bool,
    },
    /// Search for text across all notes
    Search {
        /// Search query
        query: String,

        /// Limit results
        #[arg(long, short = 'l', default_value = "20")]
        limit: usize,

        /// Show matching lines with N lines of surrounding context
        /// (bare --context means 1)
        #[arg(
            long,
            short = 'c',
            value_name = "N",
            num_args = 0..=1,
            default_missing_value = "1"
        )]
        context: Option<usize>,

        /// Filter by directory
        #[arg(long)]
        dir: Option<String>,

        /// Use fuzzy matching (typo-tolerant)
        #[arg(long, short = 'f')]
        fuzzy: bool,

        /// Filter by frontmatter tag (e.g. "active", "draft")
        #[arg(long, short = 't')]
        tag: Option<String>,
    },
    /// Rank notes by relevance to a query (independent of search; supports --json)
    Find {
        /// Search query
        query: String,

        /// Limit results
        #[arg(long, short = 'l', default_value = "5")]
        limit: usize,
    },
    /// Batch find: rank one query per stdin line (requires --json)
    FindBatch {
        /// Limit results per query
        #[arg(long, short = 'l', default_value = "5")]
        limit: usize,
    },
    /// Show vault statistics
    Stats,
    /// Show frontmatter metadata for a file (--json emits raw YAML text between --- delimiters, not parsed YAML)
    Frontmatter {
        /// Vault-relative path (e.g. "Operations/INDEX.md")
        path: String,
    },
    /// Show outgoing wikilinks from a note (supports --json)
    Links {
        /// Vault-relative path (e.g. "Operations/INDEX.md")
        path: String,
    },
    /// Show backlinks (incoming links) to a note (supports --json)
    Backlinks {
        /// Vault-relative path (e.g. "Operations/INDEX.md")
        path: String,
    },
    /// Find orphaned notes (no incoming links) (supports --json)
    Orphans,
    /// Show the vault link graph: every note as a node, resolved links as edges (supports --json)
    Graph {
        /// Optional vault-relative note paths that must exist (fail nonzero if
        /// a note is missing or its stem is ambiguous)
        #[arg(required = false)]
        notes: Vec<String>,
    },
}

/// Resolve the vault root from explicit configuration only (OSS17).
///
/// The `--vault` flag wins; otherwise the nonempty `OBSIDIAN_VAULT_PATH`
/// environment variable is the fallback. There is no built-in default and no
/// current-directory fallback: an empty or missing vault fails closed with a
/// generic message that never echoes a path.
fn vault_path(cli: &Cli) -> Result<PathBuf> {
    if let Some(p) = &cli.vault {
        if p.trim().is_empty() {
            bail!("a vault path is required: pass --vault or set OBSIDIAN_VAULT_PATH");
        }
        return Ok(PathBuf::from(p));
    }
    match std::env::var("OBSIDIAN_VAULT_PATH") {
        Ok(p) if !p.trim().is_empty() => Ok(PathBuf::from(p)),
        _ => bail!("a vault path is required: pass --vault or set OBSIDIAN_VAULT_PATH"),
    }
}

// ---------------------------------------------------------------------------
// Read-only vault boundary
// ---------------------------------------------------------------------------

/// The kind of filesystem object a command input is expected to resolve to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InputKind {
    /// A regular markdown file.
    File,
    /// A directory.
    Dir,
}

/// True if `name` matches an excluded component, compared ASCII
/// case-insensitively (so `.Obsidian`, `.OBSIDIAN` and `.obsidian` all match).
fn is_excluded_component(name: &str) -> bool {
    EXCLUDED_COMPONENTS
        .iter()
        .any(|ex| name.eq_ignore_ascii_case(ex))
}

/// Validate that the chosen trusted vault root exists, is a directory, and is
/// not itself a symlink.
///
/// The root is the trust anchor selected by the operator (via `--vault` or the
/// default). It is inspected with `fs::symlink_metadata` so a symlinked root is
/// rejected explicitly rather than silently followed. Every path *inside* the
/// vault is still subject to the symlink/traversal rules below.
pub(crate) fn validate_vault(path: &Path) -> Result<()> {
    let md = fs::symlink_metadata(path)
        .with_context(|| format!("vault root not accessible: {}", path.display()))?;
    if md.file_type().is_symlink() {
        bail!("vault root must not be a symlink: {}", path.display());
    }
    if !md.is_dir() {
        bail!("vault root is not a directory: {}", path.display());
    }
    Ok(())
}

/// Resolve a vault-relative input path against the vault root, enforcing the
/// read-only boundary.
///
/// Rejects, consistently for all file/dir inputs:
///   - empty inputs
///   - absolute paths (relative inputs only)
///   - parent traversal (`..` components)
///   - symlinks at any component
///   - missing paths
///   - wrong types (non-regular-file for `File`, non-directory for `Dir`)
///   - excluded components anywhere in the path
///
/// For `InputKind::File` the target must additionally be a regular `.md` file.
fn resolve_input(vault: &Path, input: &str, kind: InputKind) -> Result<PathBuf> {
    if input.is_empty() {
        bail!("path input is empty");
    }

    let rel = Path::new(input);

    // Relative inputs only.
    if rel.is_absolute() {
        bail!("path must be vault-relative, not absolute: {input}");
    }

    // No parent traversal.
    if rel.components().any(|c| matches!(c, Component::ParentDir)) {
        bail!("path must not contain parent traversal ('..'): {input}");
    }

    // No excluded components anywhere in the input.
    for c in rel.components() {
        if let Some(name) = c.as_os_str().to_str() {
            if is_excluded_component(name) {
                bail!("path contains excluded component '{name}': {input}");
            }
        }
    }

    // Walk each component from the vault root, rejecting symlinks and missing
    // paths. Using symlink_metadata means a symlinked component is detected
    // rather than silently followed.
    let mut current = vault.to_path_buf();
    for c in rel.components() {
        current.push(c.as_os_str());
        let md = fs::symlink_metadata(&current).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => anyhow::anyhow!("path not found: {input}"),
            _ => anyhow::anyhow!("cannot access {input}: {e}"),
        })?;
        if md.file_type().is_symlink() {
            bail!("path contains a symlink: {input}");
        }
    }

    // Type check on the resolved target.
    let md = fs::symlink_metadata(&current).with_context(|| format!("path not found: {input}"))?;
    match kind {
        InputKind::File => {
            if !md.is_file() {
                bail!("not a regular file: {input}");
            }
            if current.extension().is_none_or(|ext| ext != "md") {
                bail!("not a markdown (.md) file: {input}");
            }
        }
        InputKind::Dir => {
            if !md.is_dir() {
                bail!("not a directory: {input}");
            }
        }
    }

    Ok(current)
}

/// Open a vault content file for reading with symlink-swap (TOCTOU) protection.
///
/// Platform: macOS (Apple). The `O_NOFOLLOW_ANY` custom flag is Darwin-only,
/// so this crate is macOS-specific (its default vault path is likewise).
///
/// Trusted-root assumptions:
///   - The vault root is the operator-selected trust anchor; `validate_vault`
///     rejects a symlinked root.
///   - `O_NOFOLLOW_ANY` fails the open (EMLINK) if ANY component of the path —
///     including the vault root's ancestors — is a symlink. The vault root
///     path (ancestors included) must therefore be trusted, symlink-free input.
///   - `O_NONBLOCK` prevents blocking if the path resolves to a FIFO/device.
///
/// The regular-file check runs on the opened handle's own metadata (fstat), so
/// it cannot be raced by a post-open swap, and all content is read from this
/// same handle. No `unsafe` code.
fn open_vault_content(path: &Path) -> Result<fs::File> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("failed to open {}", path.display()))?;
    let md = file
        .metadata()
        .with_context(|| format!("failed to stat opened file: {}", path.display()))?;
    if !md.is_file() {
        bail!("not a regular file: {}", path.display());
    }
    Ok(file)
}

/// MEM-01: maximum size of a single vault file's content, in bytes (8 MiB).
///
/// Every guarded content read enforces this cap on the same file handle it
/// reads from (via `Read::take`, see [`read_vault_content`]), not via metadata
/// alone: a file larger than the cap is rejected with an error and a nonzero
/// exit — never truncated, never partially emitted. Files at or below the cap
/// read in full.
pub(crate) const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Read a vault content file through the guarded open (see `open_vault_content`).
///
/// Every vault content read goes through this helper so the metadata check and
/// the content read share one file handle — closing the check-then-read race
/// that a separate `symlink_metadata` + `read_to_string` pair would leave open.
///
/// MEM-01: the read is additionally capped at [`MAX_FILE_BYTES`] on that same
/// handle: at most `limit + 1` bytes are ever read (`Read::take`), so a file at
/// or below the cap is read in full while an oversize file yields exactly
/// `limit + 1` bytes and is rejected with an error — never truncated, never
/// partially emitted. The cap is enforced by the read itself, not by metadata,
/// so a file that grows after the open cannot exceed it.
///
/// SixD: the buffer is preallocated from the same guarded handle's metadata
/// (fstat on the open fd), ceilinged at `limit + 1` so a far-oversize file
/// cannot drive a proportionally large allocation. The hint is a pure
/// optimization: acceptance is still decided by the bounded read and its
/// length check, never by metadata alone, and a stale or unavailable hint
/// only costs the incremental growth the preallocation removed.
pub(crate) fn read_vault_content(path: &Path) -> Result<String> {
    decode_content(path, open_vault_content(path)?)
}
fn decode_content(path: &Path, file: fs::File) -> Result<String> {
    // Preallocation hint from the same guarded handle (fstat, no separate
    // stat): ceilinged at limit+1 so the allocation stays bounded regardless
    // of the file's real size. Fail-safe: any error or staleness degrades to
    // an empty hint, and correctness never depends on it.
    let hint = file.metadata().map(|md| md.len()).unwrap_or(0);
    decode_sized(path, file, hint)
}
fn decode_sized(path: &Path, file: impl Read, hint: u64) -> Result<String> {
    let cap = usize::try_from(hint.min(MAX_FILE_BYTES.saturating_add(1))).unwrap_or(0);
    let mut bytes = Vec::with_capacity(cap);
    // Read at most limit+1 bytes from the same guarded handle. A file at or
    // below the cap yields its full content; an oversize file yields exactly
    // limit+1 bytes, which the length check below rejects.
    file.take(MAX_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .with_context(|| format!("failed to read {}", path.display()))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        bail!(
            "file exceeds the {} MiB per-file content limit: {}",
            MAX_FILE_BYTES / (1024 * 1024),
            path.display()
        );
    }
    String::from_utf8(bytes)
        .with_context(|| format!("failed to decode UTF-8 content: {}", path.display()))
}

/// Size of a vault file, obtained from the same guarded handle used for
/// content reads (see `open_vault_content`).
///
/// Opens with O_NOFOLLOW_ANY | O_NONBLOCK, confirms the opened handle is a
/// regular file via its own metadata (fstat), and returns its length WITHOUT
/// reading any content. Fails closed: symlinked intermediate or final
/// components and non-regular files are rejected rather than followed, so a
/// path swapped between scan and stat cannot leak another file's size.
#[cfg(test)]
fn vault_file_size(path: &Path) -> Result<u64> {
    let file = open_vault_content(path)?;
    Ok(file.metadata()?.len())
}

/// True if `path` names a markdown file by extension.
fn is_markdown_path(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "md")
}

/// Collect every readable markdown file under `root`, WITHOUT sorting
/// (Order16).
///
/// DIR-02: delegates to the bounded parallel collector
/// `rank::collect_content_files_parallel`, which applies the same boundary
/// rules (excluded directories pruned, symlinks skipped and never followed,
/// only regular `.md` files returned) via fd-pinned, breadth-first
/// enumeration. Only the final sort is omitted; callers that need
/// deterministic path order must sort the result themselves.
pub(crate) fn collect_content_files_unsorted(root: &Path) -> Result<Vec<rank::Listed>> {
    rank::collect_content_files_parallel(root)
}

/// Walk the vault from `root` and collect every readable markdown file.
///
/// Boundary rules applied during traversal:
///   - excluded directories are pruned (never descended into)
///   - symlinks (files and directories) are skipped, never followed
///   - only regular `.md` files are returned
///
/// Traversal failures (e.g. unreadable directories) are reported as errors so
/// the command exits nonzero with a clear message.
pub(crate) fn collect_content_files(root: &Path) -> Result<Vec<rank::Listed>> {
    let mut files = collect_content_files_unsorted(root)?;
    files.sort();
    Ok(files)
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

fn cmd_list(vault: &Path, dir: &Option<String>, sizes: bool) -> Result<()> {
    validate_vault(vault)?;

    let search_root = match dir {
        Some(d) => resolve_input(vault, d, InputKind::Dir)?,
        None => vault.to_path_buf(),
    };

    let files = collect_content_files(&search_root)?;

    for path in &files {
        let relative = path
            .strip_prefix(vault)
            .unwrap_or(path)
            .display()
            .to_string();
        if sizes {
            let size = path
                .size()
                .with_context(|| format!("failed to stat {relative}"))?;
            println!("{:<60} {:>8}", relative, format_bytes(size));
        } else {
            println!("{}", relative);
        }
    }

    eprintln!("\n{} files", files.len());
    Ok(())
}

fn cmd_list_json(vault: &Path, dir: &Option<String>, sizes: bool) -> Result<()> {
    validate_vault(vault)?;

    let search_root = match dir {
        Some(d) => resolve_input(vault, d, InputKind::Dir)?,
        None => vault.to_path_buf(),
    };

    let files = collect_content_files(&search_root)?;

    let mut results = Vec::new();
    for path in &files {
        let relative = path
            .strip_prefix(vault)
            .unwrap_or(path)
            .display()
            .to_string();
        if sizes {
            let size = path
                .size()
                .with_context(|| format!("failed to stat {relative}"))?;
            results.push(serde_json::json!({"path": relative, "size_bytes": size}));
        } else {
            results.push(serde_json::json!({"path": relative}));
        }
    }

    let doc = serde_json::json!({
        "results": results,
        "count": results.len(),
    });
    let s = serde_json::to_string(&doc).context("failed to serialize JSON output")?;
    println!("{s}");
    Ok(())
}

fn cmd_read(vault: &Path, path: &str, numbers: bool) -> Result<()> {
    validate_vault(vault)?;

    let file_path = resolve_input(vault, path, InputKind::File)?;

    let content =
        read_vault_content(&file_path).with_context(|| format!("failed to read {path}"))?;

    if numbers {
        for (i, line) in content.lines().enumerate() {
            println!("{:>4} | {}", i + 1, line);
        }
    } else {
        print!("{}", content);
    }

    Ok(())
}

fn cmd_read_json(vault: &Path, path: &str) -> Result<()> {
    validate_vault(vault)?;

    let file_path = resolve_input(vault, path, InputKind::File)?;

    let content =
        read_vault_content(&file_path).with_context(|| format!("failed to read {path}"))?;

    let relative = file_path
        .strip_prefix(vault)
        .unwrap_or(&file_path)
        .display()
        .to_string();

    let doc = serde_json::json!({
        "path": relative,
        "content": content,
    });
    let s = serde_json::to_string(&doc).context("failed to serialize JSON output")?;
    println!("{s}");
    Ok(())
}

fn cmd_search(
    vault: &Path,
    query: &str,
    limit: usize,
    context: Option<usize>,
    dir: &Option<String>,
    fuzzy: bool,
    tag: &Option<String>,
) -> Result<()> {
    validate_vault(vault)?;

    let search_root = match dir {
        Some(d) => resolve_input(vault, d, InputKind::Dir)?,
        None => vault.to_path_buf(),
    };

    let files = collect_content_files(&search_root)?;

    let query_lower = query.to_lowercase();
    let mut results: Vec<(PathBuf, usize, String)> = Vec::new();
    // Raw file contents, cached only for files that produced a match while
    // context display is on (needed to print the surrounding lines).
    let mut content_cache: std::collections::HashMap<PathBuf, String> =
        std::collections::HashMap::new();
    let mut count = 0;

    let pb = ProgressBar::new(files.len() as u64);
    pb.set_style(
        ProgressStyle::default_bar()
            .template("{spinner:.green} [{elapsed_precise}] [{bar:40.cyan/blue}] {pos}/{len} files")
            .unwrap()
            .progress_chars("#>-"),
    );

    for path in &files {
        pb.inc(1);

        if count >= limit {
            break;
        }

        let content = path
            .read()
            .with_context(|| format!("failed to read {}", path.display()))?;

        // Check tag filter if specified (searches all frontmatter values)
        if let Some(ref tag_filter) = tag {
            let frontmatter = parse_frontmatter(&content);
            let tag_lower = tag_filter.to_lowercase();
            let has_tag = frontmatter
                .values()
                .any(|v| v.to_lowercase().contains(&tag_lower));
            if !has_tag {
                continue;
            }
        }

        let mut file_matched = false;
        for (line_num, line) in content.lines().enumerate() {
            let line_lower = line.to_lowercase();

            let matches = if fuzzy {
                // Simple fuzzy match: check if query characters appear in order
                fuzzy_match(&query_lower, &line_lower)
            } else {
                line_lower.contains(&query_lower)
            };

            if matches {
                results.push((path.to_path_buf(), line_num + 1, line.trim().to_string()));
                count += 1;
                file_matched = true;
                if count >= limit {
                    break;
                }
            }
        }

        // Cache the raw content for context display when this file matched.
        if file_matched && context.is_some() {
            content_cache.insert(path.to_path_buf(), content);
        }
    }

    pb.finish_and_clear();

    if results.is_empty() {
        eprintln!("{} No matches found for '{}'", "✗".red().bold(), query);
        eprintln!("  Searched {} files", files.len());
        if fuzzy {
            eprintln!("  Tip: Try disabling fuzzy search or using a different query");
        }
    } else {
        println!("{} {} matches found:\n", "✓".green().bold(), count);

        for (path, line_num, line) in &results {
            let relative = path
                .strip_prefix(vault)
                .unwrap_or(path)
                .display()
                .to_string();

            // Colored output with highlighted match
            println!(
                "{}:{}",
                relative.cyan().bold(),
                line_num.to_string().yellow()
            );

            match context {
                Some(n) => {
                    // Print the actual numbered surrounding lines, clipped at
                    // file boundaries. The matching line is highlighted.
                    if let Some(content) = content_cache.get(path) {
                        let lines: Vec<&str> = content.lines().collect();
                        let total = lines.len();
                        let match_idx = line_num.saturating_sub(1); // 0-indexed
                        let start = match_idx.saturating_sub(n);
                        // Saturate both bounds: a huge --context N (e.g.
                        // usize::MAX) must not overflow and must still show the
                        // complete file, matched line included.
                        let end = match_idx.saturating_add(n).saturating_add(1).min(total);
                        for (i, line_text) in
                            lines.iter().copied().enumerate().take(end).skip(start)
                        {
                            if i == match_idx {
                                let highlighted = highlight_match(line_text, query);
                                println!("> {:>4}| {}", i + 1, highlighted);
                            } else {
                                println!("  {:>4}| {}", i + 1, line_text.dimmed());
                            }
                        }
                    } else {
                        // Fallback (should not happen): show the match line only.
                        let highlighted = highlight_match(line, query);
                        println!("  {}", highlighted);
                    }
                }
                None => {
                    let highlighted = highlight_match(line, query);
                    println!("  {}", highlighted.dimmed());
                }
            }
            println!();
        }

        eprintln!("{} matches (showing up to {})", count, limit);
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// JSON search output (global --json)
// ---------------------------------------------------------------------------

/// Machine-readable search output.
///
/// Emits a single JSON document on stdout:
///   {"query": str, "count": total matches found, "truncated": bool,
///    "results": [{"path": vault-relative, "line": 1-based, "text": trimmed
///                 match line, "context": null | {"before": [...], "after": [...]}}]}
///
/// `count` is the total number of matches in the vault (filters applied), so
/// `truncated` is accurate in both directions: true exactly when more matches
/// exist than `limit` allows. The full vault is therefore scanned even after
/// the limit is reached. Context windows are bounded by `--context N` and
/// clipped at file boundaries; the match line itself is reported via `text`
/// and never duplicated inside the context windows.
///
/// No progress bar, colors, or other terminal decorations are emitted.
/// Zero matches produce a deterministic document (count 0, empty results,
/// truncated false) and exit 0.
fn cmd_search_json(
    vault: &Path,
    query: &str,
    limit: usize,
    context: Option<usize>,
    dir: &Option<String>,
    fuzzy: bool,
    tag: &Option<String>,
) -> Result<()> {
    use serde_json::{json, Value};

    validate_vault(vault)?;

    let search_root = match dir {
        Some(d) => resolve_input(vault, d, InputKind::Dir)?,
        None => vault.to_path_buf(),
    };

    let files = collect_content_files(&search_root)?;
    let query_lower = query.to_lowercase();

    // Full scan (no early break) so count and truncated are accurate.
    let mut all_matches: Vec<(PathBuf, usize, String)> = Vec::new();
    // Raw contents cached only for files that produced a match while context
    // display is on (needed to build the surrounding-line windows).
    let mut content_cache: HashMap<PathBuf, String> = HashMap::new();

    for path in &files {
        let content = path
            .read()
            .with_context(|| format!("failed to read {}", path.display()))?;

        // Tag filter: searches all frontmatter values (same rule as human mode).
        if let Some(tag_filter) = tag {
            let frontmatter = parse_frontmatter(&content);
            let tag_lower = tag_filter.to_lowercase();
            let has_tag = frontmatter
                .values()
                .any(|v| v.to_lowercase().contains(&tag_lower));
            if !has_tag {
                continue;
            }
        }

        let mut file_matched = false;
        for (line_num, line) in content.lines().enumerate() {
            let line_lower = line.to_lowercase();
            let matches = if fuzzy {
                fuzzy_match(&query_lower, &line_lower)
            } else {
                line_lower.contains(&query_lower)
            };
            if matches {
                all_matches.push((path.to_path_buf(), line_num + 1, line.trim().to_string()));
                file_matched = true;
            }
        }

        if file_matched && context.is_some() {
            content_cache.insert(path.to_path_buf(), content);
        }
    }

    let count = all_matches.len();
    let truncated = count > limit;

    let mut results: Vec<Value> = Vec::new();
    for (path, line_num, line) in all_matches.iter().take(limit) {
        let relative = path
            .strip_prefix(vault)
            .unwrap_or(path)
            .display()
            .to_string();

        // Bounded context window, clipped at file boundaries. The match line
        // is excluded from both windows (it is already reported as `text`).
        let context_value = match context {
            Some(n) => match content_cache.get(path) {
                Some(content) => {
                    let lines: Vec<&str> = content.lines().collect();
                    let total = lines.len();
                    let match_idx = line_num.saturating_sub(1); // 0-indexed
                    let start = match_idx.saturating_sub(n);
                    // Saturate both bounds: a huge --context N (e.g. usize::MAX)
                    // must not overflow and must still return the complete file.
                    let end = match_idx.saturating_add(n).saturating_add(1).min(total);

                    let mut before: Vec<Value> = Vec::new();
                    for (i, line_text) in lines
                        .iter()
                        .copied()
                        .enumerate()
                        .take(match_idx)
                        .skip(start)
                    {
                        before.push(json!({"line": i + 1, "text": line_text}));
                    }
                    let mut after: Vec<Value> = Vec::new();
                    for (i, line_text) in lines
                        .iter()
                        .copied()
                        .enumerate()
                        .take(end)
                        .skip(match_idx + 1)
                    {
                        after.push(json!({"line": i + 1, "text": line_text}));
                    }
                    Some(json!({"before": before, "after": after}))
                }
                // Unreachable in practice: every match's file is cached above.
                None => None,
            },
            None => None,
        };

        results.push(json!({
            "path": relative,
            "line": line_num,
            "text": line,
            "context": context_value.unwrap_or(Value::Null),
        }));
    }

    let doc = json!({
        "query": query,
        "count": count,
        "truncated": truncated,
        "results": results,
    });

    // Serialization of a Value built from strings/numbers/bools cannot fail;
    // if it ever did, exiting nonzero with a JSON error keeps the contract.
    match serde_json::to_string(&doc) {
        Ok(s) => println!("{s}"),
        Err(e) => {
            println!(
                "{}",
                json!({"error": format!("failed to serialize JSON output: {e}")})
            );
            std::process::exit(1);
        }
    }

    Ok(())
}

fn highlight_match(line: &str, query: &str) -> String {
    let line_lower = line.to_lowercase();
    let query_lower = query.to_lowercase();

    let Some(pos) = line_lower.find(&query_lower) else {
        return line.to_string();
    };
    let match_end = pos + query_lower.len();

    // `to_lowercase()` can change byte lengths (e.g. 'İ' -> 'i' + U+0307), so
    // `pos`/`match_end` index into `line_lower`, not `line`. Map them back to
    // original byte offsets by walking the line's chars and accumulating the
    // byte length of each char's lowercase form. Only highlight when both
    // boundaries land exactly on original char boundaries; otherwise fall back
    // to the plain line (no highlight) rather than risk a char-boundary panic.
    let mut lower_off = 0usize;
    let mut start: Option<usize> = None;
    let mut end: Option<usize> = None;
    for (idx, ch) in line.char_indices() {
        if lower_off == pos {
            start = Some(idx);
        }
        let ch_lower_len: usize = ch.to_lowercase().map(|c| c.len_utf8()).sum();
        lower_off += ch_lower_len;
        if lower_off == match_end {
            end = Some(idx + ch.len_utf8());
            break;
        }
    }

    match (start, end) {
        (Some(s), Some(e)) if e <= line.len() => {
            let before = &line[..s];
            let match_text = &line[s..e];
            let after = &line[e..];
            format!("{}{}{}", before, match_text.red().bold(), after)
        }
        _ => line.to_string(),
    }
}

/// Simple fuzzy matcher: checks if all characters in pattern appear in text in order
fn fuzzy_match(pattern: &str, text: &str) -> bool {
    let mut pattern_chars = pattern.chars();
    let mut current = pattern_chars.next();

    for text_char in text.chars() {
        if Some(text_char) == current {
            current = pattern_chars.next();
            if current.is_none() {
                return true;
            }
        }
    }

    current.is_none()
}

fn cmd_stats(vault: &Path) -> Result<()> {
    validate_vault(vault)?;

    let files = collect_content_files(vault)?;

    let mut total_files = 0u64;
    let mut total_size = 0u64;
    let mut dirs: HashMap<String, u64> = HashMap::new();

    for path in &files {
        let size = path
            .size()
            .with_context(|| format!("failed to stat {}", path.display()))?;
        total_files += 1;
        total_size += size;

        if let Some(parent) = path.parent() {
            let relative = parent
                .strip_prefix(vault)
                .unwrap_or(parent)
                .display()
                .to_string();
            *dirs.entry(relative).or_insert(0) += 1;
        }
    }

    println!("{} Brain CLI — Vault Statistics\n", "📊".bold());
    println!(
        "{} {}",
        "Vault:".cyan().bold(),
        vault.display().to_string().green()
    );
    println!(
        "{} {}",
        "Total files:".cyan().bold(),
        total_files.to_string().green().bold()
    );
    println!(
        "{} {}",
        "Total size:".cyan().bold(),
        format_bytes(total_size).green().bold()
    );
    println!();

    println!("{} Files by directory:", "📁".bold());

    let mut dir_list: Vec<_> = dirs.into_iter().collect();
    dir_list.sort_by_key(|b| std::cmp::Reverse(b.1));
    for (dir, count) in dir_list.iter().take(15) {
        println!("  {:<50} {:>6}", dir.cyan(), count.to_string().yellow());
    }

    Ok(())
}

fn cmd_stats_json(vault: &Path) -> Result<()> {
    validate_vault(vault)?;

    let files = collect_content_files(vault)?;

    let mut total_files = 0u64;
    let mut total_bytes = 0u64;
    let mut dirs: HashMap<String, u64> = HashMap::new();

    for path in &files {
        let size = path
            .size()
            .with_context(|| format!("failed to stat {}", path.display()))?;
        total_files += 1;
        total_bytes += size;

        if let Some(parent) = path.parent() {
            let relative = parent
                .strip_prefix(vault)
                .unwrap_or(parent)
                .display()
                .to_string();
            *dirs.entry(relative).or_insert(0) += 1;
        }
    }

    let doc = serde_json::json!({
        "total_files": total_files,
        "total_bytes": total_bytes,
        "directories": dirs.len(),
    });
    let s = serde_json::to_string(&doc).context("failed to serialize JSON output")?;
    println!("{s}");
    Ok(())
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn parse_frontmatter(content: &str) -> HashMap<String, String> {
    let mut frontmatter = HashMap::new();
    let mut lines = content.lines();

    // Check if file starts with ---
    if lines.next().is_some_and(|l| l.trim() == "---") {
        for line in lines {
            if line.trim() == "---" {
                break;
            }
            if let Some((key, value)) = line.split_once(':') {
                frontmatter.insert(key.trim().to_string(), value.trim().to_string());
            }
        }
    }

    frontmatter
}

fn cmd_frontmatter(vault: &Path, path: &str) -> Result<()> {
    validate_vault(vault)?;

    let file_path = resolve_input(vault, path, InputKind::File)?;

    let content =
        read_vault_content(&file_path).with_context(|| format!("failed to read {path}"))?;

    // Fix6: share the strict Pre6 extractor with the JSON path. Unclosed
    // frontmatter is a hard error (no body echo); delimiters are standalone
    // `---` lines only (BOM/CRLF/EOF handled, indented `---` is content).
    let raw = match extract_frontmatter(&content)? {
        None => {
            println!("No frontmatter found in {path}");
            return Ok(());
        }
        Some(raw) => raw,
    };

    let frontmatter = parse_frontmatter_pairs(&raw);
    if frontmatter.is_empty() {
        println!("No frontmatter found in {path}");
    } else {
        println!("Frontmatter for {path}:");
        let mut keys: Vec<_> = frontmatter.keys().collect();
        keys.sort();
        for key in keys {
            println!("  {}: {}", key, frontmatter[key]);
        }
    }

    Ok(())
}

/// Parse `key: value` pairs from raw frontmatter text (the content between
/// the `---` delimiters) for human display. Lines without a colon are
/// skipped. This is a deliberately lenient key:value scan, not a YAML parser;
/// delimiter detection is handled upstream by `extract_frontmatter`.
fn parse_frontmatter_pairs(raw: &str) -> HashMap<String, String> {
    let mut frontmatter = HashMap::new();
    for line in raw.lines() {
        if let Some((key, value)) = line.split_once(':') {
            frontmatter.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    frontmatter
}

/// Extract the raw frontmatter block from note content for `--json`.
///
/// Returns:
/// - `Ok(None)` when the note has no frontmatter (the first line, after an
///   optional UTF-8 BOM, is not a standalone `---`).
/// - `Ok(Some(raw))` when frontmatter is present; `raw` is the exact text
///   between the opening and closing `---` lines, including internal and
///   trailing line endings. It is raw text, never parsed YAML.
/// - `Err` when an opening `---` exists but no closing `---` does (unclosed).
///
/// Delimiters are standalone `---` lines only: an indented `---` is content,
/// not a delimiter. LF and CRLF line endings are both supported, and the
/// closing `---` may sit at EOF.
fn extract_frontmatter(content: &str) -> Result<Option<String>> {
    // Optional UTF-8 BOM before the opening delimiter.
    let content = content.strip_prefix('\u{FEFF}').unwrap_or(content);

    // A piece is a delimiter line iff, after removing its line terminator
    // (LF or CRLF), it is exactly "---". Indented or decorated lines are not.
    let is_delim = |piece: &str| {
        let s = piece.strip_suffix('\n').unwrap_or(piece);
        let s = s.strip_suffix('\r').unwrap_or(s);
        s == "---"
    };

    let mut pieces = content.split_inclusive('\n');

    // The opening delimiter must be the first line.
    match pieces.next() {
        None => return Ok(None),                            // empty file
        Some(first) if !is_delim(first) => return Ok(None), // no frontmatter
        Some(_) => {}
    }

    // Accumulate everything up to the closing delimiter.
    let mut raw = String::new();
    for piece in pieces {
        if is_delim(piece) {
            return Ok(Some(raw));
        }
        raw.push_str(piece);
    }

    // Opening seen but no closing delimiter: fail closed, leak no body.
    bail!("frontmatter opening delimiter has no closing delimiter")
}

fn cmd_frontmatter_json(vault: &Path, path: &str) -> Result<()> {
    validate_vault(vault)?;

    let file_path = resolve_input(vault, path, InputKind::File)?;

    let content =
        read_vault_content(&file_path).with_context(|| format!("failed to read {path}"))?;

    let relative = file_path
        .strip_prefix(vault)
        .unwrap_or(&file_path)
        .display()
        .to_string();

    let (present, raw) = match extract_frontmatter(&content)? {
        None => (false, None),
        Some(raw) => (true, Some(raw)),
    };

    let doc = serde_json::json!({
        "path": relative,
        "present": present,
        "raw": raw,
    });
    let s = serde_json::to_string(&doc).context("failed to serialize JSON output")?;
    println!("{s}");
    Ok(())
}

/// Extract all [[wikilinks]] from content. Returns link targets (without [[ ]]).
fn extract_wikilinks(content: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut chars = content.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '[' && chars.peek() == Some(&'[') {
            chars.next(); // consume second [
            let mut target = String::new();
            let mut found_close = false;
            while let Some(c) = chars.next() {
                if c == ']' && chars.peek() == Some(&']') {
                    chars.next(); // consume second ]
                    found_close = true;
                    break;
                }
                target.push(c);
            }
            if found_close && !target.is_empty() {
                // Strip any alias (e.g. [[note|display]] -> note)
                let link = target
                    .split('|')
                    .next()
                    .unwrap_or(&target)
                    .trim()
                    .to_string();
                if !link.is_empty() {
                    links.push(link);
                }
            }
        }
    }

    links
}

/// Resolve a note path against the shared graph and collect its neighbors:
/// outgoing targets when `incoming` is false, incoming sources when true.
/// Sorted and deduplicated, matching human output semantics. A missing or
/// ambiguous note fails nonzero; an existing note with no links succeeds.
fn note_neighbors(vault: &Path, path: &str, incoming: bool) -> Result<(String, Vec<String>)> {
    validate_vault(vault)?;

    let graph = build_full_graph(vault)?;
    let stem_set: std::collections::HashSet<String> = graph.nodes.iter().cloned().collect();

    let candidate = normalize_link_target(path);
    let note = match resolve_link_target(&candidate, &stem_set) {
        Some(n) => n,
        None => bail!("note not found or ambiguous: {}", path),
    };

    let mut neighbors: Vec<String> = if incoming {
        graph
            .edges
            .iter()
            .filter(|(_, tgt)| tgt == &note)
            .map(|(src, _)| src.clone())
            .collect()
    } else {
        graph
            .edges
            .iter()
            .filter(|(src, _)| src == &note)
            .map(|(_, tgt)| tgt.clone())
            .collect()
    };
    neighbors.sort();
    neighbors.dedup();

    Ok((note, neighbors))
}

fn cmd_links(vault: &Path, path: &str) -> Result<()> {
    let (note, targets) = note_neighbors(vault, path, false)?;

    println!(
        "{} Outgoing links from {}:",
        "→".green().bold(),
        note.cyan().bold()
    );
    for tgt in &targets {
        println!("  {} {}", "→".green(), tgt.cyan());
    }
    println!(
        "\n{} links total",
        targets.len().to_string().yellow().bold()
    );

    Ok(())
}

fn cmd_links_json(vault: &Path, path: &str) -> Result<()> {
    let (note, results) = note_neighbors(vault, path, false)?;
    let doc = serde_json::json!({
        "note": note,
        "results": results,
        "count": results.len(),
    });
    let s = serde_json::to_string(&doc).context("failed to serialize JSON output")?;
    println!("{s}");
    Ok(())
}

fn cmd_backlinks(vault: &Path, path: &str) -> Result<()> {
    let (note, sources) = note_neighbors(vault, path, true)?;

    if sources.is_empty() {
        println!("{} No backlinks found for {}", "✓".green().bold(), note);
    } else {
        println!(
            "{} Backlinks to {}:",
            "←".yellow().bold(),
            note.cyan().bold()
        );
        for src in &sources {
            println!("  {} {}", "←".yellow(), src.cyan());
        }
        println!(
            "\n{} backlinks total",
            sources.len().to_string().yellow().bold()
        );
    }

    Ok(())
}

fn cmd_backlinks_json(vault: &Path, path: &str) -> Result<()> {
    let (note, results) = note_neighbors(vault, path, true)?;
    let doc = serde_json::json!({
        "note": note,
        "results": results,
        "count": results.len(),
    });
    let s = serde_json::to_string(&doc).context("failed to serialize JSON output")?;
    println!("{s}");
    Ok(())
}

/// Orphans = every node with no incoming resolved edge. This includes
/// isolated and leaf notes; a note linked to by another is not an orphan.
/// Sorted, matching human output semantics.
fn compute_orphans(vault: &Path) -> Result<Vec<String>> {
    validate_vault(vault)?;

    let graph = build_full_graph(vault)?;

    // Notes that are the target of at least one resolved edge.
    let linked_to: std::collections::HashSet<&String> =
        graph.edges.iter().map(|(_, tgt)| tgt).collect();

    let mut orphans: Vec<String> = graph
        .nodes
        .iter()
        .filter(|node| !linked_to.contains(node))
        .cloned()
        .collect();
    orphans.sort();

    Ok(orphans)
}

fn cmd_orphans(vault: &Path) -> Result<()> {
    let orphans = compute_orphans(vault)?;

    if orphans.is_empty() {
        println!(
            "{} No orphaned notes found (all notes have at least one backlink)",
            "✓".green().bold()
        );
    } else {
        println!(
            "{} Orphaned notes (no incoming links): {}",
            "⚠".yellow().bold(),
            orphans.len().to_string().yellow().bold()
        );
        println!();
        for orphan in orphans.iter().take(50) {
            println!("  {}", orphan.cyan());
        }
        if orphans.len() > 50 {
            println!(
                "  {} ... and {} more",
                "…".dimmed(),
                (orphans.len() - 50).to_string().yellow()
            );
        }
    }

    Ok(())
}

fn cmd_orphans_json(vault: &Path) -> Result<()> {
    let results = compute_orphans(vault)?;
    let doc = serde_json::json!({
        "results": results,
        "count": results.len(),
    });
    let s = serde_json::to_string(&doc).context("failed to serialize JSON output")?;
    println!("{s}");
    Ok(())
}

// ---------------------------------------------------------------------------
// Graph command
// ---------------------------------------------------------------------------

/// Normalize a raw wikilink target into a candidate vault-relative stem:
/// strip the alias (`|`), the heading/block fragment (`#`), and an optional
/// `.md` extension.
fn normalize_link_target(raw: &str) -> String {
    let no_alias = raw.split('|').next().unwrap_or(raw);
    let no_fragment = no_alias.split('#').next().unwrap_or(no_alias);
    let trimmed = no_fragment.trim();
    trimmed.strip_suffix(".md").unwrap_or(trimmed).to_string()
}

/// Resolve a normalized link candidate to an existing note stem.
///
/// - Path-based candidates (containing '/') must match a note exactly.
/// - Name-based candidates match by basename and must be unique.
/// - Missing or ambiguous candidates resolve to `None`; ambiguous stems are
///   never guessed.
fn resolve_link_target(
    candidate: &str,
    all_stems: &std::collections::HashSet<String>,
) -> Option<String> {
    if candidate.is_empty() {
        return None;
    }
    if candidate.contains('/') {
        // Path-based link: exact match only.
        if all_stems.contains(candidate) {
            return Some(candidate.to_string());
        }
        return None;
    }
    // Name-based link: match by basename, require uniqueness.
    let matches: Vec<&String> = all_stems
        .iter()
        .filter(|stem| stem.rsplit('/').next().unwrap_or(stem.as_str()) == candidate)
        .collect();
    match matches.len() {
        1 => Some(matches[0].clone()),
        _ => None,
    }
}

/// The full vault link graph: every note as a node, resolved links as edges.
struct GraphData {
    nodes: Vec<String>,
    edges: Vec<(String, String)>,
    unresolved: Vec<(String, String)>,
}

fn build_full_graph(vault: &Path) -> Result<GraphData> {
    let files = collect_content_files(vault)?;

    let mut nodes: Vec<String> = Vec::new();
    let mut contents: Vec<(String, String)> = Vec::new();
    for path in &files {
        let relative = path.strip_prefix(vault).unwrap_or(path);
        let stem = relative.with_extension("").display().to_string();
        let content = path
            .read()
            .with_context(|| format!("failed to read {}", path.display()))?;
        nodes.push(stem.clone());
        contents.push((stem, content));
    }
    nodes.sort();
    let stem_set: std::collections::HashSet<String> = nodes.iter().cloned().collect();

    let mut edges: Vec<(String, String)> = Vec::new();
    let mut unresolved: Vec<(String, String)> = Vec::new();
    for (source, content) in &contents {
        for raw in extract_wikilinks(content) {
            let candidate = normalize_link_target(&raw);
            match resolve_link_target(&candidate, &stem_set) {
                Some(target) => edges.push((source.clone(), target)),
                None => unresolved.push((source.clone(), candidate)),
            }
        }
    }
    edges.sort();
    edges.dedup();
    unresolved.sort();
    unresolved.dedup();

    Ok(GraphData {
        nodes,
        edges,
        unresolved,
    })
}

/// Note inputs must each resolve to exactly one existing note.
fn validate_graph_notes(graph: &GraphData, notes: &[String]) -> Result<()> {
    let stem_set: std::collections::HashSet<String> = graph.nodes.iter().cloned().collect();
    for note in notes {
        let candidate = normalize_link_target(note);
        match resolve_link_target(&candidate, &stem_set) {
            Some(_) => {}
            None => bail!("note not found or ambiguous: {}", note),
        }
    }
    Ok(())
}

fn cmd_graph(vault: &Path, notes: &[String]) -> Result<()> {
    validate_vault(vault)?;
    let graph = build_full_graph(vault)?;

    // Note inputs must each resolve to exactly one existing note.
    validate_graph_notes(&graph, notes)?;

    println!(
        "Graph: {} notes, {} edges",
        graph.nodes.len().to_string().yellow().bold(),
        graph.edges.len().to_string().yellow().bold()
    );
    println!();
    println!("nodes:");
    for node in &graph.nodes {
        println!("  {}", node.cyan());
    }
    println!();
    println!("edges:");
    for (source, target) in &graph.edges {
        println!("  {} -> {}", source.cyan(), target.cyan());
    }
    if !graph.unresolved.is_empty() {
        println!();
        println!("unresolved links (missing or ambiguous, not guessed):");
        for (source, candidate) in &graph.unresolved {
            println!("  {} -> [{}]", source.cyan(), candidate.yellow());
        }
    }

    Ok(())
}

fn cmd_graph_json(vault: &Path, notes: &[String]) -> Result<()> {
    validate_vault(vault)?;
    let graph = build_full_graph(vault)?;
    validate_graph_notes(&graph, notes)?;

    let doc = serde_json::json!({
        "nodes": graph.nodes,
        "edges": graph
            .edges
            .iter()
            .map(|(source, target)| serde_json::json!({"source": source, "target": target}))
            .collect::<Vec<_>>(),
        "unresolved": graph
            .unresolved
            .iter()
            .map(|(source, target)| serde_json::json!({"source": source, "target": target}))
            .collect::<Vec<_>>(),
    });
    let s = serde_json::to_string(&doc).context("failed to serialize JSON output")?;
    println!("{s}");
    Ok(())
}

/// Run `brain find-batch --limit N` with one query per stdin line.
///
/// Each line is passed to `rank::cmd_find_cached` with the same vault,
/// limit, and JSON output, sharing one process-lifetime `FindCache` across
/// queries; stdout is flushed after every response so streaming consumers
/// see results as they are produced. Any error fails closed: exactly one
/// safe JSON error object is emitted on stdout (never echoing the query,
/// file contents, or vault paths), then the batch exits nonzero without
/// processing later lines.
fn cmd_find_batch(vault: &Path, limit: usize) -> Result<()> {
    let mut cache = rank::FindCache::default();
    for line in std::io::stdin().lock().lines() {
        let line = line.context("failed to read stdin")?;
        let query = line.trim();
        if rank::cmd_find_cached(vault, query, limit, true, &mut cache).is_err() {
            let doc = serde_json::json!({
                "error": "find-batch query failed"
            });
            match serde_json::to_string(&doc) {
                Ok(s) => println!("{s}"),
                Err(_) => println!("{{\"error\":\"failed to serialize error output\"}}"),
            }
            let _ = std::io::stdout().flush();
            std::process::exit(1);
        }
        std::io::stdout()
            .flush()
            .context("failed to flush stdout")?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    // --json is only supported for search and the graph commands. Reject it
    // on every other command with a JSON error object and nonzero exit,
    // instead of silently emitting human output that a machine consumer
    // would misread.
    if cli.json
        && !matches!(
            cli.command,
            Commands::Search { .. }
                | Commands::Graph { .. }
                | Commands::Links { .. }
                | Commands::Backlinks { .. }
                | Commands::Orphans
                | Commands::List { .. }
                | Commands::Stats
                | Commands::Read { .. }
                | Commands::Frontmatter { .. }
                | Commands::Find { .. }
                | Commands::FindBatch { .. }
        )
    {
        let doc = serde_json::json!({
            "error": "--json output is only supported for the 'search', 'graph', 'links', 'backlinks', 'orphans', 'list', 'stats', 'read', 'frontmatter', 'find', and 'find-batch' commands"
        });
        match serde_json::to_string(&doc) {
            Ok(s) => println!("{s}"),
            Err(_) => println!("{{\"error\":\"failed to serialize error output\"}}"),
        }
        std::process::exit(1);
    }

    // Resolve the vault after the --json gate so gate precedence is preserved.
    // A missing/empty vault fails closed here. With --json, emit exactly one
    // generic, path-free JSON error object on stdout and exit nonzero; the
    // human (non-JSON) path keeps the plain stderr error.
    let vault = match vault_path(&cli) {
        Ok(v) => v,
        Err(e) => {
            if cli.json {
                let doc = serde_json::json!({
                    "error": "a vault path is required: pass --vault or set OBSIDIAN_VAULT_PATH"
                });
                match serde_json::to_string(&doc) {
                    Ok(s) => println!("{s}"),
                    Err(_) => println!("{{\"error\":\"failed to serialize error output\"}}"),
                }
                std::process::exit(1);
            }
            return Err(e);
        }
    };

    let result = match cli.command {
        Commands::List { dir, sizes } => {
            if cli.json {
                cmd_list_json(&vault, &dir, sizes)
            } else {
                cmd_list(&vault, &dir, sizes)
            }
        }
        Commands::Read { path, numbers } => {
            if cli.json {
                cmd_read_json(&vault, &path)
            } else {
                cmd_read(&vault, &path, numbers)
            }
        }
        Commands::Search {
            query,
            limit,
            context,
            dir,
            fuzzy,
            tag,
        } => {
            if cli.json {
                cmd_search_json(&vault, &query, limit, context, &dir, fuzzy, &tag)
            } else {
                cmd_search(&vault, &query, limit, context, &dir, fuzzy, &tag)
            }
        }
        Commands::Find { query, limit } => rank::cmd_find(&vault, &query, limit, cli.json),
        Commands::FindBatch { limit } => {
            if !cli.json {
                let doc = serde_json::json!({
                    "error": "find-batch requires the global --json flag"
                });
                match serde_json::to_string(&doc) {
                    Ok(s) => println!("{s}"),
                    Err(_) => println!("{{\"error\":\"failed to serialize error output\"}}"),
                }
                std::process::exit(1);
            }
            cmd_find_batch(&vault, limit)
        }
        Commands::Stats => {
            if cli.json {
                cmd_stats_json(&vault)
            } else {
                cmd_stats(&vault)
            }
        }
        Commands::Frontmatter { path } => {
            if cli.json {
                cmd_frontmatter_json(&vault, &path)
            } else {
                cmd_frontmatter(&vault, &path)
            }
        }
        Commands::Links { path } => {
            if cli.json {
                cmd_links_json(&vault, &path)
            } else {
                cmd_links(&vault, &path)
            }
        }
        Commands::Backlinks { path } => {
            if cli.json {
                cmd_backlinks_json(&vault, &path)
            } else {
                cmd_backlinks(&vault, &path)
            }
        }
        Commands::Orphans => {
            if cli.json {
                cmd_orphans_json(&vault)
            } else {
                cmd_orphans(&vault)
            }
        }
        Commands::Graph { notes } => {
            if cli.json {
                cmd_graph_json(&vault, &notes)
            } else {
                cmd_graph(&vault, &notes)
            }
        }
    };

    // In JSON mode, stdout carries a single JSON document: on failure it is a
    // JSON error object and the process exits nonzero (no anyhow "Error:"
    // banner, no panic).
    if cli.json {
        if let Err(e) = result {
            let doc = serde_json::json!({"error": e.to_string()});
            match serde_json::to_string(&doc) {
                Ok(s) => println!("{s}"),
                Err(_) => println!("{{\"error\":\"failed to serialize error output\"}}"),
            }
            std::process::exit(1);
        }
    }

    result
}

// ---------------------------------------------------------------------------
// Unit tests: guarded content open (Fix1 security)
//
// These exercise open_vault_content directly — the same guarded open every
// vault content read now uses — against a normal note and against symlinks
// (intermediate component and final component). Fixtures are fresh, unique,
// non-destructive directories under target/ (no deletion).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod guard_open_tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn fixture(name: &str) -> PathBuf {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::current_dir()
            .expect("cwd")
            .join("target")
            .join("guard-unit-fixtures")
            .join(format!("{name}-{}-{seq}", std::process::id()));
        fs::create_dir_all(&root).expect("create fixture dir");
        root
    }

    #[test]
    fn guarded_open_reads_normal_note() {
        let root = fixture("normal");
        let note = root.join("note.md");
        fs::write(&note, "hello guarded\n").expect("write");

        let content = read_vault_content(&note).expect("normal note must read");
        assert_eq!(content, "hello guarded\n");
    }

    #[test]
    fn guarded_open_rejects_symlinked_intermediate_component() {
        let root = fixture("symlink_mid");
        let real = root.join("real");
        fs::create_dir_all(&real).expect("mkdir");
        fs::write(real.join("note.md"), "secret\n").expect("write");
        symlink(&real, root.join("link")).expect("symlink");

        // The path traverses a symlinked intermediate component.
        let path = root.join("link").join("note.md");
        let err = open_vault_content(&path).expect_err("symlinked intermediate must fail");
        let msg = format!("{err:?}");
        assert!(
            !msg.contains("secret"),
            "error must not leak content: {msg}"
        );
    }

    #[test]
    fn guarded_open_rejects_symlinked_final_component() {
        let root = fixture("symlink_final");
        let target = root.join("target.md");
        fs::write(&target, "secret\n").expect("write");
        symlink(&target, root.join("link.md")).expect("symlink");

        assert!(
            open_vault_content(&root.join("link.md")).is_err(),
            "symlinked final component must fail"
        );
    }

    #[test]
    fn guarded_open_rejects_non_regular_file() {
        let root = fixture("dir_reject");
        // A directory is not a regular file; the handle-level check must reject it.
        let dir = root.join("adir");
        fs::create_dir_all(&dir).expect("mkdir");
        assert!(
            open_vault_content(&dir).is_err(),
            "directory must be rejected"
        );
    }

    // -- Fix2: guarded metadata (sizes) -------------------------------------
    //
    // `list --sizes` and `stats` must obtain sizes from the same guarded
    // regular-file handle used for content reads. These tests contrast the
    // vulnerable `fs::metadata` (follows symlinks) with the guarded helper
    // (fails closed), and verify exact sizes for regular files.

    #[test]
    fn guarded_size_reads_exact_regular_file_size() {
        let root = fixture("size_normal");
        let note = root.join("note.md");
        let content = "hello guarded\n";
        fs::write(&note, content).expect("write");

        assert_eq!(
            vault_file_size(&note).expect("regular file size"),
            content.len() as u64,
            "exact byte size from the guarded handle"
        );
    }

    #[test]
    fn guarded_size_refuses_intermediate_symlink() {
        let root = fixture("size_symlink_mid");
        let real = root.join("real");
        fs::create_dir_all(&real).expect("mkdir");
        fs::write(real.join("note.md"), "secret\n").expect("write");
        symlink(&real, root.join("link")).expect("symlink");

        let path = root.join("link").join("note.md");
        // Baseline: the vulnerable call follows the symlinked component.
        assert!(
            fs::metadata(&path).is_ok(),
            "baseline: fs::metadata follows symlinked intermediate components"
        );
        // The guarded size must fail closed instead.
        assert!(
            vault_file_size(&path).is_err(),
            "symlinked intermediate component must be refused"
        );
    }

    #[test]
    fn guarded_size_refuses_final_symlink() {
        let root = fixture("size_symlink_final");
        let target = root.join("target.md");
        fs::write(&target, "secret\n").expect("write");
        symlink(&target, root.join("link.md")).expect("symlink");

        // Baseline: the vulnerable call follows the final symlink and would
        // report the target's size.
        assert!(
            fs::metadata(root.join("link.md")).is_ok(),
            "baseline: fs::metadata follows symlinked final components"
        );
        assert!(
            vault_file_size(&root.join("link.md")).is_err(),
            "symlinked final component must be refused"
        );
    }
}
#[cfg(test)]
#[test]
fn enumerated_identity_survives_real_directory_replacement() -> anyhow::Result<()> {
    let root = std::env::current_dir()?.join("target").join(format!(
        "identity-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    std::fs::create_dir(&root)?;
    let sub = root.join("notes");
    std::fs::create_dir(&sub)?;
    std::fs::write(sub.join("test.md"), "original")?;
    let files = collect_content_files(&root)?;
    assert_eq!(files.len(), 1);
    let item = &files[0];
    assert_eq!(item.read()?, "original");
    std::fs::rename(&sub, root.join("held"))?;
    std::fs::create_dir(&sub)?;
    std::fs::write(sub.join("test.md"), "substitute")?;
    assert!(item.read().is_err());
    Ok(())
}
