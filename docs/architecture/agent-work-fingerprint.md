# The repository fingerprint never writes the repository

## Context

`agent_work::repository::fingerprint` hashes `.git/index`, the status of the
worktree and the bytes of changed files. Lifecycle code compares two
fingerprints to see whether the repository changed during a turn. libgit2 2.0
(`git2` 0.22) refreshes stale index entries in `Repository::statuses()` and
writes the index unless `StatusOptions::update_index(false)` is set. A read-only
check would then change the index it hashes, give two different fingerprints
for an unchanged worktree and take `index.lock` in the repository of the user.

## Decision

- `fingerprint` sets `update_index(false)` on its `StatusOptions`. It reads the
  repository and never writes it.
- A bump of `git2` keeps this rule. The check below catches a default that
  changes again.

## Verification

| Check | Expected result | Test |
| --- | --- | --- |
| A tracked file with a newer modification time and the same content | `.git/index` keeps its bytes, and a second `fingerprint` equals the first. | `fingerprint_does_not_rewrite_the_index_of_a_touched_worktree` |
| Many changed files or a hash budget overrun | `fingerprint` returns `None` as before. | `streaming_preserves_the_fingerprint_format_and_shared_byte_budget` |
