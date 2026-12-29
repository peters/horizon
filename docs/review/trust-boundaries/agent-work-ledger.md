---
applyTo: "assets/plugins/pi/**,crates/horizon-core/src/agent_work/**,crates/horizon-core/src/stories/**,crates/horizon-core/src/attention.rs,crates/horizon-core/src/attention/**,crates/horizon-core/src/panel/lifecycle.rs,crates/horizon-core/src/panel/spawn/restart.rs,crates/horizon-core/src/panel/work_resume.rs,crates/horizon-ui/src/app/panel_restarts.rs,crates/horizon-ui/src/app/agent_updates.rs,crates/horizon-ui/src/app/stories.rs,crates/horizon-ui/src/app/stories/**,crates/horizon-ui/src/app/work_resume.rs,crates/horizon-core/src/board.rs,crates/horizon-core/src/board/shutdown.rs,crates/horizon-core/src/terminal/lifecycle.rs,crates/horizon-core/src/runtime_state/binding_bootstrap.rs,crates/horizon-core/src/runtime_state/claude_live_sessions.rs,crates/horizon-core/src/restart_drain.rs,crates/horizon-core/src/restart_drain/**,crates/horizon-ui/src/agent_work_hook.rs,crates/horizon-ui/src/plugin_install/codex_hooks.rs,crates/horizon-ui/src/plugin_install/hook_lease.rs,crates/horizon-ui/src/plugin_install/codex_hooks/**,crates/horizon-ui/src/plugin_install/codex_trust.rs,crates/horizon-ui/src/plugin_install/json_member.rs,crates/horizon-ui/src/plugin_install/config_file.rs,crates/horizon-ui/src/app/restart_drain.rs,crates/horizon-ui/src/app/restart_wake.rs,crates/horizon-ui/src/plugin_install/work_hooks.rs,crates/horizon-ui/src/app/attention.rs,crates/horizon-ui/src/app/attention/**,crates/horizon-ui/src/app/lifecycle.rs,crates/horizon-ui/src/app/lifecycle/shutdown.rs,crates/horizon-ui/src/app/session.rs,crates/horizon-ui/src/app/session_manager.rs,crates/horizon-ui/src/app/sidebar/list.rs,crates/horizon-ui/src/app/sidebar/rows.rs,crates/horizon-ui/src/app/sidebar/panel_rows.rs,crates/horizon-ui/src/agent_work_hook/**,crates/horizon-ui/src/plugin_install/agy_hooks.rs"
---

# Trust boundary of the agent work ledger and of the attention state

Horizon gives an agent panel a way to report its turn state and its brief on
Linux and on macOS. It does not block the UI thread. The work ledger and the
attention marks store metadata only and no prompt text. On a Device Sync home,
`<horizon home>/stories.sqlite` stores words that the person sent to an agent:

- A **Claude** panel receives the work-hook plugin directory with
  `--plugin-dir` (`crates/horizon-core/src/agent_work/lifecycle.rs`). Each hook
  event arrives as one JSON document on the standard input of
  `<candidate> --agent-work-hook` (`crates/horizon-ui/src/agent_work_hook.rs`).
  The event of a session end goes to `<candidate> --agent-work-hook session-end`.
  That process gives the unchanged document to a second process,
  `<candidate> --agent-work-hook`, and stops it after 1 s
  (`crates/horizon-ui/src/agent_work_hook/session_end.rs`). So a slow disk loses
  that one event. The panel then has no record of the end.
- A **Pi** panel that Horizon starts with its own `pi` command receives the
  Horizon Pi extension with `pi -e <plugin>/pi/horizon-work.ts`, directly after
  `pi` (`WorkIntegration` in `crates/horizon-core/src/agent_work/lifecycle.rs`).
  The extension (`assets/plugins/pi/horizon-work.ts`) sends Pi's turn events as
  the same JSON hook input to `<candidate> --agent-work-hook`, with
  `HORIZON_WORK_KIND=pi`.
- An **Agy** panel reports through the `horizon` hook set that Horizon writes
  into the Agy user hooks file `~/.gemini/config/hooks.json`
  (`crates/horizon-ui/src/plugin_install/agy_hooks.rs`). Agy runs its command
  for `SessionStart`, `PreInvocation` and `Stop`. In a Horizon Agy panel the
  command runs `<candidate> --agent-work-hook` with `HORIZON_WORK_KIND=agy`,
  which reads the camelCase input of Agy
  (`crates/horizon-ui/src/agent_work_hook/agy.rs`).
- A **Codex** panel reports through the Horizon groups that Horizon writes
  into the Codex user hooks file `<codex home>/hooks.json` and trusts in
  `<codex home>/config.toml` (`crates/horizon-ui/src/plugin_install/codex_hooks.rs`,
  `crates/horizon-ui/src/plugin_install/codex_trust.rs`). In a Horizon Codex
  panel the handler runs `<candidate> --agent-work-hook` with
  `HORIZON_WORK_KIND=codex`. A Codex panel also writes its state into its
  terminal title. Horizon classifies that title against a fixed rule in
  `crates/horizon-core/src/agent_work/title.rs` and feeds that state into an
  in-memory `TitleClaim`, which yields to the ledger.
- Every other agent kind, a Pi panel with a custom command, and any `Claude`,
  `Pi`, `Agy` or `Codex` launch before its first event or state title, falls back to the terminal screen indicator (`AgentStatus`).

`crates/horizon-core/src/attention.rs` turns these inputs into `Attention`
(`Idle`, `Working`, `Background`, `Done`, `NeedsYou`) on `AttentionBoard`.

## Untrusted: every lifecycle event, live registry entry, and terminal title of an agent process

The agent process runs as the same operating-system user as Horizon, and its
output, hook payloads, and `<home>/.claude/sessions/<pid>.json` files are
untrusted input.

- **Launch identity gates hook events.** `WorkStore::register_owner` binds a
  fresh token and panel kind before launch. `WorkStore::begin_hook` and
  `WorkStore::apply_hook` accept events only while the launch token, panel kind,
  and writable health marker match (`crates/horizon-core/src/agent_work/store.rs`).
- **One panel cannot write another panel.** `HORIZON_WORK_PANEL` and
  `HORIZON_WORK_OWNER` come from the launch environment, and `valid_id` restricts
  identifiers to 1–128 ASCII alphanumeric, `-`, or `_` bytes.
- **A shared Codex process reports for no panel.** A Codex background process
  runs hooks with the environment of the program that started it. Before
  `WorkStore::begin_hook`, `codex_hook_is_from_its_panel`
  (`crates/horizon-core/src/agent_work/codex_session.rs`) compares the session
  ID of the parent process with `HORIZON_WORK_SESSION`. Without a value, the
  parent must have a controlling terminal. An event that fails the check
  changes no file and gives exit code `0`. The check adds to the owner value
  and does not replace it (see [the ADR](../../architecture/codex-hook-owner.md)).
- **Inputs and records are bounded.** Lifecycle JSON is capped at 1 MiB.
  One Codex `PostToolUse` result for `view_image` may also carry one inline
  picture. `HookInput::read_bytes` bounds the extra bytes by the base64
  expansion of `MAX_PICTURE_FILE_BYTES` (20 MiB before encoding). Only the
  encoded data inside the returned `input_image` URL qualifies. The URL
  prefix, tool arguments, other fields and whitespace still count toward
  1 MiB. The reader drops the encoded data before the ledger parser runs.
  It never opens a file from this result or decodes the picture. The launch,
  session, subagent and pending-marker checks also apply to these events.
  Session IDs have a 512-byte limit and start with an ASCII alphanumeric
  byte (`valid_observed_session_id`). Stored JSON records have a limit of
  `MAX_RECORD_BYTES` (`262_144` bytes). Paths in hook inputs must be absolute.
