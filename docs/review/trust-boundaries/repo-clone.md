---
applyTo: "crates/horizon-core/src/repo_clone.rs,crates/horizon-core/src/repo_clone/**,crates/horizon-ui/src/dir_picker/github.rs,crates/horizon-ui/src/dir_picker/clone_step.rs,crates/horizon-ui/src/dir_picker/clone_step_driver.rs"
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
- Accept only `https` and `ssh` transports and refuse leading `-`, control
  characters, `ext::`, `file:`, `fd::`, `..`, and empty segments.
- For a destination, require an absolute path, a plain folder name, no `.git`
  component in any letter case, and a parent that exists or has at most
  `MAX_NEW_PARENT_FOLDERS` (8) missing folders below an existing directory.
- Open `.git/config` only when both `.git` and `.git/config` are non-symlink
  directory and regular file entries, stop at 256 KiB, and parse the origin URL
  through `parse_clone_source`.
- Set `GIT_SSH_COMMAND` only when the person chose no SSH command in the
  environment or in `core.sshCommand`.
- Keep all process spawns, waits, and file reads off the UI thread. `cancel()`
  and `Drop` on `CloneJob` must never block the caller.
- Keep per-call time limits, output caps, page and row caps (3 pages, 300 rows),
  and process-group kills on every child process. Filter listed repositories
  locally in `match_repos` instead of spawning a process per keystroke.
- Remove a partial clone folder only when this `CloneJob` created it and it
  still resolves to that created path. Remove a parent folder only when this
  `CloneJob` created it and it is empty (`remove_dir`). Never remove a
  pre-existing folder.
- Strip control characters and terminal escape sequences from error text and
  repository metadata before returning them.
- In the **New workspace** picker (`crates/horizon-ui/src/dir_picker/`), run
  `suggested_clone_root`, `gh` probes, repository lists, `check_destination`,
  and `CloneJob` on worker threads only. Cancel any active `CloneJob`
  non-blockingly when the person presses `Escape`, clicks **Cancel**, or closes
  the picker. When Horizon exits, cancel the job and wait for its cleanup with
  a time limit (`CloneJob::cancel_and_wait_for`), on each exit path.
- When a home node runs this engine on request of an away device over Device
  Sync (`repo-clone-v1`, `crates/horizon-core/src/sync/repo_clone_node.rs`),
  the sync trust boundary in `docs/review/trust-boundaries/sync-repo-clone.md`
  also applies. The home service enforces at most 2 active clones, re-parses
  `source` and re-checks `destination` on start, creates the workspace on
  completion, and cancels running clones with a bounded wait on home stop.
- In `flow/remote.rs`, treat each text from a home as untrusted: bound and
  clean it before display, never use it as a local path, and never read the
  local `HOME` variable for a path of the home. Only the first suggestion of
  the home may set the destination of the clone step; a reply after an edit
  must not replace what the person typed.
- Update `docs/architecture/repo-clone.md` and this file in the same change
  when a guarantee or limit changes.
