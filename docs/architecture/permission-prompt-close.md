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

A question of Claude Code uses the older rule for an idle screen: it closes when
the screen does not show its form. The full transcript (`Ctrl+O`) also hides the
form. About one second after this view opened, **Needs you** went away, although
the question still waited. It did not come back when the view closed.

## Decision

1. **The live screen ends the wait after an approval.** The panel shows
   **Working** when all these conditions are true:
   - The wait comes from a permission request.
   - A read of the screen showed the menu of this request. No newer output came
     before Horizon used this read.
   - A person or a program sent an input after the request came.
   - Not more than 2 seconds after that input, a read shows no menu and a sign of
     work.
   - The sign of work stays for at least 400 ms, and no read shows the menu in
     that time.

   Reason: a request that nobody answered must not disappear. The screen alone is
   not sufficient, because a read can find an open menu that the program painted
   only in part. Such a screen looks the same as work after an answer. A prompt
   that closes without an input through Horizon thus stays until the next hook
   event.

   A read is evidence for the moment when it started, also when newer output
   followed it. With no newer output, the read is evidence for the present
   moment. Reason: Claude Code writes about 12 times each second while a command
   runs. A rule that uses only the newest output then loses most reads. The
   prompt closed late or never.

   An input that can be an answer is a key, a text, a paste or a click, from this
   device, from an away device or from a tool. These are not an answer:
   - a focus report
   - pointer motion
   - the wheel, also when the program gets arrow keys for it
   - a change of the size
   - a reply of the terminal to the program, for example the position of the
     cursor, the device attributes or a color

   Horizon keeps the time of the last input that can be an answer. It compares
   this time with the time of the request in the work record, and not with the
   time when the window used the record. Reason: a person can answer before the
   first read of the menu. Each request needs its own input. A menu that replaces
   another menu in the same wait needs an input after that menu showed.

   A read that shows the menu ends the effect of an earlier read of work, and it
   starts the count of the 400 ms again. At the first
   sign of work, Horizon asks for a new look after the 400 ms. Thus a screen
   without more output also ends the wait.
2. **There are two signs of work.** One is the working row on the screen. The
   other is a title that spins. The title counts only when it stood still while
   the menu was open. Reason: a long list of tasks can push the working row away,
   and a title that spins at an open menu says nothing about the answer.
3. **The work record does not change.** The result is an overlay, the same as for
   [an early stop](claude-early-stop.md). The next hook event replaces it.
4. **Each request has its own ID.** The work record counts the permission
   requests and the questions. The board adds one when the screen shows another
   menu in the same wait, or a menu after the end of the prompt (decision 10).
   The number is part of the prompt ID. A notice that a person put away thus never hides a later request.
   A late notification about an open request does not count.
5. **An answer goes only to the menu that the ID stands for.** The home compares
   the tool, the target, the command and the other fields of the live menu with
   the menu that it read when it published the ID. Another menu gets no key. The
   result is then `Refused` with a reason.
   An answer with an old ID gets `PromptStale`, as before. The local buttons use
   the same check. The wire does not change, because the ID stands for the menu.

   The reason says that the prompt is no longer open only when the screen shows
   another menu or the free input field (decision 9), or when the program ended.
   In all other cases the reason says that the terminal does not show the prompt
   now. A menu that the reader does not know is no proof, because it can be the
   lower part of the open prompt. Reason: a device puts the notice away when it reads that the prompt
   closed. A view that covers an open prompt must not cause this.
6. **Horizon reads the screen during an open permission also while the title
   spins.** For other work, a title that spins makes this read unnecessary.
7. **The end of each read asks for a frame while a permission or a question is
   open.** This applies also when the read found no change. Reason: a title that
   spins is new terminal output, but it changes nothing in the document. A quiet
   window without this frame looks again only after the title changed again. The
   read is then old, and it cannot show the menu of a new request. The words of
   decision 13 are also not in the document. Without this frame, a quiet window
   does not see that the question below the view closed.
8. **A read that cannot start gets a time for the next try.** The interval
   between two reads of a panel is at least 50 ms. When it stops a read,
   Horizon asks for a frame at the end of this interval. When the queue of the
   reader is full, Horizon tries again after 50 ms. At most eight reads start in
   500 ms for all panels, as before. A panel without an open permission is not
   read more often than before. A permission is open here until a hook event ends
   it.

   A panel whose last output was read asks for no frame. Thus an open prompt on
   a quiet panel causes no steady redraw. A faster timer for quiet windows was
   rejected for this reason.
