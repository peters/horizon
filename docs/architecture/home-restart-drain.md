# Planned restart of a home with a drain

- **Status:** Accepted (2026-12-06)
- **Scope:** `crates/horizon-core/src/restart_drain.rs`,
  `crates/horizon-core/src/restart_drain/`, `crates/horizon-ui/src/agent_work_hook.rs`

## Context

A restart of a Horizon home ends the turn of each agent that works in a panel.
The agent loses the work that it did not commit. An agent that knows of the
restart first can finish its current step, commit and push.

## Decisions

### 1. The restart notice

A `RestartNotice` has an ID, the time of the request, the deadline and an
optional reason. A new request makes a new notice with a new ID.

- `parse_drain` reads a drain time such as `90s`, `3m`, `1h` or `1h30m`. Each
  number needs a unit. A drain can be at most 24 hours.
- `clean_reason` makes the reason into one line of at most 200 characters.
  Control characters become spaces.
- `NoticeStore` keeps the notice in `<horizon_root>/restart-drain/notice.json`.
  It writes the file atomically with mode `0600` in a `0700` folder. It reads
  the file only when the folder and the file are private, of the same user,
  not a symbolic link and at most 64 KiB, and when the notice has a valid
  shape.

### 2. The agent gets the notice from its work hook

Each Claude Code panel already runs the Horizon work hook for its state badges
(`horizon --agent-work-hook`, see
[the agent work ledger boundary](../review/trust-boundaries/agent-work-ledger.md)).
After the hook has applied a `PostToolUse` or a `UserPromptSubmit` event, it
reads the notice of its home.

- `NoticeStore::claim_delivery` creates one empty marker file for the notice ID
  and the SHA-256 of the session ID with `create_new`. Only the hook that makes
  the marker gives the notice, so each session gets each notice one time.
- The hook writes the text as `hookSpecificOutput.additionalContext` for the
  same event. Claude Code adds it to the context of the agent at that tool
  result or prompt (verified with Claude Code 2.1.337):

  ```text
  Horizon restarts in 3 min (update). Finish the current step, commit and push, do not start long jobs.
  ```

- The time rounds up to whole minutes from one minute, and to seconds below
  one minute, so a new 3 minute drain reads `in 3 min`. The real time left can
  be up to one minute shorter.
- A notice that the hook cannot read or claim gives no output. It does not
  change the work ledger or the health markers of the panel.
- Pi, Codex, Agy and Grok panels get the notice through the paths in sections
  2.1, 2.2, 2.3 and 2.4.

#### 2.1 Pi panels

A Pi panel that Horizon starts with its own `pi` command loads the Horizon Pi
extension with `pi -e <plugin>/pi/horizon-work.ts`. Horizon puts the flag
directly after `pi`, before the first message. The extension sends the turn
events of Pi to the same `horizon --agent-work-hook` command, as hook input
with identifiers only:

| Pi event | Hook event |
|---|---|
| `session_start` | `SessionStart` (`startup`, `new` as `clear`, `resume` and `fork` as `resume`, `reload` as `compact`) |
| first `agent_start` of a run | `UserPromptSubmit` with a new prompt ID |
| `tool_execution_end` | `PostToolUse` |
| `agent_settled` | `Stop`, or `Interrupt` when Pi aborted the run |
| `session_shutdown` for `quit` | `SessionEnd` |

- The hook applies the events to a work ledger of kind Pi, so the attention
  state of the panel, and with it the drain, sees an open turn. Pi panels never
  continue their work after a restart: the ledger has no handoff.
- When the hook gives the notice text, the extension sends it with
  `pi.sendMessage` and `deliverAs: "steer"`. Pi adds the message before its
  next model request (verified with Pi 1.8.0). An idle session keeps the
  message for its next turn and does not start a turn.
- A Pi panel with a custom command does not get the extension, because Horizon
  cannot know that the command takes `-e`. Such a panel keeps the screen
  detection of its working line and gets no notice.

#### 2.2 Codex panels

