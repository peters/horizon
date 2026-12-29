---
procedure: agent-attention
feature: Agent attention states, sidebar badges, Mark as unread, and jump shortcut
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Agent attention test procedure

## 1. Purpose

This procedure proves that Horizon shows `Needs you`, `Done`, `Working`, and
`Background` on agent panel rows and workspace rows in the sidebar. It also
proves that `Ctrl+Shift+G` jumps to the agent panel that has waited longest,
that a look clears `Done`, that **Mark as unread** marks an idle agent panel,
and that these marks stay after a restart.

## 2. Applicability

- Candidate: a Linux source build or release build with agent attention.
- Platforms: Linux on an isolated desktop. Automated unit tests cover the shared
  Unix logic for Linux and macOS.
- This procedure does not test: paid cloud providers or real model API keys. All
  steps use synthetic stand-in scripts.

## 3. Safety

> **CAUTION:** USE ONLY SYNTHETIC CONTENT AND GENERIC WORKSPACE NAMES. Evidence
> from this run can appear in a public pull request.

## 4. Equipment and preconditions

- A frozen candidate and its SHA-256.
- An isolated desktop with `Xvfb`, `openbox`, `xdotool`, `import`, and `ffmpeg`,
  or the fixture `scripts/device-smoke/serve.py` with `--native-view`.
- A private home and a synthetic configuration file with two workspaces:
  - `Alpha`: one stand-in `Claude` panel that emits lifecycle events through
    `<candidate> --agent-work-hook`, and one stand-in `Codex` panel that writes
    terminal state titles.
  - `Beta`: one `Shell` panel.

## 5. Setup

1. Freeze the candidate in a task-owned directory and record its SHA-256.

   Result: The hash of the frozen candidate is recorded for the run.

2. Start the isolated desktop and start the candidate with the private home, the
   synthetic configuration, and `--ephemeral`.

   Result: The candidate window opens with the 210 px sidebar on the left. Both
   `Alpha` and `Beta` appear under `WORKSPACES`.

3. Make sure the panel rows of `Alpha` are open beneath its workspace row (if
   `Alpha` is folded, click its fold chevron `>`).

   Result: The panel rows of `Alpha` open beneath its workspace row. Both agent
   rows are idle and show no state word.

## 6. Tasks

### 6.1 A1 — Working, Needs you, and Done from lifecycle hooks

1. Click `Beta` so the `Claude` panel in `Alpha` does not hold keyboard focus.

   Result: `Beta` becomes the active workspace.

2. Send a `UserPromptSubmit` hook event for the `Claude` panel.

   Result: Within one second, the `Claude` panel row shows **Working** in green
   with a green turning ring and center dot. The `Alpha` workspace row shows the
   green ring and `1` before its panel count.

3. Send a `PermissionRequest` hook event for the same turn.

   Result: The `Claude` panel row shows **Needs you** in yellow with a yellow
   `!` circle and a yellow-tinted card. The `Alpha` workspace row shows the
   yellow `!` circle and `1`.

4. Click the `Claude` panel row in the sidebar.

   Result: Keyboard focus moves to the `Claude` panel, and **Needs you** stays
   visible because the question is still open.

5. Click `Beta`, send `PostToolUse` for that tool ID, and then send `Stop` for
   the turn.

   Result: The `Claude` panel row changes to **Working**, and then to **Done**
   in the accent color with an accent check circle. The `Alpha` workspace row
   shows the accent check circle and `1`.

6. Send `UserPromptSubmit`, then `PreToolUse` with tool name `Bash` and a tool
   ID, then `PermissionRequest` with tool name `Bash` and no tool ID.

   Result: The `Claude` panel row shows **Needs you**.

7. Send `PostToolUse` with tool name `Bash` and the tool ID of step 6.

   Result: The `Claude` panel row changes to **Working**. It does not stay at
   **Needs you** until the turn ends.

### 6.2 A2 — Background work and failed turns

1. Send `UserPromptSubmit` and then `Stop` with `background_tasks` set to `2` on
   the `Claude` panel while `Beta` holds focus.

   Result: The `Claude` panel row shows **Background** with a static muted green
   ring and center dot. `Alpha` shows the muted green ring and `1`.

2. Click `Beta`. Send `UserPromptSubmit` and then `Stop` on the `Claude` panel
   for the same turn. In the `Stop` event, set `background_tasks` to this list.
   This is the payload that Claude Code sends for a teammate agent that
   answered and waits for messages:

   ```json
   [{"id": "tjak17tad", "type": "teammate", "status": "running", "description": "Wait for orders"}]
   ```

   Result: The turn ends, and the `Claude` panel row shows **Done**, not
   **Background**.

3. Send `UserPromptSubmit` and then `Stop` again. In this `Stop` event, set
   `background_tasks` to a list with the same teammate entry and one shell
   entry:

   ```json
   [{"id": "tjak17tad", "type": "teammate", "status": "running", "description": "Wait for orders"}, {"id": "bsm0pxqsj", "type": "shell", "status": "running", "description": "Sleep", "command": "sleep 40"}]
   ```

   Result: The `Claude` panel row shows **Background**, because the shell
   entry counts.

4. Send `UserPromptSubmit` and then `Stop` with only the teammate list of
   step 2. Then click the `Claude` panel row in the sidebar.

   Result: The `Claude` panel row changes to **Idle**, not **Background**.

   NOTE: Claude Code reports an idle teammate and a working teammate in the
   same way. Thus a teammate that still works after the turn of the lead ends
   also shows **Done** or **Idle**, until it answers and the lead starts a new
   turn. This is the expected limit.

5. Send `UserPromptSubmit` and then `StopFailure` on the `Claude` panel while
   `Beta` holds focus.

   Result: The `Claude` panel row shows **Needs you**. The panel has no
   reply bar. The row does not say that the agent waits for an answer.

6. Click the `Claude` panel row in the sidebar.

   Result: Focus moves to the `Claude` panel, and **Needs you** clears because a
   failed turn has no open question.

7. Keep focus on the `Claude` panel in `Alpha`. Send `UserPromptSubmit` and
   `PreToolUse` with tool name `AskUserQuestion` and a tool ID. Then send
   `PostToolUseFailure` with the same tool ID and `is_interrupt` set to `true`.

   Result: The `Claude` panel row and title bar show **Needs you**, and then
   clear to **Idle** when `PostToolUseFailure` arrives.

