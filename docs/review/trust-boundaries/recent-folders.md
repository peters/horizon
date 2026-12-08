---
applyTo: "crates/horizon-core/src/recent_folders/**"
---

# Recent folders boundary

Read `docs/architecture/recent-folders.md` for the recent folders and Git `HEAD` limits.

- Treat `recent-folders.json` and every `.git` or `HEAD` file as untrusted input:
  a file can be a symbolic link, a pipe, a device, oversized, corrupt, or changed while read.
- Never start a `git` process to read a branch name.
- Keep all file I/O, canonicalization, and `HEAD` reads on the background worker thread,
  never on the UI thread.
- Keep the file size bounds (`MAX_RECENT_FOLDERS_BYTES` = 256 KiB, `MAX_GIT_HEAD_BYTES` = 4 KiB)
  applied to bytes actually read, and keep the 50-entry cap on both load and update.
- Keep atomic owner-only (`0600`) writes for `recent-folders.json`, and never write to disk
  during `--ephemeral` or in-memory test runs.
- Update `docs/architecture/recent-folders.md` in the same change when a guarantee or limit changes.
