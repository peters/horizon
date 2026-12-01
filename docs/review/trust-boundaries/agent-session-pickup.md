---
applyTo: "crates/horizon-core/src/folder_id.rs,crates/horizon-core/src/session_pickup.rs,crates/horizon-core/src/session_pickup/**,crates/horizon-core/src/thread_list.rs,crates/horizon-core/src/thread_list/**,crates/horizon-core/src/runtime_state/agent_sessions.rs,crates/horizon-core/src/runtime_state/agent_sessions/codex.rs,crates/horizon-core/src/runtime_state/claude_live_sessions.rs,crates/horizon-ui/src/app/session_pickup.rs,crates/horizon-ui/src/app/session_pickup/**,crates/horizon-ui/src/app/sidebar/threads.rs,crates/horizon-ui/src/app/sidebar/threads/**,crates/horizon-ui/src/app/welcome.rs,crates/horizon-ui/src/app/welcome/pickup.rs"
---

# Agent session pickup boundary

Read `docs/session-recovery.md` for how an agent panel binds to one session ID.

This boundary covers the **Recent agent sessions** window of the toolbar Menu,
the **Pick up where you left off** section of the first start page, the
**NOT OPEN** rows of the sidebar **Threads** view, and the rows that
`crates/horizon-core/src/session_pickup.rs` builds from local agent session
stores.

## What is untrusted

Every file of a session store of an agent program is untrusted. Another program
wrote it. A repository that an operator cloned can also make an agent write
arbitrary text into a title or into a user message. For each row, untrusted
inputs cover:

- the session ID,
- the folder (`cwd`),
- the title or prompt label,
- the time of the last activity,
- the file name, file type, file size and modification time in the store,
- each JSON file in `<home>/.claude/sessions/`.

## What the code guarantees

1. **Nothing from a session store is executed or interpreted as shell syntax.**
   Two store values reach panel creation: the session ID and the folder.
   - A session ID reaches the command line only after `is_session_id` checks
     its form. For `PanelKind::Claude`, `PanelKind::Codex` and `PanelKind::Pi`
     (`READ_PROGRAMS`), the accepted form is a canonical 36-character UUID made
     of ASCII hexadecimal digits and `-` only (`MAX_SESSION_ID_CHARS` is `64`).
     Any other value is skipped and logs one warning without the untrusted ID.
   - An agent panel starts through the login shell of this computer. Because a
     canonical UUID holds only hexadecimal digits and dashes, it contains no
     space, quote, option flag or shell operator.
   - The folder reaches the child process only as `PanelOptions::cwd`, never as
     part of the shell command string.
   - A folder that is not an existing directory gets `PickupState::FolderGone`,
     and the row cannot open.
   - Unit tests on `launch_command_for_test` pin the login shell, `-ic` and the
     single session ID for Claude Code, Codex and Pi.
2. **A title or prompt label is drawn as one sanitized line of text.**
   `one_line` replaces control characters with spaces, folds runs of white
   space into one space, and cuts the text to `MAX_TITLE_CHARS` (`160`)
   characters. Horizon draws this text in egui and never passes it to a child
   process.
   - `MAX_SESSION_LABEL_CHARS` in `crates/horizon-core/src/runtime_state/agent_sessions.rs`
     is also `160`, so store readers and pickup rows share one bound.
   - Folder names and parent paths are cut to `MAX_FOLDER_CHARS` (`48`)
     characters, with the home folder shown as `~`.