9. **A screen without the menu does not say that the prompt closed.** The full
   transcript (`Ctrl+O`) covers the menu. A panel that is too small cuts it. A
   program can also paint it in part. When a person refuses or cancels, the
   program shows its input field again. Thus, while a permission is open, the rule
   for an idle screen needs the input field on the screen, with no menu above it.
   Reason: Claude Code keeps a draft on the screen below an open menu, so the
   field alone is not sufficient.

   Horizon knows no input field of OpenCode, KiloCode and Pi. For these programs
   the screen without the menu is sufficient, as before.
10. **A menu that returns brings Needs you back.** This applies when the screen
    closed the prompt and no hook event followed. Then the program shows that the
    request is still open. After a refusal, the read of the menu must have no newer
    output.

    The menu then always gets a new ID, also when it is the same menu. Reason: the
    program can ask for the same command again, and its menu can show before Horizon
    reads the hook event. The screen does not tell these two cases apart. With the
    old ID, a notice that a person put away could hide the new request, and an
    answer to the first menu could reach the second one. An answer with the old ID
    now gets `PromptStale` and no key. An input from before the menu returned does
    not answer it. The next hook event of a request gives one more new ID.

    An alternative was rejected: keep the ID when the wait had one request and no
    other open call. The work record can be older than the screen, so these counts
    do not prove that the request is the same.

    To see the menu, Horizon reads the screen also after the screen closed the
    prompt. New output starts such a read, and a quiet panel has none. A hook event
    that ends the request ends this rule. A menu in a late read then changes nothing.
11. **A menu above a message field with text is an open prompt without choices.**
    When its message field holds text, Claude Code draws the field below the menu,
    and the field has the keyboard. The program then writes `Send or clear your
    message to answer` below the choices. In this state the key `1` goes into the
    text and does not answer.

    The reader gives the same prompt as for the menu without a draft: the same
    kind, title, target and command, but no choices. The ID thus does not change
    when the draft comes or goes. The card shows, and it has no buttons for the
    choices. **Allow** and **Deny** in other places, and on an away device, send no
    key. The reason tells the person to send or clear the text first. Horizon does
    not clear, send or stash the text of a person by itself.

    The words of the program can also stand in an answer. The reader thus accepts
    the layout only when all these conditions are true:
    - The words are the last text above the message field.
    - The rows above them are a full permission form below its upper rule.
    - The title of the form is a question for permission.

    **Stop** keeps the key that it had in this state (`Ctrl+C`). Measured with
    Claude Code 2.1.358, this key closes the prompt, refuses the command and keeps
    the text in the message field (2 of 2). The program sends no hook event and
    does not change its title. Thus only the screen shows that the prompt closed,
    and the prompt ends when a read finds the message field without the menu.
12. **A menu counts as open only when its end is on the live screen.** The reader
    also reads the scrollback, because a tall menu starts there. An agent program
    can clear its screen and paint the next rows later. In this gap the last rows
    of the text are the old menu, although the live screen is empty. Without this
    rule, Horizon opened the prompt again after the answer. It could also send
    **Allow** or **Deny** to a screen without a menu.

    The end of a menu is one of these:
    - The last row of its last choice, with the complete text of the choice.
      A cursor, an arrow of a shortened list or a box before the text does not
      change the row.
    - For a plan, the row of the text field directly below the choice before it.
    - The row that names the keys, when the choices have no numbers. A row of the
      menu above it must be live too.
    - The words about the draft (decision 11), when the menu has no choices.

    The upper part of an open menu can be in the scrollback.

    A menu that lies above the live screen says nothing: not open and not closed.
    The state, the time of the answer and the ID stay as they were. The title
    can still give the sign of work (decision 2). If the screen stays empty, an
    open prompt stays open, and a person can still put its notice away.

    No key goes to such a menu. The rule is in one place
    (`crates/horizon-core/src/panel/conversation/live_menu.rs`). It applies to
    **Allow** and **Deny**, to the number keys of a question, to a message and to
    the card on the computer. For them, the menu counts as a view that covers the
    prompt.

    Two alternatives were rejected. A check for an empty screen misses a screen
    with only the first rows of the work. A rule that ignores each read of such a
    screen also loses the title, and the prompt stayed open after the answer.
