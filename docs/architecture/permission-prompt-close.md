# ADR for the end of a permission prompt

## Context

A panel shows **Needs you** from the `PermissionRequest` hook event of the agent
program. Claude Code sends no event when the person answers. The next event is
`PostToolUse`, at the end of the command. An approved command can run
for minutes. In that time each device showed **Needs you** and an open
permission notice, and an answer to that notice failed, because
[the home reads the live terminal](sync-contract.md) before it writes a key.

The ID of a prompt came from the panel and the start time of the wait. A second
request in the same wait, for example from a sub-agent, had the same ID. A
device could not see that another request was open.

## Decision

1. **The live screen ends the wait after an approval.** The panel shows
   **Working** when all these conditions are true:
   - The wait comes from a permission request.
   - A current read of the screen showed the menu of this request.
   - Later reads show no menu, and they show a sign of work.
   - The sign of work stays for at least 400 ms.

   A read counts only when the reader has no newer terminal output to read. At
   the first sign of work, Horizon asks for a new look after the 400 ms. Thus a
   screen without more output also ends the wait.
   Reason: a request that nobody answered must not disappear. A screen without
   the menu is not sufficient, because another view can cover an open prompt.
2. **There are two signs of work.** One is the working row on the screen. The
   other is a title that spins. The title counts only when it stood still while
   the menu was open. Reason: a long list of tasks can push the working row away,
   and a title that spins at an open menu says nothing about the answer.
3. **The work record does not change.** The result is an overlay, the same as for
   [an early stop](claude-early-stop.md). The next hook event replaces it. A menu
   that shows again brings **Needs you** back at once.
4. **Each request has its own ID.** The work record counts the permission
   requests and the questions. The board adds one when the screen shows another
   menu in the same wait, or a menu after an answer. The number is part of the
   prompt ID. A notice that a person put away thus never hides a later request.
   A late notification about an open request does not count.
5. **An answer goes only to the menu that the ID stands for.** The home compares
   the tool, the target, the command and the other fields of the live menu with
   the menu that it read when it published the ID. Another menu gets no key. The
   result is then `Refused` with the reason that the prompt is no longer open.
   An answer with an old ID gets `PromptStale`, as before. The local buttons use
   the same check. The wire does not change, because the ID stands for the menu.
6. **Horizon reads the screen during an open permission also while the title
   spins.** For other work, a title that spins makes this read unnecessary.
7. **The end of each read asks for a frame while a permission is open.** This
   applies also when the read found no change. Reason: a title that spins is new
   terminal output, but it changes nothing in the document. A quiet window
   without this frame looks again only after the title changed again. The read is
   then old, and the prompt does not close.
8. **A read that cannot start gets a time for the next try.** The interval
   between two reads of a panel is at least 50 ms. When it stops a read,
   Horizon asks for a frame at the end of this interval. When the queue of the
   reader is full, Horizon tries again after 50 ms. At most eight reads start in
   500 ms for all panels, as before.

   A panel whose last output was read asks for no frame. Thus an open prompt on
   a quiet panel causes no steady redraw. A faster timer for quiet windows was
   rejected for this reason.

Limits:

- The panel keeps **Needs you** until the next hook event when the screen shows
  no sign of work, when Horizon never read the menu, or when the reader does not
  know the menu.
- Between the hook event and the first read of the menu, the home has no menu to
  compare. This is usually less than 1 second. The live read before the key
  stays.
- Two requests with exactly the same menu look the same until the next hook event
  or until a read between them. The person then allows the same command.
- A long command that the menu cuts at the same place looks the same.
- After a restart of Horizon the count of the board starts again. The count in
  the work record stays.
- An idle window draws one frame each second. The state thus changes at most
  about 1.5 seconds after the answer: up to 1 second to the next frame, the read,
  and the 400 ms. Output that comes at the same time can add up to 100 ms.
- A question and an elicitation do not follow the screen. Their rules do not
  change.

## Verification

Run these commands:

```sh
cargo nextest run -p horizon-core approved_permission
cargo nextest run -p horizon-core -p horizon-ui sync_permission_closes sync_decision a_quiet_window
cargo nextest run -p horizon-core -p horizon-ui prompt_wake an_unchanged_document
```

| Case | Expected result | Check |
|---|---|---|
| A permission is approved and the command runs | **Working**, without a hook event. | `a_permission_that_was_approved_shows_working_while_the_command_runs` |
| The working row is not on the screen | The title gives the sign. | `a_title_that_starts_to_spin_closes_the_prompt_without_a_status_line` |
| The screen has no more output after the first sign of work | Horizon asks for the next look at the end of the 400 ms. | `a_quiet_screen_after_the_answer_names_the_time_of_the_next_look`, `a_quiet_window_asks_for_the_look_that_closes_the_prompt` |
| The title changes before each frame of a quiet window | The prompt closes in 2 seconds. | `a_title_that_changes_before_each_frame_does_not_keep_an_answered_prompt_open` |
| A read finds no change | It asks for a frame while a permission is open, one time for each request. | `a_read_that_changes_nothing_asks_for_a_frame_while_a_permission_is_open`, `an_unchanged_document_asks_for_a_frame_one_time_for_a_caller_that_waits` |
| The menu comes less than 50 ms after other output, and then nothing | Horizon asks for a frame at the end of the 50 ms, and knows the menu. | `a_menu_directly_after_other_output_is_read_when_the_limit_ends` |
| The reader refuses a read | Horizon tries again after 50 ms. | `a_read_that_the_worker_refuses_is_asked_again` |
| The prompt is open and the panel is quiet | No frame is requested. | `a_quiet_panel_with_an_open_prompt_asks_for_no_frame` |
| Nobody answers: an old screen, a screen without the menu, a view on top of the prompt, or a title that spins at the menu | **Needs you** stays, with the same ID. | `a_prompt_that_nobody_answered_stays_open` |
| One read of work between two reads of the menu | **Needs you** stays, with the same ID. | `one_read_of_work_between_two_reads_of_the_prompt_does_not_close_it` |
| The menu shows after an answer | **Needs you**, with a new ID. | `a_prompt_that_opens_after_an_answer_needs_the_person_under_a_new_id` |
| Another menu in the same wait | A new ID. | `another_menu_in_one_wait_has_its_own_id` |
| A second request in the same wait, also from a sub-agent | A new ID. | `two_permission_requests_in_one_wait_have_different_prompt_ids`, `a_request_of_a_sub_agent_during_the_wait_has_its_own_prompt_id` |
| A late notification after the command | The old ID does not come back. | `a_late_notice_after_the_command_never_brings_its_prompt_id_back` |
| Another command ends after the answer | **Working** stays. | `the_end_of_another_command_does_not_open_an_answered_prompt_again` |
| The person stops the approved command | **Idle**. | `a_command_that_the_person_stops_after_the_answer_shows_idle` |
| The program sends a late notification about the open request | The same ID. | `a_notice_about_an_open_prompt_keeps_its_id` |
| A question is open | The screen does not end it. | `a_question_does_not_follow_the_screen` |
| An answer to a menu that another menu replaced | No key, and a refusal with the reason. | `sync_decision_never_answers_another_menu_than_the_published_one` |
| A real terminal with a stand-in agent that repaints all the time | The published panel is **Working** without a prompt, and then has a new ID. | `sync_permission_closes_while_the_approved_command_runs_and_opens_again_under_a_new_id` |

On an isolated desktop, do
[A15](../testing/procedures/agent-attention.md#615-a15-permission-prompt-that-the-person-answers).