8. Keep focus on the `Claude` panel in `Alpha`. Send `UserPromptSubmit` and
   `PreToolUse` with tool name `Bash` and a tool ID. Then send
   `PostToolUseFailure` with the same tool ID and `is_interrupt` set to `true`.

   Result: The `Claude` panel row and title bar show **Working**, and then clear
   to **Idle** when `PostToolUseFailure` arrives.

   NOTE: Claude Code 2.1.340 sends no hook after `Esc`. Steps 9 to 18 test
   the terminal-state reconciliation, which is the path that clears the badge
   with that version. In these steps, the stand-in `Claude` panel writes the
   recorded screens from `crates/horizon-conversation/tests/fixtures/terminal/`
   and OSC terminal titles to its terminal.

9. Click `Beta`. Send `UserPromptSubmit` and `PreToolUse` with tool name
   `AskUserQuestion` and a tool ID. Make the stand-in write the screen
   `claude-question-ask-open.txt` and the idle title `\u{2733} Ready status check`.
   Wait one second so the background reader sees the open question card. Then
   make the stand-in write the declined-question screen and return to the idle
   prompt. Send no hook.

   Result: The `Claude` panel row shows **Needs you** while the question card
   shows. Within two seconds after the idle prompt shows, the row clears while
   `Beta` stays active and shows no state word. It does not show **Done**.

10. Send `UserPromptSubmit` and `PreToolUse` with tool name `AskUserQuestion`
    and a tool ID. Do not write a question screen. Keep the idle prompt on the
    screen for ten seconds.

    Result: The `Claude` panel row shows **Needs you** for the full ten
    seconds, because the reader did not see that prompt open.

11. Send `PostToolUse` for that tool ID and then `Stop`. Then send
    `UserPromptSubmit` and an `Elicitation` event. Keep the idle prompt on the
    screen for ten seconds.

    Result: The row shows **Done** after `Stop`. After the `Elicitation` event
    it shows **Needs you** for the full ten seconds.

12. Send `ElicitationResult` and then `Stop`. Then send `UserPromptSubmit` and
    `PreToolUse` with tool name `Bash` and a tool ID. Make the stand-in write a
    spinning title (`\u{25D0} Ready status check`) and a running `Bash` row, and
    then write the recorded interrupted tool row
    (`  ⎿  Interrupted · What should Claude do instead?`), return to the idle
    prompt, and set the idle title (`\u{2733} Ready status check`). Send no
    hook. Repeat once with `Claude` focused and once with `Beta` active.

    Result: The row shows **Working** while the tool runs. Within two seconds
    after the interrupted row and idle title appear, the row clears and shows
    no state word in both focused and other-workspace runs.

13. Send `UserPromptSubmit` for a plain prose answer with no tool call. Make
    the stand-in write a spinning title (`\u{25D0} Ready status check`), show
    the initial thinking line, and then stream plain prose lines from
    `claude-plain-turn1.txt` with the bottom `❯` prompt visible and no working
    line for ten seconds. Then send `Stop`. Repeat once with `Claude` focused
    and once with `Beta` active.

    Result: The `Claude` panel row and title bar keep **Working** for the full
    ten seconds while prose streams with the prompt visible, and transition to
    **Done** (when `Beta` is active) or **Idle** (when `Claude` is focused)
    only after `Stop` arrives.

14. Send `UserPromptSubmit` and `PreToolUse` with tool name `Bash` and a tool
    ID. Do not write an interrupt marker. Keep the idle prompt on the screen
    for ten seconds.

    Result: The row shows **Working** for the full ten seconds, because no
    positive interrupt marker appeared for this turn.

15. Do step 12 again, but send `Stop` for the turn one second after the row
    clears.

    Result: The row clears, and then shows **Done** with the accent check
    circle. **Done** stays until the operator clicks the `Claude` panel row.

16. Send `UserPromptSubmit` and then `Stop` for one turn. Make the stand-in
    write the idle title (`\u{2733} Ready status check`) and then a spinning
    title (`\u{25D0} Ready status check`). Send `UserPromptSubmit` for a new
    turn. Click the terminal of the `Claude` panel and press `Esc` one time. In
    the two seconds after the key, make the stand-in write the idle title. Keep
    the idle prompt on the screen. Send no hook. Repeat one time with `Esc` from
    a paired away device.

    Result: The row shows **Working** for three seconds after the idle title.
    In the five seconds after the idle title, the row clears and shows no state
    word on each device.

17. After step 16, make the stand-in write the two spinning titles
    `\u{25D0} Ready status check` and `\u{25D1} Ready status check` in turn, one
    each second, for five seconds. Then make it write the idle title.

    Result: The row shows **Working** from the second spinning title. In the
    five seconds after the idle title, the row clears.

18. Do step 16 again, but do not press `Esc`. Then do step 16 again with
    `background_tasks` set to `1` in the `Stop` event. Wait ten seconds each
    time.

    Result: The row shows **Working** for the full ten seconds each time.

   NOTE: When no closing hook arrives, terminal-state reconciliation clears
   **Needs you** only for a recorded question tool or permission request after
   the reader saw that exact prompt open, saw the settled idle prompt with no
   working title spinner, and a fresh ledger read taken after that idle screen
   found no newer hook. It clears **Working** only when the reader positively
   sees a trailing structural interrupt marker for the current turn, the
   terminal title stops spinning, and a fresh ledger read finds no newer hook,
   or in the early stop of steps 16 to 18.
   It never clears by a timer alone, never changes what the operator has seen, and
   lets any hook that arrives later (**Done**, **Needs you**, **Background**,
   or **Working**) win with its own timestamp. An `Elicitation` form, an
   unrecognised prompt, a prompt that the reader did not see open, a streamed
   prose answer with no interrupt marker, or a **Working** turn with a quiet
   screen stays in its hooked state. Reconciliation keeps any recorded
   `background_tasks` count so a turn with background work shows
   **Background**.

### 6.3 A3 — Terminal title states on a Codex panel

1. Click `Beta`, and make the stand-in `Codex` panel write a plain ready title
   followed by `\u{280b} repo`.

   Result: The `Codex` panel row shows the steady label `repo` and the word
   **Working**.

