# Security

`brain` is a read-only tool: it never writes to, moves, or deletes vault
files. This document describes its guard model, its platform limits, and how to
report a vulnerability.

## Guard model

- **Trusted root.** The vault root is the operator-selected trust anchor. A
  symlinked root is rejected, and the root must be a directory.
- **Guarded opens.** Direct reads use `O_NOFOLLOW_ANY` and `O_NONBLOCK`.
  Identity-checked reads verify the parent directory, open the leaf relative
  to that handle without following links, and check file type and identity. For large single-directory batches, the process may
  hold up to 2,048 verified files open until the next query or exit, subject
  to descriptor limits. Reuse checks the current directory entry, identity
  and read permission, then reads the pinned file again from offset zero.
  Metadata alone never authorizes reuse of cached content. These checks are
  not an atomic snapshot or a defense against hostile concurrent writers.
  Use trusted local vaults and ordinary, unprivileged accounts. No `unsafe`
  code is used.
- **Boundary enforcement.** Vault-relative inputs must be relative, free of
  parent traversal (`..`), and free of symlinks at any component. Missing paths
  and wrong types are rejected. File inputs must be regular `.md` files.
- **Excluded directories.** Directories such as `.obsidian`, `.git`,
  `node_modules`, `.venv`, and similar are pruned from traversal and rejected in
  inputs.

## Platform limits

- `brain` is macOS-specific. The guarded open uses the Darwin-only
  `O_NOFOLLOW_ANY` flag, so the tool targets macOS and is verified on Apple
  Silicon with a stable Rust toolchain.
- `O_NOFOLLOW_ANY` fails the open if any component of the path — including the
  vault root's ancestors — is a symlink. The vault root path and its ancestors
  must therefore be trusted, symlink-free input.
- Content is read fully into memory; very large notes consume proportional
  memory.

## Sensitive output

Command output contains note contents, file paths, and vault structure. Treat
output as sensitive when pointing `brain` at private vaults, and avoid
redirecting it to shared or world-readable locations. Batch (`find-batch`) error
objects are deliberately generic: they never echo the query, file contents, or
vault paths. Single-command `--json` error objects may include the failing
file's path, so treat them as sensitive too.

## Optional companion

The storage guarantee below applies only to the Rust executable. The separate
`oi.py` helper persists plaintext events and creates temporary search files.
Use a private local directory outside the checkout, trusted operator and
non-sensitive examples only. Project filters are not security boundaries.
See [the operator guide](START-HERE.md) for the full trust model.

## No persistence

`brain` keeps derived data (tokens, headings, term frequencies) only in process
memory for the duration of a run. It writes no cache, index, or state to disk,
and nothing persists between invocations.

## Sharing results and builds

Run examples against the bundled notes before selecting a real folder. Keep
notes and lesson stores outside this checkout. Ignore rules are a convenience,
not an access control. Review staged changes and author metadata before pushing.
Do not attach real search output, local binaries, logs or databases to issues.
Compiler diagnostics and binaries can include local build paths. No prebuilt
binary is required. Build from a reviewed revision and keep macOS protections on.

## Reporting a vulnerability

Please report security issues privately to the project maintainers through the
contact channel designated by the repository that hosts this project. Do not
open a public issue for a suspected vulnerability. Include the platform, the
command run, and the observed behavior; omit any private vault contents from
your report.