3. **Every store read has an explicit bound.**
   - `PickupList` keeps at most `MAX_SESSION_ROWS` (`24`) rows from the last
     `MAX_SESSION_AGE_DAYS` (`14`) days, newest first.
   - `Open all` opens at most `MAX_OPEN_AT_ONCE` (`4`) ready rows at one press.
   - `PickupList::first_page` returns at most `MAX_FIRST_PAGE_ROWS` (`6`)
     folders with one newest row each.
   - The Claude Code reader scans at most `MAX_CLAUDE_SESSION_FILES` (`64`)
     files, bounded to `CLAUDE_SESSION_HEAD_LINE_LIMIT` (`48`) head lines and
     `CLAUDE_SESSION_TAIL_LINE_LIMIT` (`24`) tail lines inside
     `CLAUDE_SESSION_TAIL_BYTES` (`32_768` bytes).
   - The Codex reader runs one read-only SQLite query with `substr(title, 1, 256)`
     and `LIMIT` `MAX_CODEX_SESSION_ROWS` (`200`).
   - The Pi reader scans at most `MAX_PI_SESSION_FILES` (`128`) top-level
     project `.jsonl` files, bounded to `PI_SESSION_HEAD_LINE_LIMIT` (`64`)
     head lines and `PI_SESSION_TAIL_LINE_LIMIT` (`64`) tail lines inside
     `PI_SESSION_TAIL_BYTES` (`65_536` bytes).
   - For open bound sessions, `AgentSessionCatalog::find_session_transcript_in_home`
     and `codex::read_session_git_facts` reuse the same Claude, Codex and Pi
     stores on `AttentionWorker` to read structured `gitBranch` and pull-request
     fields (`pr-link`, `prNumber`, `prUrl`) with read-only SQLite queries and
     incremental `Read::take` scans (`MAX_JSONL_SCAN_BYTES` is `16_777_216`
     bytes per poll, `MAX_JSONL_LINE_BYTES` is `65_536` bytes per line), cached
     by file modification stamps and byte offsets.
   - `ThreadMarks` in `crates/horizon-core/src/thread_list/marks.rs` stores at
     most `MAX_THREAD_MARKS` (`256`) pinned and resolved entries in
     `RuntimeState`, validates agent kinds and 1–128-byte graphic session or
     alphanumeric panel IDs on decode, skips unknown entries, and prunes closed
     unbound panel keys on save and restore.
   - Non-interactive sidechain and child transcripts (`!session.interactive`)
     and sessions with a pending deletion (`saved_session_deletion_pending`)
     are excluded in `load_sessions_of_home`.
   - `live_claude_session_ids_in` and `snapshot_live_claude_sessions_in` read at
     most `MAX_REGISTRY_ENTRIES` (`4096`) directory entries and open regular
     files with `O_NONBLOCK` and `O_NOFOLLOW`, bounded to
     `MAX_REGISTRY_ENTRY_BYTES` (`65_536` bytes) on the bytes read.
     `snapshot_live_claude_sessions_in` also bounds parent-PID checks to
     `MAX_PROCESS_TREE_DEPTH` (`16`) hops and requires a canonical UUID and a
     `<pid>.json` stem equal to `pid` before it assigns a live session to a
     panel PTY.
4. **No store read, path canonicalization or executable lookup runs on the UI
   thread.** `SessionPickup::ask` runs `horizon_core::session_pickup::load` and
   `folder_identity` on the `agent-session-pickup` worker thread, sends the
   result over an `mpsc` channel, and wakes `egui::Context`. UI-thread folder
   matching uses `lexical_folder_identity` and cached worker results only.
5. **The pickup is read-only.** It opens store files for reading only and
   writes nothing to agent stores, settings or Horizon session files.
6. **Sessions already bound to an open panel are excluded.** `HorizonApp`
   passes the `(PanelKind, session_id)` keys of open panels, and `group_rows`
   omits them while counting `open_in_panels`.
7. **Sessions held by another live Claude Code process require a second
   confirmation.** When `live_claude_session_ids_in` reports a live PID for a
   Claude session, the row gets `PickupState::OpenInAnotherProgram`, shows
   `open in another program`, and requires a second press on **Open anyway**
   before Horizon spawns the panel. Codex and Pi have no live PID registry, so
   their rows do not carry this mark.

## What the code does not guarantee

- It does not guarantee that the agent CLI accepts the session on resume. If a
  transcript was removed or damaged after the scan, the CLI reports its error
  inside the panel.
- It does not guarantee that a folder still holds the same repository contents
  that existed when the session ran.
- It does not guarantee that a session title accurately describes the
  conversation.
- It does not lock the external agent CLI between the worker scan and the
  operator's press: another process can open or close the session in between.

## Review notes

- Reuse `AgentSessionCatalog` provider readers through `load_sessions_of_home`;
  do not add a second parser for an agent session store.
- Add a new `PanelKind` to `READ_PROGRAMS` only after this boundary records its
  session ID format, its store bounds and its live-process registry behavior.
- Keep untrusted session IDs out of log messages and window titles.
- Enforce byte bounds on the bytes read (`Read::take`), not on a pre-open metadata
  size check.
