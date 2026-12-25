# ADR for agent marks after a restart

## Context

An agent panel shows a state, the time since that state began, and a name. The
work record of the panel (`agent-work/<panel>.json`) holds the facts about the
agent. The hook program writes that file. The last look of the person and
**Mark as unread** were only in the memory of Horizon.

Two restarts removed these values:

- **Horizon starts again.** A new `AttentionBoard` accepted the first record of
  each panel as seen. An unseen **Done** or an unseen failure changed to
  **Idle**, and **Mark as unread** was lost.
- **Horizon starts the agent program again**, for example
  [after a program update](agent-updates.md). The new launch replaced the
  record, and `SessionStart` with source `resume` reset it. The end of the last
  turn and its time were then gone from the disk too. The panel also lost the
  terminal title that names its session, until the new program set a title.

## Decision

1. **The person has a separate file.** `agent-work/marks/<panel>.json` holds
   the session ID, the time of the last look, **Mark as unread**, and the time
   at which the screen or [the title](claude-early-stop.md) showed an interrupted
   turn without a hook. Only the
   attention worker writes it. The hook program does not. Reason: two programs
   do not write the same file, and the UI thread does no file work.
2. **A mark counts for one session.** At the first read of the record, Horizon
   uses the mark only when its session ID is the session ID of the record. A
   turn that ended after the last look is **Done**, also when it ended while
   Horizon did not run. A new session and `/clear` start clean.
3. **No mark means seen.** When a panel has no mark, or the file is damaged, too
   large or of a different version, each turn that ended before the start counts
   as seen. The start continues, and the record does not change. Reason: the
   first start of this version must not show each old turn as **Done**.
4. **Horizon writes a mark only when the answer changes.** The answer has four
   parts: the session, seen or not seen, **Mark as unread**, and the
   interrupted turn. A panel with focus moves the time of the last look in each
   frame and writes nothing.
5. **The record keeps the last turn of the session.** When the program starts
   again with the same session, the new record holds the state and the time of
   the last turn in `resting`. Attention shows this turn until the next prompt.
   The restart rules in `agent_work::policy` do not read it. An open turn ends
   with its program and leaves nothing.
6. **The name stays.** A restarted agent panel that resumes its session keeps
   its terminal title until the program sets a title. Horizon does not keep a
   title that shows a running turn or an open question.
7. **An old result is not news.** The first read after a start sends no desktop
   notification for a turn that ended. It sends one for an open question.
8. `WorkStore::forget` removes the mark when the panel closes.

Limits:

- An agent without hooks has no record, so it has no mark. After a restart of
  Horizon its **Done** and **Mark as unread** are lost. **Working** and **Needs
  you** come back from the terminal title or the screen, with the time of the
  start.
- If Horizon stops abnormally directly after a look, that look can be lost. The
  turn then shows as **Done** again. A mark that Horizon cannot write goes to
  the log only.
- When two Horizon processes use the same panel record, the last writer of the
  mark wins.
- A version without marks does not update them. After a return to this version,
  a turn that the person saw in the other version can show as **Done**.
- A panel with a resting turn does not use the terminal title for its state. If
  the hooks of the new launch do not run, the panel keeps the old result.
- An interrupted turn that no hook reported shows **Idle** after a restart of the
  program, without the time of the interrupt.
- After a restart of Horizon, the name comes from the title in the replay of the
  [panel holder](panel-holder.md). If the replay no longer holds the title, the
  panel shows its own name until the program sets a title.

## Verification

Run these commands:

```sh
cargo test --locked -p horizon-core attention::tests::restart
cargo test --locked -p horizon-core a_restarted_agent_keeps_the_name
cargo test --locked -p horizon-ui app::attention::restart_tests
```

| Case | Expected result | Check |
|---|---|---|
| Restart of Horizon with an unseen result | The state and its time stay until a look. | `a_restart_of_horizon_keeps_an_unseen_result_and_its_time` |
| Restart after a look, and with **Mark as unread** | A seen turn stays seen. The unread mark stays until a look. | `a_restart_of_horizon_keeps_what_the_person_had_seen`, `a_restart_of_horizon_keeps_mark_as_unread_until_a_look` |
| Restart while the agent works | **Working** keeps its start time. | `a_restart_of_horizon_keeps_open_work_and_its_start` |
| A turn ends, or a question opens, while Horizon does not run | **Done**, or **Needs you**, with the time of the event. | `what_happened_while_horizon_was_down_is_new_to_the_person` |
| No mark | Old turns are **Idle**. The next turn has a mark. | `a_first_start_without_a_saved_mark_shows_no_old_turn_as_new` |
| A damaged, too large or newer mark | The record shows its state, and Horizon writes a new mark. | `a_mark_file_that_cannot_be_read_costs_only_the_mark` |
| Restart of the agent program | The end of the last turn, its time, the unread mark and the name stay. An open turn becomes **Idle**. | `a_restart_of_the_agent_program_keeps_the_end_of_its_last_turn`, `a_restart_of_the_agent_program_keeps_mark_as_unread`, `the_title_of_a_new_launch_keeps_mark_as_unread`, `an_open_turn_ends_with_its_agent_program`, `a_restarted_agent_keeps_the_name_of_its_session_until_the_program_sets_one` |
| The screen showed an interrupted turn without a hook | **Idle** after the restart, until the agent reports again. | `an_interrupted_turn_that_no_hook_reported_stays_idle_after_a_restart_of_horizon` |
| A new session or `/clear` | **Idle**, also after the next restart. | `a_new_or_cleared_session_starts_clean` |
| A panel keeps the focus | One write at the first look, then none. | `a_focused_panel_writes_its_mark_only_when_the_answer_changes` |
| The worker saves and reads the marks | The state stays. Only an open question gives a notification. | `an_unseen_result_and_mark_as_unread_stay_over_a_restart_without_a_notification` |
| The panel closes | The mark file is gone. | `a_panel_that_leaves_the_board_takes_its_mark_along`, `a_closed_panel_takes_its_mark_along` |

On an isolated desktop, do
[A14](../testing/procedures/agent-attention.md#614-a14-agent-marks-after-a-restart).
