# ADR for an early stop of Claude Code

## Context

The state **Working** of a Claude Code panel comes from the hook events in the
work record. `Esc` stops a turn. After some answers Claude Code then writes a
stop line, and
[the terminal-state reconciliation](../review/trust-boundaries/agent-work-ledger.md)
uses that line to end **Working**.

When the person sends `Esc` before the first word of the answer, Claude Code
puts the prompt back in the input field. It sends no hook event and it writes
no stop line. The panel then showed **Working** until the next `Stop`, on each
device.

These facts come from recordings of Claude Code 2.1.358 with a synthetic model
server. The program wrote to the main screen, as
[each Claude Code panel](claude-panel-rendering.md) does:

- The terminal title has a spinner from the prompt to the end of the turn, also
  in a long pause without text and while a request is tried again.
- After an `Esc` that stops the turn, the title goes to its idle sign in 60 to
  80 ms.
- After an `Esc` that only closes a menu, or that Claude Code ignores, the title
  continues to spin and the request stays open.
- A background shell from an earlier turn can start a new turn without a
  prompt. The title is idle while the shell runs.
- `/compact` turns the spinner and sends no prompt event.

## Decision

1. **The title and the key together end the turn.** Horizon ends **Working**
   without a stop line only when all these conditions are true:
   - The record of the turn has only its prompt: no tool event, no second
     prompt and no other event.
   - Horizon read that the turn before ended without background work. A turn
     that stopped early itself also counts, because it started no work.
   - The title had a spinner in this turn, and it changed to the idle sign at
     most 2 seconds after an `Esc` that Horizon sent alone. The `Esc` came after
     the hook event of the prompt. The `Esc` can come from this device or from
     an away device.
   - The screen shows the input field and no working row.
   - The title and the screen stay so for 3 seconds. A spinner, a working row or
     a hook event starts the wait again or stops it.
   - A new read of the record finds no newer event.

   Reason: a false end of **Working** is worse than some seconds of old
   **Working**. No single sign is sufficient: the title alone is also idle while
   a permission prompt is open, and the key alone can close a menu.
2. **Unknown means work.** When Horizon does not know how the turn before ended,
   or how much background work it left, **Working** stays.
3. **The result is the present overlay.** The panel shows **Idle**. The work
   record does not change, so the restart rules do not see the result. The next
   hook event replaces it. The saved mark of the panel keeps it over a restart
   of Horizon, see [agent marks](agent-marks.md).
4. **A live spinner takes the result back.** After a result of this rule or of
   the stop line, two different frames of the spinner show **Working** again.
   One frame can be a leftover. The first title after a start of Horizon is not
   a change and does not count. When the title is then idle for 3 seconds, the
   panel shows **Idle** again, because no hook event tells the end of such work.
5. **A spinner never opens a turn that a hook event ended.** Claude Code also
   turns the spinner after `Stop`, while a background agent works. The panel
   then keeps **Done**, **Idle** or **Background**.
6. **The rule is only for Claude Code.** Codex sends an event for an
   interrupted turn.