2. Make the stand-in `Codex` panel write
   `[ ! ] Action Required | Run check | repo`.

   Result: The `Codex` panel row keeps the steady label `repo` and shows
   **Needs you**.

3. Make the stand-in `Codex` panel write the plain title `repo`, and wait one
   second.

   Result: After the 400 ms settle window, the `Codex` panel row shows **Done**.

### 6.4 A4 — Jump shortcut and quiet notice

1. Put the `Codex` panel in **Done** and the `Claude` panel in **Needs you**,
   then focus the `Shell` panel in `Beta`.

   Result: `Alpha` shows the yellow `!` circle with `1` and the accent check
   circle with `1`, and `Beta` is active.

2. Press `Ctrl+Shift+G`.

   Result: Horizon switches to `Alpha`, pans to the `Claude` panel (`Needs you`
   ranks ahead of `Done`), and gives it keyboard focus.

3. Press `Ctrl+Shift+G` a second time.

   Result: Horizon advances past the focused `Claude` panel to the `Codex`
   panel, and clears **Done** on the `Codex` panel.

4. Clear the open question on the `Claude` panel, click its row to clear its
   `Done` state, and press `Ctrl+Shift+G`.

   Result: Focus does not move, and the sidebar shows the quiet line
   **No agent needs you.** for four seconds.

5. Open Quick Nav with `Ctrl+Shift+K` and run **Next Agent That Needs You**.

   Result: The command runs the same jump action as `Ctrl+Shift+G`.

### 6.5 A5 — Mark as unread and theme check

1. Right-click an idle agent panel row in the sidebar and click
   **Mark as unread**.

   Result: The panel row shows **Done** with an accent check circle, and `Alpha`
   shows the accent check circle and `1`.

2. Click that panel row, then right-click the panel titlebar on the board and
   click **Mark as unread**.

   Result: The first click clears **Done** to an idle hollow ring, and the
   titlebar menu marks the panel **Done** again for more than one second even
   while the panel stays focused.

3. Open **Settings** and set **Theme** to **Light**.

   Result: The sidebar switches to the light surface.

4. Examine the `Needs you`, `Working`, `Background`, `Done`, and `Idle` panel
   rows and the `Alpha` count marks in **Light** theme.

   Result: Each state mark and word is distinct and readable on the light
   surface. Only `Needs you` has a tinted card, and only `Done` uses the accent
   color.

5. Set **Theme** back to **Dark** and close **Settings**.

   Result: The sidebar returns to the dark surface with all marks readable.

6. Close one agent panel from its row close button `×`.

   Result: The panel closes while the window stays responsive, and its work
   record file under `<private home>/.horizon/agent-work` is removed.

### 6.6 A6 — Session rollover on `/clear` and pending marker cleanup

1. Send `SessionStart` and `UserPromptSubmit` for session `s1` on the stand-in
   `Claude` panel in `Alpha`.

   Result: Each `<candidate> --agent-work-hook` call exits `0`, and the work
   record stores `s1`.

2. Send `SessionEnd` with `reason` set to `clear` for `s1`.

   Result: The hook call exits `0`, and the work record sets `deliberate_exit`
   to `true`.

3. Send `SessionStart` with `source` set to `clear` for session `s2` on the same
   panel.

   Result: The hook call exits `0`. The work record stores `s2`, keeps a
   `1`-byte health marker, and leaves no `.pending.` file in `agent-work/health`.

