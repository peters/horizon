---
applyTo: "crates/horizon-core/src/repo_clone.rs,crates/horizon-core/src/repo_clone/**"
---

# Repository clone source and destination boundary

Read `docs/architecture/repo-clone.md` for the guarantees and limits.

- Treat typed text, pasted URLs, destination paths, and `.git/config` files as
  untrusted.
- Never keep or log raw credentialed URLs, passwords, or tokens. Rebuild clone
  URLs from validated host, owner, and repository parts.
- Accept only `https` and `ssh` transports and refuse leading `-`, control
  characters, `ext::`, `file:`, `fd::`, `..`, and empty segments.
- Keep `check_destination` off the UI thread. Require an absolute path, a plain
  folder name, no `.git` component, and a parent that exists or is creatable
  one level.
- Open `.git/config` only when both `.git` and `.git/config` are non-symlink
  directory and regular file entries, stop at 256 KiB, and parse the origin URL
  through `parse_clone_source`.
- Update `docs/architecture/repo-clone.md` and this file in the same change
  when a guarantee or limit changes.