7. **Background work count stays readable and notifies changes.**
   `AttentionBoard::background_tasks` returns the `background_tasks` count from
   the work record while the panel is in **Background**, and `0` in every other
   state. `AttentionBoard::observe_ledger` reports a change when that count
   changes while the panel stays in **Background** (for example from 3 to 2), so
   Device Sync catalog publication sends the new count at once (see
   [device-sync.md](device-sync.md#13-agent-brief-goal-now-result)).

Limits. In these cases the panel keeps **Working** until the next `Stop` or stop
line:

- The title has no spinner. Claude Code does not turn it inside `tmux`, and a
  person can switch the title off.
- Horizon cannot read a conversation on the screen. Examples are a program on
  the alternate screen, and a screen without a prompt or an answer above the
  input field.
- The person stops the turn with a key other than `Esc`.
- The turn is the first one after a start of the agent program, or the first one
  of the panel. Its record has no count of background work. The first turn
  after a restart of Horizon alone has that count.
- Horizon starts again between the `Esc` and the result.
- The turn before was itself not seen as ended. This includes a turn whose end
  came between two reads of the record.
- A different version of Claude Code has other titles.

A teammate agent is not in the count of background work. A turn that stops
early while a teammate works shows **Idle**, the same as after `Stop`.

The count of background jobs comes from the last `Stop` event in the work
record. A background job that ends without a new turn leaves the old number
until the next `Stop` event.

## Verification

Run these commands:

```sh
cargo test --locked -p horizon-core attention::tests
cargo test --locked -p horizon-core only_a_sent_input_that_is_esc_alone_has_a_time
cargo test --locked -p horizon-ui an_early_stop
```

| Case | Expected result | Check |
|---|---|---|
| `Esc` before the answer | **Idle** 3 seconds after the title is idle. The record does not change. The next turn can stop in the same way. | `an_esc_before_the_answer_ends_working`, `an_esc_that_comes_before_the_read_of_the_prompt_ends_working` |
| `Esc` from an away device | The same. Each input of the terminal goes through the same count. | `only_a_sent_input_that_is_esc_alone_has_a_time` |
| No key, an old key, or a key before the prompt | **Working** stays. | `an_idle_title_without_our_esc_keeps_working` |
| `Esc` that closes a menu or that Claude Code ignores | **Working** stays. | `an_esc_that_claude_ignores_keeps_working` |
| The title never turns | **Working** stays. | `a_title_that_never_spun_proves_nothing` |
| A tool, an answered permission or a queued prompt | **Working** stays without the stop line. | `an_esc_during_a_tool_keeps_working_without_the_line`, `an_answered_permission_is_not_a_new_prompt`, `a_queued_prompt_keeps_working`, `work_that_comes_with_the_first_read_of_the_prompt_keeps_working` |
| Background work, or an unknown count | **Working** stays. | `background_work_from_the_turn_before_keeps_working`, `a_turn_that_no_read_showed_counts_as_work` |
| Background job count changes from 3 to 2 | **Background** stays, `background_tasks` returns `2`, `observe_ledger` returns `true` (then `false` when unchanged), and no desktop notification or push prompt fires. | `background_tasks_keep_panel_in_background_attention`, `background_job_count_change_gives_no_desktop_notification_or_push_prompt` |
| A sign of work in the 3 seconds | The wait starts again, or **Working** stays. | `a_spinner_or_a_hook_event_in_the_wait_starts_it_again`, `a_hook_event_in_the_last_read_keeps_working` |
| The spinner turns after the result | **Working**, and **Idle** 3 seconds after the spinner ends. | `a_live_spinner_after_an_early_stop_shows_working_again`, `a_live_spinner_after_an_interrupt_line_shows_working_again` |
| The spinner turns after `Stop` | No change. | `a_spinner_after_a_stop_never_shows_working` |
| Horizon starts again | A result stays. Without a result **Working** stays. The first early stop after the start ends **Working**. | `an_early_stop_stays_idle_over_a_home_restart`, `a_restart_between_the_esc_and_the_result_keeps_working`, `a_spinner_from_before_a_home_restart_is_no_sign_of_this_turn`, `the_first_early_stop_after_a_home_restart_ends_working` |
| The agent program starts again | **Working** stays in the first turn. | `a_first_turn_after_a_launch_counts_as_work` |
| A real terminal with a stand-in agent | **Idle** without a frame from the person. The window asks for a frame after exactly the time that is left. | `an_early_stop_ends_working_without_a_hook` |

The test with a real terminal reads the clock one time for the expected delay and
for the frame request. It records each frame request of the pass, not only the
requests that make the next frame come sooner. The same pass can ask for an
earlier frame while the conversation still loads. That request is correct, and it
must not hide the request of this rule. Thus a slow computer does not change the
result of the test.

On an isolated desktop, do steps 16 to 18 of
[A2](../testing/procedures/agent-attention.md#62-a2--background-work-and-failed-turns).
