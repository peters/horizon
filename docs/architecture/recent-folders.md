# Recent folders store

Horizon records workspace folders in `recent-folders.json` inside the active
Horizon data folder (`horizon_core::recent_folders`) and reads the Git branch
name of each existing folder without starting `git`.

## Untrusted input

- `recent-folders.json` in the Horizon data folder (or next to `--config`).
  Another program can change or corrupt the file, replace it with a symbolic
  link, or make it very large.
- `.git` and `.git/HEAD` (and one `gitdir:` target for a worktree) inside each
  recent folder.

## Guarantees

- All reads, writes, existence checks, canonicalizations, and `HEAD` reads run
  on one ordered background worker thread, never on the UI thread.
- `recent-folders.json` is opened without following symbolic links, must be an
  owner-only regular file (`0600` on Unix), and is bounded to 256 KiB of bytes
  actually read (`MAX_RECENT_FOLDERS_BYTES`). A missing, corrupt, oversized, or
  non-private file returns an empty store with a warning and never panics.
- The store keeps at most 50 entries (`MAX_RECENT_FOLDERS`), newest first,
  deduplicated by canonical folder identity (falling back to lexical identity
  when canonicalization fails). Saves write atomically to a `0600` temporary
  file and rename into place.
- Ephemeral runs (`--ephemeral` or in-memory tests) never read or write
  `recent-folders.json`.
- A recent path that no longer names a directory is omitted from snapshots
  without being deleted from the file until the 50-entry cap evicts it.
- Pending folder events buffered on `Board` are capped at 64 entries
  (`MAX_PENDING_RECENT_FOLDER_EVENTS`), coalescing repeated events for the same
  folder and dropping the oldest entry if full. This bounds memory in tests,
  tools, and windowless `horizon home` loops that do not drain the queue.
- The branch reader inspects `.git` and `HEAD` without following symbolic links,
  requires regular files (refusing pipes, sockets, and devices with `O_NONBLOCK`
  and `fstat` checks), allows at most one `gitdir:` indirection step, and reads
  at most 4 KiB per file (`MAX_GIT_HEAD_BYTES`). It returns a validated
  `refs/heads/` branch name, a 7-character lowercase detached commit prefix, or
  nothing.

## What is not guaranteed

- A file swapped for a pipe between a path check and open on non-Unix platforms
  can still be opened.
- A worktree `gitdir:` path that points to a slow or hanging network mount can
  delay the recent-folders worker thread for that snapshot.
- Another local process running as the same OS user can modify
  `recent-folders.json` between writes.