Codex has no flag that loads hooks for one launch, and it runs a hook of its
user hooks file `<codex home>/hooks.json` only when its `config.toml` trusts
it. While a Horizon of this user runs, Horizon adds one group with its own
handler to each of these events in the hooks file: `SessionStart`,
`UserPromptSubmit`, `PreToolUse`, `PermissionRequest`, `PostToolUse`, `Stop`,
`Interrupt` and `SessionEnd`. It adds a `[hooks.state]` entry with the trust
hash of that handler for each group. Each Codex panel gets the same panel
environment as a Claude Code panel (`HORIZON_WORK_*`, kind `codex`), and a
work ledger of kind Codex. The handler is:

```sh
[ "${HORIZON_WORK_KIND:-}" = codex ] && [ -x "${HORIZON_WORK_EXECUTABLE:-}" ] && exec "$HORIZON_WORK_EXECUTABLE" --agent-work-hook; cat >/dev/null
```

- Outside a Horizon Codex panel the handler reads its input and gives no
  output, which changes nothing in Codex.
- The hook input of Codex has the same fields as the input of Claude Code
  (`session_id`, `turn_id` as the prompt ID, `cwd`, `transcript_path`). A
  session without a rollout file has no transcript path; the folder of the
  session stands in for it. An event of a subagent names its `agent_id` and
  does not change the turn of the panel.
- The hook gives the notice at a `UserPromptSubmit` or `PostToolUse` event as
  `hookSpecificOutput.additionalContext`, the same as for Claude Code. Codex
  panels never continue their work after a restart. When a Codex panel has a
  ledger, the ledger has priority over the state in its terminal title.
- The trust key is `<hooks file>:<event label>:<group index>:0`, with the
  real path of the hooks file (on macOS, `/private/var/...` for `/var/...`).
  The trust hash is `sha256:` and the SHA-256 of the compact JSON with sorted
  keys of `{"event_name": <event label>, "hooks": [{"async": false,
  "command": ..., "timeout": <timeout>, "type": "command"}]}` (verified with
  Codex 0.174). The timeout is 10 seconds, and 3 seconds for `Interrupt` and
  `SessionEnd`, which is the limit of Codex for these events.
- Horizon changes only its own groups and trust entries. It keeps every other
  byte of `hooks.json` and, through `toml_edit`, of `config.toml`. It writes
  both files atomically under its own lock `<codex home>/.horizon-hooks.lock`,
  the trust first. It refuses a symlink, a file that is not a regular file,
  invalid JSON or TOML, and a `hooks` value or `[hooks.state]` that is not an
  object or a table. It writes nothing when another program changed a file
  during the edit.
- Each Horizon of the user holds a lease in
  `<codex home>/.horizon-leases/codex-hooks/`. The last Horizon that exits
  removes each Horizon group that is the last group of its event, and the
  trust entries of the removed groups, unless a holder keeps agent programs of
  that Horizon running. A Horizon group that another group follows stays with
  its trust, because its removal would move the trust keys of the groups
  after it. The next Horizon uses that group again. A file that holds only
  an empty object or nothing after the removal is deleted.
  `HORIZON_AGENT_INTEGRATIONS=off` writes and removes nothing.

#### 2.3 Agy panels

Agy (Google Antigravity CLI) has no flag that loads hooks for one launch. It
reads named hook sets from its user hooks file `~/.gemini/config/hooks.json`.
Horizon writes its own set with the name `horizon` into that file while a
Horizon of this user runs. Each Agy panel gets the same panel environment as a
Claude Code panel (`HORIZON_WORK_*`, kind `agy`), and a work ledger of kind
Agy.

The set runs one command for `SessionStart`, `PreInvocation` and `Stop`:

```sh
[ "${HORIZON_WORK_KIND:-}" = agy ] && [ -x "${HORIZON_WORK_EXECUTABLE:-}" ] && exec "$HORIZON_WORK_EXECUTABLE" --agent-work-hook; cat >/dev/null; echo '{}'
```