13. **A question below a view is open while the program says so.** Claude Code
    writes `dialog waiting` at the start of the last row of a view that covers a
    dialog. When a hook event opened a question and no event closed it, Horizon
    reads these words as the open question. **Needs you**, the prompt ID and the
    start time stay the same while the view is open, and after it. An away device
    thus gets no second notice, and an answer on its way keeps its prompt.

    The words count only when all these conditions are true:
    - The agent program is Claude Code.
    - The words start the row directly below the last rule of the live screen.
    - Only the end of this row follows them.
    - The screen has no free input field. A screen with the field and the words is
      not clear, and it closes the question.

    The words cannot open a question. They also cannot keep a question that a hook
    event closed. When the words go, the question closes as on each other screen
    without the form.

    Decision 9 does not apply to a question. Reason: Claude Code can close a
    question without a hook event, for example after `Esc`. Then only the screen
    shows the end. A question that closed and keeps **Needs you** is worse than a
    question that closes too early. Thus a view that says nothing stays a screen
    without the question.

    Two alternatives were rejected. The first one opens the question again when its
    form returns. An away device then gets a second notice, and the home refuses an
    answer to the first one. The second one keeps the question until the screen shows
    an input field (decision 9). When Horizon does not know the field, a question
    that closed keeps **Needs you** until the next hook event.
14. **No text goes to a view that covers a prompt.** While the words of decision 13
    show, the home refuses a text reply from the computer and from an away device.
    The reason tells the person to answer in the terminal. The text goes back to the
    reply field on the computer. Reason: the view ignores the text, and the reply is
    lost. Before decision 13, the question closed first, and an away device got
    `PromptStale`.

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
- While the program keeps its screen empty, the card on the computer can still
  show the old menu. An answer on this card then sends no key. The card uses the
  last read of the screen, and this read can be older than the screen.
- A menu in the scrollback counts as open when a live row has the same number and
  the same text as its last choice, for example in a list that the program writes.
- In a very small panel the last choice can be above the live screen while the rows
  below it are live. An answer then sends no key. The person can answer in the
  terminal, or make the panel larger.
- After a restart of Horizon the count of the board starts again. The count in
  the work record stays.
- Horizon reads a panel that is out of the view at most two times each second.
  Two reads must show work. The state thus changes about 1 to 2 seconds after the
  work shows on the screen. In the view the reads are more frequent.
- **Needs you** stays until the next hook event in these cases:
  - No input went through Horizon, for example when another remote control of the
    program answered.
  - The input came before the hook program wrote the request to the work record.
  - No read showed the menu before the answer removed it.
  - The first read of work comes more than 2 seconds after the answer. The time in
    which the program keeps its screen empty is part of these 2 seconds.
  - The clock of the computer went back after the request.
- **Needs you** also stays until the next hook event when the program writes
  output all the time while the menu is open, such that no read shows the menu
  without newer output.
- A key that does not answer, for example an arrow key, opens the 2 seconds. If
  the program then paints the menu in parts, and each read for 400 ms shows only
  the part without the menu, the prompt closes too early. The next read that shows
  the menu brings **Needs you** back. Out of the view this read
  comes not more than 0.5 seconds later, plus the time of the read. If that read
  also finds a part, the next one follows after the same time.
- Horizon sees only the bytes of an input from an away device. A wheel that the
  away device sends as arrow keys counts as a key. `F3` with a modifier key has
  the same bytes as a cursor report, and it does not count.
- The working row counts only in the last six rows of the screen. In a tall panel
  with a new session the row can be higher. Only the title then gives the sign.
- When the program shows its input field in a form that Horizon does not know,
  for example in a very small panel, a refused prompt keeps **Needs you** until
  the next hook event. A late end is better than the loss of an open request.
- Horizon knows the menu above a draft only for a command prompt of Claude Code. A
  file edit prompt or a question above a draft was not recorded. When the reader
  does not know the layout, **Needs you** stays until the next hook event.
- When a prompt closed too early and its menu returns, a notice that a person put
  away shows again. An answer to the first ID that is on its way gets
  `PromptStale`, and the person must answer again. One notice too many is better
  than a request that nobody sees.
- When the hook event of a second request comes after its menu, the notice changes
  its ID one more time.
- Decision 13 applies only to a question of Claude Code. A view that covers a
  question of another program, or a view without the words, can still remove
  **Needs you** until the next hook event.