4. Send `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, and `Stop` for `s2`
   while `Beta` holds focus.

   Result: Every hook call exits `0`, the terminal prints no hook failure, and
   the `Claude` panel row moves from **Working** to **Done**.

5. Send malformed JSON to `<candidate> --agent-work-hook` for that panel.

   Result: The hook call exits `1` and truncates the launch health marker to `0`
   bytes.

6. Examine the panel directory under `<private home>/.horizon/agent-work/health`.

   Result: No `.pending.` file remains in the health directory.

#### A6a — A tool returns an inline picture

1. On a fresh stand-in Codex panel, send `UserPromptSubmit` followed by
   `PreToolUse` for `view_image`. Check that one tool is open. Return a
   `PostToolUse` event with the same session, turn and tool IDs and a
   `tool_response` array with one `input_image`. For `image_url` use
   `data:application/octet-stream;base64,` followed by a base64-encoded
   synthetic 2 MiB PNG.
2. Check that the hook exits 0, the tool count returns to zero and the panel
   stays **Working**. Verify that no image data or pending marker remains.
   Run a second small tool and then `Stop`. The panel reaches **Done**.
3. Repeat with fresh fixtures for each invalid case. Truncate the JSON,
   exceed 1 MiB in the other fields, or return an image over 20 MiB.
   Each call exits 1, invalidates the health marker and leaves no pending
   marker.

### 6.7 A7 — Live registry reconciliation, fast exit, and startup drift repair

1. Start the candidate with `--new-session` on the synthetic configuration.

   Result: The candidate opens a saved session with one stand-in `Claude` panel.

2. Make the stand-in `Claude` panel write `<private home>/.claude/sessions/<pid>.json`
   and a transcript for UUID `s3` with no hook call.

   Result: Within one second, the panel updates its session binding to `s3` from
   the live process registry.

3. Make the stand-in `Claude` panel write UUID `s4` to `<pid>.json` and its
   transcript.

   Result: The live process registry holds `s4` for that panel PID.

4. Close the candidate window immediately.

   Result: Shutdown reconciliation writes `s4` into `runtime_state.yaml` before
   the panel process stops.

5. Start the candidate again on the same state path.

   Result: The candidate starts the `Claude` panel with `--resume s4`.

6. Close the candidate window.

   Result: The candidate process stops, and `runtime_state.yaml` holds `s4`.

7. Write a newer `session_id` `s5` into
   `<private home>/.horizon/agent-work/<local_id>.json` and create `<s5>.jsonl`.

   Result: The work record holds `s5`, and `runtime_state.yaml` still holds `s4`.

8. Start the candidate again on the same state path.

   Result: Startup recovery updates `session_binding` and `resume` to `s5` and
   starts the panel with `--resume s5`.

### 6.8 A8: Codex automatic review and user approval

1. Click `Beta` so the `Codex` panel in `Alpha` does not hold focus.

   Result: `Beta` becomes the active workspace.

2. Start `Codex` in `Alpha` with automatic review (`--approve-for-me` or
   `approvals_reviewer = "auto_review"`).

   Result: The `Codex` panel opens and records `approvals_reviewer` as
   `auto_review` in its rollout file.

3. Make the `Codex` panel run a command that needs escalation.

   Result: The `Codex` panel row stays **Working**. It does not show
   **Needs you** and shows no **Approve agent action?** bar.

4. Start a `Codex` session in `Alpha` with `approvals_reviewer = "user"`.

   Result: The `Codex` panel opens and records `approvals_reviewer` as `user`
   in its rollout file.

5. Make the `Codex` panel run a command that needs escalation.

   Result: The `Codex` panel row shows **Needs you** and shows the
   **Approve agent action?** bar.

6. Click **Allow** on the prompt bar.

   Result: The prompt bar closes and the `Codex` panel row returns to
   **Working**.

### 6.9 A9: Codex interrupt on denied prompt and Claude sub-agent after Stop

1. Click `Beta` so the `Codex` panel in `Alpha` does not hold focus.

   Result: `Beta` becomes the active workspace.

2. Start a `Codex` command that needs user approval on the `Codex` panel.

   Result: The `Codex` panel row shows **Needs you**.

3. Press `3` on the `Codex` panel to deny the permission prompt.

   Result: After `Interrupt`, the work record shows `interrupted` and
   `turn_closed` with no open blockers, and the row shows **Done** or **Idle**,
   not **Needs you**.

4. Start a second `Codex` command that needs user approval.

   Result: The `Codex` panel row shows **Needs you**.

5. Press `Esc` on the `Codex` panel to deny the permission prompt.

   Result: After `Interrupt`, the work record shows `interrupted` and
   `turn_closed` with no open blockers, and **Needs you** clears.

6. Start a `Codex` turn that calls `request_user_input`.

   Result: The `Codex` panel row shows **Needs you**.

7. Press `Esc` on the `Codex` panel to decline the question.

   Result: After `Interrupt`, the work record shows `interrupted` and
   `turn_closed` with no open blockers, and **Needs you** clears.

8. Allow one `Codex` permission prompt.

   Result: The work record moves from `blocked` to `working` to `finished`, and
   the row moves from **Needs you** to **Working** to **Done** or **Idle**.

9. Start two parallel `Codex` permission prompts.

   Result: The work record holds two open blockers, and the row shows
   **Needs you**.

10. Allow both prompts on the `Codex` panel.

    Result: The work record moves from `blocked` to `working` to `finished`,
    and the row shows **Done** or **Idle**.

11. Click `Beta`.

    Result: `Beta` becomes the active workspace.

12. Start a `Claude` turn whose background sub-agent runs a tool after main
    `Stop`.

    Result: After main `Stop`, the work record shows `finished` with
    `stop_review` set to `clear`, and the row shows **Background**. After the
    sub-agent tool hook runs, `stop_review` stays `clear`. When the sub-agent
    ends and wakes the main turn, the row changes to **Done**.

### 6.10 A10: Codex `/new` session rollover, quiet refusal, and restart

1. Start the candidate with `--new-session` on a workspace `Alpha` with one
   `Codex` panel and a workspace `Beta` with one `Shell` panel. Send one turn
   on the `Codex` panel and click `Beta`.

   Result: Every hook call exits `0`, the work record stores session `s1` with
   `finished`, and the `Codex` panel row moves from **Working** to **Done**.

2. Click the `Codex` panel in `Alpha`, run `/new`, and send two turns while
   `Beta` holds focus during each reply.

   Result: `SessionStart` with `source` set to `startup`, `UserPromptSubmit`,
   and `Stop` for session `s2` all exit `0` with no output. The `Codex`
   terminal prints no `Hook failed` lines. The work record stores `s2` with
   `generation` incremented and keeps a `1`-byte health marker. The `Codex`
   panel row moves from **Working** to **Done** on each turn.

3. Close the candidate window normally and start the candidate again on the
   same saved session.

   Result: The candidate launches `Codex` with `resume` for `s2`, not `s1`, and
   the resumed panel continues the second conversation.

4. Start a turn on the `Codex` panel, press `Esc` to interrupt it, run `/new`,
   and send a prompt while `Beta` holds focus.

   Result: `Interrupt` closes the turn as `interrupted`. After `/new`, every
   hook exits `0`, the work record adopts the new session, and the `Codex`
   panel row moves from **Working** to **Done**.

5. With an open `working` turn on session `s1` in the work record, run `/new`
   and send a prompt on session `s2`.

   Result: Each hook of `s2` exits `0` with empty stdout and empty stderr, and
   prints no `Hook failed` line. The work record keeps `s1` and `working`, and
   truncates the launch health marker to `0` bytes.

6. In the `Shell` panel of `Beta`, start an unrelated `Codex` command by hand.

   Result: The shell has no `HORIZON_WORK_*` variables, zero hook calls reach
   the `Alpha` `Codex` panel, and the work record of `Alpha` does not change.

7. On the `Alpha` `Codex` panel, run a turn whose tool command invokes a nested
   `Codex` process while the parent turn is open.

   Result: The nested process hooks exit `0` with no output, the work record
   stays on the parent session during the open turn, and the parent turn closes
   as `finished`.

8. On the `Alpha` `Codex` panel, run a turn whose tool starts a detached nested
   `codex exec` process that runs after the parent turn ends. Wait until the
   nested process exits, then close and start the candidate again before any
   new prompt.

   Result: Every hook of the nested `codex exec` exits `0` with no output. The
   work record stays on the parent session with `generation` unchanged, the
   launch health marker truncates to `0` bytes, and the saved binding and
   `PanelResume::Session` stay on the parent session. After restart, the
   candidate launches `Codex` with `resume` for the parent session, not the
   nested session.

9. Click the `Codex` panel in `Alpha`, run `/new`, send no prompt, and close
   and start the candidate again on the same saved session.

   Result: Codex runs no `SessionStart` hook before the first prompt of the new
   thread. The saved binding stays on the previous session, and after restart
   the candidate launches `Codex` with `resume` for that previous session.

10. On a `Claude` panel in `Alpha`, run one turn, run `/clear`, run a second
    turn, run `/compact`, and restart the candidate on the saved session.

    Result: Every hook call exits `0`, `/clear` moves the work record to the
    new session as in 6.6, the row moves from **Working** to **Done**, and
    restart resumes the post-`/clear` session.

### 6.11 A11: Claude Code queued prompt after interrupt and normal hand-over

1. Start the candidate with `--new-session` on a workspace `Alpha` with one
   `Claude` panel and a workspace `Beta` with one `Shell` panel. Start a
   `Claude` turn that runs a long `Bash` command such as `sleep 12`.

   Result: The work record shows `working` on `p1` with one open tool call, and
   the `Claude` panel row and title bar show **Working**.

2. While `sleep 12` runs, queue a short follow-up prompt in the `Claude` panel,
   press `Esc`, and click `Beta`.

   Result: The queued `UserPromptSubmit` keeps the open tool call and sets
   `queued_prompt`. After `Esc`, the queued turn runs without a second
   `UserPromptSubmit` and finishes with `Stop` on a new `prompt_id` `p2`. The
   panel shows **Working** while the queued turn runs and changes to **Done**
   after `Stop` on `p2`. The work record shows `finished` on `p2` with
   `queued_prompt` set to `false` and zero open tools.

3. Click the `Claude` panel in `Alpha`, start a turn that streams long prose
   with no tool calls, queue a short follow-up prompt while text streams, press
   `Esc`, and click `Beta`.

   Result: The panel stays **Working** while the queued turn runs and changes
   to **Done** when `Stop` arrives on the new `prompt_id`. The work record
   shows `finished` on the new `prompt_id`.

4. Click the `Claude` panel in `Alpha`, start a turn that runs `sleep 5`, queue
   one short follow-up prompt while `sleep 5` runs, do not press `Esc`, and
   click `Beta`.

   Result: The queued `UserPromptSubmit` keeps the open tool call. When
   `sleep 5` ends, `PostToolUse` and `Stop` arrive on the same `prompt_id`, the
   work record shows `finished` with `queued_prompt` set to `false`, and the
   row shows **Done**.

5. Click the `Claude` panel in `Alpha`, start a turn that runs `sleep 12`,
   queue two short follow-up prompts while `sleep 12` runs, press `Esc`, and
   click `Beta`.

   Result: Both queued `UserPromptSubmit` events keep the turn in **Working**
   with `queued_prompt` set to `true`. After `Esc`, the combined queued reply
   closes with `Stop` on a new `prompt_id`, the work record shows `finished`,
   and the row shows **Done**.

6. On a `Claude` panel with default permission prompts, start a turn that runs
   `sleep 12`, queue a follow-up prompt that runs a `Bash` command needing
   approval, and press `Esc`.

   Result: The queued turn emits `PreToolUse` and `PermissionRequest` on the
   new `prompt_id`. `PreToolUse` adopts the new `prompt_id` and clears the
   abandoned `sleep 12` tool call. `PermissionRequest` correlates with the new
   tool call, the work record shows `blocked` on the new `prompt_id`, and the
   panel row and title bar show **Needs you**.

7. Allow the permission prompt in the `Claude` panel and click `Beta`.

   Result: `PostToolUse` on the new `prompt_id` moves the work record back to
   `working` and the panel to **Working**. `Stop` on the new `prompt_id` moves
   the work record to `finished` and the panel to **Done**.

### 6.12 A12: Claude Code turn from another session after Stop

1. Start the candidate with `--new-session` on a workspace `Alpha` with one
   `Claude` panel and a workspace `Beta` with one `Shell` panel. In a second
   `Claude` session outside the candidate, join the same team as the `Claude`
   panel.

   Result: Both sessions show in the team.

2. Start a short `Claude` turn in the panel, let it end, and click `Beta`.

   Result: After `Stop`, the work record shows `finished` and the row shows
   **Done**.

3. From the second session, send the panel a message that asks it to run
   `sleep 30` in `Bash`.

   Result: The turn starts with no `UserPromptSubmit` on the prompt ID of the
   turn before it. After the `PreToolUse` of the main agent, the work record
   keeps `finished` with `stop_review` set to `possible_continuation`, and the
   panel row, the title bar and the workspace row show **Working** with the
   time of the tool event.

4. Wait until the turn ends.

   Result: After `Stop`, `stop_review` is `clear`, and the row shows **Done**
   with the time of that `Stop`.

5. Repeat step 3 and press `Esc` in the panel while `sleep 30` runs.

   Result: After the interrupt, the row shows **Done** or **Idle**, not
   **Working**.

### 6.13 A13: Claude Code prompt that only a notification reports

1. Start the candidate on a workspace `Alpha` with one stand-in `Claude` panel
   and a workspace `Beta` with one `Shell` panel. Click `Beta`.

   Result: `Beta` is the active workspace.

2. Send `UserPromptSubmit`, then `PreToolUse` with tool name `Bash` and a tool
   ID, for the `Claude` panel.

   Result: The row shows **Working**.

3. Send `Notification` with `notification_type` set to `idle_prompt`.

   Result: The row keeps **Working**.

4. Send `Notification` with `notification_type` set to `permission_prompt`.

   Result: The row shows **Needs you**.

5. Send `PostToolUse` with the tool ID of step 2. Then send the notification of
   step 4 again.

   Result: The row shows **Working** after each event.

6. Do steps 2 and 4 again with `agent_needs_input`, and then send `Stop`.

   Result: The row shows **Needs you**, and then **Done**.

7. If a real `Claude` with auto mode is available and its check of actions is
   not available, start a turn that runs a `Bash` command. Do not press a key
   for 10 seconds.

   Result: The notice **Auto mode can't check actions in this session** shows,
   and the row shows **Needs you**.

8. Press `Enter`, wait until **No** and **Yes** show, and press `Esc`.

   Result: The row keeps **Needs you** while the prompt is open. After `Esc`
   the row shows **Idle** or **Done**.

### 6.14 A14: Agent marks after a restart

1. Start the candidate with the private home and `--new-session` on a workspace
   `Alpha` with two stand-in `Claude` panels and a workspace `Beta` with one
   `Shell` panel. Do not use `--ephemeral`. Click `Beta`.

   Result: `Beta` is the active workspace.

2. For the first `Claude` panel, send `SessionStart`, `UserPromptSubmit` and
   `Stop`. For the second `Claude` panel, do the same, but send its `Stop`
   before the `Stop` of the first panel. Then click the row of the second panel,
   click `Beta`, and use **Mark as unread** on that row.

   Result: Both rows show **Done**. The folder
   `<private home>/.horizon/agent-work/marks` holds one file for each panel.

3. Close the candidate window. Start the candidate again on the same private
   home without `--new-session`. Do not click an agent panel.

   Result: Both rows show **Done**. No desktop notification shows.

4. Press `Ctrl+Shift+G` two times, and then click `Beta`. Close the candidate and
   start it again.

   Result: The first key press goes to the second panel, because its turn ended
   first. The second key press goes to the first panel. After the start, both rows
   show no state word.

   NOTE: The sidebar shows no time. `Ctrl+Shift+G` goes to the oldest **Done**
   first, so its order shows that the times from before the restart are kept.

5. Send `UserPromptSubmit` for the first panel. Close the candidate. While it is
   closed, send `Stop` for that panel to `<candidate> --agent-work-hook` with
   the launch environment of the panel. Start the candidate again.

   Result: The row shows **Done**.

   NOTE: If the panel program stops with the candidate, the restart starts a new
   launch, and an open turn then shows no state word. Do this step only when the
   [panel holder](../../architecture/panel-holder.md) keeps the program.

6. Make the stand-in program of the first panel set the terminal title
   `Synthetic task`. Click `Beta`. Restart the panel from its menu, and send
   `SessionStart` with `source` set to `resume` for the same session.

   Result: The row keeps **Done** and the name `Synthetic task`.

7. Close the candidate. Write `{` to the mark file of the first panel. Start the
   candidate again.

   Result: The candidate starts. The first row shows no state word, and the work
   record of the panel did not change.

8. Close the first `Claude` panel from its row close button.

   Result: Its file in `agent-work/marks` is gone.

### 6.15 A15: Codex panels and the shared background process

Use the real Codex program, in a version whose `--help` text names
`--no-daemon`. A stand-in model is sufficient. Do this task with the candidate.
To see the fault, do steps 1 to 7 also with a build without this change. Use a
new private home for each build, in which no Codex process ran before.

A default `Codex` panel alone proves nothing. Horizon gives it `-c` options, and
Codex does not use the shared process with such an option. Thus two of the
panels in this task have their own command.

The order of the turns is important. The first turn must be in the second
`Linked` panel. A work record keeps the first Codex session that it gets. If the
first `Linked` panel has the first turn, its record refuses the session of the
second panel, and a build without this change does not show the fault.

The work record of a panel is `agent-work/<panel>.json` in the private state.
Before and after each turn, record the SHA-256 and the change time of the
record of each panel. Do not copy the content, because it contains the owner
value of the panel.

1. Make a `Codex` preset `Linked` with its own command: a link with the name
   `my-codex` to the Codex program. Give the preset no `-c` option.

   Result: The preset `Linked` is available.

2. Open one panel from `Linked` in `Alpha`. Do not send a turn. Wait 15 seconds,
   and then type this command in a terminal:

   ```bash
   ps -eo pid,sid,tty,args
   ```

   Result: The list has a Codex process with `app-server`. It has its own
   session, and its terminal is `?`. If there is no such process, stop this
   task. It then proves nothing.

3. Open two default `Codex` panels in the same folder in `Alpha`.

   Result with this change: The two Codex processes have the option
   `--no-daemon`.

   Result without this change: They do not have the option.

4. Send a turn of approximately 30 seconds in the first default panel only.
   Click `Beta`.

   Result with and without this change: Only that panel shows **Working**, and
   then **Done**. Only its work record changes.

5. Do step 4 again with the second default panel.

   Result with and without this change: Only that panel shows **Working**, and
   then **Done**. Only its work record changes.

6. Open a second panel from `Linked` in the same folder. Send a turn of
   approximately 30 seconds in this panel only. Click `Beta`.

   Result with this change: No work record changes. The first `Linked` panel
   shows no state word. The second `Linked` panel can show **Working** and
   **Done** from its screen.

   Result without this change: The work record of the first `Linked` panel
   changes. That panel shows **Working**, and then **Done**, but it had no turn.
   This is the fault.

7. Send one turn in the first `Linked` panel.

   Result with this change: No work record changes. A panel that uses the shared
   process has no hook reports.

   Result without this change: No work record changes, and the panel does not
   show **Working**. Its record keeps the session of the second `Linked` panel.

8. Do this step with the candidate only. Restart the Horizon home and keep the
   panels in their [panel holders](../../architecture/panel-holder.md). Do steps
   4 and 5 again.

   Result: The results are the same. The process IDs of the two default panels
   did not change.

> **CAUTION:** STOP ONLY THE SHARED PROCESS OF THE PRIVATE HOME. If you stop
> a different one, you can interrupt the conversations of a person.

9. Close the two `Linked` panels. In a terminal with the environment of the
   private home, type this command. Do this for each home.

   ```bash
   codex app-server daemon stop
   ```

   Result: The shared process of step 2 stops. The two default panels continue.

### 6.16 A16: Permission prompt that the person answers

1. Start the candidate on a workspace `Alpha` with one stand-in `Claude` panel
   and a workspace `Beta` with one `Shell` panel. Click `Beta`.

   Result: `Beta` is the active workspace.

2. Send `UserPromptSubmit`, `PreToolUse` with tool name `Bash` and a tool ID, and
   `PermissionRequest` with tool name `Bash`. Make the stand-in write the idle
   title `\u{2733} Ready status check` and the screen
   `crates/horizon-conversation/tests/fixtures/claude-2-1-355-command-60-columns.txt`.
   Keep them for ten seconds.

   Result: The row shows **Needs you** for the full ten seconds.

3. Click the `Claude` panel and press `1`. Then make the stand-in write a screen
   with a working row, and turn its title between `\u{25D0} Ready status check`
   and `\u{25D1} Ready status check` each second. Send no hook event.

   Result: Within two seconds the row shows **Working**. The badge of `Alpha`
   changes with it.

   The key is necessary, and the work must show less than two seconds after it.
   If not, Horizon keeps the prompt open.

4. Make the stand-in write the title and the screen of step 2 again. Send no hook
   event.

   Result: Within two seconds the row shows **Needs you**.

5. Do this sequence ten times, each time with a new tool ID. In five of the
   sequences, turn the title each 100 ms and not each second.

   1. Send `PreToolUse` and `PermissionRequest`. Write the title and the screen of
      step 2 immediately after them. Wait 2.5 seconds.
   2. Click the `Claude` panel, press `1`, and immediately move the panel fully out
      of the view. Make sure that less than one second is between the key and the
      next step. As an alternative, move the panel out of the view first, and press
      `1` on a paired away device.
   3. Write the screen and the title of step 3 for four seconds. Do not move the
      pointer in the window.
   4. Send `PostToolUse`.

   A panel that is fully out of the view gets no key from the keyboard of the
   computer.

   Result: In each sequence the row shows **Needs you** while the prompt is open,
   and **Working** within two seconds after the work shows.

6. Do step 2 again with a new tool ID, and press no key. For 60 seconds, make the
   stand-in write the screen of step 3 and, 30 ms later, the screen of step 2, each
   100 ms. During this time, move the pointer across the panel, turn the wheel over
   it, and click another window and then the title bar of the candidate.

   Result: The row shows **Needs you** for the full 60 seconds.

7. Do each of these cases with a new tool ID. Start each case with step 2, and end
   it with `PostToolUse`.

   | Input and output | Result |
   |---|---|
   | Press the arrow key down one time. Write the screens of step 6 for ten seconds, and then the screen of step 2. | The row can show **Working** for a short time. It shows **Needs you** within one second after the last screen. Record the number and the length of the changes. |
   | Press no key. Write the screen and the title of step 3 for ten seconds. | The row shows **Needs you** until `PostToolUse`. |
   | Press the arrow key down, wait three seconds, and do step 3. | The row shows **Working** within two seconds after the work shows. |
   | Press the arrow key down, wait three seconds, and write the screen and the title of step 3 for ten seconds. | The row shows **Needs you** until `PostToolUse`. |

8. Do step 2 with a new tool ID. Press no key. Make the stand-in write each of
   these screens for ten seconds, with the screen of step 2 between them:

   1. The screen
      `crates/horizon-ui/src/app/attention/prompt_wake_tests/screens/transcript-view.txt`.
   2. The screen `smallest-menu.txt` from the same folder.
   3. An empty screen.

   Result: The row shows **Needs you** all the time. On a paired away device, the
   notice stays, and a notice that the person put away does not come back.

   Then write the screen `refused.txt` from the same folder.

   Result: The row does not show **Needs you** after two seconds. Send
   `PostToolUse`.

   If a real `Claude` with default permission prompts is available, type a text in
   its message field and do not send it. Then let it ask for a `Bash` command, and
   click **Allow** and **Deny** on a paired away device and in the brief of the
   panel.

   Result: The row shows **Needs you**. The text in the message field does not
   change, and the command does not start. The reason tells you to send or clear
   the text. Clear the text with `Ctrl+U`. **Allow** then starts the command.

9. Do step 2 and step 3 again. Then send `PostToolUse` with the tool ID, and
   `Stop`.

   Result: The row shows **Working**, and then **Done**.

10. If a real `Claude` with default permission prompts is available, start a turn
    that runs a `Bash` command of 20 seconds, and allow it in the terminal of the
    panel. Do not answer in another terminal that shows the same program, because
    Horizon does not see that input.

    Result: The row shows **Needs you** while the prompt is open. It shows
    **Working** within two seconds after the answer, while the command runs.

    Then start one more such turn, and do not answer. Press `Ctrl+O`, wait three
    seconds, and press `Ctrl+O` again. Then press `Esc`.

    Result: The row shows **Needs you** until `Esc`. It does not show **Needs you**
    two seconds after `Esc`.

11. With a paired away device, do step 2, and then step 3. Press the key on the
    computer. Do not answer on the away device.

    Result: The permission notice shows on the away device in step 2, and goes
    away in step 3.

12. Make the `Claude` panel so low that the first rows of the menu of step 2 are
    above its upper edge. Do step 2 with a new tool ID. Press `1`. Make the
    stand-in clear its screen, wait one second, and then write the working row and
    the title of step 3 each second for ten seconds. Between two of these writes,
    make it clear the screen and wait one second.

    Result: The row shows **Working** within two seconds after the work shows. It
    does not show **Needs you** again.

    Then send `PostToolUse`, and do step 2 with a new tool ID. Press no key. Make
    the stand-in clear its screen for ten seconds. In this time, click **Allow** on
    a paired away device. Then make the stand-in write the screen of step 2 again,
    and click **Allow** again.

    Result: The row shows **Needs you** all the time. The first click sends no key,
    and the device shows that the terminal does not show the prompt now. The second
    click sends `1`.

### 6.17 A17: Question that another view covers

The form is the screen
`crates/horizon-conversation/tests/fixtures/claude-2-1-355-single-own-empty.txt`.
The view is the screen
`crates/horizon-ui/src/app/attention/prompt_wake_tests/screens/question-view.txt`.
Use a panel with at least 113 columns. Make the stand-in clear its screen before it
writes one of them.

1. Start the candidate with the private home and `--new-session`. Do not use
   `--ephemeral`. Make a workspace `Alpha` with one stand-in `Claude` panel and a
   workspace `Beta` with one `Shell` panel. If an away device is available, pair it
   with the candidate. Click `Beta`.

   Result: `Beta` is the active workspace.

2. Send `UserPromptSubmit`, and then `PreToolUse` with tool name
   `AskUserQuestion` and a tool ID. Make the stand-in write the idle title
   `\u{2733} Ready status check` and the form. Wait three seconds.

   Result: The row shows **Needs you**. The away device shows one notice.

3. Make the stand-in write the view, wait ten seconds, and make it write the form
   again. Send no hook event.

   Result: The row shows **Needs you** all the time. The away device shows no
   second notice.

4. Do step 3 two times, one directly after the other, with 0.3 seconds for each
   screen.

   Result: The result is the same as in step 3.

5. Make the stand-in write the view. Send a text reply from the prompt bar of the
   panel on the computer. On the away device, click **Terminal**, and send a text
   reply from the prompt bar there.

   Result: The stand-in gets no text. Each device shows the reason `the terminal
   does not show the prompt now; answer in the terminal`. On the computer, the text
   stays in the reply field.

6. Keep the view, and send `PostToolUse` with the tool ID of step 2.

   Result: Within two seconds the row shows **Working**.

7. Do step 2 with a new tool ID. Make the stand-in write the view, and wait three
   seconds. Then make it write the view without the words `dialog waiting · `.
   Send no hook event.

   Result: The row shows **Needs you** while the words show. Two seconds after the
   words went, it does not show **Needs you**. The notice on the away device goes
   away.

8. Do step 2 with a new tool ID, and make the stand-in write the view. Make the
   stand-in program stop.

   Result: The row does not show **Needs you**.

9. If the [panel holder](../../architecture/panel-holder.md) keeps the stand-in,
   start a new stand-in. Do step 2 with it, and make it write the view. Close the
   candidate window. Start the candidate again on the same private home without
   `--new-session`.

   Result: The row shows **Needs you**. The away device shows no second notice for
   the question.

10. If a real `Claude` is available, tell it to ask one question with choices. Press
    `Ctrl+O` in the terminal, wait ten seconds, and press `Ctrl+O` again. Then
    choose an answer.

    Result: The last row of the view starts with `dialog waiting`. The row shows
    **Needs you** until the answer. It does not show **Needs you** two seconds after
    the answer.

    Then do this step again, but press `Esc` as an alternative to the answer. Do it
    also with two questions, and with a panel of 60 columns.

    Result: The results are the same.

## 7. Pass criteria

- 6.1 shows `Working`, `Needs you`, and `Done` on panel and workspace rows, and
  preserves open questions across focus changes.
- 6.2 shows `Background` when background tasks remain, and shows `Done` or
  `Idle` when only a teammate remains (idle or working, see the note in 6.2). It clears failed `Needs you` states
  when the operator looks at the panel, clears `Needs you` and `Working`
  when `PostToolUseFailure` arrives with `is_interrupt` set to `true`. With no
  hook after `Esc`, it clears `Needs you` only after the reader saw that
  question or permission prompt open and then the settled idle prompt with an
  idle title (step 9). It clears `Working` only after the interrupt marker of
  the program shows for the current turn and the title stops spinning, with
  the panel focused and with `Beta` active (step 12). It keeps `Working` for
  the full streamed prose answer while the prompt shows with no working line
  (step 13), and for a turn with no interrupt marker (step 14). It shows
  `Done` when a later `Stop` arrives (step 15). It clears `Working` after an
  `Esc` before the answer, shows `Working` again when the spinner turns again,
  and keeps `Working` without the `Esc` or with background work (steps 16 to
  18). It keeps `Elicitation`,
  unrecognised prompts, and prompts that the reader did not see open in
  `Needs you` (steps 10 and 11), and keeps recorded `background_tasks` counts
  under terminal-state reconciliation.
- 6.3 derives `Working`, `Needs you`, and `Done` from `Codex` state titles
  without label jitter.
- 6.4 jumps to `Needs you` before `Done`, cycles across panels that wait, and
  shows `No agent needs you.` when none wait.
- 6.5 supports **Mark as unread** from both menus, keeps readable contrast in
  Dark and Light themes, and removes closed-panel work records off the UI
  thread.
- 6.6 accepts a new `session_id` after `/clear` in the same panel launch without
  hook errors, and removes `.pending.` markers when a hook fails.
- 6.7 reconciles `Claude` session bindings from `<private home>/.claude/sessions`
  without hooks, saves reconciled bindings on immediate exit, and repairs stale
  saved bindings from newer `agent-work` records at startup.
- 6.8 keeps a `Codex` panel in **Working** during automatic approval review,
  shows **Needs you** and **Approve agent action?** when `approvals_reviewer`
  is `user`, and clears the prompt after **Allow**.
- 6.9 closes a `Codex` turn as `interrupted` with no open blockers when the
  operator denies a permission prompt by key or `Esc` or declines
  `request_user_input`, keeps the single and parallel allow paths unchanged,
  and keeps `stop_review` at `clear` when a `Claude` background sub-agent runs
  a tool after main `Stop`.
- 6.10 adopts a new `Codex` session after `/new` from a closed or interrupted
  turn with exit `0` hooks, no `Hook failed` lines, working **Working** and
  **Done** badges, and a saved session binding that resumes the new session
  after restart; keeps the previous session on restart if `/new` has no prompt
  yet; refuses a foreign session while a turn is open or a detached nested
  `codex exec` on an idle panel quietly with exit `0` and health invalidation
  while keeping the parent ledger, binding, and restart resume target intact;
  keeps a manual `Shell` `Codex` isolated; and keeps `Claude` `/clear`,
  `/compact`, and restart unchanged.
- 6.11 adopts a queued `Claude` turn on its new `prompt_id` after `Esc` during
  a tool call, during text streaming, with two queued prompts, and when the
  queued turn runs a tool that asks for permission; shows **Working**, **Needs
  you**, and **Done** cleanly without sticking in **Working** or **Needs you**;
  and keeps normal no-`Esc` queued hand-over and open tool tracking unchanged.
- 6.12 shows **Working** while a `Claude` turn that a message from another
  session started after `Stop` runs main agent tools, keeps the work record at
  `finished`, and shows **Done** after the next `Stop` or an interrupt.
- 6.13 shows **Needs you** for a prompt that only a `Notification` event
  reports, and clears it when the tool ends, when the turn ends, or when the
  operator closes the prompt. A notification of another type or after the end
  of the tool changes nothing.
- 6.14 keeps the state, the order of the times, the name, what the operator saw
  and **Mark as unread** over a restart of the candidate and of the agent
  program, and starts with a damaged mark file.
- 6.15 gives each `Codex` event to the panel that made it, or to no panel, with
  a shared process that a different panel started, and after a restart of the
  home. The first turn in the second `Linked` panel changes no work record. A
  build without this change shows the fault in that step.
- 6.16 keeps **Needs you** while nobody answers a permission prompt, shows
  **Working** while the approved command runs, shows **Needs you** again for the
  next prompt, and removes the notice on an away device without an answer there.
  A view that covers the open prompt does not remove **Needs you**.
- 6.17 keeps **Needs you** and the one notice while a view of `Claude` covers an open
  question and says that a dialog waits. It removes both when the question ends, also
  below the view. No text reply goes to the view.

## 8. Cleanup

1. Close the candidate window normally and make sure the candidate process
   stops.

   Result: No Horizon process from the run remains on the isolated desktop.

2. Stop the isolated desktop processes and remove temporary test folders that do
   not hold required evidence.

   Result: Only task-owned evidence files remain.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