Outside a Horizon Agy panel the command reads its input and gives `{}`, which
changes nothing in Agy. In a panel the hook reads the camelCase input of Agy.
Agy gives no turn ID, so the ledger of the panel decides:

| Agy event | Ledger event |
|---|---|
| `SessionStart` | `SessionStart` (`startup`; `clear` for a new conversation in the same panel) |
| `PreInvocation` with no open turn | `UserPromptSubmit` with the prompt ID `agy-<time>` |
| `PreInvocation` in an open turn | none |
| `Stop` in an open turn | `Stop` (with `background_tasks = 1` when `fullyIdle` is `false`, so the panel enters `Background` instead of `Done` while subagents or background tasks run); `Interrupt` for `USER_CANCELED`; `StopFailure` for `ERROR` |

- A subagent can send its own `SessionStart`. If the panel follows that
  conversation, its `Stop` can show the main task as complete too early.
  Compare `rootConversationId` with `conversationId` before each event.
  Ignore a different or invalid root, even before the first panel event.
  Such a call cannot take a message or the restart notice. Older hooks
  without this field keep the session ID check and the `SessionStart` rule.
- A new root can start a different conversation in the same panel.
  A root `PreInvocation` can repair an old binding to its own subagent.
  Require a complete chain to that root in the local conversation index.
  Check at most 16 parents. If the index is missing or busy, keep the binding.
  Check the old ID again under the work store lock.
- A final normal `Stop` with `fullyIdle: true` from the same conversation
  clears the background count even without a new model call.
- The hook gives the notice at a `PreInvocation`, before the next model call,
  as `{"injectSteps":[{"systemMessage":{"systemMessage":"<notice>"}}]}`. Each
  conversation gets each notice one time. Agy panels never continue their work
  after a restart.
- Horizon changes only the `horizon` member of the file. It keeps every other
  byte, so the sets of other tools, their order and their format stay. It
  writes the file atomically under the Agy configuration lock of the MCP
  registration (`.mcp-config.lock`). It refuses a symlink, a file that is not
  a regular file, a file that is not a JSON object and a file that names
  `horizon` two times, and it writes nothing when another program changed the
  file during the edit.
- Each Horizon of the user holds a lease in
  `~/.gemini/config/.horizon-leases/agy-hooks/`. The last Horizon that exits
  removes the `horizon` member, unless a holder keeps agent programs of that
  Horizon running. It removes the file when the file then holds only an empty
  object. `HORIZON_AGENT_INTEGRATIONS=off` writes and removes nothing.
- Agy runs hooks before each model call and fails open: a hook that fails or
  times out (10 seconds) does not stop Agy.

#### 2.4 Grok panels

Grok (the Grok Build CLI) has no flag that loads hooks for one launch. It reads
each JSON file in the folder `hooks` of its home (`$GROK_HOME`, or `~/.grok`).
Horizon writes its own file `hooks/horizon.json` while a Horizon of this user
runs. Each Grok panel gets the same panel environment as a Claude Code panel
(`HORIZON_WORK_*`, kind `grok`), and a work ledger of kind Grok. Grok draws on
the alternate screen, so these events are the only source of its turn state.

The file runs one command for each event of the table. Outside a Horizon Grok
panel the command reads its input and gives no answer, which changes nothing in
Grok. In a panel the hook reads the camelCase input of Grok:

| Grok event | Ledger event |
|---|---|
| `SessionStart` | `SessionStart` (`startup`) |
| `UserPromptSubmit` | `UserPromptSubmit` with the `promptId` of Grok |
| `PreToolUse`, `PostToolUse`, `PostToolUseFailure` | the same event, for the last turn of the ledger |
| `Notification` with `permission_prompt` | `Notification`, which blocks the open turn until its tool ends |
| `Notification` with `idle_prompt` | `Stop`, if the turn is still open |
| `Stop` with a `promptId` | `Stop`, with the number of tasks that run on |
| `Stop` without a `promptId` (the session ends) | `Interrupt`, if the turn is still open |
| `StopCancelled` | `Interrupt` |
| `StopFailure`, `SessionEnd` | the same event |