- **Session, prompt, generation, and clock checks prevent replay.** `TurnLedger`
  refuses another `session_id` unless the launch starts a new session
  (`crates/horizon-core/src/agent_work/ledger.rs`). It accepts `SessionStart`
  with `source` in `clear`, `compact`, or `resume`, `SessionStart` after
  `SessionEnd`, and `UserPromptSubmit` or `SessionEnd` after `deliberate_exit`.
  When no turn is open, it also accepts `SessionStart` or `UserPromptSubmit`
  only if `HookEvent::from_interactive_session` is `true`. Serde never reads
  `from_interactive_session` from untrusted hook input. Only
  `HookContext::apply` (`crates/horizon-ui/src/agent_work_hook.rs`)
  sets it for `SessionStart` and `UserPromptSubmit`: `true` for `Claude` and
  `Pi` (launch-scoped hooks), and `codex_session_is_interactive` for `Codex`.
  `codex_session_is_interactive`
  (`crates/horizon-core/src/agent_work/transcript.rs`) checks an absolute
  regular file of the same user (`symlink_metadata`, `O_NOFOLLOW | O_NONBLOCK`,
  and `fstat`). It reads at most `MAX_CODEX_SESSION_META_BYTES` (`1` MiB) from
  the start and checks the first complete `session_meta` JSONL record. It
  returns `true` only when `payload.id` equals `session_id` and
  `payload.source` equals `"cli"`. Every missing, unreadable, non-regular,
  symlinked, wrong-owner, oversized, truncated, malformed, or `"exec"` rollout
  file returns `false` and triggers a quiet `ForeignSession` refusal. While a
  turn is open (`Working` or `Blocked`, and not `turn_closed`), `TurnLedger`
  still refuses `SessionStart` with `startup`, `UserPromptSubmit` without
  `deliberate_exit`, and other-session events, even with
  `from_interactive_session`. A session change increments `generation`, resets
  the ledger, and drops any previous `handoff`
  (`crates/horizon-core/src/agent_work/store.rs`). While a turn is open, a
  `UserPromptSubmit` with the active `prompt_id` sets `queued_prompt` and keeps
  open tool tracking, open blockers, and `state_changed_at_millis` unchanged.
  A later same-session `PreToolUse`, `PostToolUse`, `PostToolUseFailure`,
  `PermissionRequest`, `Elicitation`, `ElicitationResult`, `Stop`, or
  `StopFailure` with a non-empty `prompt_id` different from both the active
  `prompt_id` and `previous_prompt_id` adopts that prompt only when the turn is
  open, `queued_prompt` is `true`, and `from_subagent` is `false`. `Interrupt`
  does not adopt another prompt, and `close_turn` and `reset_for_session` clear
  `queued_prompt`. `TurnLedger` ignores all other unrelated `prompt_id` values
  and resets to `TurnState::Unknown` if time moves backward.
- **A permission request without a tool ID follows the announced tool call.**
  Claude Code and Codex send `PermissionRequest` without `tool_use_id`, directly
  after the `PreToolUse` event of the same tool. `TurnLedger` keeps the ID and
  tool name of each announced call that has no `PostToolUse` event yet, at most
  `MAX_OPEN_TOOL_USES` (`64`) calls, plus a compact 64-bit SHA-256 fingerprint
  of `tool_input` (`open_tool_input_fingerprints`, bounded to `64` entries,
  hashing `tool_input.command` when present or canonical JSON up to depth `32`,
  never storing raw tool arguments). It uses an ID for the request when exactly
  one open call has the same tool name, or when two or more open calls share the
  tool name and exactly one matches the request's `tool_input` fingerprint. When
  no open call matches uniquely, the request stays uncorrelated and keeps the
  turn blocked until the turn ends. A permission step of a question tool does
  not change the cause from question to permission.
- **A notification can only report a wait of the open turn.** The Claude
  work-hook plugin registers `Notification` with the matcher
  `permission_prompt|agent_needs_input`. `HookEvent` reads the type and drops
  the message and the title. `TurnLedger::block_on_notification`
  (`crates/horizon-core/src/agent_work/ledger/notification.rs`) sets `Blocked`
  only when the turn is open and `Working` and a tool call is open. The event
  names no tool call, so it blocks on each open call, without the calls that
  run a sub-agent when another call is open. The turn stays blocked until these
  calls end. Any other type, a late event and an event for another prompt
  change nothing.
- **The live screen can end the wait of a permission request, and nothing
  else.** No hook event tells that a person answered.
  `AttentionBoard::observe_open_prompt`
  (`crates/horizon-core/src/attention/open_prompt.rs`) shows `Working` only
  after a settled read showed the menu of this request, an input came after the
  time of the request, and reads from not more than 2 seconds after that input
  showed work without a menu for 400 ms. Only a key, a text, a paste or a click is
  such an input (`crates/horizon-core/src/terminal/answer_input.rs`). A focus
  report, pointer motion, the wheel, a new size or a reply of the terminal is not,
  so a program cannot make one with a query. A later read
  is evidence for the moment when it started, also when newer output followed it.
  A screen without the menu, work without an input, a read from before the request
  or a title that already turned at the menu changes nothing. The overlay does
  not change the ledger, and the next hook event or a menu on the screen replaces
  it. The terminal text is untrusted: a program that draws a false menu and then
  false work can remove a notice, but it cannot send a key. `TurnLedger::requests`
  counts the requests, so each one has its own prompt ID, and
  `TurnLedger::requested_at_millis` is the time of the last one. When the screen
  closed the prompt and no hook event followed, a settled read of its menu brings
  `NeedsYou` back, always under a new prompt ID. An answer to the old ID gets no
  key. The rule and its limits
  are in [the ADR](../../architecture/permission-prompt-close.md).
- **Codex automatic approval review reads bounded rollout metadata and falls
  back to blocking.** The Codex JSONL rollout file at `transcript_path` is
  agent-written and untrusted. In the hook process
  (`crates/horizon-ui/src/agent_work_hook.rs`), for a `Codex`
  `PermissionRequest` only, `codex_permission_reviewed_by_agent`
  (`crates/horizon-core/src/agent_work/transcript.rs`) validates an absolute
  regular file (`symlink_metadata`, `O_NOFOLLOW | O_NONBLOCK`, and `fstat`) and
  scans backwards from the end of the file in 64 KiB chunks within
  `MAX_CODEX_REVIEWER_SCAN_BYTES` (`32` MiB) and `MAX_CODEX_REVIEWER_LINE_BYTES`
  (`64` KiB). It reads only top-level `type` and `payload.approvals_reviewer` of
  the newest `turn_context` record, ignoring quoted strings inside other record
  types. Only a non-empty `approvals_reviewer` value other than `"user"` (such
  as `"auto_review"` or `"guardian_subagent"`) sets the skipped-from-stdin
  `HookEvent::reviewed_by_agent` flag so `TurnLedger` stays `Working`. When a
  line exceeds `MAX_CODEX_REVIEWER_LINE_BYTES`, the reverse scan keeps a
  512-byte rolling window of its starting bytes and stops conservatively if that
  prefix declares `"type":"turn_context"`, skipping oversized lines of other
  record types. Every failure (missing file, non-regular file or symlink, no
  `turn_context` within the byte bound, oversized `turn_context`, cut line at
  the scan bound, malformed line, missing or `"user"` reviewer) falls back to
  blocking.
