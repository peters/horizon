---
applyTo: "crates/horizon-core/src/agent_work/**,crates/horizon-core/src/attention.rs,crates/horizon-core/src/attention/**,crates/horizon-core/src/panel/lifecycle.rs,crates/horizon-core/src/board.rs,crates/horizon-ui/src/agent_work_hook.rs,crates/horizon-ui/src/plugin_install/work_hooks.rs,crates/horizon-ui/src/app/attention.rs,crates/horizon-ui/src/app/attention/**,crates/horizon-ui/src/app/sidebar/list.rs,crates/horizon-ui/src/app/sidebar/rows.rs,crates/horizon-ui/src/app/sidebar/panel_rows.rs"
---

# Trust boundary of the agent work ledger and of the attention state

Horizon gives an agent panel a way to report its turn state on Linux and on
macOS. It stores no prompt text and does not block the UI thread:

- A **Claude** panel receives the work-hook plugin directory with
  `--plugin-dir` (`crates/horizon-core/src/agent_work/lifecycle.rs`). Each hook
  event arrives as one JSON document on the standard input of
  `<candidate> --agent-work-hook` (`crates/horizon-ui/src/agent_work_hook.rs`).
- A **Codex** panel writes its state into its terminal title. Horizon classifies
  that title against a fixed rule in `crates/horizon-core/src/agent_work/title.rs`
  and feeds that state into an in-memory `TitleClaim`.
- Every other agent kind, and any `Claude` or `Codex` launch before its first
  event or state title, falls back to the terminal screen indicator (`AgentStatus`).

`crates/horizon-core/src/attention.rs` turns these inputs into `Attention`
(`Idle`, `Working`, `Background`, `Done`, `NeedsYou`) on `AttentionBoard`.

## Untrusted: every lifecycle event and terminal title of an agent process

The agent process runs as the same operating-system user as Horizon, and its
output and hook payloads are untrusted input.

- **Launch identity gates hook events.** `WorkStore::register_owner` binds a
  fresh token and panel kind before launch. `WorkStore::begin_hook` and
  `WorkStore::apply_hook` accept events only while the launch token, panel kind,
  and writable health marker match (`crates/horizon-core/src/agent_work/store.rs`).
- **One panel cannot write another panel.** `HORIZON_WORK_PANEL` and
  `HORIZON_WORK_OWNER` come from the launch environment, and `valid_id` restricts
  identifiers to 1–128 ASCII alphanumeric, `-`, or `_` bytes.
- **Inputs and records are bounded.** Hook input is capped at 1 MiB, session IDs
  at 512 bytes, and stored JSON records at `MAX_RECORD_BYTES` (`262_144` bytes).
  Paths in hook inputs must be absolute.
- **Session, prompt, generation, and clock checks prevent replay.** `TurnLedger`
  refuses another `session_id` unless the launch starts a new session (`clear`,
  `compact`, idle `resume`, after `SessionEnd`, or after `deliberate_exit`). A
  session change increments `generation`, resets the ledger, and drops any prior
  `handoff` (`crates/horizon-core/src/agent_work/ledger.rs`). `TurnLedger` also
  ignores unrelated `prompt_id` values and resets to `TurnState::Unknown` if time
  moves backward.
- **Title claims are bounded and store no text.** `title_state` applies only to
  `PanelKind::Codex`, rejects titles longer than `MAX_STATE_TITLE_BYTES` (`512`
  bytes), matches only a braille spinner frame at the start of the title or the
  two `Action Required` prefixes, requires `TITLE_SETTLE_MILLIS` (`400` ms) of
  plain title before it closes an open turn, and stores no request text on disk.

## Horizon guarantees

- **Metadata only.** Stored records keep session, prompt, tool IDs, timestamps,
  `background_tasks` counts, `cwd`, and transcript path, never user prompts,
  model replies, or tool arguments.
- **Observation is separate from work continuation.** Every Unix `Claude` launch
  is observed (`WorkLaunch::is_observed`), while automatic handoff preparation,
  shutdown cancellation, and seeded resume prompts run only when
  `WorkLaunch::continues_work` holds (Linux, `Claude`, default command, and
  `ResumePolicy.enabled`).
- **Failed hooks veto continuation, not sidebar state reads.** On error,
  `HookContext::process` (`crates/horizon-ui/src/agent_work_hook.rs`) calls
  `WorkStore::invalidate` before `WorkStore::finish_hook` removes its
  `.pending.` marker. An invalidated marker or an uncompleted hook vetoes
  `WorkStore::read`, while `WorkStore::read_report` still serves sidebar state.
- **Session binding follows only the live launch token.**
  `Board::sync_observed_work_session` (`crates/horizon-core/src/board.rs`) and
  `Panel::apply_observed_work_session` (`crates/horizon-core/src/panel/lifecycle.rs`)
  update `session_binding` only when the record matches the live `owner_token`.
- **No UI-thread file I/O.** `AttentionWorker` in
  `crates/horizon-ui/src/app/attention.rs` reads `WorkStore::read_report` at
  most every `500` ms and runs `WorkStore::forget` for closed panels on one
  ordered worker thread, and calls `request_repaint` only when ledger data
  changed. Private directories use mode `0700` and record files use atomic
  `0600` writes.

## Does not guarantee

- **Same-user processes can forge local files.** Another process of the same OS
  user can write hook inputs or files under `<home>/agent-work`.
- **Bounded read latency.** Hook-backed badges can lag by up to `500` ms, and
  `Codex` plain-title completion waits `400` ms to settle.
- **Shared label for questions and failures.** Both `TurnState::Blocked` and an
  unseen `TurnState::Failed` show `Needs you` in the sidebar.
- **Manual shells do not register hooks.** When a user starts an agent binary
  inside a `Shell` panel, Horizon uses neither `WorkLaunch` nor
  `title_reports_state`.
