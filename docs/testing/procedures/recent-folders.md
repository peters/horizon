---
procedure: recent-folders
feature: recent folders store
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Recent folders store test procedure

## 1. Purpose

This procedure proves that Horizon records recently used workspace folders in a
private JSON file, respects `--ephemeral`, caps the core event queue, and reads
Git branch names safely without starting `git`. No window shows the recent list
in this build.

## 2. Applicability

- Candidate: builds with `horizon_core::recent_folders` store persistence and
  board recording hooks, before the picker UI change.
- Platforms: Linux and macOS.
- This procedure does not test: the **New workspace** picker UI or visual
  recent rows (no window shows the list in this build).

## 3. Safety

> **CAUTION:** USE AN ISOLATED `HOME` AND `HORIZON_HOME` FOR MANUAL RUNS.
> Running against your real home folder modifies `~/.horizon/recent-folders.json`
> and `~/.horizon/sessions/`.

## 4. Equipment and preconditions

- Rust toolchain and `cargo-nextest` on a build host.
- A desktop display or Xvfb session for the manual persistence task.
- A temporary directory for isolated `HOME` and `HORIZON_HOME` state.

## 5. Setup

1. Create a temporary directory with a synthetic project folder:

   ```bash
   DEMO=$(mktemp -d)
   mkdir -p "$DEMO/github/parking-web/.git" "$DEMO/.horizon"
   chmod 700 "$DEMO/.horizon"
   printf 'ref: refs/heads/main\n' > "$DEMO/github/parking-web/.git/HEAD"
   ```

   Result: `$DEMO/github/parking-web` exists with a `.git/HEAD` file pointing to
   `main`, and `$DEMO/.horizon` is empty.

## 6. Tasks

### 6.1 RF-01: Unit tests for store, branch reader, and bounded queue

1. Run the recent folders test suite by name:

   ```bash
   cargo nextest run -p horizon-core recent_folders
   ```

   Result: Every test in `recent_folders::tests` passes. The suite proves
   recording, deduplication, 50-entry cap, newest-first order, atomic `0600`
   persistence, corrupt/oversized/missing file handling, deleted-folder snapshot
   filtering, ephemeral no-write behavior, process-free `.git/HEAD` branch
   reading (including worktree `gitdir:` and symlink/FIFO refusal), and the
   64-entry `Board` event queue cap with duplicate merging.

### 6.2 RF-02: Manual persistence with private HORIZON_HOME

1. Start Horizon with the isolated `HOME` and `HORIZON_HOME`:

   ```bash
   HOME="$DEMO" HORIZON_HOME="$DEMO/.horizon" horizon
   ```

   Result: Horizon opens with no recent-folders list shown in any window.

2. Create a workspace and assign `$DEMO/github/parking-web` as its folder.

   Result: The workspace opens with that folder.

3. Close Horizon cleanly.

   Result: Horizon exits with status 0.

4. Inspect `$DEMO/.horizon/recent-folders.json` and its permissions:

   ```bash
   stat -c '%a' "$DEMO/.horizon/recent-folders.json"
   cat "$DEMO/.horizon/recent-folders.json"
   ```

   Result: The file mode is `600` (owner read/write only). The JSON contains an
   entry for `$DEMO/github/parking-web` with name `parking-web` and a non-zero
   `last_used_secs`.

### 6.3 RF-03: Ephemeral run writes no file

1. Create a second empty data directory and start Horizon with `--ephemeral`:

   ```bash
   EPHEMERAL_HOME="$DEMO/.horizon-ephemeral"
   mkdir -p "$EPHEMERAL_HOME"
   chmod 700 "$EPHEMERAL_HOME"
   HOME="$DEMO" HORIZON_HOME="$EPHEMERAL_HOME" horizon --ephemeral
   ```

   Result: Horizon opens in ephemeral mode.

2. Create a workspace with `$DEMO/github/parking-web`, then close Horizon.

   Result: Horizon exits cleanly.

3. Check `$EPHEMERAL_HOME/recent-folders.json`:

   ```bash
   test ! -e "$EPHEMERAL_HOME/recent-folders.json"
   ```

   Result: The command succeeds; no `recent-folders.json` file was created.

## 7. Pass criteria

- `RF-01`, `RF-02`, and `RF-03` all produce the expected results.
- `recent-folders.json` has mode `600` on Unix and valid JSON in `RF-02`.
- No `recent-folders.json` is written in `RF-03`.

## 8. Cleanup

1. Remove the temporary directory:

   ```bash
   rm -rf "$DEMO"
   ```

   Result: All temporary test state is deleted.

## 9. Record of results

Put the results in the pull request. Keep private evidence out of the
repository.