- The words come from Claude Code 2.1.358. They were recorded above an open question
  and above an open permission prompt. When the program writes them in another form,
  the view says nothing. A panel with less than 20 columns cuts them, and the view
  then also says nothing.
- The words do not name the dialog. When the person cancels a question and another
  dialog waits below the same view, **Needs you** stays until the words go.
- An older version of Horizon can store that such a question closed. The question
  then stays closed until the next hook event, also after an update.
- When an away device sends the number of an option while a view covers the question,
  the home writes no key. The reason says that the question changed or closed
  (`SYNC-190`). It does not name the view.
- A sign of work on the screen does not end a question. An elicitation does not
  follow the screen at all.

14. **For Grok, the title of the terminal ends the wait.** Grok draws on the
    alternate screen, so Horizon reads no menu there. Grok writes
    `⚠ Action required` as the first field of its title while a request waits, and
    a spinner as the first field while it works. The panel shows **Working** when
    the title named the request and then starts with a spinner. If the title names
    a request again in the same wait, the panel shows **Needs you** with a new
    prompt number. Reason: one turn can have more than one call that waits.

    A title that never named the request proves nothing, because a person can take
    that field out of the title of Grok. Then the panel shows **Needs you** until
    the next hook event, which is the end of the tool.

15. **A text reply does not go to an agent that asks on its own full screen.** The
    menu of Grok has **Yes, proceed** as its marked row. A reply is a text and an
    Enter, so the reply `no` would run the command. Horizon does not read this
    menu, and it cannot give the key for an answer. A Grok panel on the alternate
    screen therefore has no **Reply** row, on the home and on an away device. The
    home also refuses the text reply of each device, and it gives the reason that
    the person must answer in the terminal. The home also refuses an ordinary
    message while Grok asks (`SYNC-252`). Limit: a Grok without a report, for example
    in a folder that the person does not trust, gets such a message directly.

## Verification

Run these commands:

```sh
cargo nextest run -p horizon-core approved_permission covered_prompt free_field permission_decision
cargo nextest run -p horizon-conversation --test claude_draft_menu
cargo nextest run -p horizon-core -p horizon-ui sync_permission_closes sync_decision local_permission a_quiet_window a_home_without_a_window
cargo nextest run -p horizon-core -p horizon-ui live_menu cleared_screen only_in_the_scrollback left_the_live
cargo nextest run -p horizon-core -p horizon-ui prompt_wake an_unchanged_document answer_input a_wheel_that_sends
cargo nextest run -p horizon-core -p horizon-ui covered_question covers_the_question waiting_dialog
cargo nextest run -p horizon-core grok_title
```

