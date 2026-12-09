---
applyTo: "crates/horizon-core/src/runtime_state/claude_live_sessions.rs,crates/horizon-core/src/agent_work/lifecycle.rs,crates/horizon-ui/src/app/attention.rs,crates/horizon-ui/src/app/attention/worker.rs"
---

# Claude live-session registry boundary

Horizon reconciles owned Claude Code panels against `<home>/.claude/sessions/<pid>.json`
and avoids stealing sessions owned by another live Claude Code process
(`crates/horizon-core/src/runtime_state/claude_live_sessions.rs`). Horizon reads
bounded local files on `AttentionWorker` and starts zero `claude` child processes per poll.
The module boundary notes are in `docs/architecture/maintainability.md`.

## Untrusted: `<home>/.claude/sessions/<pid>.json` files and process metadata

Every directory entry and JSON field in `<home>/.claude/sessions/` (`pid`,
`sessionId`, `cwd`, `procStart`, `startedAt`), symbolic links, named pipes,
oversized files, and stale records left by crashed processes are untrusted input.

- **All registry reads stay off the UI thread with strict file and count bounds.**
  `AttentionWorker` (`crates/horizon-ui/src/app/attention/worker.rs`) calls
  `poll_watched_agent_panels` (`crates/horizon-core/src/agent_work/lifecycle.rs`),
  which guards `snapshot_live_claude_sessions_in` behind `!claude_probes.is_empty()`
  so zero registry scans and zero `ps` calls run when no Claude panel is open.
  When active, `snapshot_live_claude_sessions_in` scans at most
  `MAX_REGISTRY_ENTRIES` (`4096`) directory entries, skips process inspection
  through `has_json_registry_entry` when no `.json` file exists, checks
  regular-file metadata before and after open, opens each `.json` file with
  `O_NONBLOCK` and `O_NOFOLLOW` on Unix, and reads at most
  `MAX_REGISTRY_ENTRY_BYTES` (`65_536` bytes) with `Read::take`.
- **Process liveness, start-time checks, ownership separation, and canonical UUIDs prevent PID-reuse and duplicate claims.**
  `resolve_live_panel_sessions_from_dir` accepts a registry entry only when
  `pid > 0` matches the `<pid>.json` file stem, `process_stat(pid)` reports a
  live non-zombie process, and `sessionId` parses as a canonical 36-character UUID.
  `find_owning_probe_root` (`0..=16` `MAX_PROCESS_TREE_DEPTH` with start-time
  checks on Linux) matches entries owned by a Horizon Claude panel PTY root and
  checks working directory identity. For foreign entries, `started_at_matches_process`
  checks `startedAt` against the OS process start time within
  `START_EARLY_TOLERANCE_MILLIS` (`5_000` ms) and `START_LATE_TOLERANCE_MILLIS`
  (`120_000` ms), computed from `/proc/stat` `btime` plus `/proc/<pid>/stat` ticks
  at `LINUX_USER_HZ = 100` and optional `procStart` tick equality on Linux, and
  from `ps -axo pid=,ppid=,state=,etime=` on other Unix systems. Stale `<pid>.json`
  entries whose `startedAt` fails start-time checks are omitted from
  `foreign_session_ids` so finished sessions stay resumable.

## What the guarantees do not cover

- **Processes that do not register under `<home>/.claude/sessions/`.**
  Claude Code processes under another `HOME`, on a remote machine, or in
  versions that do not write `<home>/.claude/sessions/<pid>.json` do not appear
  in this source.
- **Same-user local file modification.**
  Another process of the same operating-system user can write arbitrary files
  within `<home>/.claude/sessions/`.
- **Non-Linux stale-PID checks in `live_claude_session_ids`.**
  While `snapshot_live_claude_sessions_in` checks `/proc/<pid>/stat` on Linux
  and `ps` on other Unix platforms, `live_claude_session_ids` conservatively
  treats non-Linux registry entries as live when it guards automatic session
  resume.