- A late report of an old turn has another `promptId` than the open turn, so
  the ledger drops it. Grok sends such a report when the person stops a turn and
  sends a message at once.
- The tool `ask_user_question` blocks the turn as a question.
- An event with `subagentType` comes from a subagent and changes nothing. A new
  session changes the ledger only while no turn is open, so a `grok` command
  that the agent runs does not take the panel.
- The hook gives the notice at a `PostToolUse`. Grok drops the context that a
  hook gives for a prompt. Grok panels never continue their work after a
  restart.
- Grok starts its hooks only after the person trusts the folder. Before that, a
  panel has no event, and Horizon uses the terminal screen.
- Horizon refuses a symlink and a file with this name that does not have the
  hook command of Horizon. It writes the file atomically.
- Each Horizon of the user holds a lease in `.horizon-leases/grok-hooks/` of the
  Grok home. The last Horizon that exits removes the file, unless a holder keeps
  agent programs of that Horizon running.
  `HORIZON_AGENT_INTEGRATIONS=off` writes and removes nothing.
- Grok fails open: a hook that fails or times out (5 seconds) does not stop
  Grok.

#### Panel ownership across agents

Each program reports turns through its own adapter. Agy identifies the main
conversation with `rootConversationId`. Grok marks child calls with
`subagentType`. Codex filters child calls by `agent_id`. Claude Code uses
`agent_id` to protect message delivery but can report a permission request
from a child in the open turn. Pi reports the panel session ID and prompt
ID from its extension. These rules keep the status of the panel and message
delivery with the main task.

### 3. The drain state

`RestartDrain` is the state that the control socket of a home and the home
loop share. The home loop gives the number of working agent panels on each
pass with `RestartDrain::observe`, as local panel IDs. The drain ends when no
agent panel works for `DRAIN_SETTLE` (5 seconds) or when the deadline passes.
`observe` gives the `RestartCause` one time. After that, the drain refuses a
new request and a cancel.

### 4. The wake list

The drain keeps the IDs of the agent panels that worked at some pass, at most
`MAX_WAKE_PANELS` (256) valid panel IDs. Before the restart, the home writes
them as a `WakeList` to `<horizon_root>/restart-drain/wake.json`, with the same
file rules as the notice. `NoticeStore::take_wake` reads the list and removes
it, so only one start uses it. A list that is older than `WAKE_MAX_AGE`
(30 minutes) is not used. The start then types `WAKE_PROMPT` into each of
those panels whose program ran on in its holder through the restart
(`features.keep_agents_through_restart`), when its agent is idle or done, so
the agent continues its task without a person. `Terminal::kept_through_restart`
tells that a restored panel attached to its holder again. When the deadline
ends the drain, the list also names the panels that still work
(`still_working`). Their kept programs continue that work, so they get no
prompt. The state of a kept program is not known again until its agent
reports it, so this list, and not the state after the start, makes the
decision. A kept panel that works, or works again on its own, gets no prompt. A program that the
restart ended and Horizon started again gets no typed prompt.

A relaunched Claude Code panel of the list gets `WAKE_PROMPT` as the seed of
its resumed session instead (`WorkLaunch::start_after_restart`). The seed has
the rules of a resume brief: the panel has **Continue work after restart** on,
the computer is Linux, the panel uses the default command, its work hooks
attach, it has a session ID, and the restore budget has a place. The seed
applies only when no resume brief and no question to the person apply, so the
brief of an interrupted turn wins. A panel in `still_working` can get the seed,
because the restart ended its program. Without the opt-in, a relaunched panel
gets no wake. Each panel of the list can take the seed one time, in the first
180 seconds after the start. The home takes the wake list before it restores
the session, because the restore can start the relaunched panels at once.

### 5. Away devices see the pending restart