| Case | Expected result | Check |
|---|---|---|
| A permission is approved and the command runs | **Working**, without a hook event. | `a_permission_that_was_approved_shows_working_while_the_command_runs` |
| The working row is not on the screen | The title gives the sign. | `a_title_that_starts_to_spin_closes_the_prompt_without_a_status_line` |
| The screen has no more output after the first sign of work | Horizon asks for the next look at the end of the 400 ms. | `a_quiet_screen_after_the_answer_names_the_time_of_the_next_look`, `a_quiet_window_asks_for_the_look_that_closes_the_prompt` |
| The title changes before each frame of a quiet window | The prompt closes in 2 seconds of the test clock. | `a_title_that_changes_before_each_frame_does_not_keep_an_answered_prompt_open` |
| A read finds no change | It asks for a frame while a permission is open, one time for each request. | `a_read_that_changes_nothing_asks_for_a_frame_while_a_permission_is_open`, `an_unchanged_document_asks_for_a_frame_one_time_for_a_caller_that_waits` |
| The menu comes less than 50 ms after other output, and then nothing | Horizon asks for a frame at the end of the 50 ms, and knows the menu. | `a_menu_directly_after_other_output_is_read_when_the_limit_ends` |
| The reader refuses a read | Horizon tries again after 50 ms. | `a_read_that_the_worker_refuses_is_asked_again` |
| The prompt is open and the panel is quiet | No frame is requested. | `a_quiet_panel_with_an_open_prompt_asks_for_no_frame` |
| Newer output follows each read, at 80, 90 and 100 ms, after the answer | The prompt closes in 1.5 seconds of the test clock. This clock does not count the time of a read. | `an_answered_prompt_closes_while_newer_output_follows_each_read`, `two_reads_of_work_close_an_answered_prompt_although_newer_output_followed_each` |
| The same output for 60 seconds at an open menu, without a key and with an arrow key | **Needs you** stays. | `an_open_prompt_stays_for_a_minute_while_newer_output_follows_each_read` |
| Nobody answers, and each read finds the menu painted in part | **Needs you** stays for 60 seconds. This is also true after a focus report, a reply of the terminal, pointer motion and the wheel. | `an_open_prompt_stays_when_each_read_finds_its_menu_half_painted` |
| An arrow key, a menu painted in part in two reads, and then the full menu | **Needs you** is back in 0.5 seconds under a new ID. | `a_menu_that_shows_after_a_wrong_close_needs_the_person_within_one_read` |
| A live terminal reports the focus, the cursor and its attributes, changes its size, and gets the wheel | None of them is an answer. A key is one. | `a_live_terminal_that_reports_by_itself_gives_no_answer`, `a_wheel_that_sends_arrow_keys_is_not_an_answer` |
| An input leaves the menu open, or the first work shows more than 2 seconds after it | A later screen of work does not close the prompt. | `an_input_that_left_the_menu_open_does_not_close_it_later`, `a_menu_that_shows_again_ends_the_effect_of_an_earlier_input`, `work_long_after_an_input_does_not_close_the_prompt` |
| An input from before the request, or from before the menu that is open now | It does not close the prompt. | `an_input_answers_only_a_request_from_before_it`, `an_input_answers_only_the_menu_that_was_open_then` |
| The menu shows between two reads of work | The 400 ms start again. | `a_menu_in_a_later_read_starts_the_count_again` |
| A read started before the request | It proves nothing. | `a_read_from_before_the_request_proves_nothing` |
| A prompt is open for 30 seconds | A quiet panel: no read and no frame. A title that blinks or spins: at most two reads each second. | `an_open_prompt_needs_at_most_two_reads_each_second` |
| A panel without a permission writes output all the time | At most two reads each second. A title that spins: no read. | `a_panel_without_a_permission_is_not_read_more_often` |
| A home without a window | The end of the read and the output wake it, and the prompt closes. | `a_home_without_a_window_closes_an_answered_prompt` |
| Nobody answers: an old screen, a screen without the menu, or a title that spins at the menu | **Needs you** stays, with the same ID. | `a_prompt_that_nobody_answered_stays_open` |
| One read of work between two reads of the menu | **Needs you** stays, with the same ID. | `one_read_of_work_between_two_reads_of_the_prompt_does_not_close_it` |
| The full transcript, a panel that is too small, a draft below the menu, an empty screen or a menu that is not painted covers the open prompt for 10 seconds | **Needs you** stays, with the same ID. | `a_screen_that_covers_an_open_prompt_keeps_it`, `a_view_over_an_open_prompt_does_not_close_it`, `a_draft_that_returns_below_an_open_menu_does_not_close_the_prompt`, `a_draft_below_an_open_menu_is_not_a_free_field` |
| A menu shows above a message field with text | An open prompt with the same kind, title, target and command, and no choices. No row of it is in the conversation. | `a_menu_above_a_draft_is_an_open_prompt_without_options`, `a_draft_changes_nothing_but_the_options_of_the_prompt`, `the_conversation_keeps_no_row_of_the_menu_above_a_draft`, `a_narrow_panel_wraps_the_hint` |
| An answer has the words of the program, a numbered list, or both, above the field | No prompt. | `a_part_of_the_layout_above_a_field_is_no_prompt` |
| The layout has no message field below it | A prompt without choices. | `the_layout_without_a_field_has_no_options` |
| The draft comes and goes while the prompt is open | The ID does not change. | `a_draft_below_the_menu_does_not_change_the_prompt` |
| Horizon saw the request only with a draft, and the program then shows a free field | The prompt ends. | `a_request_that_only_a_draft_screen_showed_closes_with_the_field` |
| **Allow** or **Deny** while a draft has the keyboard | No key, and the reason about the text in the field. | `sync_decision_sends_no_key_into_a_draft_below_the_menu`, `local_permission_buttons_send_no_key_into_a_draft_below_the_menu` |
| **Stop** while a draft has the keyboard | `Ctrl+C`, as before. The end of the prompt after it comes only from the screen, as in the next row. No test does the two together. | `stop_keeps_its_key_when_a_draft_has_the_keyboard` |
| The person refuses the request, with and without a draft in the field | **Idle** within 1 second of the test clock. | `a_refused_prompt_closes_within_a_second`, `a_field_below_the_transcript_is_free` |
| The full transcript covers the approved command | **Working** stays. | `a_view_over_the_approved_command_keeps_working` |
| The same menu returns after the screen closed the prompt | **Needs you**, with a new ID. An earlier input does not close it again. | `a_menu_that_returns_after_a_close_is_a_new_prompt`, `a_menu_that_returns_after_a_close_needs_the_person_within_one_read` |
| The menu of a second request shows before Horizon reads its hook event | The menu has a new ID, and the hook event gives one more. No ID comes back. | `a_request_whose_menu_comes_before_its_hook_event_never_has_an_old_id` |
| An answer to the first menu comes when an equal menu is open | No key, and `PromptStale`. | `sync_decision_for_a_closed_prompt_never_answers_an_equal_menu` |
| A read of the menu with newer output after a refusal, or after the person stopped an allowed command | **Idle** stays until a read without newer output shows the menu. | `a_menu_with_newer_output_does_not_open_a_closed_prompt_again` |
| A permission screen whose menu Horizon cannot read, after a close | **Idle** stays. The old ID does not come back. | `a_permission_screen_without_a_menu_does_not_open_a_closed_prompt_again` |
| Another menu shows after the close | **Needs you**, with a new ID. | `another_menu_after_a_close_is_a_new_prompt` |
| A hook event ended the request, and a late read shows its menu | Nothing changes. The next request has a new ID when Horizon reads its hook event, before a read of its menu. | `a_request_after_a_close_is_a_new_prompt` |
| Horizon starts again after the close, and the menu shows | **Needs you**, with a new ID. | `a_menu_that_returns_after_a_restart_of_horizon_needs_the_person` |
| Another menu in the same wait | A new ID. | `another_menu_in_one_wait_has_its_own_id` |
| A second request in the same wait, also from a sub-agent | A new ID. | `two_permission_requests_in_one_wait_have_different_prompt_ids`, `a_request_of_a_sub_agent_during_the_wait_has_its_own_prompt_id` |
| A late notification after the command | The old ID does not come back. | `a_late_notice_after_the_command_never_brings_its_prompt_id_back` |
| Another command ends after the answer | **Working** stays. | `the_end_of_another_command_does_not_open_an_answered_prompt_again` |
| The person stops the approved command | **Idle**. | `a_command_that_the_person_stops_after_the_answer_shows_idle` |
| The program sends a late notification about the open request | The same ID. | `a_notice_about_an_open_prompt_keeps_its_id` |
| The screen shows work or a permission menu while a question is open | The question stays open. | `a_question_does_not_follow_the_screen` |
| The full transcript covers an open question for 10 seconds, and then the form is back | **Needs you** stays, with the same ID and the same start time. | `an_open_question_stays_the_same_prompt_below_the_transcript_view`, `a_view_that_names_the_dialog_keeps_the_question_until_the_screen_says_that_it_closed` |
| The full transcript opens and closes two times, with 0.1, 0.3 and 1.5 seconds for each screen | The same. | `a_view_that_opens_and_closes_two_times_does_not_change_the_question` |
| The question ends below the view | **Working** after the hook event. Without a hook event, **Idle** in 2 seconds of the test clock after the words went. | `a_question_that_ends_below_the_view_closes`, `a_hook_event_ends_a_question_below_the_view` |
| The words go in a quiet window | The end of the read asks for a frame. | `a_view_that_loses_the_words_asks_for_a_frame` |
| The person cancels the question, with and without the view before it | **Done** after the hook event. Without a hook event, **Idle** in 2 seconds of the test clock. | `a_question_that_the_person_cancels_closes` |
| The program ends while the view covers the question | **Idle**. | `a_program_that_ends_below_the_view_needs_nobody` |
| Another question comes after a covered one | **Needs you**, with a new ID and a new start time. | `a_question_after_a_covered_one_is_a_new_prompt` |
| Other hook events arrive while the view covers the question | The same ID. | `a_hook_event_below_the_view_does_not_change_the_question` |
| Horizon starts again while the view covers the question | **Needs you** stays, with the same ID. When the words go, the question closes. | `a_question_below_the_view_stays_open_over_a_restart_of_horizon` |
| The view covers a question, and the panel is quiet | No frame is requested. | `a_quiet_panel_with_a_covered_question_asks_for_no_frame` |
| The words are in another row, in another program, below a free input field, or over another kind of wait | They change nothing. | `the_words_in_another_place_say_nothing`, `a_view_without_the_words_does_not_say_that_a_dialog_waits`, `a_view_that_names_the_dialog_keeps_the_question_until_the_screen_says_that_it_closed`, `the_words_do_not_change_another_wait` |
| A text reply comes while the view covers the question | No text and no key. The reason tells the person to answer in the terminal. On the computer, the text stays in the reply field. | `sync_reply_does_not_go_to_a_view_that_covers_the_question`, `local_reply_stays_in_its_row_while_another_view_covers_the_question` |
| An answer to a menu that another menu replaced | No key, and a refusal with the reason. | `sync_decision_never_answers_another_menu_than_the_published_one` |
| An answer comes while the full transcript or a panel that is too small covers the open prompt | No key. The reason does not say that the prompt closed. | `sync_decision_never_says_closed_while_another_view_covers_the_prompt`, `local_permission_buttons_never_say_closed_while_another_view_covers_the_prompt` |
| An answer comes after the end of the prompt, also while the approved command runs | No key. The reason says that the prompt is no longer open. | `sync_decision_says_closed_while_the_approved_command_runs`, `sync_decision_without_an_open_permission_prompt_sends_no_key`, `a_prompt_of_an_agent_that_ended_is_closed` |
| Each recorded menu is on the live screen, also with its upper part in the scrollback | It stays open, in panels with 12 to 200 rows. | `each_recorded_menu_on_the_live_screen_stays_open` |
| Each recorded menu is only in the scrollback, below it an empty screen, a counter, a glyph or a row of work | No key for **Allow** and **Deny**. | `no_recorded_menu_in_the_scrollback_gets_a_key`, `the_menu_below_a_draft_follows_the_same_rule` |
| A narrow panel breaks the last choice, and only its last row is live | The menu is open. Without this row it is not. | `the_last_row_of_the_last_option_decides` |
| The last visible choice has an arrow before its number, or the choices have boxes | The question is open on the live screen, and its digit works. In the scrollback it gets no key. | `each_mark_before_a_choice_is_part_of_its_row`, `a_visible_choice_of_a_shortened_question_sends_its_digit` |
| The screen is empty for a long time while nobody answers | **Needs you** stays, with the same ID. | `an_empty_screen_that_stays_leaves_the_prompt_as_it_was` |
| The screen is empty after the answer, or during the approved command | The answer counts, and the prompt does not open again. | `an_empty_screen_after_the_answer_keeps_the_answer`, `an_empty_screen_during_the_approved_command_does_not_open_the_prompt_again`, `the_title_can_show_work_above_an_empty_screen` |
| The old menu is in the scrollback of a panel without a permission, or below another view | The state does not change. | `an_old_menu_does_not_change_another_screen` |
| An away device answers a menu or a question that is only in the scrollback, and then again when it is back | No key and no message. Then the correct key. | `sync_decision_never_answers_a_menu_that_is_only_in_the_scrollback`, `sync_named_digit_never_reaches_a_question_that_is_only_in_the_scrollback` |
| A click or a number key on the card of the computer, in the same two states | No key. Then the correct key. | `a_menu_that_left_the_live_screen_gets_no_key_until_it_returns` |
| A real terminal with a stand-in agent that repaints all the time | The published panel is **Working** without a prompt. When the same menu returns without a hook event, it has a new ID. | `sync_permission_closes_while_the_approved_command_runs_and_opens_again_under_a_new_id` |
| The person answers a request of Grok, and then another call of the same turn asks | **Working**, and then **Needs you** with a new number. | `the_title_of_grok_ends_the_wait_after_an_answer_and_opens_it_for_the_next_request` |
| A device sends the reply `1` or `no` while Grok asks | No key, and the reason. | `sync_reply_does_not_go_to_an_agent_that_asks_on_its_own_full_screen` |
| Grok asks on the alternate screen | No **Reply** row below the panel. | `an_agent_that_asks_on_its_own_full_screen_gets_no_prompt_bar` |
| The title of Grok never named the request, or it is a title at rest | **Needs you** stays until the next hook event. | `a_title_that_never_named_the_request_does_not_answer_it` |

On an isolated desktop, do
[A16](../testing/procedures/agent-attention.md#616-a16-permission-prompt-that-the-person-answers)
and [A17](../testing/procedures/agent-attention.md#617-a17-question-that-another-view-covers).
