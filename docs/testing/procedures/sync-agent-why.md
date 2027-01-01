---
procedure: sync-agent-why
feature: Device Sync why and plan of an agent panel
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync why and plan test procedure

## 1. Purpose

This procedure proves that a home sends the asks of the person, the newest
lane plan, and any plain-text question of an agent panel in `PanelSummary`
field `39` (`agent_why`), that each hop sanitizes the value, and that an older
peer ignores it (`SYNC-169`, `SYNC-238`). It also proves that a **Full access**
away device answers a plain-text question only while the same question waits on
the live screen (`SYNC-239`), and that an away desktop shows the value in a
long turn (`CONV-314`).

## 2. Applicability

- Candidate: a Horizon build that has `SYNC-169`, `SYNC-238`, `SYNC-239`, and
  `CONV-314`.
- Platforms: Linux and macOS.
- This procedure does not test: how a Device Sync client other than the desktop
  shows the value.

## 3. Safety

The tests use synthetic agent scripts and synthetic text in private temporary
folders. They do not read real agent transcripts or the Horizon home of the
person.

## 4. Equipment and preconditions

- A checkout of the candidate commit.
- The Rust toolchain and `cargo nextest`.
- A paired home and a Device Sync client that decodes field `39`, for `WHY-02`
  only.
- Two isolated Horizon devices with a window, for `CV-314` only.

## 5. Setup

1. Go to the root of the checkout.

   Result: `cargo metadata --no-deps` shows the workspace.

## 6. Tasks

### 6.1 WHY-01 — Automated wire, relay and catalog checks

1. Run `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- agent_why`.

   Result: all tests pass. The list includes these tests:

   - the `sanitize_agent_why` tests in `horizon-sync-protocol`;
   - `panel_summary_agent_why_roundtrips_sanitized_and_old_peer_ignores_field_39`;
   - `hub_relays_panel_summary_agent_why`;
   - the `agent_why_from_summary` tests in `horizon-core`;
   - `the_catalog_of_a_home_carries_the_why_and_plan_of_an_agent_panel`;
   - `the_catalog_carries_the_plan_of_an_agent_without_a_reader_from_its_session_log`.

   Run `cargo nextest run -p horizon-core -- agy_transcript_ agy_canceled_ the_log_of_each_agent_gives_its_newest_lane find_session_transcript_in_home_resolves_agy_brain_log_and_rejects_traversal`
   to verify that Agy `transcript_full.jsonl` logs keep `brief_goal`, `now`,
   `result`, and merged `LaneLog` titles and steps across follow-up turns.

2. Read the output of
   `the_catalog_of_a_home_carries_the_why_and_plan_of_an_agent_panel`.

   Result: the test starts a real PTY with a synthetic agent script. The
   catalog of the home carries the ask `Fix the tide-pool build`, the lane
   `tide` in the state `working`, and the first of three steps as done.

3. Run the lane title and memory tests in `horizon-conversation`.

   ```sh
   cargo nextest run -p horizon-conversation -E 'test(lane) + test(why::memory)'
   ```

   Result: all tests pass, with `horizon_conversation::lane::tests::title`,
   `horizon_conversation::lane::kept::tests`, and
   `horizon_conversation::why::memory::tests`. A new `plan:` line without a
   `title:` keeps the earlier title of the same slug in both the document and
   `KeptLanes`. Old marks, `next`, and `waits` stay clear, no title, plan, or
   mark leaks across a session start or `Conversation cleared`, and the walk
   obeys `LANE_MAX_SCAN_BLOCKS`.

### 6.2 WHY-02 — A real home sends the value to a client

1. Start an isolated home. Open a Claude Code or Codex panel in a synthetic
   workspace.

   Result: the panel shows in the catalog of the home.

2. Send the ask `Write a short plan for the tide-pool fixture` in the panel.
   Tell the agent to end its reply with a lane line, for example
   `[lane tide] working | title: Tide fixture | plan: read; write; check | 1 done`.

   Result: the why strip of the home shows the ask and the plan.

3. Wait 15 seconds. Read the catalog on the paired client.

   Result: the panel summary has field `39`. `newest_ask` is the ask of step 2.
   The lane has the slug `tide`, the state `working`, three steps, and the
   first step is done.

4. Send a second ask in the panel and wait 15 seconds.

   Result: `newest_ask` is the second ask, `first_ask` is the ask of step 2,
   and the lane has `stale` set to true.

### 6.3 CV-314 — The why strip of an away panel in a long turn