While a notice is pending, the home puts its deadline and reason in the
`PendingRestart` of its node publish. The field is new and optional, so an
older hub or away device skips it. Protocol validation drops a value with a
zero deadline and makes the reason one line of at most `MAX_RESTART_REASON_CHARS`
(200) characters. The home changes its catalog when the notice ID changes, so a
new request, a cancel and the restart each make a new publish. An away device
shows the value only for an online home, so a home that went down for the
restart shows as offline, not as a restart in the past.

### 6. Restored sessions get a restart text

When Horizon starts a Claude Code or Codex panel again after a restore,
the old process is gone. A job can stop or lose its channel for notifications.
An independent job can still run. The new process needs this information.

- During a restore (`WorkLaunch::start` or `WorkLaunch::start_after_restart`
  with `is_restore`), Horizon checks whether the panel is Claude Code or Codex,
  has a session ID to resume, and has an attached work owner. If all three hold,
  Horizon sets `HORIZON_WORK_RESTORED_SESSION` to that session ID in the panel
  environment.
- This mark does not depend on **Continue work after restart**. On Unix,
  `WorkLaunch::is_observed` and `WorkLaunch::attach` attach hooks for every
  Claude Code and Codex panel while agent integrations are on, unless
  `continues_work` is on and the launch has no owned executable.
- On `SessionStart` with `source == "resume"` and a `session_id` equal to
  `HORIZON_WORK_RESTORED_SESSION`, the work hook atomically claims
  `<horizon_root>/agent-work/health/<panel>/<owner>.restored` with `create_new`
  and gives `RESTART_CONTEXT` in `hookSpecificOutput.additionalContext`.
- `additionalContext` adds the text to the session context and starts no turn.
  An idle session gets the context and stays idle until a new request arrives.
- If a resume brief also applies to that `SessionStart`, the hook gives both in
  one `additionalContext`: the resume brief first, then a blank line, then
  `RESTART_CONTEXT`.
- A failure to read or claim gives no output and never changes the work
  evidence. Each launch claims the text at most one time, so a later `/resume`
  in the same process gets nothing.
- A new panel, a program that stays in its holder and an automatic restart
  after an update get no restart text. The hook skips `startup`, `clear` and
  other session IDs.
- The [ADR for a manual panel restart](panel-restart-context.md) specifies
  when **Restart** uses this same hook. It does not use a drain or a wake list.
- Pi, Agy and Grok panels are out of scope for this mechanism, and their paths
  do not change.

## Consequences

- `horizon home restart` writes and removes the notice through the control
  socket of a running `horizon home`, and the windowless loop of the home
  restarts in place when the drain ends. See section 12 of
  [the Device Sync ADR](device-sync.md).
- A process of the same user can write a notice. Its reason then reaches the
  Claude Code sessions of the home as text.

## Verification

- `agy_subagent_start_never_takes_the_panel_or_its_messages` checks a child
  before the first turn and during work. The root keeps the transcript,
  receives the notice once and can finish from `Background` or change sessions.
- `only_a_verified_root_call_can_recover_a_child_binding` and
  `agy_recovers_only_a_proven_descendant_of_the_root` check the repair.
  A different root, a later session change and a busy index prevent it.

- Run `cargo nextest run -p horizon-core restart_drain` and
  `cargo nextest run -p horizon-ui agent_work_hook`.
- `agent_work_hook::agy::tests::stop_with_background_work_keeps_background_attention_until_fully_idle`
  checks the normal flow and the boundaries: an Agy `Stop` with
  `fullyIdle: false` moves the panel to `Background` rather than `Done`,
  subagent calls do not change the panel turn, the next `PreInvocation` returns
  the panel to `Working`, a final `Stop` with `fullyIdle: true` moves it to
  `Done`, and `USER_CANCELED`, `ERROR`, or a non-boolean `fullyIdle` value set
  no background count.
- Follow [the restart notice procedure](../testing/procedures/restart-notice-hook.md)
  for end-to-end checks on a home (`NOTICE-01` to `NOTICE-06`).
