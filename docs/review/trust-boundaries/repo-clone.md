---
applyTo: "crates/horizon-core/src/repo_clone.rs,crates/horizon-core/src/repo_clone/**"
---

# Repository clone source, destination, and GitHub list boundary

Read `docs/architecture/repo-clone.md` for the guarantees and limits.

- Treat typed text, pasted URLs, `gh` output, destination paths, and
  `.git/config` files as untrusted.
- Never keep or log raw credentialed URLs, passwords, or tokens. Rebuild clone
  URLs from validated host, owner, and repository parts and ignore raw `gh` URL
  fields.
- Accept only `https` and `ssh` transports and refuse leading `-`, control
  characters, `ext::`, `file:`, `fd::`, `..`, and empty segments.
- Keep `check_destination` and all `gh` spawns and waits off the UI thread.
  Require an absolute path, a plain folder name, no `.git` component in any
  letter case, and a parent that exists or is creatable one level.
- Open `.git/config` only when both `.git` and `.git/config` are non-symlink
  directory and regular file entries, stop at 256 KiB, and parse the origin URL
  through `parse_clone_source`.
- Pass `gh` arguments as separate command arguments. Never run a shell command
  string.
- Keep per-call time limits, output caps, page and row caps (3 pages, 300 rows),
  and process-group kills on every `gh` child process. Filter listed
  repositories locally in `match_repos` instead of spawning a process per
  keystroke.
- Strip control characters and terminal escape sequences from `gh` error text
  and repository metadata before returning them.
- Update `docs/architecture/repo-clone.md` and this file in the same change
  when a guarantee or limit changes.