1. Run `cargo nextest run --locked -p horizon-core -p horizon-ui -E 'test(sync_away_why) + test(remote_summary) + test(sync_away_question_card) + test(sync_why) + test(why_link) + test(the_first_page_joins)'`.

   Result: all tests pass. The list includes
   `sync_away_why_strip_keeps_its_text_and_place_when_a_page_joins_and_leaves`,
   `sync_away_why_strip_does_not_go_back_to_a_message_above_a_gap`,
   `local_why_sheet_goes_to_a_message_in_a_loaded_older_page`,
   `sync_away_why_sheet_of_a_long_turn_has_no_link_and_a_click_does_nothing`,
   `sync_away_why_strip_does_not_show_an_old_message_in_a_new_session`,
   `sync_away_why_strip_does_not_show_an_old_message_after_a_clear_in_a_long_terminal`,
   `sync_away_why_strip_does_not_show_an_old_message_when_only_a_page_has_the_clear`,
   `sync_away_why_strip_stays_when_the_agent_compacts_its_session_in_a_long_turn`,
   `remote_summary_is_empty_after_a_clear_and_unknown_after_a_compaction`,
   `sync_away_why_strip_stays_when_the_message_leaves_the_tail_of_a_long_turn`,
   `sync_away_question_card_keeps_its_place_through_a_break_in_a_long_turn`,
   `sync_away_the_first_page_joins_directly_above_a_tail_that_the_wheel_moved_out_of_view`
   and `a_wire_message_without_a_request_or_a_lane_state_gives_no_summary_or_no_lane`.

2. Start an isolated home and an isolated away device on one display. Open a
   stand-in program as a Claude Code panel on the home. The program prints the
   start banner, the message `Compare the tide tables`, and the reply
   `[lane tide] working | title: Tide report | plan: read; compare; report | 1 done`.

   Result: the why strip on the away device shows the message and `1 of 3`.

3. Let the program print 2,400 lines of tool calls in parts of 100 lines, with
   one second between the parts. Look at the strip on the away device during
   the output.

   Result: the message and `1 of 3` stay in the strip. The rows below it do not
   jump.

4. Click the strip on the away device.

   Result: the sheet shows the message and the three steps. It has no **Go to the
   message**, and a click on its rows does nothing.

5. Close the sheet. Scroll up until the message `Compare the tide tables` is in
   view. Then scroll down some screens and click the strip.

   Result: the text in the strip does not change while the older rows load. The
   sheet now has **Go to the message**. Click it. The view goes to the message.

6. Go back to the end of the conversation. Let the program show a question with
   two choices. Stop the network of the away device, wait 30 seconds, and start
   it again.

   Result: the question card is in the same place before, during and after the
   break. The strip stays.

7. Let the program print the message `Draw a map` and a short reply.

   Result: the strip shows `Draw a map`. The sheet has **Go to the message** for
   it when the message is out of view.

8. Let the program print 2,400 lines of tool calls. Then let it do the clear of
   the stand-in in [CV-122](conversation-view.md): the marker, the erase of the
   screen and the start banner. Let it print 60 short replies. Do not clear the
   scrollback.

   Result: the conversation shows **Conversation cleared**. From the first frame
   with that divider, the strip does not show `Draw a map` or `Compare the tide
   tables`.

9. Let the program clear the terminal and its scrollback, and print only the
   start banner.

   Result: the strip does not show `Draw a map` or `Compare the tide tables`.

### 6.4 WHY-03: Plain-text agent question and reply (`SYNC-238`, `SYNC-239`)

1. Run the lane question extraction tests in `horizon-conversation`.

   ```sh
   cargo nextest run -p horizon-conversation -- lane::question_tests
   ```

   Result: all tests pass. A fresh `NeedsYou` lane takes the question sentence
   directly above its lane row, else `waits`, else none. Stale lanes, other
   states, non-adjacent quoted code questions, and lanes whose line is above
   the document give no question.

2. Run the wire and hub relay tests for `AgentQuestion` and `QuestionReply`.

   ```sh
   cargo nextest run -p horizon-sync-protocol -p horizon-hub -E 'test(agent_why) + test(agent_question) + test(question_reply)'
   ```

   Result: all tests pass. Old bytes decode in new code and new bytes decode in
   old code. An older peer decodes `QuestionReply` as an empty payload and types
   nothing. A **View & approve** device gets `RoleDenied`. A home without
   `input-submit-v1` gets no input and the hub returns `SubmitUnsupported`.

3. Run the ID, catalog, and live-screen reply tests in `horizon-core` and
   `horizon-ui`.

   ```sh
   cargo nextest run -p horizon-core -p horizon-ui -E 'test(sync_why) + test(plain_question) + test(text_and_prompt_answers)'
   ```

   Result: all tests pass. The ID ignores white space and changes with another
   word or slug. The catalog publishes `question` only after the turn of the
   agent, with no active prompt and a live program, and changes its hash on each
   state change. A task in the background does not hide the question. On Claude
   Code and Codex fixtures, a matching question receives the reply and Enter,
   also with background work, a trailing `#218` word receives one extra space before
   Enter, stale or busy screens return `PromptStale` with zero bytes, non-empty
   fields return `Refused`, command replies return `SubmitUnavailable`,
   unreadable agents return `SubmitUnsupported`, and a changed input count types
   nothing.

## 7. Pass criteria

- All tests of `WHY-01` and `WHY-03` pass.
- In `CV-314`, the strip stays in the long turn and the question card does not
  move.
- In `WHY-02`, the client receives each value in 15 seconds or less, and the
  values agree with the why strip of the home.

## 8. Cleanup

1. Close the synthetic panel and stop the isolated home and client.

   Result: no test process remains.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
