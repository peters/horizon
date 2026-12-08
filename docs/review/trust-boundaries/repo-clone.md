---
applyTo: "crates/horizon-core/src/repo_clone.rs,crates/horizon-core/src/repo_clone/**"
---

# Repository clone engine boundary

Read `docs/architecture/repo-clone.md` for the guarantees and limits.

- Treat typed text, pasted URLs, `gh` output, `git` standard error, destination
  paths, and `.git/config` files as untrusted.
- Never pass raw user input or `gh` URL fields to `git` or `gh`. Rebuild the
  target from validated host, owner, and repository parts.
- Pass arguments as separate command arguments with `--` where supported. Never
  run a shell command string.
- Never read, store, or log tokens, passwords, or raw credentialed URLs.
- Keep all process spawns, waits, and file reads off the UI thread. `cancel()`
  and `Drop` on `CloneJob` must never block the caller.
- Keep per-call time limits, output caps, page and row caps (3 pages, 300 rows),
  and process-group kills on every child process. Filter listed repositories
  locally in `match_repos` instead of spawning a process per keystroke.
- Remove a partial clone folder only when this `CloneJob` created it and it
  still resolves to that created path. Never remove a pre-existing folder.
- Strip control characters and terminal escape sequences from error text and
  repository metadata before returning them.
- Update `docs/architecture/repo-clone.md` and this file in the same change
  when a guarantee or limit changes.