- **Live Claude registry entries are bounded and checked against the panel PTY.**
  `snapshot_live_claude_sessions_in`
  (`crates/horizon-core/src/runtime_state/claude_live_sessions.rs`) reads at most
  `MAX_REGISTRY_ENTRIES` (`4096`) entries. It opens regular `.json` files with
  `O_NONBLOCK` and `O_NOFOLLOW` up to `MAX_REGISTRY_ENTRY_BYTES` (`65_536`
  bytes). It requires a canonical UUID and a `<pid>.json` stem equal to `pid`,
  rejects dead or zombie processes, and checks Linux `/proc/<pid>/stat` start
  times. It walks at most `MAX_PROCESS_TREE_DEPTH` (`16`) parent hops to prove
  `<pid>` belongs to the panel PTY root and checks `folder_identity` on `cwd`.
- **Codex input stands in for missing paths and skips subagents; Claude Code
  sub-agent events after `Stop` do not change `stop_review`.**
  `codex_input` (`crates/horizon-ui/src/agent_work_hook.rs`) uses `cwd` as the
  transcript path when Codex gives none, and the hook applies no event that
  names an `agent_id`, so a subagent cannot change the turn of the panel.
  For Claude Code, `HookEvent::from_subagent`
  (`crates/horizon-core/src/agent_work/ledger.rs`) records only whether
  `agent_id` is present and not null, and stores no ID. While a turn is open,
  sub-agent events apply normally so a sub-agent permission prompt still
  blocks the turn. After `Stop` closes the turn as `TurnState::Finished`,
  `TurnLedger` ignores tool and elicitation events with `from_subagent` set,
  so they do not change `stop_review`. A main-agent event of that kind with
  the same prompt ID sets `stop_review` to `PossibleContinuation`; the state
  stays `Finished`, and `TurnLedger::shown_state` gives `Working` to attention
  only (see [the ADR](../../architecture/turn-after-stop.md)). Restart and
  resume decisions keep reading `state`.
- **The Agy input gives no turn ID.** `agy::translate` opens a turn at a
  `PreInvocation` only when the ledger of the panel has no open turn, gives
  the turn the prompt ID `agy-<time>`, and closes only the open turn at `Stop`.
  It ignores every call from another conversation of the process except a
  `SessionStart`, which starts a new conversation (`clear`). It reads only the
  conversation ID, the event name, `cwd`, `transcriptPath` and
  `terminationReason`, never `lastUserInput` or tool arguments.
- **Title claims are bounded and store no text.** `title_state` and
  `title_reports_state` apply only to `PanelKind::Codex`, reject titles longer
  than `MAX_STATE_TITLE_BYTES` (`512` bytes), match only a braille spinner frame
  at the start of the title or the two `Action Required` prefixes, require
  `TITLE_SETTLE_MILLIS` (`400` ms) of plain title before closing an open turn,
  and store no request text on disk. `title_shows_working_spinner` in the same
  module (`crates/horizon-core/src/agent_work/title.rs`) reuses the same
  `MAX_STATE_TITLE_BYTES` bound and spinner-prefix rules to report whether a
  `Codex` (braille spinner) or `Claude` (braille or half-circle `◐◑◒◓` spinner;
  idle `✳` returns `false`) title is actively spinning, without enabling
  `TitleClaim` for `Claude`. A title-derived wait names no approval cause.
  A real hook has precedence. Without hooks a desktop or headless home
  can show approval buttons after the background worker proves the known
  command or edit choices on a settled live screen. A choice that Codex
  cut into rows counts only when each cut has a proof and the rows give
  the exact label (`CONV-341`). A doubtful cut, a command that the screen
  shows only in part and a second heading give no buttons. The worker shares
  the existing limit of eight snapshots every 500 ms. Only a blink
  between the two known title prefixes can keep an outstanding decision
  during a rebuild. The terminal instance, title suffix, size and digest
  of every live text row must match. A blink cannot grant or rearm a
  decision. A proven menu can arrive before the first plain title.
  A decision stays consumed across working and plain titles while the
  menu remains visible. Only an ended wait and a readable live screen
  without the menu can release the guard for another identical request.
  Terminal output can imitate the program and cannot prove
  its key bindings. Inspect the requested action in Terminal.
- **`PostToolUseFailure` closes an interrupted tool call without erasing other
  questions.** Claude Code reports failed and interrupted tool calls through
  `PostToolUseFailure` (`crates/horizon-ui/src/plugin_install/work_hooks.rs`).
  `TurnLedger` removes the matching `tool_use_id` from `open_tool_uses` and
  `pending_questions`. When `is_interrupt` is `true`, `TurnLedger` vetoes
  automatic resume and closes the turn as `TurnState::Interrupted` only when no
  other unresolved question remains; otherwise it keeps `TurnState::Blocked`.
  When `is_interrupt` is `false` or absent, the turn stays open in
  `TurnState::Working`. The separate `Interrupt` event closes an open turn as
  `TurnState::Interrupted`, vetoes `stop_review`, and clears
  `pending_questions`, `open_tool_uses`, and `open_tool_input_fingerprints`
  (as `close_turn` does for `Finished` and `Failed`). If `pending_questions`
  was not empty, `TurnLedger` sets `interrupted_while_blocked` so
  `RestartEvidence::classify` (`crates/horizon-core/src/agent_work/policy.rs`)
  returns `Ask(WaitingForUser)` instead of `Resume`.
