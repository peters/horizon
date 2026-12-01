---
applyTo: "crates/horizon-core/src/runtime_state/claude_live_sessions.rs,crates/horizon-core/src/agent_work/lifecycle.rs,crates/horizon-core/src/thread_list.rs,crates/horizon-core/src/thread_list/**,crates/horizon-ui/src/app/attention.rs,crates/horizon-ui/src/app/attention/worker.rs,crates/horizon-ui/src/app/sidebar/threads.rs,crates/horizon-ui/src/app/sidebar/threads/**"
---

# Claude live-session registry boundary

Horizon shows Claude Code sessions that run outside Horizon in the sidebar
`Threads` view (`crates/horizon-core/src/runtime_state/claude_live_sessions.rs`,
`crates/horizon-core/src/thread_list/external.rs`, and
`crates/horizon-ui/src/app/sidebar/threads/marks_ui.rs`). Both
`<home>/.claude/sessions/<pid>.json` and `claude agents --json --all` expose the
same local registry data (`pid`, `sessionId`, `cwd`, `kind`, `name`, `status`,
`startedAt`, `updatedAt`, and `statusUpdatedAt`). Horizon selects
`<home>/.claude/sessions/<pid>.json` as the single source so `AttentionWorker`
reads bounded local files in the same pass that reconciles owned Claude panels
and starts zero child processes per poll. The module boundary notes are in
`docs/architecture/maintainability.md`.

## Untrusted: `<home>/.claude/sessions/<pid>.json` files and process metadata

Every directory entry and JSON field in `<home>/.claude/sessions/` (`pid`,
`sessionId`, `cwd`, `kind`, `name`, `status`, `startedAt`, `updatedAt`,
`statusUpdatedAt`), symbolic links, named pipes, oversized files, and stale
records left by crashed processes are untrusted input.

- **All registry and Git metadata reads stay off the UI thread with strict file and count bounds.**
  `snapshot_live_claude_sessions_in` runs on background worker threads
  (`AttentionWorker` in `crates/horizon-ui/src/app/attention/worker.rs` and
  restart/shutdown reconciliation), scans at most `MAX_REGISTRY_ENTRIES`
  (`4096`) directory entries, verifies regular-file metadata before and after
  open, opens each `.json` file with `O_NONBLOCK` and `O_NOFOLLOW` on Unix, and
  reads at most `MAX_REGISTRY_ENTRY_BYTES` (`65_536` bytes) via `Read::take`.
  On non-Linux Unix systems, `has_json_registry_entry` skips running `ps` when no
  `.json` file is present.
- **Process liveness, ownership separation, and canonical UUIDs prevent duplicate claims.**
  `resolve_live_panel_sessions_from_dir` accepts an external session only when
  `pid > 0` matches the `<pid>.json` file stem, `process_stat(pid)` reports a
  live non-zombie process, `sessionId` parses as a canonical 36-character UUID,
  `kind` is absent or `"interactive"`, and `find_owning_probe_root` (`0..=16`
  `MAX_PROCESS_TREE_DEPTH` with start-time checks on Linux) finds no owning
  Horizon Claude panel root. `LiveClaudeRegistrySnapshot` caps external entries
  at `MAX_EXTERNAL_CLAUDE_SESSIONS` (`64`), deduplicates repeated `sessionId`
  values, and sorts deterministically. `ThreadList::build_with_external` skips
  any external session whose `AgentSessionKey` is already held by a Horizon
  panel and adds remaining external keys to the open set so `NotOpen` never
  duplicates a live external session.
- **Display fields and paths are sanitized, and clicking an external row never attaches a second terminal.**
  `parse_external_claude_session` cleans `name` through `one_line`
  (`MAX_TITLE_CHARS = 160`), cleans and lowercases `status` within
  `MAX_EXTERNAL_STATUS_CHARS` (`64`) for `external_claude_status_attention`, and
  accepts `cwd` only as an absolute path without control characters up to
  `MAX_EXTERNAL_CWD_BYTES` (`4096`), passing it only to `read_folder_branch` on
  the worker thread and lexical workspace matching. `render_external_thread_row`
  supports local `Pin` and `Resolve` marks and hover metadata (`PID` and cleaned
  folder path), and returns no panel-focus or `--resume` action on click so
  Horizon never attaches two terminals to one live Claude conversation.

## What the guarantees do not cover

- **Processes that do not register under `<home>/.claude/sessions/`.**
  Claude Code processes running under another `HOME`, on a remote machine, or in
  versions that do not write `<home>/.claude/sessions/<pid>.json` do not appear
  in this source.
- **Same-user local file modification and truthfulness of registry labels.**
  Another process of the same operating-system user can write arbitrary `name`
  or `status` strings within `<home>/.claude/sessions/`.
- **Non-Linux stale-PID checks in `live_claude_session_ids`.**
  While `snapshot_live_claude_sessions_in` checks `/proc/<pid>/stat` on Linux
  and `ps` on other Unix platforms, `live_claude_session_ids` conservatively
  treats non-Linux registry entries as live when guarding automatic session
  resume.