- **Terminal-state reconciliation clears only on positive interrupt or prompt
  evidence, a non-spinning title, and a fresh ledger read.** Terminal text and
  terminal titles are agent-controlled output.
  `AttentionBoard::reconcile_terminal_state`
  (`crates/horizon-core/src/attention.rs`) accepts only a typed
  `TerminalStateObservation` derived from a parsed `ConversationDocument`, the
  terminal working indicator, `title_shows_working_spinner`, and a typed
  `Option<InterruptMarker>` extracted by `extract_interrupt_marker`
  (`crates/horizon-conversation/src/reader/interrupt.rs`). It never clears
  `Blocked` or `Working` by a timer, never changes acknowledgement state
  (`seen_at_millis` or `marked_unread`), and never overwrites ledger-derived
  fields (`state`, `blocked_cause`, `blocked_kind`, `state_since_millis`,
  `ended_at_millis`). Before clearing, it requires one fresh ledger read started
  strictly after the screen settled at `PanelAgentState::WaitingForInput`
  (`AttentionBoard::begin_fresh_ledger_read` / `finish_fresh_ledger_read`,
  triggered immediately via `AttentionJob::PollNow` on `AttentionWorker`), so
  reconciliation does not race with an already-written unread hook. For
  `TurnState::Blocked`, it clears toward `Attention::Idle` (or
  `Attention::Background` when `background_tasks > 0`) only when no parallel
  call of the same turn is still blocked or open
  (`TurnLedger::has_parallel_calls_while_blocked` is `false`),
  `TurnLedger::blocked_kind` matches an explicit clearable `BlockedKind`
  (`QuestionTool`, `PermissionRequest` or `TerminalPrompt`, with no wildcard
  arm), the
  conversation reader positively observed that exact screen open after the
  blocking hook (`PanelAgentState::QuestionOpen` or
  `PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed { .. })`), the
  reader has now settled back at `PanelAgentState::WaitingForInput` with no
  working indicator, and `title_working` is `false`. For a permission, that
  settled screen must also show the input field of the agent with no open menu
  above it (`crates/horizon-core/src/panel/conversation/free_field.rs`,
  `AttentionBoard::screen_over_open_prompt`). A view that covers the menu is not
  evidence. A menu that is only in the scrollback is no evidence for an open and no
  evidence for a closed prompt
  (`crates/horizon-core/src/panel/conversation/live_menu.rs`). The reader knows no input field of `OpenCode`, `KiloCode` and `Pi`, so
  their idle screen is sufficient. For a question of `Claude Code`, a view that
  covers the form is the open question while its last row says that a dialog waits
  (`crates/horizon-core/src/panel/conversation/waiting_dialog.rs`). This row is
  untrusted terminal text. It can only keep a wait that a hook event opened. A
  hook event that closes the question ends the wait also while the row shows. The
  row opens no prompt and sends no key. While it shows, the home refuses a text
  reply to the prompt. `TerminalPrompt` comes from
  a `Notification` event. For it, a prompt that the reader does not know
  (`PermissionPromptForm::Unknown`) or a fresh interrupt marker is also
  sufficient as the observation. Every other blocker kind
  (`BlockedKind::Elicitation`, `None` for unrecognised or mixed prompts, and
  any future kind) stays `NeedsYou`. For `TurnState::Working`, seeing the
  working line disappear and the prompt return is not evidence that work ended:
  reconciliation clears `Working` with a marker only when `extract_interrupt_marker`
  positively observed a trailing structural `InterruptMarkerKind`
  (`PromptInterrupted`, `ToolInterrupted`, `StreamInterrupted` or
  `QuestionDeclined`, matched
  exhaustively with no wildcard arm) at a monotonic logical line strictly after
  the last ledger hook (`marker.line_id > turn_baseline_interrupt_line`), the
  reader is settled at `PanelAgentState::WaitingForInput` with no working
  indicator, and `title_working` is `false`. Each marker requires recorded
  position, glyph and muted ANSI style outside fenced code blocks.
  `PromptInterrupted` requires the full Claude Code stop notice directly
  below the shaded rows of a submitted request (`CONV-116`). Its logical
  line is the hook row. A restored draft or quiet prompt alone gives no
  marker. The other markers require `  ⎿ ` under a tool row for
  `ToolInterrupted`, column-0 `∷ ` for
  `StreamInterrupted`, and column-0 muted `● Declined to answer Claude's
  questions:` followed by `  ⎿ ` for `QuestionDeclined`, so ordinary prose
  mentioning "Interrupted" never matches. One other sign ends `Working` for
  Claude Code: the title leaves its spinner directly after an `Esc` that
  Horizon sent, in a turn that has only its prompt
  ([the early stop](../../architecture/claude-early-stop.md)). The title is
  untrusted program output. The time of the `Esc` is a fact of Horizon
  (`Terminal::lone_escape_at_millis`) that the program cannot set. After either
  result, two different frames of a title spinner show `Working` again, but only
  while the ledger itself says `Working`. Because the fallback only clears
  toward `Idle` (or `Background`), the worst case of a forged marker or title is
  a cleared or a returned `Working` badge; it can never raise attention, approve
  a prompt, or alter the ledger. Off-screen hooked `Working`
  or `Blocked` panels run bounded background conversation refreshes (at most
  `MAX_BACKGROUND_RECONCILE_PARSES_PER_POLL = 8` panels per `500` ms poll, only
  when the terminal content generation changed and `title_working` is `false`)
  so stale badges clear in other workspaces without per-frame work for every
  panel. Reconciliation stores only a non-destructive overlay: any ledger state
  that arrives after reconciliation clears the overlay and is shown exactly as
  if reconciliation had not happened (`Done`, `Failed`, `NeedsYou`,
  `Background`, or `Working` with its original timestamps). Reconciliation
  preserves `background_tasks`, never raises attention, never escalates
  `Working` to `NeedsYou`, never marks `Done`, `Background`, or `Failed` work
  as approved or seen, and never mutates the on-disk `WorkStore` ledger.

## Horizon guarantees

- **Metadata only on disk; bounded brief in memory only.** Stored `WorkStore`
  records keep session, prompt, tool IDs, timestamps, `background_tasks` counts,
  sanitized Git branch names (`MAX_BRANCH_CHARS` is `96`, no control characters
  or spaces, never detached `HEAD`), positive pull-request numbers
  (`1..=999_999_999`), `cwd`, and transcript path, never user prompts, model
  replies, or tool arguments. For a `background_tasks` list, Horizon reads only
  `type` and `status` and stores only the count. The count includes only
  entries whose `type` is not `teammate` and whose `status` is absent or
  `running`. Claude Code reports an idle teammate and a working teammate with
  the same `status`, so Horizon leaves out every teammate. Limit: when a
  teammate still works after the turn of the lead ends, the panel shows `Done`
  or `Idle` until the teammate answers and the lead starts a new turn. `SessionFactsCache` on `AttentionWorker` also
  reads an in-memory `AgentBrief` (`goal`, `now`, `result`) from the `.jsonl`
  transcript of a Claude Code, Codex, or Pi session and never writes that brief
  to `WorkStore` or any new file on disk. The head read for `goal` stops at 64
  lines or 1 MiB total (skipping any single line above 512 KiB), and the
  incremental tail scan shares `MAX_JSONL_SCAN_BYTES`
  (`16_777_216` bytes) and `MAX_JSONL_LINE_BYTES` (`65_536` bytes). Each brief
  field is sanitized to one line with ANSI escape sequences and control
  characters removed, whitespace collapsed, and length capped at 140 characters
  (cut at a word with `…`). A user message that starts with a tag is harness
  wrapper text and gives no `goal`. The one exception is the tag pair that
  Claude Code puts around pasted text (`<pasted_content id="…">` and a closing
  tag with the same id): `person_text`
  (`crates/horizon-core/src/agent_work/person_text.rs`) removes the pair and
  keeps the text between the tags as text of the person. It examines at most 8
  open tags in one message, each with one pass over the message, and an id of
  at most 32 ASCII letters, digits, `-` and `_`. The kept text gets the same
  sanitization and the same caps as other brief text. This rule does not prove
  that the person pasted the text: a transcript that an agent writes can
  contain the same tags. Tool calls record only `<ToolName> <short target>`
  (a file basename or the first 40 characters of a command), never full tool
  inputs or file contents. Horizon draws brief fields in egui only and never
  passes them to a shell or child command. In the same bounded transcript scan,
  `SessionFactsCache` reads an in-memory `AgentContextUse`
  (`crates/horizon-core/src/agent_work/context_use.rs`) from the last
  `assistant` record of the main conversation of a Claude Code session: the
  sum of `input_tokens`, `cache_creation_input_tokens` and
  `cache_read_input_tokens` of `message.usage`, and the end of the prompt
  cache lifetime (`timestamp` plus 5 minutes or 1 hour, from
  `promptCacheRequested` or else from the `cache_creation` counts). A record
  with a sum of 0, or above `MAX_CONTEXT_TOKENS` (`100_000_000`), gives no
  value, and a record with `isSidechain` set is not read. A `compact_boundary`
  record replaces the value with its `compactMetadata.postTokens` and no cache
  time, or removes the value when that count is absent. For Codex, the value is
  `last_token_usage.input_tokens` of the newest `token_count` event with the
  same maximum and no cache time, and a `compacted` record removes it. A
  `compacted` record is often longer than 64 KiB; its type is then read from
  the first 4 KiB. `CompactionTracker`
  (`crates/horizon-core/src/agent_work/compaction.rs`) counts the requests
  between two compactions. It keeps at most five cycles of three numbers and
  the identity of the last request, which it only compares. Horizon keeps
  these values in memory only, formats the numbers itself (`231k`,
  `231k cold`, `every 10 requests`) and draws them in egui in the panel head
  and the Details drawer; no text of the record is shown or stored. A Codex
  record that starts with `# AGENTS.md instructions for <folder>` holds the
  project instructions that the model got. `InstructionRecord::measure`
  (`crates/horizon-core/src/agent_work/instructions.rs`) compares that text
  with `AGENTS.override.md` or `AGENTS.md` in at most 32 folders from the Git
  root to `<folder>`. The folder must be absolute. The reader opens each file
  without a wait, follows links, and accepts only a regular file of at most
  1 MiB with UTF-8 text. It runs once for each record, on the scan thread.
  Horizon keeps two sizes, the names of at most three headings and one count,
  in memory only. A name comes from the file on the disk, has no control
  characters and at most 48 characters, and shows only when the recorded text
  is the exact start of the files. In the same scan,
  `SessionFactsCache` also tracks pending in-memory `PromptDetail` (`detail`,
  `tool`, `harmless`) entries by tool call ID (`PendingPromptCalls`, capped at
  `64` identified entries plus one legacy id-less slot). It removes each call
  only on its own result and clears all entries at turn end. When more than one
  call is pending, it sets `harmless` to `false` and publishes the first
  non-harmless call (or the first call when all are harmless). When the work
  ledger names one blocked tool call ID, it selects that pending call and
  publishes nothing if it is absent. For a line over 64 KiB, it inspects at
  most the first 4 KiB without full-line allocation to complete a matching
  result ID. If an oversized line is a tool call or has no result ID in those
  4 KiB, it clears pending calls and marks the state unknown. In the unknown
  state, or before a scan reaches the end of the file, it publishes nothing
  until the next tool call or turn boundary. It never writes
  that detail to `WorkStore` or any new file on disk. It classifies `harmless`
  on the home against the raw tool call before sanitization, and bounds `detail`
  to 12 lines, 512 characters, and 512 UTF-8 bytes and `tool` to 40 characters.
  For a Claude Code `AskUserQuestion` call with one single-select question and
  2 to 9 options with non-empty labels, the home flattens the question text to
  one line and appends `1. label` through `N. label` in input order (each label
  flattened to one line and capped at 60 characters with `…`). If all options do
  not fit in 512 UTF-8 bytes, or for multi-question, multi-select, invalid
  option counts, empty labels, or Codex `request_user_input`, the home sends
  only the flattened question text so numbered menu lines come only from the
  options array and the home never sends a partial menu. Every question keeps
  `harmless` set to `false`. The home assumes that Claude Code lists options in
  input order before its free-text items, so an away device can send digit `N`.
  Only read-only tools and single allow-listed read, test, or build shell
  commands without chaining, pipes, subshells, control characters, non-space
  whitespace, redirection, environment-variable prefixes, quoting, backslash
  escapes, expansion, comments, or globs (`'`, `"`, `\`, `$`, `*`, `?`, `[`,
  `{`, `~`, `#`, `!`, `(`, `)`) are harmless. After the command name (and
  subcommand, where present), a flag is accepted only when it is in the fixed
  list of its command (`crates/horizon-core/src/agent_work/prompt_harmless.rs`);
  each other flag, unknown attached value, cluster with a disallowed letter,
  flag before a `git` subcommand, or bare `--` makes the command not harmless.
  No command accepts a token that starts with `@`, and `npm`, `pnpm`, `yarn`,
  and `make` accept no extra arguments. For `cargo`, `go`, `dotnet`, and
  `pytest`, each positional and flag value uses `[A-Za-z0-9._/-]` with no
  leading `/` or `..` segment (`,` only in `--features`). An unknown flag only
  costs the quick button: the person answers on the answer page.
- **Branch and pull-request facts stay sanitized and off the UI thread.**
  `read_folder_branch` (`crates/horizon-core/src/agent_work/repository.rs`) reads
  only Git `HEAD` metadata of local workspaces on `AttentionWorker`, and skips
  remote SSH panels and machine-placed workspaces. `scan_jsonl_git_facts` checks
  `symlink_metadata` and `File::metadata` for a regular file, caps each poll with
  `Read::take` to `MAX_JSONL_SCAN_BYTES` (`16_777_216` bytes) and each buffered
  line to `MAX_JSONL_LINE_BYTES` (`65_536` bytes), advances across oversized
  multi-poll lines until the next newline, and carries forward the byte offset
  and seen facts across file growths (resetting if the file identity changes or
  the file shrinks). In the same scan, `SessionPullRequests`
  (`crates/horizon-core/src/agent_work/session_pull_requests.rs`) keeps linked
  and opened pull requests with validated GitHub `owner/name` repository names
  in memory only. The list holds at most `MAX_SESSION_PULL_REQUESTS` (`64`)
  entries, tracks at most `MAX_OPEN_PR_CREATE_CALLS` (`16`) open calls, and
  reads at most `MAX_OPENED_PRS_PER_RESULT` (`4`) URLs from one result. All
  transcript, hook, and Codex store inputs for these entries are untrusted
  text. Owners use 1 to 39 `[A-Za-z0-9-]` bytes, and repository names use 1 to
  100 `[A-Za-z0-9._-]` bytes other than `.` or `..`. URLs accept only
  `https://github.com/<owner>/<name>/pull/<n>` with no credentials, port, or
  other host. Sidechain records and records with `recordType` do not count, and
  `WorkStore` still writes no repository name to disk. In the same bounded
  scan, `SessionTokenTracker`
  (`crates/horizon-core/src/agent_work/session_tokens.rs`) sums main-session
  token counts in memory only for local `Claude` and `Codex` panels with
  saturating arithmetic. For Claude Code, it counts only non-sidechain
  `assistant` records whose `sessionId` matches the file stem, deduplicates
  multi-line requests by keeping the newest `requestId` or `message.id`
  separate, and sets `tokens_complete` to `false` until the scan reaches the
  end of the file. For Codex, it adds `payload.info.last_token_usage` of a
  `token_count` event when `payload.info.total_token_usage` changes, and it
  ignores events in the first second after the first `session_meta` record,
  because they are copies from a parent session. The first total in a file
  counts only after an own answer, reasoning record or tool call
  (`codex_counts.rs`). Antigravity, Pi, and other agent kinds return `None`
  ("not known"). Nothing writes token totals to disk. Horizon draws branch
  names and `PR #<number>` labels in egui only and never passes them to a shell
  or child command. When a folder switches to another branch, Horizon hides a
  pull request that was recorded on the old branch.
- **Observation is separate from work continuation.** Every Unix `Claude`,
  `Codex` or `Agy` launch, and a Unix `Pi` launch with Horizon's own command, is observed
  (`WorkLaunch::is_observed`), while automatic handoff preparation,
  shutdown cancellation, and seeded resume prompts run only when
  `WorkLaunch::continues_work` holds (Linux, `Claude`, default command, and
  `ResumePolicy.enabled`).
- **Failed hooks veto continuation, not sidebar state reads.** On error,
  `HookContext::record` (`crates/horizon-ui/src/agent_work_hook.rs`) calls
  `WorkStore::invalidate` before `WorkStore::finish_hook` removes its
  `.pending.` marker. An invalidated marker or an uncompleted hook vetoes
  `WorkStore::read`, while `WorkStore::read_report` still serves sidebar state.
  `WorkStore::reconcile_live_session` updates a drifted ledger and does not
  restore an invalidated health marker. When `WorkStore::apply_hook` refuses a
  foreign `session_id` (`ForeignSession`), `HookContext::record` still vetoes
  continuation and removes its `.pending.` marker, and the hook process exits
  `0` with no output on stdout or stderr (Agy still writes `{}`) so the agent
  program does not print hook failures. Malformed or oversized input, I/O
  errors, and wrong owner or panel kind still exit `1`, and a failed health
  invalidation still exits `3`. The hook process never exits `2`. The answer to a
  clear is the exception (see the next two rules).
- **A clear of Claude Code gets an answer that holds the launch token.** For a
  `Claude` launch, `HookContext::clear_sequence` reads only `hook_event_name` and
  `reason` of the hook input. `SessionEnd` with the reason `clear` gives
  `terminalSequence` on stdout, and Claude Code prints it to its terminal. The
  text is fixed, apart from `HORIZON_WORK_OWNER`. `clear_marker` accepts only
  ASCII letters, digits and `-` in that value, so the value cannot end the
  sequence. The token is then in the output of the panel. Each program in the
  panel already has it in its environment
  (see [the ADR](../../architecture/claude-panel-rendering.md)).
- **The ledger cannot stop the answer to a clear.** The hook then exits `0`, also
  when the ledger cannot take the event. The ledger still vetoes the
  continuation.
- **Session binding follows the live process or launch token, with one panel per
  session.** `poll_watched_agent_panels`
  (`crates/horizon-core/src/agent_work/lifecycle.rs`),
  `Board::apply_polled_agent_sessions` and `Board::sync_observed_work_session`
  (`crates/horizon-core/src/board.rs`), and
  `Panel::apply_reconciled_session_binding`
  (`crates/horizon-core/src/panel/lifecycle.rs`) update `session_binding` and
  `PanelResume::Session` only from the panel's own live Claude PID or
  `owner_token`. They reject duplicate board bindings and
  `foreign_claude_sessions`.
- **Restart, shutdown, and startup repair drifted bindings.**
  `HorizonApp::apply_panel_transitions` (`crates/horizon-ui/src/app/lifecycle.rs`)
  sends `AttentionJob::PrepareRestart` to `AttentionWorker` before
  `Board::restart_panel_presynced` restarts a live agent panel.
  `Board::begin_async_shutdown_with_homes` (`crates/horizon-core/src/board.rs`)
  polls live agent sessions on a worker thread before `Msg::Shutdown`.
  `HorizonApp` folds `ShutdownProgress` before the final runtime save in
  `crates/horizon-ui/src/app/lifecycle/shutdown.rs` and
  `crates/horizon-ui/src/app/session_manager.rs`. At startup,
  `RuntimeState::repair_drifted_bindings_from_work_store` and
  `RuntimeState::finish_agent_binding_bootstrap`
  (`crates/horizon-core/src/runtime_state/binding_bootstrap.rs`) repair stale
  saved bindings from newer `WorkStore` records before
  `AgentSessionCatalog::load_for_runtime_state` validates exact sessions, while
  preserving `AgentSessionKey` uniqueness and `busy_session_ids` isolation.
- **A restart notice reaches each session one time and never changes the
  evidence.** After `HookContext::record` (`crates/horizon-ui/src/agent_work_hook.rs`)
  has applied a `PostToolUse` or `UserPromptSubmit` event, it reads
  `<horizon_root>/restart-drain/notice.json` with `NoticeStore::read`
  (`crates/horizon-core/src/restart_drain/store.rs`). The read requires a
  `0700` folder and a regular `0600` file of the same user, opens it with
  `O_NOFOLLOW`, reads at most `65_536` bytes and checks the shape with
  `RestartNotice::is_valid`. `NoticeStore::claim_delivery` creates one empty
  marker for the notice ID and the SHA-256 of the session ID with `create_new`,
  so two hooks of one session cannot both deliver it. The hook then writes only
  the fixed text of `RestartNotice::agent_message` with the cleaned reason. A
  notice that cannot be read or claimed gives no output and does not change the
  work ledger or the health markers. The Pi extension passes only the
  `additionalContext` string of the hook output to `pi.sendMessage` with
  `deliverAs: "steer"`, and starts no turn in an idle session. It sends only
  session, prompt and tool identifiers, `cwd` and the session file path to the
  hook, never prompt text, tool arguments or model output, and it does nothing
  without the `HORIZON_WORK_*` environment of a Pi panel. An Agy conversation
  gets the same text one time at a `PreInvocation`, as the only system message
  of `injectSteps`. The windowless loop reads only the
  attention states in memory to count its working agent panels
  (`crates/horizon-ui/src/app/restart_drain.rs`).
- **Horizon changes only its own groups and trust entries of Codex.**
  `codex_hooks::bind` adds one group with the fixed Horizon handler to eight
  events of `<codex home>/hooks.json` with `json_member::set` and
  `json_member::push`, which keep every other byte, and adds a
  `[hooks.state."<hooks file>:<event>:<group>:0"]` entry with the trust hash of
  that handler to `config.toml` with `codex_trust::apply` through `toml_edit`.
  `codex_trust::apply` removes only entries whose table holds nothing but the
  Horizon hash. The edits take `<codex home>/.horizon-hooks.lock`, refuse a
  symlink, a file that is not a regular file, invalid JSON or TOML, and a
  `hooks` value or `[hooks.state]` that is not an object or a table, and
  `ConfigFile::replace` writes each file atomically with its permissions, or
  writes nothing when another program changed it after the read. The handler
  does nothing but read its input outside a Horizon Codex panel, and Codex runs
  it with a 10 second timeout (3 seconds for `Interrupt` and `SessionEnd`). The last Horizon of the user removes each
  Horizon group that no other group follows, and the trust of the removed
  groups, unless a holder keeps agent programs of that Horizon.
  `HORIZON_AGENT_INTEGRATIONS=off` writes and removes nothing.
- **Horizon changes only its own member of the Agy hooks file.**
  `agy_hooks::bind` and the last `AgyHooksLease::release` change the
  `horizon` member of `~/.gemini/config/hooks.json` with
  `json_member::set` and `json_member::remove`, which keep every other byte of
  the text. The edit takes the Agy configuration lock of the MCP registration
  (`.mcp-config.lock`), refuses a symlink, a file that is not a regular file,
  invalid JSON, a value that is not an object and a file that names
  `horizon` two times, and `ConfigFile::replace` writes the file atomically
  with its permissions, or writes nothing when another program changed it
  after the read. The hook command does nothing but read its input and give
  `{}` outside a Horizon Agy panel, and Agy runs it with a 10 second timeout
  and fails open. The last Horizon of the user removes the member, unless a
  holder keeps agent programs of that Horizon, and removes a file that then
  holds only an empty object. `HORIZON_AGENT_INTEGRATIONS=off` writes and
  removes nothing.
- **The wake after a planned restart types only a fixed prompt.** Before the
  restart, `horizon home run` writes the IDs of the agent panels that worked
  during the drain to `<horizon_root>/restart-drain/wake.json` with
  `NoticeStore::write_wake`. The next start takes the list one time with
  `NoticeStore::take_wake`, with the file rules of the notice, and refuses a
  list that has an invalid panel ID, more than `MAX_WAKE_PANELS` (`256`)
  panels, or an age of more than `WAKE_MAX_AGE` (30 minutes).
  `HorizonApp::poll_restart_wake` (`crates/horizon-ui/src/app/restart_wake.rs`)
  types the fixed `WAKE_PROMPT` and Enter only into a local agent panel of the
  list that attached again to the program that its holder kept through the
  restart (`Terminal::kept_through_restart`), whose program runs, whose
  attention state is `Idle` or `Done`, and whose hook or title state answered,
  or after 15 seconds for other agent kinds. A kept panel that the list names
  in `still_working` (it worked when the deadline ended the drain) or that
  works gets no prompt, and a program that Horizon started again gets no typed
  prompt. A relaunched Claude Code panel of the list gets the same fixed
  prompt only as the seed of its resumed session
  (`WorkLaunch::start_after_restart` in
  `crates/horizon-core/src/agent_work/startup.rs`), with every rule of a
  resume brief (per-panel opt-in, Linux, default command, attached hooks,
  session ID, restore budget) and only when no brief or question applies.
  `HorizonApp::takes_restart_seed_wake` gives each panel of the list one seed
  in the first 180 seconds. `still_working` must be a part of `panels`, and a list of an earlier
  build without it reads as empty. The
  home gives up after 180 seconds.
- **A restore or a manual panel restart can give context once without a new
  turn.** `WORK_ENV_KEYS` clears
  `HORIZON_WORK_RESTORED_SESSION` to an empty string on every panel before
  launch, so nested launches cannot inherit it. `WorkLaunch::attach_for_launch`
  sets this variable only for an attached owner and a non-empty Claude Code
  or Codex session ID. A board restore uses `is_restore`. For a manual
  [panel restart](../../architecture/panel-restart-context.md), the home
  or local desktop selects the ID after session reconciliation. The worker
  must select a resume of a binding of the same kind. A mirror request
  supplies no session ID or text. An update, a rebind, **Resume work** and
  a fresh launch with a preassigned ID do not request the context. A close,
  a rebind or a board change discards the pending request. In
  `HookContext::restart_context` (`crates/horizon-ui/src/agent_work_hook.rs`),
  the hook treats `SessionStart` input (`session_id`, `source`) as untrusted
  and gives the fixed ASCII `RESTART_CONTEXT`
  (`crates/horizon-core/src/restart_drain.rs`) only for `Claude` or `Codex`
  when `source` is `"resume"`, `session_id` equals
  `HORIZON_WORK_RESTORED_SESSION`, and `WorkStore::claim_restart_context`
  (`crates/horizon-core/src/agent_work/store.rs`) atomically creates
  `<horizon_root>/agent-work/health/<panel>/<owner>.restored` with `create_new`
  and mode `0600` in the `0700` panel health folder. A read or claim error
  gives no output and never changes the work record or health marker.
  `prune_health` removes earlier `.restored` markers on the next launch, and
  `WorkStore::forget` removes them when the panel closes.
- **No UI-thread file I/O.** `AttentionWorker` in
  `crates/horizon-ui/src/app/attention.rs` runs `poll_watched_agent_panels` at
  most every `500` ms, runs pre-restart session checks, and runs
  `WorkStore::forget` for closed panels on one ordered worker thread, and calls
  `request_repaint` when ledger or live session data changed. Private
  directories use mode `0700` and record files use atomic `0600` writes.
- **What the person saw has its own file.** Only `AttentionWorker` writes
  `agent-work/marks/<panel>.json` (at most 4 KiB, `0600`). It holds a session
  ID, two times and one flag, and no text of the agent. A file that is missing,
  damaged, too large or of another version costs only the mark: the panel shows
  its record, and old turns count as seen. A mark for another session has no
  effect (see [the ADR](../../architecture/agent-marks.md)).
- **`stories.sqlite` holds words that the person sent to an agent.** On
  a Device Sync home (desktop home or `horizon home`), `StoryRecorder`
  (`crates/horizon-core/src/stories/worker.rs`) writes
  `<horizon home>/stories.sqlite` from one worker thread registered in
  `BackgroundWork` (`WorkSource::Stories`). An away device never starts this
  worker and never creates `stories.sqlite`.
  - **Contents:** story ID (32 random hex characters), title, first and newest
    words of the person, truncation flags, lane slug, folder path, lane state,
    `next`, `waits`, JSON plan steps and marks, timestamps, linked session rows
    (`agent`, `session_id`, `panel`, timestamps, session token counters and
    completeness flag), joined pull request metadata (`repository`, `number`,
    `source`, `step_key`, `title`, `branch`, `state`, timestamps), step start
    token snapshots (`story_steps`) and finished pieces (`story_pieces` with
    random IDs, titles, completion times and token deltas).
  - **Access and mode:** the file uses mode `0600` in the private Horizon home
    folder (`0700`), and refuses symlinks or non-regular paths. Only the OS user
    of the home can read it. No story text, pull request title, branch name or
    repository name enters logs, errors or crash reports; logs carry IDs and
    counts only.
  - **Bounds:** story title 120 characters, pull request and piece title 200
    characters, head branch 96 characters, `words` and `newest_words` 2,000
    characters each (cut on a character boundary with a cut flag), 10 plan
    steps of 120 characters, `next` and `waits` 400 characters, at most 64 pull
    requests and 64 finished pieces per story (oldest finished leave first), at
    most 256 cached panel work snapshots in worker memory, and at most 2,000
    stories (evicts oldest finished without a live session first, then oldest
    without a live session; never evicts a story with a live session).
  - **Schema safety:** a file with `user_version > 2` is never opened for
    writing, never deleted and disables writes after one log warning. Migrating
    from schema 1 to schema 2 writes a one-time mode `0600` backup
    `stories.sqlite.v1` through SQLite `VACUUM INTO` and runs in one
    transaction; any failure leaves the file at schema 1 and disables writes. A
    damaged file moves one time to `stories.sqlite.damaged-<unix seconds>`.
  - **How to delete:** stop Horizon or `horizon home`, then remove
    `<horizon home>/stories.sqlite` and any `-wal`, `-shm`, `.v1` or
    `.damaged-*` files beside it (see [the ADR](../../architecture/stories.md)).
- **Session helper scans stay bounded, read-only, same-user, and in memory.**
  For open local `Claude` panels only, `HelpersCache`
  (`crates/horizon-core/src/agent_work/helpers/`) reads
  `<project>/<session>/subagents/` (and nested folders such as
  `workflows/<run>/`) on `AttentionWorker`, never on the UI thread. It lists a
  session folder at most every 10 seconds, walks at most 3 folder levels and
  2,000 directory entries, rejects symbolic links on folders and files, and opens
  only regular files of the same OS user with `O_NOFOLLOW | O_NONBLOCK` and an
  `fstat` re-check. Each `agent-<id>.meta.json` read is capped at 64 KiB. Each
  `agent-<id>.jsonl` file scans incrementally from its last byte offset with
  the 64 KiB line limit and a shared 16 MiB per-session per-pass budget, skips
  re-opening unchanged files (by file identity, size, and mtime), resets when a
  file shrinks or changes identity, and deduplicates repeated request usage by
  `requestId` or `message.id`. For open local `Codex` panels, `CodexHelpersCache`
  checks the regular same-user `state_5.sqlite` and `-wal` stat stamps before
  opening SQLite read-only, returns `None` ("not known") when
  `thread_spawn_edges` is absent, and caps recursive descendant queries to
  depth 3 and 2,000 rows. To subtract an inherited parent token base from
  `threads.tokens_used`, `codex_base.rs` reads each helper rollout file on
  `AttentionWorker`. It accepts only an absolute `rollout_path` under
  `<home>/.codex/sessions` or `<home>/.codex/archived_sessions` with no `..`
  and no symlinked folders. It opens only regular files of the same OS user
  with `open_regular_owned` (`O_NOFOLLOW | O_NONBLOCK` and an `fstat`
  re-check), and writes no database path to a log. Rollout base scans share
  one 16 MiB per-session per-pass budget with the 64 KiB line limit, and scan
  `Running` and `Unknown` helpers before the newest `Ended` helpers. Each scan
  stops at the first `token_count` event of an own request, by the same rules
  as the main session. Horizon caches each known base in memory by helper ID
  so those files never open again. Unknown bases keep the byte offset and read
  again only when the file size or time changed or the previous pass stopped
  at the budget.
  Untrusted helper names (`name`, `description`,
  `agentType`, `agent_nickname`, `agent_role`) are sanitized to one line with
  control and Unicode direction characters removed and capped at 80 characters,
  model IDs are checked with `is_valid_agent_model_id`, and no other helper
  text is kept. Output rows cap at 64 (active rows first, then 20 newest ended
  rows). Nothing writes to disk, and closed panels drop their cached helper
  state (see [the ADR](../../architecture/session-helpers.md)).

## Does not guarantee

- **Same-user processes can forge local files.** Another process of the same OS
  user can write hook inputs or files under `<home>/agent-work`.
- **Bounded read latency.** Hook-backed badges can lag by up to `500` ms, and
  `Codex` plain-title completion waits `400` ms to settle.
- **Shared label for questions and failures.** Both `TurnState::Blocked` and an
  unseen `TurnState::Failed` show `Needs you` in the sidebar.
- **The last look can be lost.** If Horizon stops abnormally before the worker
  writes the mark, a turn that the person saw shows as `Done` again.
- **A notice is not authenticated.** A process of the same user can write a
  notice, and its reason then reaches the Claude Code, Pi, Codex and Agy
  sessions of the home as text.
- **The Pi extension trusts Pi.** Pi runs the extension in its own process, so
  Pi and every other extension that the person installed can change or drop its
  events. A Pi panel with a custom command gets no extension, no ledger and no
  notice.
- **Codex hooks follow Codex.** Codex runs every trusted group of its user
  hooks file, and another tool or the person can change, remove or move the
  Horizon groups and their trust while Horizon runs. A Horizon group that
  moves to another index loses its trust until the next Horizon start writes
  the new key. A Horizon group that another group follows stays after the
  last Horizon exits, inert outside Horizon panels.
- **Agy hooks follow Agy.** Agy runs the hook set of every name in its user
  hooks file, and another tool or the person can change or remove the
  `horizon` member while Horizon runs; Horizon writes it again only at its
  next start. A holder that keeps Agy panels of a Horizon that already exited
  does not keep the member when the last Horizon of another home exits. A
  model call of another conversation, such as a subagent, does not keep the
  turn of the panel open.
- **The context readout is an estimate from the transcript.** A program that
  can write the transcript of a session can make the readout show a wrong size
  or a wrong cache state, and can show or hide the `compacts often` and
  `rules cut` warnings; the numbers change no behavior. An `assistant`
  record above `MAX_JSONL_LINE_BYTES` is not read, so the readout then shows
  the request before it. The end of the cache lifetime comes from the time
  that Claude Code wrote and the lifetime that it asked for: Horizon does not
  ask the provider, and a clock that changed gives a wrong state.
- **Session helper state and session tokens are estimates from agent files.**
  Main transcripts, helper transcripts, metadata files, and Codex state rows
  are agent-written and untrusted. A same-user process that modifies them can
  change displayed helper names, running counts, or token totals; helper and
  token data never trigger actions, shell commands, or restart decisions. When
  a transcript line exceeds 64 KiB, token counts on that line are not read;
  helper turn state and the start time of a Codex session fall back to the
  4 KiB line prefix. Unsupported agent kinds (such as Antigravity and Pi) and Codex stores
  without `thread_spawn_edges` report not known rather than zero.
- **Manual shells do not register hooks.** When a user starts an agent binary
  inside a `Shell` panel, Horizon uses neither `WorkLaunch` nor
  `title_reports_state`.
- **Nested Codex processes and rollout-file limits.** Every child process of an
  agent panel inherits `HORIZON_WORK_*`, and Codex user hooks run for every
  Codex process of the same user. A nested `codex exec` on an idle panel is
  refused quietly because its rollout `session_meta` has `source` `"exec"`, so
  the ledger, saved binding, `PanelResume::Session`, and `handoff` stay on the
  panel session. Three limits remain: (1) a nested program that starts an
  interactive Codex session (`source` `"cli"`) on an idle panel, or that sends
  `SessionStart` with `source` `resume`, `clear`, or `compact`, moves the
  ledger, the saved binding, and the restart session of the panel, and drops
  the `handoff`; (2) the rollout file is agent-written and untrusted, so this
  check stops a confused program, not a hostile process of the same OS user;
  (3) a refused nested event still truncates the launch health marker to `0`
  bytes and vetoes automatic continuation.
- **No secret redaction in agent briefs, prompt details or stories.**
  Transcript text is untrusted agent output and user prompts that can hold
  secrets the person typed. Horizon bounds and sanitizes brief fields and
  prompt detail fields for display and bounds story fields on disk in
  `stories.sqlite`, but it does not redact secrets in user prompts, assistant
  text, command lines, or question text.
- **Same-user access and exit bound on `stories.sqlite`.** Another process of
  the same OS user can read or alter `<horizon home>/stories.sqlite`. Normal
  exit waits at most 2 seconds for queued story events to write; events still
  in the channel after that limit, or on an abrupt crash, are not saved.
- **Repository contents are outside `prompt_harmless`.** A build or test tool
  still reads its own configuration files and code from the repository, such as
  `.rsp`, `conftest.py`, `pytest.ini`, or `Cargo.toml`. The `prompt_harmless`
  flag does not cover repository contents.
- **Terminal-state reconciliation does not change restart evidence and does not
  clear unrecognised prompts, streamed prose, or quiet work.** When an agent is
  interrupted with no closing hook, terminal-state reconciliation updates only
  the in-memory `AttentionBoard` state (preserving any recorded
  `background_tasks` count so background work stays `Background`). The on-disk
  `WorkStore` ledger keeps the last hook record so untrusted terminal text
  cannot alter restart or suspend decisions. Because the fallback never clears
  by a timer alone and requires positive interrupt evidence (a structural
  marker, or the title that answers an `Esc` of Horizon) plus a non-spinning
  title to clear `Working`, an `Elicitation` form, an unrecognised
  prompt, a question or permission card that the reader never observed open, a
  streamed prose answer with the prompt visible, or a `Working` turn that gives
  neither sign stays in its hooked state until a closing hook arrives.
  Conversely, an agent process that deliberately emits a forged muted interrupt
  marker at the tail of its output while stopping its title spinner can only
  clear its own `Working` badge to `Idle`.
