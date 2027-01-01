---
procedure: conversation-view
feature: conversation view of an agent panel
platforms: [linux, macos]
cost: rents compute
destructive: no
secrets: agent sign-in of the test account (reference only)
owner: peters
---

# Conversation view test procedure

## 1. Purpose

This procedure proves the requirements of
[the conversation contract](../../architecture/conversation-contract.md) that
need a real window, a real agent or two machines.

## 2. Applicability

- Candidate: a build in its default configuration (`features.conversation_view`
  defaults to `true`; set it to `false` only for `CV-04`).
- Platforms: Linux for each task. macOS for the tasks `CV-60` to `CV-63` and
  for one run of `CV-10` and `CV-20`.
- This procedure does not test: the reader against the recorded files, the
  property tests and the limit tests. `cargo nextest run -p horizon-conversation`
  runs them.

## 3. Safety

> **CAUTION:** DO NOT RUN THIS PROCEDURE ON A DESKTOP IN USE. Use the isolated
> desktop fixture with private application state, so the test cannot touch
> other Horizon sessions.

> **CAUTION:** A REAL AGENT TURN USES THE PLAN OF THE TEST ACCOUNT. Keep each
> turn short. Use the prompts in this procedure.

> **CAUTION:** A RENTED MACHINE COSTS MONEY UNTIL YOU DELETE IT. Delete it in
> the cleanup.

## 4. Equipment and preconditions

- The isolated desktop fixture (`python3 scripts/device-smoke/serve.py --native-view`).
- The candidate binary, with its SHA-256 recorded in the report.
- The five agent programs, signed in for the test account: Claude Code,
  Codex, Agy, Pi and Grok. If an agent program is not available, record its
  tasks as Not tested.
- A demo project with synthetic content (`tide-pool`) in the fixture home.
- For `CV-60` to `CV-63`: a second machine with the same candidate, and a
  Tailscale network between the two machines.

## 5. Setup

1. Start the fixture and the candidate with private state.

   Result: one Horizon window is in view on the isolated desktop.

2. Set **Settings > Agents > Conversation view for agent panels** to on.

   Result: open agent panels switch to Conversation view without a restart, and
   the setting stays on after a restart of the candidate.

   For offline smoke runs without signed-in agent accounts, run agent panels
   with `scripts/conversation-smoke/replay_fixture.py --fixture <path>` against
   committed synthetic captures under
   `crates/horizon-conversation/tests/fixtures/terminal/`. For an agent that
   changes its screen while you look at it, use `--live <scenarios>` instead of
   `--fixture`. `--live all` runs each scenario. `--help` lists them.

3. Make one workspace in the demo project.

   Result: the workspace is in the sidebar.

## 6. Tasks

A report gives a result for each task ID. Record a screenshot for each task
that names the design.

### 6.1 Views

- **CV-01** Open one panel of each agent kind and one shell panel. Result:
  each agent panel shows the Conversation view. The shell panel has no view
  control.
- **CV-02** In an agent panel, click **Terminal**, then **Conversation**, then
  run **Toggle conversation view** from the command palette. Bind a free key in
  **Settings > Shortcuts > Toggle Conversation View** and press it two times.
  Record the terminal size (`stty size` in a shell panel is not enough; read the
  size from the panel debug overlay) before and after. Result: the view changes
  each time. The size is the same. The agent got no input.
  Then start a synthetic agent script that enables DECSET 1004
  (`\x1b[?1004h`) and logs each received byte. Click the composer, click
  **Terminal**, wait 1 second, click **Conversation** and wait 1 second.
  Result: the byte log has no `ESC[O` and no `ESC[I` from the two clicks, and
  the composer has the text cursor.
- **CV-03** Open two Claude Code panels. Set the second Claude Code panel to
  Terminal. Result: the first Claude Code panel stays in Conversation and the
  second shows Terminal. Restart the candidate. Result: the first Claude Code
  panel restores in Conversation and the second restores in Terminal. Open a new
  Claude Code panel and a new Codex panel. Result: the two new panels open in
  Conversation, and the second Claude Code panel stays in Terminal.
- **CV-04** Set the flag to off and restart. Result: no panel has a view
  control. Each panel shows the terminal. **Toggle conversation view** is not in
  the command palette or **Settings > Shortcuts**, and a key bound earlier
  reaches the focused panel as before. Set the flag back to on and open a new
  Claude Code panel. Result: the new Claude Code panel opens in Conversation.
- **CV-05** Open a fresh agent panel whose program is not signed in and has
  zero turns. Also start a
  full-screen program from the agent (for example its file viewer) that the
  reader does not know. Result: the panel shows the terminal, the **Terminal**
  tab highlights as active, one quiet inline reason appears beside it in the
  panel head, the tooltip on both tabs gives the full reason, and the panel
  returns to Conversation when the full-screen program stops.

- **CV-144** Use an isolated desktop with a local agent panel and a synthetic transcript.
  1. Start a recording at 60 frames per second with the tabs and panel body in view.
  2. Show a short conversation with a code block.
  3. Clear the terminal and its history.
  4. Show only the empty prompt.
  5. Restore the transcript.
  6. Repeat in a narrow panel and with the **Why** strip off.
  7. Examine the first frame of each change.
     The active tab must match the panel body in that frame. During a fallback,
     look for the reason beside **Terminal** where space permits.
     The **Find** and **Text size** tools must appear only in **Conversation**.
  8. Click **Terminal**.
  9. Repeat the change to the transcript.
     The **Terminal** tab must stay active. No input goes to the agent.
  10. Click **Conversation** in a wide panel. Open **Find** and **Text size**
      one at a time. Both controls must work.
  11. Start and stop a full-screen terminal application.
      Check the **Terminal** tab and the reason while it runs.
      Check that **Conversation** returns when it stops.
  12. Run `cargo nextest run -p horizon-ui -- first_document`.
      Open a fast panel. There must be no flash of a loading notice.
      Delay the first document on an isolated test panel for 13 seconds.
      At 350 ms, check for **Loading conversation…** beside the tabs.
      At 12 seconds, check for **Still waiting for the conversation.**
      Keep the terminal text visible. Let the document arrive.
      The notice must disappear with no other input.
  13. Repeat with a narrow panel. Check that the notice fits where
      space permits. With reduced motion, check for text alone.
      Select **Terminal**, then **Conversation**. Check for a fresh wait.
  14. Repeat on a mirror. Disconnect the home during the wait.
      Check for the offline state. Connect again. Check the draft
      and reading position. A finished empty result, an approval and
      an older page must not start the first-document notice.

### 6.2 Reader with real agents

- **CV-10** In each agent panel, send: `List the three files in src and say in
  one sentence what each does.` Result: the conversation shows your message,
  a run of tool calls and the answer. The status line shows the work of the
  agent while it runs. Compare with the Terminal view: no sentence is missing
  and no sentence is twice.
  In a separate synthetic panel, draw a shaded question, a reply and an
  empty input field between two rules, with the cursor in the field and the
  shortcuts tip below. Redraw the full screen with one new numbered reply
  line each time. Pause at nine lines. Look for one question and lines one
  through nine, with no older tip above the question. Repeat with updates
  confined to the bottom rows. Compare the answer and check an edited
  number and an equal repeated reply. Both genuine turns must remain.
  An isolated synthetic panel cannot replace the real-program check.
- **CV-11** Send a second message while you look at the first answer. Result:
  the blocks of the first answer do not move and do not flash.
- **CV-12** Send: `Answer with a heading, a list of three items, a task list
  of two items, a quote, a table of three rows and a Rust code block of five
  lines.` Result: each of the six parts shows as its own block type.
  For the table check, run
  `cargo test -p horizon-conversation --test wrapped_table_cells`.
  In an isolated panel, print the example with the heading `Score range`
  over two lines. Compare Terminal and Conversation. The table must have
  three columns, one heading and two data rows. Check the last word of
  each cell. Repeat with a second table after a blank row. Both headings
  must stay visible. Check three records with a draft below the last
  one. All records must show and the draft must stay in the input box.
  For the heading check, run
  `cargo nextest run -p horizon-conversation --test styled_headings --test list_depth`.
  In an isolated local panel and a paired panel, have the test program
  print a bold `### High tide` on its own between blank rows in a reply.
  Follow it with a numbered list. Start a draft while the program works.
  Add a second bold heading and a bullet list. Both headings keep their
  words and lose the three hashes. Both lists keep their order. Switch to
  **Terminal** and back. The terminal has both markers and the draft
  remains in **Conversation**. Repeat with plain text and a fenced example.
  Both examples keep their hashes. The program receives no input.

  Check the first row of a reply in both panels at 40 and 120 terminal columns.

  1. Start a reply with the complete bold text `### High tide` after the reply marker.
     Result: the panel shows the heading **High tide**.
  2. Print `First stop.` in plain text on the next row with two spaces on the left.
     Result: the heading stays above the sentence without a blank source row.
  3. Add a blank row and the numbered items `2024. Spring` and `2026. Autumn`.
     Result: both numbers stay under the sentence in the original order.
  4. Search for `High tide` with **Find**.
     Result: the heading has one match.
  5. Switch to **Terminal** and back to **Conversation**.
     Result: **Terminal** keeps the hashes. The heading and the draft stay in **Conversation**.
  6. Repeat with the sentence on the same row as the title.
     Result: the paragraph keeps its hashes. The program receives no input.

- **CV-17** In the checkout, run
  `cargo nextest run -p horizon-conversation --test reader_fixtures --test reader_adversarial --test footer_chrome --test claude_history --test claude_notice_spans --test permission_prompts --test lane_reader --test program_notices`,
  `cargo nextest run -p horizon-conversation --lib reader::timing`, and
  `cargo nextest run -p horizon-ui quiet_blocks_tests`.
  Result: the run passes. All recorded captures match with zero skipped,
  adversarial marker and plain-versus-raw checks pass for every family,
  program-authored background completion notices become tool events (joining
  adjacent tool groups or rendering as a quiet one-line row with failure color
  when alone), collapsed thinking previews and program-appended muted key hints
  stay out of conversation prose while identical text in normal paragraphs and
  fenced code blocks stays verbatim across one-shot, incremental, and paged
  readers, and Claude Code history integrity checks verify start-screen notices
  (including when the logo scrolls off in a long session and bounded unknown
  notices
  between a redrawn banner and `/clear` or `/compact`), expanded `/model`
  confirmation and session-only redraw deduplication, Rewind overlay
  classification with differential preservation checks, Turn 1 numbered list
  scrollback, `/compact`, `/clear` (including after an unclosed code fence in
  an earlier session), and `--resume` along with negative preservation tests
  for unfenced and closed fenced quotes and oversized notice blocks. Every
  fixture file is in the `footer_chrome` table, and real captures keep agent
  chrome out of blocks, including the real Codex sub-second footer recording
  (`codex-subsecond-footer.txt`), all Codex duration and timestamp forms, and
  trailing lane-line extraction after a `<1s` footer. The same footer or time
  text stays inside code, quotes, and prose (including `Worked for <1s on this`).
  For the first launch, use an isolated test profile with the welcome screen
  and a synthetic project. Before the first message, check the top of
  **Terminal** for the welcome title, 58 periods, one blank row and the
  three-row logo with the same version. Send a short question that requires
  a file read. Check **Conversation** while the program works and again when
  it finishes. The question comes first, the read stays with its tool and
  the reply appears once. Switch back to **Terminal** and scroll to the top.
  The original periods are still there. Repeat with a regular launch.
  Run `cargo nextest run -p horizon-conversation -- welcome_divider_`.
  One test changes only the version in the welcome title of
  `claude-welcome-divider.txt`. The line of periods stays visible.
  The tests also check periods in code and messages, cut history
  and small pages.
- **CV-18** In the checkout, run
  `cargo nextest run -p horizon-conversation --test document`. Result:
  the run passes. All 113 fixtures match their snapshots under
  `tests/fixtures/documents/`, and every property, limit, delta, and timing
  check passes for every reader family.
- **CV-19** In the checkout, run
  `cargo nextest run -p horizon-core -- panel::conversation`. Result:
  the run passes. All 112 fixtures match through real 200 by 50 and 60 by 50
  terminals, soft-wrapped rows join into logical lines with `base_line` and
  block IDs stable across 5,000 lines, partial wrapped-line eviction, and the
  full scroll-tracker transition table (row growth with less, equal, or more
  history than the growth; row shrink with the cursor at the top, middle, or
  bottom; column and simultaneous row-and-column resizes; history-limit
  resizes; clear screen, clear scrollback, and reset; alternate-screen enter,
  resize, and leave; empty terminals; and 200-step randomized resize/output
  sequences verified against a full-grid model), the worker coalesces rapid
  changes and never blocks the caller, every update at maximum 24,000 by 200
  wrapped history reads at most `conversation_lock_row_budget(cols)` (capped by
  `CONVERSATION_MAX_SNAPSHOT_ROWS` and `CONVERSATION_MAX_LOCK_CELLS`) rows
  under the terminal lock, unmatched reflows outside the bound restart
  monotonically with a valid document, and both the 2,000 by 200 steady-state
  and 24,000 by 200 column-resize lock holds stay below 1 ms in a release
  build.
- **CV-19a** In the checkout, run
  `cargo nextest run -p horizon-conversation --test paged_document` and
  `cargo nextest run -p horizon-conversation --lib document::paged`.
  Result: all tests pass. Synthetic Claude Code and Codex histories, each block
  kind across a page edge, all manifest recordings, empty histories, and
  `/clear` dividers at any distance from the tail (inside the tail, at a page
  edge, one or more pages back, two clears, across window release and reload,
  across `evict_before_line`, and across `replace_tail` /
  `reset_for_history_shrink`) equal a one-shot parse with unique `BlockId`
  values in strict line order and keep the turns above each divider. A turn above
  `MAX_HISTORY_PAGE_LINES` splits cleanly and sets `truncated_turn`. The window
  rule releases far pages on each side, keeps the keep-range and the live tail
  page, and reloads a released page with the same blocks. One new page joins in
  constant time without a full document copy, and arbitrary input causes no
  panic.

- **CV-19b** In the checkout, run
  `cargo nextest run -p horizon-core -E 'test(paging) | test(i4_publisher_wire_bytes)'`.
  Result: all tests pass. Bounded lock reads (`<= conversation_lock_row_budget(cols)`)
  and worker-thread-only parse, join, release, and compose hold across widths up
  to 200 columns with 24,000 wrapped rows. If output arrives between sampling
  the generation and locking the grid, a page still has the requested line
  numbers and text, both while history grows and at the scrollback limit.
  Empty history reports the top. A missing or evicted anchor defers the copy
  within the same row budget. `ConversationWorker::wait_until_idle`
  stays not idle while a page job or its trailing repaint hook is in flight, and
  shutdown exits cleanly with a job in flight. Stale page jobs arriving after
  `release_outside`, width reflow, or `reset` are dropped, and a page job that is
  in flight at a `/clear` still gives its page. Row-only
  resizes and scrollback eviction at the cap keep surviving older pages, while a
  PTY column width change bumps `history_generation`, drops loaded older pages
  so `history_view()` returns to the post-resize tail, and reports
  `coordinates_preserved`. `ConversationSource::current()` and away-device
  `ConversationPublisher` wire bytes stay identical with and without older pages
  loaded. On a 24,000-line synthetic session, paging reaches line 0 while
  resident older pages stay at or below `MAX_LOADED_HISTORY_PAGES` and the live
  tail stays loaded. Named interleaving regressions prove that a release or
  window enforcement keeping an in-flight load, a mid-parse invalidation before
  worker commit, post-commit unpolled interleavings, and a page edge split
  next to the row that proves a clear keep status and `history_view()` atomic
  and bump `history_generation`. A deterministic 2,400-sequence class model test
  (14 interleaved operations per sequence across all job kinds and completion
  orders) verifies after every step that status and `history_view()` describe
  the same page set, `request_page_containing` agrees with `history_view()`,
  `has_more_history_above() == false` holds the top page, contiguous spans equal
  one-shot `document::build`, and every page-set change bumps
  `history_generation`. Deterministic random interleavings, `/clear` at every
  distance from the tail, and page-by-page replay of all manifest recordings
  match one-shot `document::build` with monotonic `HistoryViewKey` pairs.
  Open an empty local or paired desktop panel with 120 columns and 42 rows.
  Allow at least 16,000 history rows.
  Print two questions and their replies in one update.
  Use 513 numbered lines of about 300 characters each in the first reply.
  Use two short lines in the last reply.
  Leave the terminal idle.
  Scroll up to the first question.
  Result: The loading row clears. All 513 entries appear once in order,
  including the entry that spans the copy boundary.
  Repeat with the panel first opened after the output.
- **CV-77** Check that live drafts, popups, overlays, queued inputs, and footers
  never become turns in Codex or Claude Code, and that submitted multi-paragraph
  prompts stay one complete person turn in every color mode (`CONV-73`):
  1. Run `cargo nextest run --locked -p horizon-conversation --test codex_draft_and_chrome --test codex_turn_extent_matrix`.
     Result: all 57 tests pass across the 41 scrubbed real fixtures (including
     16-color `TERM=xterm`, `NO_COLOR=1`, and numbered dark truecolor captures),
     the 9-variant keystroke-prefix property (including 16-color and no-color),
     the dark/light/256/16-color/no-color/plain multi-paragraph theme matrix,
     the 160-cell turn-extent matrix (158 passing cells and 2 stated plain-text
     limits with zero false turns), adversarial class-audit cases, incremental
     build, and paged-join parity.
  2. Start the frozen candidate binary on an isolated desktop with a private
     home in `/home/demo/tide-pool`. Open a new Codex panel with Horizon's
     default launch (`--approve-for-me` and `--no-alt-screen`) under
     `TERM=xterm-256color`.
     Result: the panel shows **No messages** in Conversation view (`CONV-343`).
     Select **Terminal** before the next step.
  3. Type `/status` slowly at 30 ms per key as the first input, then press
     `Enter`, then press `Esc` and clear the input box.
     Result: the slash popup and the `Session status` overlay keep the panel
     in Terminal view with zero person turns.
  4. Type a three-paragraph prompt slowly at 30 ms per key in Terminal view,
     then press `Enter`.
     Result: before `Enter`, the panel stays in Terminal view and all keys stay
     in the Codex input box. After `Enter`, select **Conversation**. It shows
     one person bubble with all three paragraphs and zero footer text.
  5. Repeat step 4 with Codex launched in 16-color mode (`TERM=xterm`,
     `COLORTERM` unset, no background band), and then type a multi-paragraph
     follow-up draft without pressing `Enter`.
     Result: before `Enter`, the panel stays in Terminal view with zero turns.
     After `Enter`, select **Conversation**. All three paragraphs appear inside
     one single person bubble with zero paragraphs split into agent prose, and
     the follow-up draft stays out of Conversation view.
  6. Type a three-paragraph prompt slowly at 30 ms per key in the Horizon
     composer, press `Enter`, then type a draft while Codex works (in the
     Horizon composer and in the Codex Terminal input box).
     Result: before `Enter`, zero new turns appear. After `Enter`, one full
     turn appears. Neither working draft becomes a turn or switches views.
  7. Repeat steps 2 to 4 and step 6 with a new Claude Code panel.
     Result: `/status`, the three-paragraph prompt before `Enter` in Terminal
     view and in the Horizon composer, and the working draft in Terminal view
     never create a false turn or switch views; each submitted prompt appears
     once in full after `Enter`.
  8. Run `cargo nextest run --locked -p horizon-conversation --test codex_model_notice`.
     Result: all 3 tests pass.
  9. Open a new Codex panel as in step 2. Do not type a prompt. Press
     `Shift+Tab` one time and wait until Codex shows the line
     `Model changed to` with the new model.
     Result: the panel shows **No messages** in Conversation view. The line
     `Model changed to` is not there.
  10. Send one short prompt and wait for the reply.
      Result: the panel changes to Conversation view. The first item is the
      prompt. The line `Model changed to` is not in Conversation view.
  11. Run `cargo nextest run --locked -p horizon-conversation --test codex_sent_pictures`.
      Result: all tests pass.
  12. In Terminal view of the same panel, paste the path of one picture into the
      input field and press `Enter`. Wait for the reply. Then send a message with
      two pictures, with one paste for each path. Then send one picture with words
      after it.
      Result: Conversation view shows three messages of the person. They start
      with `[Image #1]`, and each reply is separate from them.
- **CV-78** Check that hard-newlined wrapped continuation rows stay in their
  parent block whatever leading markers land first, while real Markdown tables,
  lists, quotes, and headings keep their blocks (`CONV-74`):
  1. Run `cargo nextest run --locked -p horizon-conversation --test wrapped_continuation --test lane_reader`
     and `cargo nextest run --locked -p horizon-conversation reader::wrap::tests`.
     Result: all tests pass across the 10 scrubbed real Claude Code and Codex
     captures at widths 60, 80, 100, 120, and 140 columns, the width 40 to 160
     sweep (including wide CJK and emoji cases), all class-audit regressions,
     the five wrapped lane-line tests, post-resize sessions, incremental builds,
     and paged-join parity across page sizes 1, 2, 3, 5, 7, and 13.
  2. Start the frozen candidate binary on an isolated desktop with a private
     home in `/home/demo/tide-pool`. Open real Claude Code and real Codex
     panels in Conversation view at three panel widths (narrow, medium, and
     wide).
  3. Ask each agent to print one long prose line with ` | ` separators, one
     long prose line with ` - `, `1. `, `> `, and `# ` sequences, and one reply
     with a real Markdown bullet list, ordered list, quote, heading, and table.
     Result: at every width for both programs, each long prose line renders as
     one continuous paragraph with no broken table, list, or quote in the
     middle, and the real table, lists, quote, and heading in the same session
     still draw as a table, lists, quote, and heading.

- **CV-78a** Check long lines in messages (`CONV-12`).
  1. Run `cargo nextest run --locked -p horizon-core wrapped_message_lines`.
     Result: Both readers keep all 4,094, 4,095 and 27,419 characters
     after two spaces. A line above the text limit shows a notice.
     In a quote or next to a sent file, an image from the first part
     stays an image. An image marker in a later part stays text.
  2. Open the same test panel on the home and on a paired device.
  3. Use a test program that writes one message with a long line.
     Start the line with two spaces. Add 4,094 letters and then
     `Harbor light` without a line break. End the message with a
     short line.
     Result: Each view shows `Harbor light` once in the same message.
  4. In the local panel, open **Find**. Search for `Harbor light`.
     Result: The count shows one match.
  5. Close **Find**. In each view, switch to **Terminal** and back.
     Result: The terminal rows keep the text. No extra message appears.

- **CV-111** Check that rows of the Codex program are not shown as replies
  (`CONV-106`):
  1. Run `cargo nextest run --locked -p horizon-conversation --test codex_program_rows`
     and `cargo nextest run --locked -p horizon-conversation codex_rows`.
     Result: all tests pass.
  2. Open a new Codex panel in a Git repository that has one uncommitted
     change. Send one short prompt and wait for the reply.
     Result: Conversation view shows the prompt and one reply. No startup tip
     of Codex is in Conversation view.
  3. Send a prompt that asks for a long text. Press `Esc` while the agent
     works.
     Result: the transcript shows the quiet divider `Conversation interrupted`.
     The interruption text is not a reply of the agent.
  4. Send `/review` and select the review of the uncommitted changes. Wait
     for the review.
     Result: the transcript shows the quiet dividers
     `Code review started: current changes` and `Code review finished`, and
     the review as a reply of the agent. No row that starts with `>>` or `<<`
     is in a reply.
  5. Repeat steps 3 and 4 with the panel at a width of 60 columns, and use
     the custom review instructions with an instruction of more than 60
     characters.
     Result: each divider shows one time with its full text. No part of a
     wrapped row is a reply.
  6. Open the same panel on an away device.
     Result: the away device shows the same dividers and replies.

- **CV-135** Check when a waiting panel can accept a decision (`CONV-130`,
  `CONV-331`, `CONV-332`, `CONV-333`).
  1. Use a disposable panel with no hooks and a passive input recorder
     that cannot run commands. Repeat locally and on a desktop paired
     with a headless home. Replay `codex-queued.pty` from
     `crates/horizon-conversation/tests/fixtures`. Alternate the terminal
     title between `[ ! ] Action Required` and `[ . ] Action Required`.
     Expect **Needs you**, one card and the ordinary composer. **Answer**
     sends only Shift+Left. The open form and Terminal view have no
     extra reply field, **Deny** or **Allow**. Repeat with three long
     questions. A **View & approve** device cannot send the opening key.
  2. Keep the title. In the recorder only, replay the colored menu from
     `terminal/codex-perm-command-open.txt` in the same fixture folder.
     Read the command in Terminal view. **Deny** sends `3` once. Wait
     past 250 ms and redraw the same command. Expect no Enter or further
     decision. Leave the menu visible. Show a working title and then
     a plain title for more than 400 ms. Neither change may rearm it.
     End the wait and clear the screen. Reopen that menu. Its ID must
     differ. **Allow** in the recorder sends only `1`. A menu with two
     supported choices instead refuses with `2`. Test both roles. Alternate
     the two title prefixes twice a second, and draw the same menu again
     several times. The ID and the buttons stay while the same unconsumed
     screen remains visible and the panel gets no input. The buttons must
     not blink. Click **Allow** directly after a title change. The first
     click must send its digit. Open the menu again and send one key to the
     recorder. The buttons must disappear at once. Draw the same menu again
     after 400 ms. Its ID must differ, and the old ID must send no byte.
     Add an unrelated line after the footer or change the advertised
     shortcut on the persistent option. Expect no buttons.
  3. Replace the menu with a question or change a choice before a click
     arrives. Check for zero bytes. Repeat after a reconnect, during
     pending input, with an old ID, and after the 500 ms decision
     deadline during a model change. For earlier clients check both a
     fresh decision with a longer TTL and a late one. Repeat with a
     permission or question hook and check the existing controls.
     Hold **Deny** through a title blink and change the menu before
     releasing. Check for zero bytes including terminal mouse reports.
     If the controls disappear during a recheck, the empty row keeps
     the terminal still. While the title still asks for attention, the
     row stays and the terminal keeps its size, also for a question.
     When the title stops, or the program exits, the row clears after
     500 ms or a longer press. Repeat after losing window focus
     without a release. The idle panel must repaint at expiry and stop.
     Make a panel of 113 columns and 18 rows with **Deny** and **Allow**
     lower. The recorder draws its menu again after 700 ms. The row must
     stay in all this time. The buttons come back before the drawing,
     because the lower terminal keeps the complete menu. The ID differs,
     because the size changed. If the drawing has other rows, the ID
     changes one more time. In a panel of 40 columns the
     menu gives no buttons and no empty row.
     Make a panel of 113 columns and 36 rows. End the wait and open the
     menu again. Let the recorder draw the same rows again 300 ms after
     each size change. The empty row must come first and the buttons after
     the change of the size. An away device must get only one ID for this
     request, also after the drawing.
     Do this check when the panel shows its Goal line already, or when it
     has no Goal. Only the first request of a session can get a second ID
     from its Goal line, when the line comes after the first ID. A second
     ID for a later request is a failure of this check.
     It must show **Needs you** before the ID comes.
  4. Run `cargo nextest run -p horizon-core -p horizon-ui -E 'test(sync_title_permission) | test(sync_screen_decisions) | test(attention::tests)'`.
     The tests use a captured terminal input sink or a sleeping process.
     Never exercise decision keys on a live command.

- **CV-112** Check that the rows of one Codex tool call stay in that tool
  call (`CONV-107`):
  1. Run `cargo nextest run --locked -p horizon-conversation --test codex_tool_rows`
     and `cargo nextest run --locked -p horizon-conversation codex_tool_rows`.
     Result: all tests pass.
  2. Open a new Codex panel in an empty directory. Ask the agent to run one
     shell command that has two lines, for example `printf a` on the first
     line and `printf b` on the second line.
     Result: Conversation view shows one tool row for the command. When you
     open the row, it shows the two command lines and the output. No command
     line is text of a reply.
  3. Ask the agent to make a file `demo.txt` with one line, and then to
     change that line.
     Result: Conversation view shows one tool row for each change, with the
     name `Added` or `Edited`, the file name and the change count. When you
     open the row, it shows the diff rows. No diff row is text of a reply.
  4. Start Codex with web search on (`codex --search`) and ask a question
     that needs a web search.
     Result: each web action (`Searched the web`, `Browsing the web`,
     `Opened`) is a tool row. No web action is text of a reply.
  5. Ask the agent to reply with exactly the text
     `**Opened** the pear file.`
     Result: the text is a reply of the agent, not a tool row.
  6. Ask the agent to start the command `sleep 90 && printf "%s\n" sample-a sample-b`
     in a background terminal, with a command line longer than the panel
     width, and to look at its output one time before it stops.
     Result: the `Started` (or `Running`) row and its wrapped `  │ ` row are one tool row in
     the tool row group. An `Interacted with` row is a tool row in the same
     group. No part of these rows is a code block or a quote.
  7. Ask the agent to reply with exactly the text
     `Started the sample job. Interacted with the sample terminal.`
     Result: the text is a reply of the agent, not a tool row.
  8. Ask the agent to run a shell command of three lines: `sleep 30`, then
     `echo` with one word of 300 letters, then `printf done`. Look at the
     panel while the command runs.
     Result: the `Running` row and its `  │ ` rows are one tool row. No
     command line is text of a reply or a quote.
  9. Ask the agent to start one subagent that replies with `ready`.
     Result: each row with the path of the subagent (`Started`, `Completed`)
     is a tool row. No such row is text of a reply.
  10. Open the same panel on an away device.
     Result: the away device shows the same tool rows and replies.

- **CV-126** Check that a long Codex prompt stays text of the person when
  its first row is above the first lines that the panel reads (`CONV-121`):
  1. Run `cargo nextest run --locked -p horizon-conversation --test codex_cut_prompt`,
     `cargo nextest run --locked -p horizon-conversation codex_cut_prompt_at_the_first_row_matches_full_build`
     and `cargo nextest run --locked -p horizon-core cut_prompt`.
     Result: all tests pass.
  2. Make the Codex panel 200 columns wide or wider. Paste a prompt of 520
     short lines (for example `sample-000` to `sample-519`) that ends with
     the line `Reply with the one word Done.` and send it. Wait for the reply.
  3. Close Codex. Start `codex resume --last` in the same panel and select
     the Conversation tab.
     Result: the first block of the transcript is a prompt of the person
     that ends with the last lines of the pasted text. The reply `Done` is
     below it. No reply holds a `sample-` line.
  4. Scroll to the top until the older history loads.
     Result: the transcript shows one prompt of the person with all 520
     lines, and the reply below it.
  5. Open the same panel on an away device.
     Result: the away device shows the prompt as text of the person and the
     reply `Done`. No reply holds a `sample-` line.

- **CV-129** Check a long submitted message (`CONV-124`).
  1. Run `cargo test -p horizon-conversation --test hidden_prompt_lines`.
     Check that all tests pass.
  2. In an isolated test panel, send a long message with numbered sample
     lines. Check Terminal before and after the program resumes the session.
     Record when a shaded row such as `──────── (20 lines hidden) ────────`
     appears. If the program always shows every line, use the test fixture.
  3. In Conversation, check for the same count between the two excerpts
     in one message from the person. Check again in older history.
     The reply must remain separate. A plain rule must add no text.

- **CV-131** Check a tool result that starts above the reader input (`CONV-126`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test clipped_prefix`.
     Run `cargo nextest run --locked -p horizon-core --test conversation_clipped_prefix`.
     Check that both commands pass.
     At a known cut, a result before the next command must not add an
     empty call. At a true start the same result must stay visible.
  2. Open one local panel and the same panel on a paired device.
     Set the terminal to 200 columns and 48 rows.
     Use the synthetic `sample` in `crates/horizon-core/tests/conversation_clipped_prefix.rs` with 500 rows.
     Print the rows in order. Then print the full sample in a new panel.
     Check that each panel shows one reply, `Sorted.`.
     No reply contains a shelf number.
  3. Open Terminal. Check that the first and last shelf numbers are present.
     Return to Conversation. Load the earlier rows.
     Check that one tool shows at most 64 preview lines.
     The reply stays below the tool.
  4. Repeat with the other reader.
     Repeat at 120 columns and 41 rows with 833 rows, then 2,100 rows.
     A part of the result beyond the reader limit must stay out of replies.
  5. Release the earlier pages. Load them again.
     Clear the conversation and start a new one.
     Check that no row from the old result returns.
  6. Run the status case from
     `the_next_proved_block_lets_the_peer_load_the_whole_earlier_reply`.
     Use a new panel. Start a reply with 500 lines and a working status.
     The local panel can load the earlier rows. A paired panel with only a
     status has no block line for a request. Open **Terminal** there and
     check that the shelf numbers remain. Return to **Conversation**.
     Add the next prompt and reply, then scroll up. Check that the whole
     earlier reply loads once, with its marker and its last line.
  7. Run `cargo nextest run --locked -p horizon-core holder_replay`.
     Use a disposable panel that keeps its test program through a restart.
     In raw mode print a prompt and reply, then a color sequence ending
     in `139;49m at sea`, a reset and a separate marked reply. Have
     the program rewrite a counter by cursor position. Pad with carriage
     returns so the output from the last `139` through the final return
     is exactly 2 MiB. Keep the program alive without a resize repaint.
  8. Restart the test client and verify the child is the same. Terminal
     should show the fragment. Conversation should show **No earlier
     messages**, omit the fragment and keep the marked reply. Change
     the counter and replace the reply. Repeat on a paired panel.
     Redraw the first row with a longer line that begins with the
     same characters. The longer line should now show. A shorter replay
     with the same literal text keeps it. The limit alone must never
     remove an ordinary introduction.
  9. Repeat with a synchronized update. Write `ESC[?2026h`, hide the
     cursor, move it to row four, write a counter, show the cursor
     and write `ESC[?2026l`. Add a marked reply below it. Use carriage
     returns to make exactly 2 MiB from the first `[` to the end.
     Reattach to the same program. Check that the reply keeps its
     first line and the fragment and counter remain in **Terminal**.
     Replace the first row with a longer literal. The literal must
     appear. Repeat with a shorter replay and with no matching end.

- **CV-312** Check a cut answer that contains only nested code (`CONV-312`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test clipped_prefix`.
     Check that the command passes.
  2. Open one local Claude panel and the same panel on a paired device.
     Set the terminal to 240 columns. In one step, print an answer with one
     line of text and a numbered list item with 1,000 lines of code. The
     code must have an indent of six spaces. Print the input field below it.
     Check that no reply contains only a part of the code. The view can be
     empty below the sign for older text.
  3. In the local panel, scroll up until the start of the answer loads.
     Check that one reply contains the text and the code.
     On the paired device, open **Terminal**. Check that the last lines of
     the code are present.
  4. Repeat in a new panel. Print one line of text with an indent of two
     spaces after the code. Check that the reply shows at once on both.

- **CV-125** Check that rows of a restored Codex conversation are not shown
  as text of a reply (`CONV-120`):
  1. Run `cargo nextest run --locked -p horizon-conversation --test codex_restored_rows`
     and `cargo nextest run --locked -p horizon-conversation codex_restored_rows_in_tail_match_full_build`.
     Result: all tests pass.
  2. In a Codex panel, select Plan mode with `Shift+Tab`. Send a prompt that
     asks for a short plan with a heading and a list. Wait for the plan.
     Result: the transcript shows the quiet divider `Proposed plan` and the
     plan below it as one reply with its heading and its list. The words
     `Proposed Plan` are not in the reply.
  3. Close Codex. Start `codex resume --last` in the same panel.
     Result: the transcript shows each prompt and each reply of the
     conversation again, and the divider `Proposed plan`. No reply ends with
     a paragraph that holds only a time or only a `Worked for` text.
  4. Open the same panel on an away device.
     Result: the away device shows the same prompts and replies. No reply
     holds a row of the program.

- **CV-121** Check a stop before a reply in Claude Code (`CONV-116`).
  1. In a test panel, play the
     [stop fixture](../../../crates/horizon-conversation/tests/fixtures/program-notices/claude-prompt-interrupt.txt).
     Replace each literal `\x1b` with the escape byte. Keep the
     nonbreaking space after the hook. Use a carriage return and a line
     feed between rows.
  2. Open **Conversation** on the home and on a paired desktop. Check
     that the request occurs once, with no tool call. Open **Terminal**
     and check that the stop notice remains.
  3. Add a new request and a reply. Check both requests in the outline.
     The old notice must not clear **Working** for the new request.
     Run the reader and attention checks.

     ```sh
     cargo nextest run --locked -p horizon-conversation --test claude_prompt_interrupt
     cargo nextest run --locked -p horizon-core -- prompt_interrupt_needs_fresh_idle_evidence
     ```

  4. In a new local session and a new paired session, send a harmless
     request and press **Esc** before a reply. If the program restores
     the draft without a stop notice, check that draft recovery still
     works. Use the fixture to check the notice in that case.
- **CV-119** Check local actions in Claude Code (`CONV-114`).
  1. Run the reader tests.

     ```sh
     cargo nextest run --locked -p horizon-conversation --test claude_local_actions
     ```

     Result: All tests pass. A custom slash prompt stays visible. A quoted example gives no shell call.
  2. Open a wide Claude Code panel with a stand-in program that prints these rows and waits.

     ```text
     ❯ /rename Notes
       ⎿  Session renamed to Notes

     ❯ /remote-control

     ❯ Check

     ● Ready

     ! echo hello
       ⎿  hello

     ● Done
     ```

     Result: The **Turns** list and **WHY** show only `Check`. The replies are `Ready` and `Done`.
  3. Open the tool run between the replies.
     Result: One `Shell (you)` call shows `echo hello` and the output `hello`. No unnamed call appears.
  4. Select **Terminal**.
     Result: The terminal still shows both control commands, the shell command and their output.
  5. Select **Conversation**.
     Result: The panel shows the same turn and the same tool run as before.
  6. Open the same panel on an away device.
     Result: The away device shows the same turn, both replies, and the same `Shell (you)` call.

- **CV-138** Check the link in a submitted Codex prompt (`CONV-133`).
  1. Run the reader tests in the checkout.

     ```bash
     cargo nextest run --locked -p horizon-conversation --lib prompt_links
     ```

     Result: The tests pass for the default foreground and for the neutral
     RGB band. A live draft and a menu item do not start a person block.
     An OSC 8 link with a different label and an HTTP target stay plain text.
     A complete HTTPS address is a link with and without an OSC 8 link.
  2. In an empty test folder, open a new Codex panel with this command.

     ```bash
     codex --no-alt-screen -c 'developer_instructions="Reply only with Ready. Do not use tools or open links."'
     ```

     Result: The panel shows **Conversation** and **No messages**.
  3. In **Terminal**, type this prompt.

     ```text
     See https://example.org/orchard/fresh-apples-and-pears
     ```

     Result: The draft stays in the input field. There is no person block yet.
  4. Press `Enter`.
     Result: **Conversation** shows all 54 characters once in the person
     block. Only the URL has an underline and the link color.
  5. Wait for the reply.
     Result: The link stays in the person block. The reply appears below it
     in a separate block.
  6. Start a drag at the first letter. Move across the last letter into
     the space to its right inside the bubble. Release and copy.
     Result: The clipboard contains all 54 characters from step 3, including
     the final `s`. The drag does not open a link. A click in that space
     also leaves the link closed.
  7. Decrease the panel width until the URL wraps.
     Result: All parts of the URL keep the underline and the link color.

- **CV-146 — Folded tools, links and pending input (`CONV-141`).**
  1. In the isolated desktop, open a Codex panel at 120 columns or more.
     Use Python 3 as the panel command. Give it these arguments from the
     repository root.

     ```text
     scripts/conversation-smoke/replay_fixture.py --fixture scripts/conversation-smoke/fixtures/terminal-activity.txt
     ```

  2. Select **Terminal**. Check that the full tool label, the status
     detail and the pending input are present.
  3. Select **Conversation**. Look for one divider with `10 tool calls`,
     `Called read_chart` and `Earlier calls hidden`. It must have no tool
     action. The chart result and its two links must share a paragraph.
     The reply must contain no tool label, status text or pending input.
     Repeat with two dim groups of the same size separated by a reply.
     Give each a different last action. Each label must stay on its own
     side of the reply. Remove one last action and its separator. Only
     that count should say `Details unavailable`. Open a regular tool
     and check that its argument still opens without sending input.
  4. Return to **Terminal** and check that all original rows remain.
  5. Run `cargo test -p horizon-conversation --test terminal_activity`.
     Check that the examples in text and code stay visible. A pending
     section without the input field must stay visible.
  6. In an isolated panel, replay a working row with a timer and a
     program tip immediately above the input field. Test a wrapped tip
     and a partial prompt with 81 percent left and 19 used. Check that
     the reply ends at the original text. The status stays below it.
     Switch to **Terminal** to see the tip. Return to **Conversation**.
     Keep an ordinary tip, a tool result with the same prefix and both
     counters in a code sample. Check the draft after the switch.
     The `terminal_activity` tests include the exact rows and styles.
  7. Repeat with both percentage labels missing. Keep the same color,
     alignment and inactive prompt. Test 41 and 59, then 2 and 8.
     Check that the reply and timer stay in place. Change one color or
     remove the tip. The two numbers must now stay visible.

     In a panel with at least 42 terminal rows, repeat with 41 and 59.
     Use the example from
     `blank_rows_below_partial_counters_do_not_move_activity_into_the_reply`.
     Leave rows 12 to 41 empty. Print two spaces with a background color
     on row 42. Check the original numbers in **Terminal**. Switch to
     **Conversation**. Check for one reply and one timer. The numbers,
     tip and empty prompt must stay out of the reply. Repeat with a
     link on the spaces. The tip must now stay visible.

     Replay `wrapped_tip_matches_the_partial_counters_and_keeps_both_answers`
     at 120 columns and 42 rows. After two replies and a blank row,
     print the full timer and a tip. Color the text after `└ Tip: `
     blue and break the line before `    from the pier.` Keep the color
     across the break. Leave a blank row before the empty prompt and
     another after it. Print blue 11 after 36 spaces and blue 89 after
     two spaces on the next row. Expect two replies and one timer.
     Check the original rows in **Terminal**. Change 89 to 88, remove
     the gap before the prompt or change only the continuation color.
     Each change must keep the tip visible in **Conversation**.
  8. Put a tip below the dim compaction detail. Try with and without a
     blank line between them. Check for one status below the reply and
     no extra code block. Check a command result that starts with
     `└ Tip:` and the same lines inside a code example. Keep both.
  9. Run `cargo nextest run -p horizon-conversation --test terminal_activity -- pending`.
     Start with two identical items in the first section and one in the
     second. Remove them one by one while the answer and timer stay fixed.
     Check the preview order, an unchanged held document, a revision for
     each change and agreement between the full and incremental readers.
     Check a wrapped item, a long Unicode item, an example inside a
     fence, an ordinary reply and a missing input field.
  10. Return to the fixture in step 1. In **Conversation**, look above
     the composer for **1 queued** and “Include the beach.” Expand and
     collapse the row. Repeat with two identical previews and a third
     different preview. Check three numbers in order. Change the list
     to two, one and zero without changing the reply. The row should
     disappear. Confirm that Terminal keeps its original rows for each
     state. Try a draft, a long address and enough entries to scroll.
     Check that the draft survives, the address stays inert and neither
     click nor scroll sends input. Run
     `cargo nextest run -p horizon-ui -- pending_queue` for current and
     stale mirrors, narrow panels, disabled clicks and empty lists.
  11. Use a 40-column input field with matching horizontal rules. Above it
     put `• Working (14h 42m 50s • esc to interru…` and a tip wrapped over
     two dim lines. Try with and without a pending message. In Conversation
     expect one timer below the answer, no extra reply and the pending row
     only when present. In Terminal check the original lines. Switch back
     and verify the draft. Keep the example visible when only one rule
     changes width, when a link covers the timer or inside a code fence.
     Run `cargo nextest run -p horizon-conversation --test narrow_activity`.
  12. Replay the two answers from
      `a_redraw_before_the_input_box_keeps_two_answers_and_one_timer`
      in a 120-column panel. Leave one blank row below the last answer.
      Put `• Working (4m 20s • esc to interrupt)` in the first column.
      Print `  └ Tip: Press ? for shortcuts.` in dim text on the next row.
      Leave the rest of the screen empty. Switch to **Terminal** and back.
      Expect the original rows in Terminal. In Conversation, expect two
      answers and one timer below them. Add the input box. Check that the
      two answers and timer stay in place. Remove the box and dim style.
      The plain tip must now stay visible. Repeat with the timer and dim
      tip inside a code block. Both rows must stay in the code.
      Replace the timer and tip with `• Compacting context (6s • esc to interrupt)`
      and the dim line `  └ Making room to continue.` Add and remove the dim
      tip directly below the detail or after a blank line. Expect one
      status and no extra answer each time. Check that the draft stays
      in place. Repeat in a paired panel.
  13. Run `cargo nextest run -p horizon-conversation -- pending_previews codex_queue`.
      Replay the two formats from `pending_previews_follow_edits_above_the_input_field`
      in an isolated panel. Type a draft. Check **2 queued** above the
      composer. Expand the list. Check “Blue pier” and “West harbour” in
      order. Switch to **Terminal**. Check the original rows and the edit
      hint in the follow-up list. Return to **Conversation**. Check the draft.
      Replay `pending_previews_follow_both_edit_shortcuts_without_losing_repeats`.
      Use bold `⇧←` and then bold `shift+←` before **edit last queued message**.
      Expect the same list with each shortcut. Add “Blue pier” twice and
      then “West harbour”. Check the count after each step. Expect both
      copies in order. Remove the bold style from the shortcut or remove
      the hint. The list must disappear. Replace the list with a waiting
      question. Check that the question stays separate.
      Repeat on a paired panel. No step must send input.
  14. Run `cargo nextest run -p horizon-conversation --test pending_messages`.
      Use the rows from `the_queue_keeps_identical_messages_until_their_echoes_arrive`
      in an isolated panel with 120 columns. Type a separate draft.
      Add “Blue pier” twice. Add “West harbour” once. Check **3 queued**.
      Open the list. Check the order and both copies of “Blue pier”.
      The conversation must have one person message and no tool call.
      Add the two paragraphs from `live_previews_do_not_take_reply_text_or_the_current_draft`.
      Check both paragraphs. Remove the spinner. Keep the interrupt hint.
      Check the three messages in the list. Start again with one message.
      Leave the spaces between the dim words of the edit hint plain.
      Check the first preview, then two identical entries. Turn one word
      plain. Expect no list. Restore the original colors. Use the
      **auto mode on** layout for this step.
      Try each of the six palettes in `pending_messages` at 39, 60 and
      120 columns. Use the spinner at 39. At 60 and 120, use two
      reply paragraphs without a spinner. Check one, two and three
      previews. Type a separate draft into the terminal and clear it.
      Check both copies, the third message, the reply and the draft
      in **Conversation**. In the dark indexed palette, dim the hints
      and effort shortcut. Keep the label bright. Without the spinner,
      change the color of one label word or the dim style of one hint
      word. Expect ordinary text and no list.
      At 48, 60 and 80 columns, put the muted **◐ medium · /effort** control on the
      next row. At 60 columns, keep the spinner and end the first row
      with **esc to interrupt…**. Leave two columns to the right of
      each row. Check one preview and then two. Start a reply with
      two paragraphs. Remove the spinner. Expect the same list and
      both paragraphs. Remove the reply text and keep its marker.
      Expect no list. At 72 columns, repeat with **← for age…**.
      At 92 columns the effort control still needs a second row.
      At 93 and 94 columns the controls fit on one row with one
      and two spaces between them.
      Repeat at 60 and 120 columns with **○ low**, **◐ medium**,
      **● high**, **◉ xhigh** and **◈ max** before **· /effort**.
      Keep the right margin at two columns. With two paragraphs and
      no spinner, check one preview and then two. Check that the reply
      stays intact. Swap only the symbol. Expect no list and keep the
      message text visible.
      With three messages at 39 columns, type into the terminal
      field. Leave only the colored **⏵⏵ auto mode on** below the
      box. Check the same three previews with the spinner and then
      with two paragraphs in its place. Remove the cursor or the
      color. Expect no list. At 38 and 40 columns the short label
      alone cannot confirm the list either.
      Move the effort control one space to the left or quote the
      60-column example in a code block.
      The reader must keep the original messages in each case.
      During a reply, replace the hint with a draft and cursor. Leave
      only the colored mode and its shortcut below the field. Check
      that the reply, list and draft stay separate. Remove the color
      from the mode label. The list must disappear.
      Switch to **Terminal**. Check the original
      prompts and the **Queued** control. Return to **Conversation**.
      Check the draft. Replace the queue with the submitted messages
      and final answer. Check all three messages. The list must disappear.
      Check that the test program received no input.
  15. Repeat step 14 with the manual and plan rows from
      `pending_messages::modes`. Use all six palettes.
      Keep the manual label in the muted color without the dim style.
      Omit its mode shortcut. At 39 columns, keep the first two
      prompts as text if the hint ends in **interrup…**.
      At 40 columns, check the list with **interrupt…**.
      At 54 columns, check the full navigation hint.
      Use the plan label color for the active palette.
      At 58 columns, omit the mode shortcut from the interrupt row.
      At 59 columns, include the shortcut. Check the same list.
      Type a separate draft into the terminal. Check the cursor.
      Check the plan label alone at 38 columns and with its shortcut
      at 39 columns. Clear the draft.
      Use **◐ medium · /effort**. At 72 columns in manual mode
      and 91 in plan mode, put it on the next row.
      Add one column. Check the control on the same row with one space
      after **← for agents**. Keep the two columns at the right.
      Change one label color or put the example in a code block.
      Check that the messages stay visible as text.
      In a reply, change the mode row between updates.
      Check both reply paragraphs, both equal entries and the draft.
      Check that the receiver gets no input.
  16. In a real Claude Code panel, ask for a command that runs for
      20 seconds. While it runs, send two more messages. Expect
      **2 queued** above the composer and no new bubble in the history.
      Check that the list stays while the marker of the tool blinks and
      when a tip appears below the live status. Repeat with a light
      theme. When the command ends, the messages move to the history.

- **CV-288** Check that a long turn shows all its text when older history loads
  (`CONV-288`).
  1. Run `cargo nextest run --locked -p horizon-core -- long_turn_pages`.
     Result: all tests pass. Each test moves the page edges over all rows of a
     call.
  2. Make a file with one prompt and 110 replies of 42 rows:

     ```bash
     python3 - > /tmp/long-turn.txt <<'EOF'
     print("❯ Check all the stations\n")
     for part in range(1, 111):
         print(f"● Bash(./check part-{part})\n  ⎿  done\n")
         print(f"● Part {part} is ready.\n")
         for row in range(1, 41):
             print(f"  - Part {part}, station {row} is ready.")
         print()
     EOF
     ```

  3. On an isolated desktop, open a Claude Code panel in Conversation that runs
     `scripts/conversation-smoke/replay_fixture.py --fixture /tmp/long-turn.txt`.
     Result: the panel shows the last stations of part 110.
  4. Press `Home` until the prompt is in view. Then press `Page Down` until the
     view is at the end.
     Result: each part has its heading and its stations 1 to 40 in order. No
     station is missing.
  5. Scroll up with the wheel from the end, slowly, until three older pages load.
     Result: the text in view does not jump when a page loads.

### 6.3 Drawing

You can run the standalone gallery before full panel integration:

```bash
cargo run -p horizon-ui --example conversation_gallery -- --theme dark --width 1280 --height 900
```

Use `--theme light` for the light theme and `--width 1920` for a wide window.
Use `--bench-4096` with `--release` to measure the 4,096-block frame time.

- **CV-20** Put the window beside the design, in the dark theme and in the
  light theme. Result: the person bubble has no border, shrinks to short text,
  caps at 85 % of the column, and aligns its right edge to the column edge.
  Tables have no outer frame and no header fill, show a strong rule under the
  header and subtle rules between body rows (none under the last row), and
  align the first column to the left column edge. Code blocks keep their frame
  and fill with no line under the header and upright comments. List markers use
  `muted_text`. Prose, headings, lists, quotes, code colors, tables and links
  agree with the design. List each difference in the report.
- **CV-20a** Display an ordered list with items `1.` to `9.` and an ordered
  list with items `1.` to `35.` in dark and light themes. Result: the 1-digit
  list keeps the default indent. The 35-item list aligns all periods cleanly
  with a clear gap after `20.` and `35.`, and no marker touches the item text.
- **CV-20b** Open a test conversation on the desktop in each theme.
  1. Send `Check the warehouse inventory.` to the test program.
  2. Set the canvas zoom to 100 %.
  3. Set **Text size** to 200 %.
  4. Set the panel width to 320 points.
     Result: The person bubble stays on the right. It uses at most 85 % of
     the column. Each word stays on one line. The period stays with
     `inventory`. The message takes at most four lines.
  5. Select the message from the first letter through the period.
  6. Copy the selection.
     Result: The copy has the same text and spaces, with no extra line breaks.
  7. Increase the panel width to 680 points.
  8. Return to 320 points.
     Result: The same words stay together at 320 points.
  9. Set **Text size** to **Auto**.
     Result: The bubble fits the message. A long word can use several lines.
- **CV-21** Set automatic text size. Open one turn, then a long conversation
  with a picture, code and a table. Set the view to each width in this table.
  For code and tables, replay
  `scripts/conversation-smoke/fixtures/wide-conversation.txt`. For a next
  message suggestion, replay `suggestion.txt` in the same folder.
  Result: the text column has the width in the table. Allow one point for
  rounding. The text, the status line and the composer have the same left and
  right edges. No side has an empty area wider than the side padding.

  | View width | Text size | Text column | Outline |
  | --- | --- | --- | --- |
  | 320 | 15 | 275 | no |
  | 520 | 15 | 475 | no |
  | 800 | 18 | 746 | no |
  | 1,200 | 18 | 1,146 | no |
  | 1,680 | 18 | 1,311 | yes |
  | 2,400 | 19 | 2,010.5 | yes |
  | 3,400 | 21 | 2,969.5 | yes |
  | 5,000 | 22 | 4,549 | yes |

  Show a table with four columns, one of them with cells of about 75
  characters. Result: at 800 and 1,200 points each column is in view and the
  long cells wrap. At 2,400 points each cell is on one line.

  Drag the panel edge slowly from 1,250 to 1,700 points and back. Result: the
  outline opens at the left with no sudden move of the text. The lines keep
  their breaks from 1,296 to 1,611 points. Keep a paragraph in view during the
  drag. Check both themes. Repeat at 80 %, 150 % and 200 % text size.
- **CV-22** Set the canvas zoom to 50 %, 100 %, 150 % and 200 %. Result: text
  is sharp at each zoom.
- **CV-23** Check a closed tool run row `N tool calls`. Result: the row has no
  box, shows the chevron at the left column edge and a subtle rule to the right
  column edge, highlights by text and chevron color on hover, and ignores a
  click on the right-hand rule. Click the count label: the list opens. A second
  click closes it. With **Show tool calls** on, each call is a row.

  Check one summary in a fresh panel. Print `❯ Inspect` and a blank
  line, then `  Reading 1 file… (ctrl+o to expand)` and
  `  ⎿  src/dock.txt`. Keep both leading spaces. Open **Reading 1 file…**.
  Check the path. Replace those two lines with
  `  Reading 2 files… (ctrl+o to expand)` and `  ⎿  src/routes.txt`.
  The label and path update in place. Close the list. Replace the
  two lines with `  Read 3 files (ctrl+o to expand)` and a blank line.
  Open **Read 3 files**. The list shows one entry and no previous path.
  Run `cargo test -p horizon-ui file_read_summary` to check the controls.

  1. Run `cargo test -p horizon-conversation --test tool_run_limits`
     on a test machine. Both readers keep all commands in order for
     255, 256, 257 and 513 calls.
  2. In an isolated panel, print `❯ Inspect` once.
  3. Print 257 pairs of lines. Use `● Bash(probe-001)` and
     `  ⎿ output-001`. Increase both numbers by one for each pair.
  4. Print `● Done.`. The desktop shows counts of 256 and 1.
  5. Open the last group. Only `probe-257` shows `output-257`.
  6. Open the first group. Its last call shows only `output-256`.
  7. Run `cargo test -p horizon-core --lib sync_history_tool_pages`.
     Both readers must keep 513 calls, including two equal commands on
     opposite sides of a page boundary. Each call has its own output.
  8. Use a paired test desktop. Repeat steps 2 to 4 on the home with
     513 pairs and a blank line after each pair. Use 120 columns and
     42 rows for the terminal.
  9. On the away desktop, scroll up until you see `Inspect`. Add the
     counts. The total must be 513. Open each group. Check that the
     numbers continue in order from one group to the next.
     Run `cargo test -p horizon-conversation --test tool_run_limits`.
     The test with two series of 513 calls uses 2,055 rows.
     Each result must occur once beside its command.
     Calls 27 and 28 have the same argument but different results.
  10. Switch to **Terminal** and back to **Conversation**. Scroll up
      again. Check the same counts and command numbers.
  11. In a new isolated panel, use the reader for the `❯` prompt.
      Print `❯ Hi`, a blank line, `⏺ mcp__demo__list_visible_trails(show-stock)`
      and `  ⎿  first X7`. End each line with a line break.
      Use bold, dim text for the prompt symbol and the space after it.
  12. Set the panel width to 320 points and the text size to 200 %.
      Check for an ellipsis after the shortened name. Click the count.
      Read the full name, `show-stock` and `first X7` in that order.
      The argument starts below the name. Only vertical scrolling is necessary.
  13. Increase the panel width to 1,100 points. Select **Auto** for the text size.
      The name and the argument share one line. The result stays below them.
      Keep the list open. Return to 320 points and 200 %. Check the text again.
  14. Repeat the check in the other theme with the reader for the `›` prompt.
      Use the same prompt style. Print `› Hi`, a blank line and
      `• Called mcp__demo__list_visible_trails(show-stock)` with no result.
      The same name and argument stay in view. No result appears.
  15. Run `cargo test -p horizon-core --lib wrapped_command`.
      The two readers must keep the same end of each argument and result.
      The large group must pass through Sync with all calls and a cut notice.
  16. Repeat step 11 with `Bash` as the name.
      Use 4,100 letters and ` HARBOR-END` as the argument.
      Print the argument on one line. Let Terminal wrap it.
      Open the list. Scroll down to the last word.
      Check for `HARBOR-END` before the result.
      Repeat with the `›` prompt, `• Ran` and the `  └` result marker.
  17. Repeat step 16 with `⏺ Bash(inspect` on the first line.
      Start the next line with five spaces. Use 235 copies of
      `values.push(381); `, then `HARBOR-END)`. Print `  ⎿  Tide` below it.
  18. Open the list and scroll to the result.
      The last statement and `HARBOR-END` must appear before `Tide`.
  19. Replace the command with `⏺ Bash(read)` on one line.
      On the result line, print `  ⎿  ` and 4,072 letters.
      Append ` (ctrl+o to expand) SHORE-END` to that line.
  20. Open the list and scroll to the result.
      The result must keep the literal hint and `SHORE-END`.
      Repeat with `• Ran read` and the `  └  ` result marker.
- **CV-24** Watch the status line during a long turn. Result: the line stays
  in one place and the conversation does not move when its text changes.

  1. Start a long reply in a test panel with an activity line.
  2. Type a draft of one word. Attach a picture.
  3. Set **Text size** to **200 %**. Set the panel to 320 by 220 points.
  4. Examine the status line above the draft. Check the top and bottom
     of each letter and the space around the mark.
  5. Increase the height of the panel. Then decrease it again.
  6. Repeat with ten pictures. Press Enter while the agent works.
  7. Check the draft, the number of pictures and both buttons.
     Check that the agent received no input.
  8. Repeat at automatic text size and in the other theme.
  9. At 200 %, open and close search. Repeat with the summary above
     the list. Neither row may share its space with the status.

  The line uses the usual size when it fits. In a short panel, the
  letters and the mark can be smaller. A long label ends with an
  ellipsis. If a complete line cannot fit, no part of it covers the draft.
- **CV-25** Scroll up during a turn. Result: the view stays. **Jump to live**
  is in view and returns to the end.
- **CV-299** Check the view after a sent message (`CONV-299`). Use a
  conversation of several screens.
  1. Scroll up until **Jump to live** shows. Type a message and press
     `Enter`.
     Result: The view moves to the end one time, without a flash. The
     message and then the reply come into view. **Jump to live** is away.
  2. Do step 1 again while the agent works, with a draft of 12 lines, and
     in a mirror on an away device.
     Result: The same. In the mirror, the view moves when the composer shows
     **Sent to terminal**.
  3. Scroll up. Type text in the input field in **Terminal**, return to
     **Conversation** and send a different message.
     Result: Horizon refuses the message, and the view does not move.
  4. Scroll up. Press `Escape` during a turn. Change the model. Answer a
     permission card. Answer a question card with typed text.
     Result: The view does not move because of these actions.
  5. Scroll up. Type a message. Press the primary button on the text of a
     message and hold it. Press `Enter`. Release the button after the reply.
     Result: The view moves to the end. The reply does not move the text
     while the button is down. After the release, the reply is in view.
  6. Use a mirror on an away device with a slow link. Scroll up and send a
     message. Scroll up again before the composer shows **Sent to terminal**.
     Result: The view stays at the place of the second scroll.
  7. Do step 6 without the second scroll while the agent at the home shows a
     permission card that the away device does not show yet.
     Result: The message comes back into the composer with a reason. The panel
     shows **Terminal** while the card is open. Close the card at the home.
     **Conversation** then shows the same place as before the message.
- **CV-25a** From the bottom of a long streaming session, scroll up with one
  mouse-wheel notch and with small touchpad pixel deltas (under 16 points per
  step) while new lines arrive and the 2,000-line parse window slides forward.
  Result: follow mode turns off on the first upward step, the view does not
  snap back to the bottom, each upward step moves the offset monotonically,
  and the anchored block stays within 1 pixel across live revisions.
- **CV-25b** Put the pointer over prose, a wide code block with horizontal
  scroll, a tool card, a picture and a table, and scroll vertically with the
  wheel. Focus a second panel, hover the first panel without a click and
  scroll vertically. Result: the first panel transcript scrolls in each case.
  With the second panel at the last reply, scroll up over the first panel
  and immediately press **F11**. Keep the pointer over the text. The
  second panel must fill the window and stay at the last reply. **Jump to
  live** must appear only after you scroll up in the second panel.
  On a trackpad, repeat while keeping your fingers down. Continue the
  same gesture after **F11**. The second panel must still show the last
  reply. Lift your fingers and start a new gesture to scroll it. Scroll
  with the wheel, press **F11** again and immediately scroll over the
  first panel. Its transcript must respond to the first wheel step.
- **CV-25c** Scroll up at the top limit, scroll down at the bottom limit, and
  scroll while a Conversation panel is loading its first document. Hold `Ctrl`
  and turn the wheel over the transcript. Result: plain wheel input never pans
  the canvas, and `Ctrl` plus wheel zooms the canvas.
- **CV-25d** Set the canvas zoom to 50 % and 200 % and scroll the transcript
  with the wheel. Switch **Terminal**, **Conversation**, **Terminal**,
  **Conversation** and scroll again. Grow a short transcript past the viewport
  height and scroll up. Result: wheel scrolling moves the transcript in each
  case.
- **CV-25e** Scroll up so **Jump to live** appears, then click **Jump to
  live**. Result: **Jump to live** sits in its own strip below the transcript
  with no text behind it, and clicking it returns to the bottom.
  Repeat with 200 % text in a 320 point wide panel, a one-word unsent draft
  and the summary turned off. Use `Ctrl+Home` to read the first message.
  Reduce the height until the message area has about 52 points left.
  Check that the entire label and arrow fit inside the button and click it.
  The view returns to the last reply and the draft stays. Scroll up again.
  With 51 points or less left for the messages, the button and its strip
  disappear. Scrolling down to the end still resumes live output. With
  focus on the messages, `End` also returns to live. Increase the height
  while reading an earlier message and check that the button returns.
- **CV-25f** Open a conversation with several replies of more than 50
  numbered lines each. Start at the last reply in a panel about 480 points
  wide. Scroll up in steps of about one third of the visible height. Read
  the numbers where each reply starts and ends. Scroll down to the last
  reply. Repeat at 150 % text size with a newly opened conversation.
  Each step must leave some of the previous text in view. No number can
  be missing on the first pass. **Jump to live** must return to the last
  reply after a scroll up.
- **CV-25g** Use a long conversation with short numbered replies.
  1. Start at the last reply in a panel about 500 points wide.
  2. Record the panel at 60 frames per second.
  3. Note the position of a numbered line near the bottom.
  4. Scroll up one wheel step.
     Result: **Jump to live** appears below the text.
  5. Wait until the text stops.
  6. Scroll down in small steps until **Jump to live** goes away.
  7. Examine each frame that shows the numbered line.
     Result: The line moves up or stays in place during the return.
     It stops at its initial position. The button never covers the text.
  8. Scroll up one small step.
     Result: **Jump to live** appears again and stays in view.
  9. Repeat the test at 200 % text size in a panel about 1,380 points wide.
  10. In the narrow panel at 100 %, scroll up a short distance. Increase
      the height by more than that distance and the height of the strip.
      When **Jump to live** still shows at the bottom, scroll down once.
      Result: the strip goes away and the view follows new replies.
      Scrolling up must still let you read the earlier replies.
- **CV-25h** At 80 % text size, open a conversation about 500 points
  wide. Use numbered replies with one line of code between lines of
  prose. Make the code much wider than the panel.
  1. Scroll up a few lines. Record at 60 frames per second as you
     increase the height by about 180 points. Keep the width fixed.
  2. Compare the gap between the lines of prose from the first frame
     that shows the block through the next 20 frames. The bar under
     the code must have its full height from the start. The gap must
     stay within one point of its first value.
  3. Scroll sideways over the code. The far end of the line must come
     into view. The surrounding replies must stay in place.
  4. Repeat with a two-letter code line. It must fit without a bar or
     space for one. The gap must again stay steady.
- **CV-25i** Open a conversation with several screens of numbered
  replies. Start at the latest reply. Keep the pointer over the text.
  1. Make a short trackpad swipe toward earlier replies and lift at
     once. The replies must move, **Jump to live** must appear and the
     board must stay in place. Wait a frame and check that the movement
     does not repeat.
  2. Swipe back to the last reply. Check that the strip disappears and
     the last reply returns to its original position.
  3. Repeat with a pause before lifting. For an exact one-frame swipe
     and a second contact that ends or is cancelled in that frame, run
     `cargo test -p horizon-ui swipe`.
- **CV-64** Start a real agent in Conversation view with
  `features.conversation_pty_width: fixed` and ask for a 400-line reply with
  code blocks and Markdown tables. While the agent streams, scroll up into the
  middle of the reply and record 10 seconds at 60 frames per second. Click the
  composer to grow it, shrink the panel height, narrow the panel width, and
  then click **Jump to live**. Result: while scrolled up during streaming, the
  visible line stays at the same screen pixel (zero pixels of drift across all
  frames). Composer growth and panel height resize keep the visible line fixed
  at zero pixels of shift. Narrowing keeps the anchored block in view with zero
  post-layout drift. Clicking **Jump to live** returns to the live bottom with
  nothing covered. During the full reply, the panel stays in Conversation
  view: the **Terminal** tab does not highlight, `No conversation yet` does
  not show, and the composer, the **WHY** control and **Find** stay available.

  For a reply of more than 2,000 lines, see [CV-105](#cv-105).
  When the reply marker leaves the reader input, the panel stays in
  Conversation view if the reader recognizes the continuation (`CONV-100`).
  If the reader finds no continuation and no conversation marker, the
  panel shows Terminal (`CONV-06`).
- **CV-65** In the checkout, run
  `cargo test --locked -p horizon-ui conversation_view::anchor_tests`,
  `cargo test --locked -p horizon-ui conversation_view::short_viewport_tests`,
  and `cargo test --locked -p horizon-ui scroll_anchor_idle`. Result: all tests
  pass. Every layout-snapshot test asserts exact zero-pixel screen-Y equality
  across new revision, prepend, eviction, first measurement, streaming growth,
  picture probe or failure, tool-run expand or collapse, width and zoom
  `within_fraction` restore, and viewport or composer height change. The
  table-driven embed-convergence test proves zero frame-2 off-screen
  re-measures, probe-to-paint height agreement within `OFFSET_EPSILON`, and
  zero idle repaint requests across every container kind, depth cutoff, and
  zoom (`1.0`, `1.5`, and `3.0`). The
  randomized property test passes across mixed document and layout sequences,
  tail-follow stays at the bottom across every cause, `scroll_to_block` returns
  `Scheduled` or `NotLoaded` on the same pin, 24,000 lines at high zoom stay
  within 0.5 points, and idle transitions request zero repaints. At list area
  heights of 0, 1, 32, 63, 64, and 65 points, a pending scroll settles in a
  bounded number of frames at the reachable offset, and steady frames make zero
  repaint requests. An unreachable target stops at the reachable offset when no
  row height changes, and normal heights keep follow-live, **Jump to live**,
  `End`, and `Home` behavior.
- **CV-67** Start a real agent (Claude Code or Codex) in Conversation view with
  a PTY byte recorder and produce a multi-viewport reply. While the agent is
  actively streaming (working) and again when it is idle, press `PageUp`,
  `PageDown`, `Home`, `End`, `Ctrl+PageUp`, `Ctrl+PageDown`, `Ctrl+Home`, and
  `Ctrl+End` with the composer focused (holding a draft) and with the composer
  unfocused. Also run `cargo test --locked -p horizon-ui nav_key`,
  `cargo test --locked -p horizon-ui page_step_moves`,
  `cargo test --locked -p horizon-ui home_goes_to_the_first_message`,
  `cargo test --locked -p horizon-ui terminal_view_still_forwards`, and
  `cargo test --locked -p horizon-ui stop_guard_escape_path`. Result: the PTY
  byte recorder shows zero bytes for every navigation key in Conversation view
  in both working and idle states. When the composer holds focus, plain `Home`
  and `End` move the composer caret without scrolling the transcript, while
  `PageUp`, `PageDown`, and the `Ctrl` variants scroll the transcript through
  the scroll anchor (`PageUp` and `PageDown` move one viewport minus one body
  line). With focus on the messages, all eight keys scroll the transcript.
  An open model picker, permission card, question card or focused toolbar
  search bar keeps its keys. In Conversation Find, search for `ferry` in
  an earlier reply. Press `Home`, then `Ctrl+End`. The list returns to live.
  Type `X` and check for `Xferry`. Reset the query to `ferry`, press `End`
  then `Ctrl+Home`. The list shows the first message. Type `X` and
  check for `ferryX`. Reset to `ferry` and press `End`, then `Shift+Home`
  to select the word. Press `Ctrl+End` and type `Map`. The query is now `Map`.
  Repeat with `Cmd` in place of `Ctrl` on macOS. Find keeps focus and
  the terminal receives no input. Close Find and check the draft.
  Terminal view still forwards all eight keys to the
  PTY unchanged, `StopGuard` handling of `Escape` stays unchanged, and every
  automated test passes with zero idle repaints.
- **CV-71** Start a real agent (Claude Code and Codex) in Conversation view on
  an isolated desktop and produce a multi-turn transcript of at least 20 screens
  with an active streaming turn at the bottom. Scroll 20 or more screens up to
  the top while output streams, start a 60 frames per second capture, and click
  **Jump to live**. Then press `Home`, wait for arrival, and press `End`. Then
  press `Home`, click **Jump to live**, and scroll up with the mouse wheel
  about 60 ms into the motion. Inspect the capture at 0.25x speed. Also run
  `cargo test --locked -p horizon-ui scroll_anim` and
  `cargo test --locked -p horizon-ui scroll_animation_end_home_cancel_and_reduced_motion_settle_to_zero_idle_repaints`.
  Result: **Jump to live**, `Home`, and `End` start at most 1.5 viewports from
  the target, ease out smoothly in about 190 ms (at most 220 ms) with zero
  overshoot, track the live streaming bottom, and turn follow-tail on when they
  land; `PageUp` and `PageDown` stay instant; wheel input mid-flight cancels
  the animation within 1 frame without snapping to the bottom; reduced motion
  (`style.animation_time <= 0.0`) jumps in 0 animation frames; and every
  automated test passes with zero idle repaint requests.
- **CV-72** Start the candidate binary in an isolated desktop with a synthetic
  agent session that prints four person messages (with a short `yes` reply
  after an agent question) and then waits with a question (summary derivation
  is checked separately in `CV-66`). Examine dark and light themes at panel
  widths 476, 820, and 1,600 points with the strip closed and with the sheet
  open. Click **Go to the message** and then an earlier message **Go** link.
  Type in the composer while the sheet is closed, click the strip to open the
  sheet and type again while it stays open, then press `Escape`. Turn
  `features.conversation_why_strip` off in the private settings store (or
  **Settings > Agents > Show why strip**) and relaunch. Also run
  `cargo nextest run --locked -p horizon-core -- conversation_why_strip` and
  `cargo nextest run --locked -p horizon-ui -- why_strip conversation_why`.
  Result: the 34-point why strip sits flush below the title bar with the 3-point
  accent edge bar, `WHY`, the guillemet quote, `to «...»`, right-aligned
  `Asked you`, and chevron with no overlap at 476 points. Clicking opens the
  elevated overlay sheet without pushing the conversation list; the quote box
  spans the full text column width with elevated fill mixed with 10 % accent, a
  1-point border mixed with 28 % accent, radius 9, and padding 10 x 13.
  Clicking **Go to the message** and an earlier **Go** link scrolls to the
  matching `BlockId` and closes the sheet; `NotLoaded` entries show no link
  style. Typing enters the composer draft when the sheet is closed or open, and
  `Escape` closes the sheet first while keeping the draft. Turning the flag off
  removes the strip row completely. All automated tests pass with contrast at
  least 4.5:1, `PageUp` steps of one visible list viewport minus one body line
  with the strip on and with the flag off, and zero idle layout or repaint
  requests.
- **CV-73** Start a real agent (Claude Code and Codex) in Conversation view on a
  synthetic workspace and produce more than 6,000 lines of real history (header
  meter at or above `6.0k/24k`). Scroll up with the mouse wheel through multiple
  page loads, then drag the scrollbar thumb smoothly to the top of the track
  until Turn 1 appears, then click **Jump to live** to return to the bottom.
  Repeat the full scroll-to-top and return-to-live cycle a second time while
  recording process `VmRSS`. Also run
  `cargo test --locked -p horizon-ui conversation_paging`,
  `cargo test --locked -p horizon-ui scrollbar_estimate`,
  `cargo test --locked -p horizon-ui paged_history`, and
  `cargo test --locked -p horizon-ui wheel_over_unloaded_top_reserve`. Result:
  scrolling loaded content stays live without blocking; each arriving older page
  moves zero visible pixels; wheel scrolling over the unloaded top reserve never
  pans the canvas; the static history row paints inside the top reserve without
  overlapping blocks or requesting idle repaints; dragging the thumb to the top
  reaches Turn 1 on both cycles; returning to live bottom releases older pages
  and scrolling back reloads them; `VmRSS` reaches a plateau between cycles; and
  every automated test passes (including preserved-coordinate and
  broken-coordinate PTY width-reflow restore, user-scroll cancel of reflow
  restore, 20-page window enforcement and gap reload, and away-panel isolation).
  Check the reading position after a width change on a local panel.
  1. Use a test reply with 24 short paragraphs. Start each paragraph with a different number.
  2. At 680 points, scroll until paragraph 12 is at the top of the panel.
  3. Increase the panel width to 1,680 points. Wait for the text to stop moving.
  4. Add a new reply. Return to 680 points.
     The same part of the first reply stays in view. With unchanged line breaks, paragraph 12 stays at the top.
  5. Repeat with a table, code and a picture below the paragraphs.
     Line breaks can change. The view keeps the relative position in the same reply within the scroll limits.
  6. Repeat in an earlier page. Scroll during the load.
     The view keeps the position that you selected.
  7. Select **Jump to live**. The newest reply appears.
  8. Run `cargo test --locked -p horizon-ui conversation_paging_tests::reflow`.
     Both tests keep the same reply and its relative position, including after a page loads again.
- **CV-143** Check a short page on an away device with a paired test home.
  1. On the home, use a test panel with 120 columns and 40 rows.
  2. Use test output with one request, one tool call, 908 blank rows and one short reply.
  3. On the away device, open **Conversation** in a panel tall enough
     for the history row and the reply. Leave the panel idle for five seconds.
     The panel shows **Scroll up for earlier messages**. No request starts.
     The first message stays outside the panel until you scroll up.
  4. Scroll up once over the messages.
     Result: The request, tool call and reply stay visible after the page arrives.
     The panel shows **No earlier messages**. Neither the hint nor the loading message remains.
  5. With focus on the messages, press **Ctrl+End**.
     Result: The request, tool call and reply stay visible.
  6. Scroll up again.
     Result: The first message stays visible.
  7. On the home, add enough replies to fill the panel.
     Result: The away panel follows the last reply.
  8. Scroll up on the away panel.
  9. Select **Jump to live**.
     Result: The panel shows the last reply again.
  10. Do steps 1 to 3 again on a local panel, but do not scroll.
      Result: the older page comes in without a scroll. The reply does not
      move. The page stays in view with **Start of conversation** at the top.
  11. Repeat steps 1 to 4 with 24 tool calls in one group.
      Number the commands from 01 to 24.
  12. On the away desktop, select **24 tool calls** once.
      Result: The header stays in place. Command 01 and its result stay in view.
      The panel shows **Jump to live**. The loading row stays out of view.
  13. Scroll through the commands. Scroll back to the header and close the group.
      Result: The request and reply stay in view. **Jump to live** goes away.
  14. Open the group again. Select **Jump to live**.
      Result: The view returns to the last reply.
  15. Use nine short replies before the 24 calls. Omit the blank rows.
      Adjust the panel height to put the closed group near the bottom.
  16. Open the group.
      If necessary, the header moves up to show command 01 and its first result line.
  17. Repeat steps 15 and 16 on a local panel at the live end.
      If necessary, the header moves up. Command 01 and its first result line stay in view.
  18. On the local panel, use one request, one tool call and one reply.
  19. Open the group.
      Result: The full list fits. The panel does not show **Jump to live**.
  20. Add 25 short replies from the test program.
      Result: The view follows the last reply.
      None of these actions sends input to the test program.
  21. In a new local panel, print 320 short requests and replies.
      Use the `❯` prompt and the format in **CV-23**, steps 2 to 4.
  22. Print one request, 24 calls with short results, then one short reply.
  23. Set the panel size to 520 by 480 points. Use the normal text size.
  24. Type four short lines in the input field. Use **Shift+Enter** between lines.
  25. Select **24 tool calls** once. Check the first command and its first result line.
      Both must be visible above **Jump to live**. The four lines stay in the field.
  26. Close the group. Return to live. Scroll up until the count is near the bottom.
  27. Select the count again. Check the same two lines. Select the first command.
  28. Print a new reply. Switch to **Terminal**, then back to **Conversation**.
      The open group and the four lines in the field must stay in view.
  29. Print 12 more short replies. Close the group.
      Scroll until the count is in the middle of the list.
  30. Open the group. The count must stay in place if both lines fit.
  31. Repeat steps 21 to 30 with the `›` prompt from **CV-23**, step 14.
      Print `• Ran station-01` and `  └ outcome-01`. Increase both numbers for each call.
  32. Repeat both cases with an empty input field. No action sends input to the test program.
- **CV-297** Check a short reply at the end of a long conversation in a tall away panel.
  1. On a paired test home, use a test panel with 120 columns and 40 rows.
  2. Print 300 short requests and replies, 908 blank rows and one last short reply.
  3. On the away device, open **Conversation** in a panel 800 points high.
     Result: only the last part of the conversation shows. The area above it is empty.
  4. Scroll up over the messages until older replies come in.
  5. Scroll down to the last reply. Wait five seconds.
     Result: older replies stay above the last reply. The last reply does not move.
     The panel does not load more pages.
  6. Select **Jump to live**, or press **Ctrl+End**.
     Result: the older replies stay above the last reply. The last reply does not move.
  7. Repeat steps 4 and 5. Then print replies on the home until they fill the away panel.
     Result: the away panel follows the last reply.
- **CV-301** Check the first scroll up from a short reply in a tall away panel.
  1. Do steps 1 to 3 of **CV-297**. Do not scroll before the next step.
  2. Turn the wheel up by one step. Wait two seconds.
     Result: reply 300 and the replies directly before it show above the last
     reply. The view does not show a much older part of the conversation.
  3. Turn the wheel down by one step.
     Result: the last reply is at its first position.
  4. Close the **Conversation** panel on the away device and open it again.
     Click the middle of the scroll bar.
     Result: the panel shows the middle of the conversation when the older
     replies are loaded. It does not go back to the last reply.
- **CV-311** Check a jump to live from older messages above a short reply.
  1. Do steps 1 to 3 of **CV-297**.
  2. Scroll up over the messages until reply 200 shows.
  3. Press **Ctrl+End**. Wait five seconds.
     Result: the last reply shows at the bottom. Older replies fill the area above it.
     The panel does not show **Scroll up for earlier messages** or a loading message.
  4. Scroll up until reply 200 shows again. Select **Jump to live**.
     Result: the same as in step 3.
  5. Print one short reply on the home.
     Result: the text moves up by the height of the new reply. The older replies stay.
  6. Move the canvas until the panel is off the screen. Wait ten seconds. Move it back.
     Result: the last reply and the older replies show.
  7. Print replies on the home until they fill the away panel. Scroll up one page.
     Press **Ctrl+End**.
     Result: the last reply shows at the bottom.
  8. On the home, use a new test panel. Print 3,000 short requests and replies
     of four rows each, 908 blank rows and one last short reply. Open it on the away device.
  9. Scroll up until request 600 shows. This loads more than 16 pages.
     Press **Ctrl+End**.
     Result: only the last reply and **Scroll up for earlier messages** show.
     This is the limit of the rule.
  10. Scroll up once over the messages.
      Result: older replies come in above the last reply.
  11. Do steps 1 to 3 again. Stop the home and start it again with the same
      conversation.
      Result: only the last reply and **Scroll up for earlier messages** show.
  12. Scroll up once over the messages.
      Result: older replies come in above the last reply.
- **CV-74** Open a Conversation panel and check view widths 476, 700, 740, 936
  and 1,816 points in dark and light themes. Result: the body text size is 15,
  16, 17, 18 and 18 points. The text column is 431, 652, 689, 882 and 1,447
  points wide. The composer frame matches the left and right
  edges of the text column within 1 point. Show a code block with a line of 80
  characters at view widths 688, 740 and 936 points: the code block has no
  sideways scroll. Drag the panel edge slowly from 600 to 900 points while
  scrolled to the middle of the document: the text changes size three times and
  the first visible block stays the first visible block. Set canvas zoom to
  about 50 % and about 200 %: line breaks do not change.
- **CV-75** Display a paragraph with an `https` link on the first row and an
  `https` link on the second wrapped row at each automatic body size (15, 16,
  17 and 18 points). Result: the underline sits 3 to 4.5 points below the text
  baseline on both the first row and the second row.
- **CV-84** Change the text size in a long conversation.

  Use `--saved-session` and `--reuse-state` for both runs.
  See [Restart the candidate in the same state](../../../scripts/device-smoke/README.md#restart-the-candidate-in-the-same-state).

  1. In a Claude Code panel 936 points wide, start this command from the repository root in the fixture.

     ```bash
     ./scripts/conversation-smoke/replay_fixture.py --fixture scripts/conversation-smoke/fixtures/wide-conversation.txt --repeat 40
     ```

  2. Open a second Conversation panel at **Auto**.
  3. In the first panel, type `Harbor` in the draft field.
  4. In row 2 of the panel head, click **Text size**.
  5. Select **150 %**.

     Result: The messages and the draft grow on the click. No further input is necessary.
     The terminal keeps its rows and columns. It receives no input.
  6. Close Horizon.
  7. Start it again with the same private home.
     If a new session opens, open the saved board from **Menu** > **Sessions**.

     Result: The first panel keeps **150 %**. The second panel stays at **Auto**.
  8. Make the first panel 320 points wide.
     Open **Aa**, select **80 %**, then select **150 %** again.

     Result: **Aa** replaces the size label. The text changes on each click.
     The second panel stays at **Auto**.
     If there is too little space for **Aa**, it hides before it overlaps the tabs.
     See `text_size_tool_hides_before_it_overlaps_the_tabs`.
  9. Hold `Ctrl` and turn the wheel over the messages.

     Result: The canvas zooms. The text size of the panel stays the same.
  10. Set the view width to 2,200 points.
  11. At the end of the conversation, select **80 %**.

      Result: The text gets smaller on the click. **Turns** shows the last turn in full.
  12. Scroll up to an earlier message.
  13. Select **Auto**.

      Result: The same message stays in view. **Turns** shows the current turn.
  14. Scroll through **Turns**.

      Result: Each row shows one or two lines. No rows overlap. The messages stay in place.
  15. Run the tests for the frame that selects the size and for the work in that frame.

      ```bash
      cargo nextest run -p horizon-ui -- text_size_changes_on_the_frame text_size_reuses_slot_content text_size_lays_out_only_nearby_turns scrolling_up_keeps_the_wheel_distance
      ```

      Result: All four tests pass.
- **CV-109** Examine the **Text size** menu in a short Conversation panel.
  1. Make the candidate window 600 points high.
  2. Open a Conversation panel 520 points wide and 220 points high near
     the top of the candidate window.
  3. Type `Harbor` in the draft field.
  4. Click **Text size** in the panel head.

     Result: The full menu opens below the tool, in front of the panel.
     The menu stays at least 8 points from each window edge.
  5. Click the left end of the draft field outside the menu.

     Result: The menu closes.
  6. Click **Text size** again.

     Result: The panel hides no part of the menu.
  7. Click **90 %** where the row covers the draft field.

     Result: The menu closes. The tool shows **90 %**. The draft
     stays `Harbor`. The field gets no click.
  8. Move the panel near the bottom of the candidate window.
  9. Click **Text size**.

     Result: The full menu opens above the tool.
  10. Select **200 %**.
  11. Move the panel until the tool is just below the middle of the window.
  12. Click **Text size**.

      Result: The full menu fits on neither side. The menu opens above
      the tool and stops 8 points from the top edge. It shows **200 %**.
  13. Scroll to the first choice.

      Result: The menu shows **80 %**.
  14. Scroll to the help text.

      Result: Only the menu scrolls. The tool stays in place.
  15. Press `Escape`.

      Result: The menu closes. The tool still shows **200 %**.
      The draft stays `Harbor`.
- **CV-76** Do the checks of the session plan in the why strip:
  1. Start the candidate binary on an isolated desktop with a synthetic agent
     session.
  2. Print a first person message and an agent reply with a lane line that opens
     a title and a five-step plan.
  3. Print three more turns with lane lines that mark steps done and working,
     include one nonexistent step number, and include one long lane line that
     wraps over three terminal rows without a leading `|` or `- `.
  4. Print one more turn with `needs_you` and a `waits:` text.
  5. Examine the closed strip and the open sheet at panel widths 476, 820, and
     1,600 points in dark and light themes.
     Result: the closed strip shows five ticks, the `<done> of 5` count, the
     `Needs you` label in its shared state color, the elided waits text, and the accent left edge
     without overlap at 476 points. The nonexistent step number causes no extra
     tick or error. The open sheet shows one column (Why, Plan, Earlier) at 476
     points and two columns (Why and Earlier on the left, `PLAN` on the right)
     at 820 and 1,600 points, with vector green check marks for done steps, the
     active step highlight and pill, and the `NOW` box.
  6. Send a person message through the composer while the agent prints no new
     lane line.
     Result: the state word leaves the closed strip and the `NOW` box leaves
     the open sheet, while the ticks and count stay.
  7. Print an agent reply with a new `plan:` line that has a different step
     count.
     Result: the ticks and count update to the new plan.
  8. Turn `features.conversation_why_strip` off in the private settings store
     and restart the candidate binary.
     Result: the strip row does not show.
  9. Run `cargo nextest run --locked -p horizon-ui -- why_strip conversation_why`.
     Result: all tests pass, including all five state words, drop order at 476,
     380, and 300 points, contrast ratios in both themes, keyboard order, ten
     steps scroll, and zero idle layout rebuilds or repaint requests.
- **CV-134** Compare a Codex reply in **Terminal** and **Conversation**
  on a local panel and on a paired away desktop (`CONV-129`).
  1. Use a sample with three questions, a list of choices after each
     `?` title, and an answer after each `↪ Re:` title. Include one long
     title that continues on a second row. Confirm the marks start in
     the first column. Both titles use one accent color. Include a
     `↪` and space at normal intensity with dim text from `Re:` through
     the last word on the second row. Check again with the arrow dim too.
  2. In **Conversation**, read each printed title once, in order, as
     ordinary text with its mark. There are no code boxes or buttons on
     these lines. The choices, answers and final reply remain. Check a
     narrow panel too. A repeated title in **Terminal** appears again
     with its second mark.
  3. Check that the live queue still shows a single waiting card.
     An open form keeps its existing controls. A fenced example stays
     code. Use one sample where the answer comes directly after a tool.
     The answer is ordinary text below the tool, not in its output and
     not in a code box. Run `cargo nextest run --locked -p horizon-conversation --test
     codex_question_history` for the cut, mixed style and update cases.
- **CV-130** Check the line breaks of an indented example.
  Run `cargo test -p horizon-conversation --test indented_reply`.
  In an isolated panel, print a one-color reply with a blank row,
  then `A poem:` at the two-space offset. Use four, six and four spaces
  for the next three rows. Conversation must show the label and the
  three lines in one code block. The middle line starts two spaces
  farther to the right than the other two. Repeat with list items
  or a single indented sentence. These must stay outside code.
- **CV-128** Open a Conversation panel on the home. Ask the agent to
  `Make a list. Put Fruit and Bread at the top level. Put Apples under
  Fruit and Pears under Apples. After a blank line put Lemons at the
  same level as Apples. Add a numbered list with a checked task inside
  the first item. End with a sentence outside the lists.`
  In **Terminal**, check that each inner marker is at least two spaces
  to the right of its parent. In **Conversation**, check that Fruit and
  Bread start at the same column. Apples starts to the right of Fruit.
  Pears starts to the right of Apples. Lemons lines up with Apples.
  The checked task is under the first numbered item. The last sentence
  is outside the list. Use **Find** for
  `Pears` and copy the item text. Check the match and the clipboard.
  Narrow the panel. A wrapped row stays in its item. In a separate
  reply, put `## Next` on a line directly after `1. Pack`. Indent a
  new Fruit, Apples and Bread list below the heading. Fruit and
  Bread must start a new outer list. Only Apples sits inside Fruit.
  The heading text may stay with Pack. Repeat on the paired away
  panel. Do the check with Claude Code and Codex.

  Use the sample below in a new reply on both panels.

      2024. Alpha 87
      2026. Beta 76
      2027. Gamma 65
        7. Left
        9. Right
      0. Start
      1. First
      1. Again

  | Step | Expected result |
  |---|---|
  | Compare **Terminal** and **Conversation**. | The years are 2024, 2026 and 2027. The words keep 87, 76 and 65. |
  | Make the panel narrow. | The inner list shows 7 and 9. The last three items show 0, 1 and 1. |
  | Make the panel wide again. | All numbers stay the same. |
  | Add a blank line between 2024 and 2026. | Both years stay the same. |
  | In a new reply, put `007. Tag` and `1234567890. Reference` on separate lines. | Each digit shows. |
  | Repeat the sample in a code block. | All numbers stay in the code. |
  | Send the sample as a message. | The message shows the original numbers. |

  On each desktop, use a test terminal with 120 columns and 42 rows.
  Show a reply with `Intro`, a blank line and 1,025 numbered rows.
  Use two spaces before each number. Start with `1. station0001` and
  end with `1025. station1025`. Add a new message and a short reply.
  Scroll up to load the first page. Find `station1024` and then
  `station1025`. Each search must give one match. Close **Find**.
  Both rows must show in order just before the new message.
  Repeat with all 1,025 rows inside a parent item. Keep the last
  two items at the same indent. Put the next item at the parent level.

  Repeat the flat list with `1.` before every station. Keep the
  introduction. Find `station1024` and `station1025` again. Each
  search must give one match. Check that the last three stations
  each start with `1.` and appear once, in order, on separate
  lines. Add a blank line and `Landing.` to the same reply. Both
  the closing line and the next message must remain in order.
  Check that a link, code or a task in the next list cannot
  extend the plain text or add a new action in that slot.
- **CV-82** Open the conversation gallery at view width 936 points in dark and
  light themes and scroll to the emphasis block. Result: emphasised prose words,
  bold emphasised words, emphasised links, and emphasised words in headings,
  list items, quotes, and table cells use the italic face of the UI typeface
  (matching the reference crop) with the same baseline and row height as upright
  text. Emphasised inline code keeps the slanted monospace look of before.
  Emphasised CJK text, which the italic face does not have, is upright.
  Open a composer plan card with an emphasised word: the word uses the italic
  face.
- **CV-26** Select text from one block into the next and copy it. Click
  **Copy** on a code block. Result: the clipboard has the selected text, then
  the code only.

  1. In a narrow panel, find a short heading with a paragraph below it.
  2. Drag from the first character of the heading to the space after the paragraph.
     Keep the pointer inside the text column on the last line.
  3. Copy the selection.
  4. Repeat the drag in the opposite direction.
  5. Copy the selection again.
     Both copies must include the heading and the paragraph through the last character.
  6. In a wide panel, repeat with two paragraphs and a link at the end of the second paragraph.
  7. Click the space after the link.
     The click must clear the selection. The link must stay closed during the drag and after the click.

  To check the last selected line after a scroll, use a test receiver
  that counts input bytes. Use the heading `High tide`, a paragraph
  that says `First stop.` and a list that starts with `Spring`.
  Include enough text below the list to let you scroll.

  1. Set the panel size to 900 × 760 points at normal canvas scale.
  2. Set **Text size** to 200 %.
  3. Scroll to the top with all three lines in view.
  4. Drag from the start of the heading to the space after the period on the second line.
  5. Copy the selection.
  6. Repeat steps 4 and 5 in the opposite direction.
     Both copies must contain `High tide` and `First stop.`.
     Neither copy can contain `Spring`.
  7. Repeat steps 3 to 6 at a panel height of 825 points.
  8. Repeat with the end of the selection just before the period.
     Both copies must now end with `stop`.
  9. Repeat with a link after the period and the endpoint in the space after the link.
     Both copies must end with the link text. The link must stay closed.
  10. Repeat steps 3 to 6 with a code block in place of the list.
      The language name and code must stay outside the selection.
      The receiver must get zero input bytes from all copies.

  Click the empty composer field. Then, without a click in the transcript,
  drag across two paragraphs of an agent answer and press the copy shortcut
  (`Ctrl+C` on Linux, `Command+C` on macOS). Result: the clipboard has the
  selected text and the agent gets no key. Click the empty composer field
  again, so that no text is selected, and press `Ctrl+C`. Result: the agent
  gets the interrupt key. Do the same steps on an away panel. Result: the
  same.
- **CV-27** Click an `https` link. Result: it opens. Make the agent print a
  `file:` link and a `javascript:` link. Result: they are not links. When
  the label of the `file:` link is its path, the path has the look of inline code
  (`CONV-345`).
- **CV-27a** Display a colored OSC 8 `https` link inside parentheses, for
  example `(tide guide (https://example.com/tides)).`, next to an unlinked
  colored inline code token such as `water_depth` in dark and light themes.
  Result: the link stays blue (`ACCENT`) with an underline (not a monospace code
  box), the parentheses stay plain and unlinked, and the inline code token uses
  the base text color on a soft tint (not blue).
- **CV-27b** Use an isolated desktop with a test URL handler that records the
  address without starting a browser. In a reply show an OSC 8 label
  `Project plan` for `http://demo-hub:8846/#plan`, a literal copy of the
  address in parentheses, and an HTTPS link. Use a narrow panel. Each local
  address must appear once. Click the first and last letters. Each click
  must deliver the exact address with its port and fragment. Click the
  label, the parentheses, the same address in a submitted prompt and
  `http://demo-hub:70000/#plan`. These clicks must deliver nothing.
  The HTTPS link must still open its own target. Show the plain text
  `See https://example.invalid/kart.` in a reply. A click on the address must
  deliver it without the period. Switch to **Terminal**
  and back. The reply must keep the same text and links.
  Use `https://example.invalid:8443/entry/archive/tide-facts/june-2026#plan`
  for a second OSC 8 link. Show the address across two rows.
  Put the same target on both parts. Start the second part with `/june`.
  Check for one address without a space. Click each part.
  The handler must receive the full target for each click.
  Repeat with two different targets. Keep the space between the labels.
- **CV-27c** Use the isolated desktop and the test URL handler from
  CV-27b. Print `[Map](http://demo-hub:8846/#plan)` and
  `[Guide](https://example.invalid/kart)` in two separate plain reply
  paragraphs. Use a narrow panel. Each paragraph must keep all its
  characters. Only the address must have an underline. Click the first
  and last characters of each address. Each click must send only that
  exact address to the test handler. Click the labels and parentheses.
  The handler must receive nothing. Repeat with a wide panel. Change to
  **Terminal** and back. Check the addresses again. Repeat the check
  with the same text in a prompt, a quote and code. Check an address
  with a space in it. These examples must give no new click action.
  The same restriction applies when a terminal color gives the address
  the style of code.
- **CV-283** Print a reply with a table of eight columns and one line of text
  below it. Each column has a value of about 30 characters. Use a panel of
  500 points.
  1. Look at the right edge of the table.
     Result: the last column in view has a fade, and a bar is below the table.
  2. Scroll the table to its last column with the bar.
     Result: the last column is in view and the fade is gone.
  3. Make the panel wide until all columns are in view.
     Result: the table has no bar and no fade.
  4. Do steps 1 to 3 in the light theme and with the table in a prompt.
     Result: the fade has the color of the area behind the table.
- **CV-284** Use the isolated desktop and the test URL handler from CV-27b.
  Print a reply with a table that has `http://demo-hub:8080/status` in one
  cell and `see demo-hub` in another cell.
  1. Click the address.
     Result: the handler receives that exact address one time.
  2. Click `see demo-hub`.
     Result: the handler receives nothing.
  3. Send the same table as a prompt and click the address.
     Result: the handler receives nothing.
- **CV-285** Print a reply with two code blocks.
  1. Click **Copy** on the first block and keep the pointer still.
     Result: the button shows **Copied** and does not move. The second block
     still shows **Copy**. The clipboard has the code of the first block.
  2. Wait two seconds.
     Result: the button shows **Copy** again without a movement of the pointer.
- **CV-287** Print a notice of a background command with a long name and a
  long exit text, alone between two replies. Use a panel of 500 points.
  1. Look at the row of the notice.
     Result: the result ends with an ellipsis inside the row. The start of the
     label before it is readable.
  2. Click the row.
     Result: the open row shows the full label and the full result.
  3. Make the panel wide until the full result fits.
     Result: the result has no ellipsis.
  4. Do steps 1 to 3 in the light theme.
     Result: the results are the same.
- **CV-28** Open agent panels in the dark theme with text in the Conversation
  view so panels stay visible beside **Settings**. Open **Settings**, click
  **Light** under **Theme**, click **Save**, and close **Settings**. Switch
  back to **Dark** the same way. Result: each conversation line in each visible
  panel stays readable after each switch, with no wrong or missing glyphs.
  Known limit: use text that the bundled fonts have for this step (Latin,
  Greek, Cyrillic, Chinese, Japanese or Korean). Hebrew letters, Arabic
  letters and some emoji show as empty boxes in the two views and at each
  text size, because the fonts of Horizon do not have them and Horizon does
  not shape right-to-left text. Other emoji show as symbols in one color.
  This is not a failure of the step. See
  [the platform support](../../platform-support.md#panels-and-the-board),
  note 4.
- **CV-66** Do the checks of the why summary. Run
  `cargo nextest run --locked -p horizon-conversation -- why lane`,
  `cargo nextest run --locked -p horizon-conversation --test lane_reader`, and
  `cargo nextest run --locked -p horizon-core -- panel::conversation::tests::why`.
  Result: all tests pass. The summary holds at most 9 person messages, newest
  first, plus the folded lane summary when the session has a valid lane line. A
  local slash command is not a message and keeps a lane fresh. A short answer
  carries the question that it answers. An ask does not contain the attached
  file paths: the leading upload paths and the quoted file paths go, and a
  message with only attached paths is not an ask (`CONV-145`). Each text has
  its limit and shows
  control characters as visible escapes. The worker keeps the summary on the
  same revision as the document, reuses it when unchanged, and clears it on
  fallback, reset or cancel.
- **CV-83** Check quiet trailing lane rows in the conversation message list
  (`CONV-79`):
  1. Run
     `cargo nextest run --locked -p horizon-conversation -- lane`,
     `cargo nextest run --locked -p horizon-core -- panel::conversation::tests::find`,
     and
     `cargo nextest run --locked -p horizon-ui -- lane_row conversation_body state_marks`.
     Result: all tests pass. Every state word, slug, and detail renders from
     `LaneLine::row_text`, passes 4.5:1 contrast on `PANEL_BG` in both themes,
     scales from `metrics.body_size`, aligns to the left column edge with no
     box or icon, keeps the scroll anchor across streaming and flag toggles,
     copies the drawn text on selection, agrees with find counts and lines, and
     performs zero layouts, zero parses, and zero repaint requests on steady
     idle frames.
  2. Start the frozen candidate binary on an isolated desktop with a private
     home and a synthetic Claude-shaped stand-in session that prints: a person
     message; agent messages ending with a lane line in each of the five states
     (`working` with `next:`, `needs_you` with a long `waits:` that wraps,
     `waits` with `waits:`, `parked`, and `done`), including one lane line that
     wraps over three terminal rows; a tool run beside a lane row; an agent
     message that explains the format in a middle paragraph; and an agent
     message whose lane line follows a sentence in the same paragraph.
  3. Inspect the panel in dark and light themes at view widths 476, 740, and
     936 points.
     Result: each trailing valid lane paragraph shows as a quiet text row
     (state word, monospace slug, optional detail) flush with the left column
     edge and with no box, border, pill, or icon. The long `waits:` text wraps
     inside the column with no ellipsis. The three-row wrapped lane line shows
     as one quiet row. The middle format-explanation paragraph and the
     same-paragraph lane line keep their raw text. State word colours match the
     sidebar attention word table, and sizes scale with body size next to the
     tool run row.
  4. Turn `features.conversation_why_strip` off in the private settings store
     and relaunch at view width 740 points in dark and light themes.
     Result: every trailing lane line renders as its raw `[lane ...]` paragraph
     with no quiet row substitution.

- **CV-29** In the checkout, run
  `cargo nextest run -p horizon-conversation --test markdown --test highlight`.
  Result: the run passes. It includes the check that terminal text written as
  plain text cannot become a heading, a list, a table, a link or an image.
- **CV-91** Do the checks of finished plans, shared state colors, and the
  shared lane position rule (`CONV-87`):
  1. Run
     `cargo nextest run --locked -p horizon-conversation -- lane`,
     `cargo nextest run --locked -p horizon-conversation --test lane_reader`,
     and
     `cargo nextest run --locked -p horizon-ui -- why_strip conversation_why lane_row theme::tests`.
     Result: all tests pass.
  2. Start the frozen candidate binary on an isolated desktop with a private
     home and a synthetic stand-in session at view width 740 points.
  3. Print a person message, then an agent reply that ends with a standalone
     `working` lane line with a three-step plan, then a reply with `1 done`,
     then a reply that ends with `done` and marks no other step.
     Result: the closed strip shows `3 of 3`, three done ticks, and `Done`.
  4. Click the strip to open the sheet.
     Result: the `PLAN` section shows three done steps with green check marks
     and no active step pill.
  5. Close the sheet, then print an agent reply whose last paragraph holds a
     sentence, an example `working` lane line for the same lane, and one more
     sentence.
     Result: the strip still shows the finished lane, and the message list shows
     no lane row for that paragraph.
  6. Print one reply for each of the five states (`working`, `needs_you`,
     `waits`, `parked`, `done`) as a standalone last paragraph.
     Result: the strip and the newest lane row show the same state word and the
     same state word color for each state.
  7. Repeat steps 2 through 6 in both dark and light themes.
     Result: every state word keeps the same color in the strip and in the row
     in both themes.
- **CV-90** Examine Goal row replacement and the `STARTED WITH` section (`CONV-86`):
  1. Run
     `cargo nextest run --locked -p horizon-conversation started_with`
     and
     `cargo nextest run --locked -p horizon-ui -E "test(started_with) | test(goal_tests)"`.
     Result: all tests pass. Local and synced away mirror panels hide the Goal
     row when the strip shows, keep equal PTY rows and columns, and run zero
     idle layouts and zero idle repaints.
  2. Start the frozen candidate binary on an isolated desktop with a private
     home and a synthetic Claude-shaped stand-in session that writes a
     transcript for its brief `Goal` and logs `stty size`.
     Result: before the first summary, the panel shows the `Goal` row and no
     why strip.
  3. Let the session emit one person message, then open the why sheet in dark
     and light themes at widths 476, 740, and 936 points.
     Result: the `Goal` row hides, the why strip sits flush below the title bar,
     the message list gains 26 points, the logged PTY size stays equal, and the
     open sheet omits `STARTED WITH`.
  4. Run the stand-in session with four person messages, open the why sheet at
     each theme and width, and click the `STARTED WITH` link.
     Result: `STARTED WITH` shows above `WHY` with a `Go` link, the earlier
     list omits the first message, and the click scrolls the view to the first
     message.
  5. Run the stand-in session with twelve person messages and open the why
     sheet.
     Result: `STARTED WITH` shows the first message as plain text with at most
     two wrapped lines and a trailing `…` when cut, and no `Go` link.
  6. Switch the panel to **Terminal** view, then switch back to
     **Conversation** view.
     Result: **Terminal** view shows the `Goal` row with no strip, and the
     logged PTY size stays equal across the switch.
  7. Set `features.conversation_why_strip` to `false` in the private settings
     store and start Horizon again.
     Result: the panel shows the `Goal` row and no why strip.

- **CV-108** Examine the **WHY** sheet in a short panel (`CONV-103`).
  1. Open a Conversation panel with a stand-in agent that shows nine short
     person messages and their replies.
     Result: The **WHY** strip shows the last person message.
  2. Set the panel size to 380 points wide by 220 points high.
  3. Type `harbor` in the composer.
     Result: The **Send** button is active.
  4. Click **WHY**.
     Result: The sheet opens above the transcript and the composer.
     The sheet stays inside the panel body. The up arrow stays in view.
     The composer action row is out of view.
  5. Click in the sheet at the position of the **Send** button.
     Result: The sheet stays open. The agent gets no input.
  6. Scroll down inside the sheet to the last message in the list.
     Result: Only the contents of the sheet move. The up arrow stays in view.
  7. Click the up arrow.
     Result: The sheet closes. The composer shows `harbor`.
  8. Without a click, type ` lights`.
     Result: The composer shows `harbor lights`. The agent gets no input.
  9. Click **WHY**.
  10. Click just below the sheet at the lower edge of the **Send** button.
      Result: The sheet closes. The draft stays in the composer.
      The agent gets no input.
  11. Increase the panel height to 640 points.
  12. Click **WHY**.
      Result: The sheet opens below the strip. The composer stays at the bottom
      of the panel. The transcript does not move.
  13. Scroll up inside the sheet.
      Result: The first quote comes into view. The up arrow stays in view.
  14. Press `Escape`.
      Result: The sheet closes. The draft and the text cursor are in the composer.
  15. Repeat the test at a width of 936 points.
  16. Do the test in the dark theme and the light theme.
  17. Start a stand-in agent with a person message of `Åge by pøyl.` and an active task.
  18. At 100 % board zoom, set the text size to 200 %.
  19. Type a four-line draft and paste an image.
  20. Resize the panel to 320 by 220 points. Press Enter while the agent works.
      Result: The closed **WHY** strip shows the full height of the quote.
      Check the ring above `Å` and the part of `g` below the line.
      The field shows the draft and the refusal. The image count, **Stop**
      and **Send** stay in view. The agent gets no input.
  21. Open **WHY** and click the up arrow.
  22. Type one letter.
      Result: The quote stays in view. The letter appears in the draft.
      The image stays with the draft. The agent gets no input.
  23. Repeat steps 17 to 22 with 100 % text size in the other theme.

- **CV-334** Examine the clear line and the compact line (`CONV-334`,
  `SYNC-206`).

  Use an isolated Horizon window with private state. For steps 9 to 11, use a
  paired home and away desktop with the same candidate.

  1. On the home, use this stand-in script as the command of a test Claude panel.

     ```sh
     #!/bin/sh
     stty -echo
     banner() {
       printf '\033[38;5;209m ▐▛███▛█   Claude Code v2.1.99\033[0m\n'
       printf '\033[38;5;209m▝▜██████▀  Opus 5.5 · Claude Max\033[0m\n'
       printf '\033[38;5;209m ▝▝   ▝▝   Orchard\033[0m\n\n'
     }
     banner
     i=1
     while [ $i -le 900 ]; do
       printf '❯ Old question %s\n\n● Old answer %s\n\n' $i $i
       i=$((i + 1))
     done
     read -r next
     printf '\033]2;HORIZON_CLEAR:%s\007\033[H\033[J' "$HORIZON_WORK_OWNER"
     banner
     printf '❯ New question\n\n● New answer\n\n'
     read -r next
     banner
     printf '\033[38;5;246m∷ \033[3mConversation compacted\033[0m\n\n❯ Last question\n\n● Last answer\n'
     exec cat
     ```

     At a clear, the stand-in prints the marker of Claude Code (`CV-336`) and
     erases the screen.

     Result: The view shows `Old answer 900`. No message is dimmed.
  2. Scroll up until `Old question 700` is near the top of the view. Select
     **Terminal**, press Enter and select **Conversation** again.
     Result: The same message is at the same place. It is dimmed.
  3. Press `End`.
     Result: A line in the accent color goes across the full column, with the
     label `Conversation cleared`. Below it is
     `The agent no longer sees the messages above`. `Old answer 900` is above
     the line and dimmed. `New question` and `New answer` are below the line and
     have full contrast.
  4. Select the text of `Old answer 900` and copy it. Paste it into the composer.
     Result: The text is complete. Remove it from the composer again.
  5. Press `Home` again each time that an older page loads, until the top does
     not change.
     Result: `Old question 1` is the first message. All messages above the line
     are dimmed, also in the pages that loaded now.
  6. Open Find and search for `Old answer 450`.
     Result: Find shows the match above the line. Close Find.
  7. Open the **Why** sheet.
     Result: The sheet shows `New question` and no old question.
  8. Select **Terminal**, press Enter, select **Conversation** and press `End`.
     Result: A thin, quiet line shows `Conversation compacted`, with no second
     row. `New question` and `New answer` are not dimmed. The messages above the
     clear line stay dimmed.
  9. Open the same panel on the away desktop. Select **Conversation**.
     Result: The two lines look as on the home.
  10. Do step 5 on the away desktop.
      Result: The pages above the clear line load, up to `Old question 1`. They
      are dimmed.
  11. Close the network of the away desktop for 10 seconds, then open it.
      Result: The loaded pages, the lines and the reading place stay.
  12. Change the panel width to 320 points and do step 3 again at **200 %** text
      size.
      Result: The two rows wrap in the column. No text is cut.
  13. Do steps 3 and 8 in the dark theme and in the light theme.
      Result: You can read the dimmed text in the two themes. The clear line is
      easy to see, and the compact line is quiet.
  14. Start a second test Claude panel with a stand-in that prints `● Conversation cleared` as its answer.
      Below it, let the stand-in print the banner and `❯ /clear`, but no marker.
      Result: The words are an agent reply. There is no line, and no message is
      dimmed.
  15. In an isolated test panel, start Claude Code. Send a short question. When
      the answer is complete, type `/clear` and push Enter.
      Result: The clear line shows directly below the answer. The command, the
      input field and the footer do not show above the line.
  16. Ask for a long answer. While Claude Code writes it, type `/clear` and push
      Enter. Look at the view while the command waits in the queue.
      Result: No new line shows while the command waits. After the clear, one new
      line shows.

### 6.4 Composer

- **CV-30** Examine the composer in the dark theme and the light theme at view
  widths 476 points (15-point body, 23-point line at 1 pixel per point) and 936
  points (18-point body, 27-point line):
  1. Remove keyboard focus from the empty field.
     Result: the hint text has the same size as the conversation text above it.
     The field is 1 line tall (`23` points at 476 points wide; `27` points at
     936 points wide) and does not repaint when idle. The buttons, tiles, chips,
     and hint row keep their size.
  2. Click the field.
     Result: the field shows the focus ring and the caret, and grows at once to
     3 lines (`69` points at 476 points wide; `81` points at 936 points wide)
     with no animation loop. The action row stays fixed, and the transcript
     stays at the last line.
  3. Scroll the transcript up.
     Result: the transcript stays at that scroll position.
  4. Remove keyboard focus from the field.
     Result: the focus ring goes off, the field returns at once to 1 line, and
     the visible transcript text does not jump.
  5. Click the field again.
     Result: the field grows to 3 lines, and the visible transcript text does
     not jump.
  6. Type five lines with `Shift+Enter`.
     Result: the typed text has the same size as the conversation text above it.
     The field stays at 3 lines until the fourth line and grows line by line to
     5 lines. The transcript stays at the last line.
  7. Remove keyboard focus from the field.
     Result: the field keeps its 5-line height.
  8. Click the field.
     Result: the field keeps its 5-line height.
  9. In a panel at least 800 points tall, type four more lines with
     `Shift+Enter`.
     Result: the field stops at 8 lines (`184` points at 476 points wide; `216`
     points at 936 points wide) and scrolls inside.
  10. Press `Enter`.
      Result: Horizon sends the message, and the field returns to 3 lines.
  11. Remove keyboard focus from the field.
      Result: the field returns at once to 1 line.
  12. Resize the panel to its smallest height (220 points) at the 18-point text
      size.
      Result: the panel stays open, and the composer with its full action row
      stays in view.
  13. Click the field and type four lines with `Shift+Enter`.
      Result: the field height is not more than 30 % of the panel body height,
      and the field scrolls inside. The full action row stays in view. The
      transcript can be out of view at this panel height.
  14. Hold the primary pointer button on **Send** with a draft for 2 seconds,
      then release it.
      Result: **Send** does not move between press and release, and release
      sends the draft.
  15. While the agent runs, hold the primary pointer button on **Stop** for
      2 seconds, then release it.
      Result: **Stop** does not move between press and release, and release
      interrupts the agent.
  16. Type a draft. Hold the primary pointer button on **Send**, move the
      pointer off the composer, then release it.
      Result: Horizon sends nothing, and the draft stays in the field.
  17. Move the pointer across the unfocused composer without a click.
      Result: Horizon runs no continuous repaint once the pointer stops.
  18. With two lines of text in the field, widen the panel from 600 to 900
      points.
      Result: the field text changes size three times together with the
      conversation text, wraps again at each new size, and the first visible
      block of the conversation stays the first visible block.
  19. Use a test panel with a passive receiver. Click the messages and
      type `Bring a map`. Open **Details**, then type a space and paste
      `today`. Paste a small image. Check that the field contains
      `Bring a map today` and one tile. Switch to **Terminal** and back.
      Expect the same draft and zero bytes at the receiver.
  20. With the field focused, press `Ctrl+Escape` and type `R`. Expect one
      `R` at the receiver. Select the field again and type a letter.
      Only the draft changes. Repeat with a panel switch and a view
      switch in place of selecting the field.
  21. Run `cargo test --locked -p horizon-ui visible_field::` for text,
      space, paste, image paste and input method events with Enter in
      the same frame. Check for zero immediate and delayed input. A
      separate Enter on a ready panel delivers one complete message.
      While the panel works, the draft stays local.
  22. With the waiting preview of CV-132 visible, click in the transcript
      and type a digit. Expect it in the message field. Repeat after
      opening a choice form. The click and typing outside the field
      must neither choose an option nor send the digit to the terminal.
  23. On an isolated Wayland desktop, use the passive receiver of step 19.
      Use a test clipboard source that offers two formats together.
      Give it `map` in `text/plain;charset=utf-8` without a line break.
      Supply invalid PNG data for `image/png`. Type `Bring a ` and press
      `Ctrl+V`. Expect `Bring a map` in the field and zero receiver bytes.
      Press Enter once. Expect one message and one Enter. Repeat after
      a click in the messages. Repeat with a valid PNG. Expect one
      attachment and the original text before you send.
  24. Delay the clipboard response by two seconds. Change to **Terminal**
      before the response. Expect zero receiver bytes and an unchanged
      draft. Repeat with a return to **Conversation** before the response.
      Repeat from **Terminal** to **Conversation**. Then stay in
      **Terminal** and paste the invalid PNG with text. Expect only
      `map` at the receiver and no Enter. Check the same text after
      `Ctrl+Escape` in the field. Repeat step 22 with a clipboard that
      supplies invalid PNG data and the digit `2`. Expect zero bytes
      at the receiver.
  25. Repeat step 23 with a three-second delay. Try Enter before the
      source replies. Expect an explanation in the field and zero
      bytes at the receiver. Wait for the text. Expect `Bring a map`
      and zero bytes. Press Enter again. Expect one complete message
      and one Enter. Repeat with the Send button and a valid PNG.
      Expect the original text, one file reference and one Enter.
  26. Hold Enter or the Send button across the reply, then release.
      Expect zero bytes until a fresh press. Repeat after cancelling
      the read. The field must accept a new send with the old draft.
      Check two pending reads on one field. Cancelling one must leave
      the other active. Expire a read after 15 seconds. Its late reply
      must leave the field and receiver unchanged.
  27. In the field, type `Bring a map` and paste a large test image.
      Once the image writer starts, switch to **Terminal** before the
      file is ready. Expect zero input at a passive receiver. Return
      to **Conversation** and check for the text and one picture.
      Repeat on a paired panel. Expect no transfer on the switch.
  28. Repeat without switching views. Try Enter, then in a separate
      run try Send, while the image saves. Check for zero bytes and
      an intact draft after the picture appears. Send once more.
      Expect one picture reference, the text and one Enter.
  29. Run `cargo test --locked -p horizon-ui pasted_image::` for the
      same checks with a delayed reply, a simultaneous button release,
      two pictures that finish out of order, an independent panel,
      a failed save and a late reply after a timeout.
  30. Use a test panel with a passive receiver and **Working** status.
      Set the panel size to 320 by 320 points.
      Set **Text size** to 200 %.
      Paste one small picture into the message field.
      Type `one`, `two`, `three` and `four` on separate lines with `Shift+Enter`.
      Result: The field shows the full last line.
  31. Drag the bottom edge to a panel height of 220 points.
      Result: The field shows the full last line without another key.
  32. Press Enter.
      Result: The field keeps the text and one picture. The last line stays in view.
  33. Increase the panel height to 320 points.
      Scroll to the first line inside the field.
      Decrease the panel height to 220 points.
      Result: The field still shows the first line.
  34. Type `x`.
      Result: The field shows all of `fourx`. The receiver got no input.
  35. Repeat steps 30 through 34 in both themes.
- **CV-31** Send one line, then three lines. Result: in the Terminal view, the
  agent got the one line, and then the three lines as one paste.

  1. Run `cargo nextest run -p horizon-ui -- conversation_composer_tests::delivery`.
     The test clock holds the first Enter. The test receiver records the
     bytes for each panel. Check **Sending** above the field. Repeat
     with a full transcript. The empty field shows the same hint and
     the last answer stays in place until new content arrives. The line
     shows the first text and its file count. It hides attachment paths.
     Change the live state before Enter, then repeat without that change.
     The local line clears on cancellation and on Enter. Neither path
     adds a message to the list the agent reports as queued.
     Result: a second send leaves the draft and its picture in the field.
     The first message gets one Enter. A different panel can send.
  2. In an isolated panel, use a test program that keeps its input field
     open. Send two short messages less than 250 ms apart. Try both
     Enter and **Send**.
     Result: the field shows **Draft kept** for the second message.
     Only the first message reaches the test program.
  3. Switch to **Terminal** and back to **Conversation**.
     Result: the second message stays in the field. No new paste
     reaches the program.
  4. When the agent is ready, send the draft.
     Result: the second message gets its own paste and Enter. Repeat
     with two equal messages. Each explicit send after the wait works.
  5. Pair an isolated away desktop with a test home. Use a test panel
     that counts the text and Enter keys it receives. Type a short draft.
     Attach a small picture and wait for the home to save it.
     Result: the picture is ready. The program has no input.
  6. Disconnect the test home. Wait for **Offline**. Press Enter.
     Repeat with **Send** and with text alone.
     Result: the field keeps the draft and any ready picture. The
     message says the draft is not queued. The program has no input.
  7. Reconnect the test home and wait for a new reply in the panel.
     Result: the draft stays in place. The program still has no input.
  8. Send the draft. Send the same text again when the panel is ready.
     Result: the program receives the text twice and two Enter keys.
     A picture attached to the first message goes with that message only.
  9. Repeat on the paired desktop with 450 ms delay each way. After the
     first Enter, type a new draft while the first message is in flight.
     Watch the preview above the editor and repeat with a full transcript.
     Watch the first frame with the next draft. The preview must occur
     only once. Run `first_keystroke_in_a_full_transcript_does_not_repeat_the_delivery_preview`.
     **Sending** stays until each input of the message has a result. A home
     that submits a message itself gives one result (`ONE-INPUT-03` in
     [the publisher procedure](sync-publisher-v2.md)). An older home gives
     two. **Sent to terminal** appears briefly. The text below the status remains editable. Confirm
     the same last line position before and after the notice disappears.
  10. Disconnect after the test program receives the paste, before it
      receives Enter. Keep the link down for 20 seconds, then reconnect.
      Look for **Waiting for network**. Only an exact result for each
      input of the message can confirm delivery. Check the original receiver count
      and the new draft. The status adds no retries. Run
      `sync_delayed_receipts_distinguish_equal_prompts_and_keep_unknown_separate`
      to check slow, failed and late outcomes. Trigger a model switch
      before the key in `sync_refused_delayed_enter_keeps_the_unsent_message_and_the_next_draft`.
      The receiver gets only the paste. Both drafts remain available.
  11. Open a permission prompt on the home and send a message from the
      paired desktop before its panel shows the prompt (`CONV-163`).
      Result: the message comes back to the field with the reason of the
      home. Repeat with a new draft in the field. The new draft stays, and
      the refused message is in the list of unsent messages.
- **CV-324** Check the reason of a refused message after a break of the
  connection (`CONV-324`). Use an isolated test home and an isolated away
  desktop with **Full access**. Put a test proxy that can hold the packets
  between them.
  1. Run `cargo nextest run --locked -p horizon-ui -- reason_after_cut`.
     Result: all tests pass.
  2. Open the Conversation of the test agent on the away desktop. Open a
     permission prompt at the home and immediately send `North` from the away
     desktop.
     Result: `North` is back in the field. The line below the field tells you to
     choose a permission option or to press Esc.
  3. Hold the packets until the sign `Home offline. Check the connection.`
     shows. Do not touch the prompt or the draft.
     Result: the draft and the line stay.
  4. Release the packets and wait until the sign goes.
     Result: the draft and the line are there. The prompt at the home is open
     and got no input.
  5. Type one character in the field.
     Result: the line goes, and the text stays.
  6. Send a message to a working agent that takes no message during its turn, so
     that a line with a reason shows. Hold the packets. Let the agent
     end its turn. Then release the packets.
     Result: the line goes after the new connection. The draft stays.
  7. Hold the packets until the panel shows that the home is offline. Press
     Enter in the field.
     Result: nothing goes to the home. The line below the field is
     `Draft not queued. Send it when connected.` Release the packets.
     Result: the line goes when the home is back. The draft stays.
- **CV-327** Check that the reason of a refused message goes with its prompt
  (`CONV-327`). Use an isolated test home and an isolated away desktop with
  **Full access**.
  1. Run `cargo nextest run --locked -p horizon-ui -- prompt_reason`.
     Result: all tests pass.
  2. Open the Conversation of the test agent on the away desktop. Open a
     permission prompt at the home and immediately send `North` from the away
     desktop.
     Result: `North` is back in the field. The line below the field tells you to
     choose a permission option or to press Esc.
  3. Answer the prompt at the home. Let the agent work.
     Result: the conversation shows again, and the line is gone. `North` is in
     the field.
  4. Do step 2 again. Press Esc in the prompt at the home, so that the agent
     waits.
     Result: the line is gone, and `North` is in the field.
  5. Do step 2 again. Use a test agent that opens a second prompt directly after
     the first. Answer only the first prompt.
     Result: the line stays. It goes after the answer to the second prompt.
  6. Type text in the input field of the terminal at the home. Send `North` from
     the away desktop. Then start a turn at the home.
     Result: the line about the text in the terminal stays when the agent starts
     to work.
- **CV-32** Attach a PNG with the picker, drop a PDF on the panel and paste an
  image from the clipboard (repeat on a local panel and on an away mirror panel).
  Try an 11th file and a file above 20 MB. Result: each picture tile shows a
  decoded thumbnail in the fixed 56 by 56 point tile with no layout shift, the
  PDF tile shows `PDF`, and the two refused files show an inline message. Click
  a picture tile outside its remove button. Result: the picture preview modal
  shows the whole picture. Resize the window, zoom in, drag the picture
  and double-click it. Result: the picture keeps its proportions and returns
  to **Fit** as in [FOPEN-06](sync-mirror-file-open.md#fopen-06).
  Press `Esc` and then repeat with a click outside
  the modal. Result: the preview closes and focus returns to the composer field
  with the draft and tiles unchanged. Click the remove button on one tile.
  Result: the tile is removed and the preview does not open. If a mount that
  does not answer is available (for example a network mount whose server is
  stopped), drop 9 files from it, and then drop one local file on this panel
  and one on a second panel. Result: each local file shows its tile in less
  than 1 second, and after 10 seconds the panel with the 9 files shows the
  inline message `cannot read attachment`.
- **CV-32b** Use a panel that is 936 points wide. Type `A`, `B`, `C` and `D`
  on four lines with `Shift+Enter`. Set **Text size** to 200 %. Paste one
  small picture from the clipboard. Make the panel shorter in steps, down to
  the smallest height that the panel permits, in the dark theme and the light
  theme.
  Result: at each height the full action row with **Send**, the attach
  button and the model chip is inside the panel. First the message list
  becomes shorter until it has no height. Then the tile changes to the line
  `1 attachment`. Then the draft shows fewer lines, at least one, and scrolls.
  Then the line goes away, and the action row shows an attachment icon and
  `1 attachment` in place of the hint text. Nothing is drawn outside the
  panel, and at each height the tile, the line or the number is visible.
  At a height that shows the line, click the line `1 attachment`. Result: a
  popup opens inside the window with the tile, and the action row stays
  inside the panel. Click the line again. Result: the popup closes.
  Set **Text size** to 100 % and make the panel 190 points high. Result: the
  line `1 attachment` shows. Click the line. Result: the line changes to
  `Hide 1 attachment`, the full tile shows below the line, no popup opens,
  and the action row stays inside the panel. Click the line again. Result:
  the tile is hidden. Set **Text size** to 200 % again.
  Make the panel 220 points high. Result: the action row shows the number
  `1 attachment`. Click the number. Result: a popup opens inside the window
  with the tile, its remove control and the name of the file. Type `E`.
  Result: the draft gets the `E` and the popup stays open. Press `Escape`.
  Result: the popup closes, and the agent receives nothing. Click the number
  again, paste a second picture, and then click the remove control of one
  tile. Result: the popup shows one tile and the number is `1 attachment`.
  Remove the last tile. Result: the popup closes, and the action row shows
  no number.
  Paste one picture again.
  Make the panel tall again. Result: the tile shows without the line, and the
  draft has its four lines `A`, `B`, `C` and `D`.
- **CV-33** Send `What is in these files?` with the three files. Result: the
  agent reads each file. On an away mirror panel, each tile first shows the
  progress of its upload to the home and **Send** waits for it. Result: the
  agent on the home reads each file from a path on the home, and the
  Terminal view shows no path of the away desktop
  ([FDROP-07](sync-mirror-file-drop.md)).
- **CV-277** Check a drop with a refused file (`CONV-277`).
  1. Make a file of 21 MB and a small text file. Drop both files on the
     composer together. Do this five times. Remove the tile after each drop.
     Result: each time, the small file becomes a tile, and the message that
     the other file is too large stays on the screen.
  2. Drop only the small file.
     Result: the message goes away, and the file becomes a tile.
- **CV-278** Check Enter during the size check of a file (`CONV-278`).
  1. Run `cargo nextest run --locked -p horizon-ui -- being_checked size_check`.
     Result: all tests pass.
  2. Type a message. Drop a file from a slow network folder and press
     `Enter` immediately.
     Result: the message is not sent while the action row shows **Adding…**.
     The text stays in the field, and the file becomes a tile.
  3. Press `Enter`.
     Result: the agent gets the text and the file in one message.
- **CV-34** Type `/`. Result: the command list of the agent opens. Choose one
  command. Result: the agent gets it.
- **CV-35** Run this procedure in Claude Code and in Codex, in dark and light themes:
  1. Type a draft in the composer while the agent is idle.
  2. Click the model chip.
     Result: The chip shows the active model and effort. The model picker opens above the chip with the main models, **Effort**, **Agent access**, **More models** (when extra models exist), and the session-only note.
  3. Press `Esc`.
     Result: The picker closes, keyboard focus returns to the composer, the draft stays, and the agent receives zero bytes.
  4. Click the model chip, and then click outside the picker.
     Result: The picker closes, the draft stays, and the agent receives zero bytes.
  5. Click the model chip, move with `Up` and `Down`, and press `Enter` on the active model.
     Result: The picker closes, the draft stays, and the agent receives zero bytes.
  6. Click the model chip and select a different model or effort level.
     Result: The agent switches model in its own status line and next reply, the chip updates, the draft stays, keyboard focus returns to the composer, and Claude Code keeps its saved default in `settings.json`.
  7. Start a turn so the agent works, hover and click the model chip.
     Result: The chip is drawn disabled with a plain reason on hover, clicking it does nothing, and the agent gets zero bytes.
  8. Open a permission or question card, hover and click the model chip.
     Result: The chip is drawn disabled with a plain reason on hover, clicking it does nothing, the card stays open, and the agent gets zero bytes.
  9. Select a model that the agent refuses.
     Result: The composer shows the refusal error, the chip recovers to the active model, the draft stays, and saved defaults stay unchanged.
  10. Resize the panel narrow, pan it near the window edge, click the model chip, and open and close the picker ten times quickly.
      Result: The picker paints on top of the panel inside the panel and window bounds, sends zero bytes, and keeps focus and draft in the composer.
  11. Remove focus from an empty composer so the field is 1 line tall, and click the model chip. Close the picker, type 8 lines with `Shift+Enter`, and click the model chip again.
      Result: The field height stays steady with no jump when the picker opens, navigates, and closes. The picker anchors to the chip above the composer field without covering the caret line, clamps inside the panel, and runs zero idle repaints while open.
  12. Repeat steps 1, 2, and 6 on an away panel of a paired home (Claude Code and Codex).
      Result: The chip shows the home model name (never bare `Model` when known), clicking opens Horizon's picker with zero bytes sent, choosing another model sends `SetAgentModelAction` while Conversation view stays in place, and the chip updates to the new model.
  13. Start Codex with a model that its model list does not hold (for example a model of a configured provider), complete one short turn, and click the model chip.
      Result: The first row of the picker shows the model name of the chip, is marked as the current model, and has the text `Running now · not in the list`. The picker does not show `Model not reported`.
  14. Press `Enter` on that first row.
      Result: The picker closes, the draft stays, and the agent receives zero bytes.
  15. Click the model chip of a new agent panel before the agent reports a model name (the chip shows `Model`).
      Result: The picker shows `Model not reported` above the list and no row is marked as the current model.
- **CV-35a** Use an isolated desktop with a stand-in for each program.
  Use an idle prompt, a model list and an input counter. Keep the counter
  at zero in all steps. Do not use a real session or change any permission.
  1. Type a two-line draft in **Conversation**. Open the model picker.
     Select **Agent access**. Check **Access unknown**.
  2. Check the program help. With a complete Claude Code input box and
     a current auto label, check **Terminal shows Auto.** Remove that
     label. Check that the hint disappears. With a Codex prompt, check
     for `/status` and `/permissions` in the help text.
  3. Choose **Open Terminal**. Check that the same panel shows the prompt.
     Choose **Conversation**. Check that the draft and its focus return.
  4. Repeat with the arrow keys. Hold `Enter` on **Open Terminal** until
     the key repeats. Check that the view changes only after you release
     the key. Repeat in a narrow panel. Check both themes.
  5. Run `cargo test -p horizon-ui model_picker::access`. When the panel
     becomes read-only or an approval appears, `Enter` must send nothing.
- **CV-313** Check that a model choice keeps a text in the terminal (`CONV-313`).
  1. Run `cargo nextest run --locked -p horizon-ui -- model_picker::live_line`.
     Result: all tests pass.

  > **CAUTION:** USE A NEW TEST PANEL. A FAULT REMOVES THE TEXT IN THE INPUT LINE
  > OF THE AGENT.

  2. In an isolated test panel, start Claude Code. Send a short prompt and wait
     for the answer. Type `composer draft` in the composer.
  3. Change to the terminal view and type `terminal draft` without Enter. Change to
     the Conversation view. Select a different model in the picker.
     Result: the composer shows that the terminal input has unsent text. The two
     drafts stay, and the model does not change.
  4. Change to the terminal view and remove the text with Ctrl-U. Change to the
     Conversation view and select the different model immediately.
     Result: the model changes. `composer draft` stays in the composer.
  5. Do steps 3 and 4 again in Codex.
- **CV-36** During a long turn, streaming reply, or tool run in Claude Code and
  in Codex, check the composer with an empty field and with a multi-line draft.
  Repeat with a truecolor theme that draws the live chevron in bold neutral
  RGB, then drops bold before the space. The timer belongs in the status.
  The placeholder and footer must stay out of the reply. Try Enter with a
  draft while the response is held. The original turn must finish with no
  interruption and no second request. Send once after it finishes and check
  that the second request arrives once. In Terminal, queue two identical
  lines followed by a different line using the program's queue action. In
  Conversation, check the count of three and the order, then let the queue
  drain. An unstyled copy of the queue hint alone cannot produce a preview.
  Result: when empty, the red **Stop** button (with the `Stop (Esc)` tooltip)
  replaces **Send**; when a draft exists, both the red **Stop** button and
  the **Send** button stay visible.

  On a local panel or a mirrored panel connected to a home with
  `home-message-queue-v1`, check all five agent kinds (`Claude Code`, `Codex`,
  `Agy`, `Pi`, and `Grok`). Look for **Agent is
  working · Enter sends**. Press Enter. The field becomes empty, the receiver
  gets zero bytes while the agent works, and the message appears above the
  composer as a bubble with a dashed line (`CV-356`). Queue two
  messages while the agent works, let the turn finish, and verify the receiver
  gets one paste with both messages and an empty line between them, and one
  delayed Enter. Queue two messages while the agent works and click **Stop**.
  The receiver gets only the interrupt key, the two messages stay, and nothing
  goes out when the agent waits for input. Send a third message. The receiver
  gets only the third message, and the two messages stay. Type `/compact` while
  the agent works and press Enter. The field keeps the text, the receiver gets
  nothing, and the line shows **Commands wait until the agent is ready. Draft
  kept.** Run `cargo nextest run -p horizon-ui -- working_send`.

  Type ` now` after the refusal. The field shows `/compact now`.

  Send a message of three lines with a tool that types without a pause
  (`xdotool type --delay 0`, Shift+Enter between the lines, then Enter). Do
  this in a panel with a long conversation. The receiver gets the three
  complete lines in order, one time. Run
  `cargo nextest run -p horizon-ui -- enter_order`.

  Open a question with three options and keep the field empty. Type
  `fig 2 leaf` with the same tool and no pause. The field shows `fig 2 leaf`,
  and the receiver gets nothing. Do the same with a permission prompt and with
  a suggestion in the prompt of the agent. Then clear the field and press `2`.
  The receiver gets the answer `2` one time.

  On a mirrored panel connected to an older home without
  `home-message-queue-v1` (or with the older-home refusal fixture in
  `composer_column`), an unverified working agent kind such as Grok disables
  **Send**. Include a picture and repeat
  with a narrow panel. Look for **Not queued · Support unknown**
  between the draft and the buttons. Remove the text and leave the
  picture. The same line stays visible. Check that the field has no
  refusal before you try to send. Point to the hint for the explanation
  that the session has not confirmed how to queue a message.
  Move the pointer over the disabled arrow. Look for the tooltip
  **Not queued. Wait for Send.**
  Press the disabled arrow. Move the pointer away. Check for the same
  text once below the draft. Edit the draft to clear the message.
  Press Enter. Check for the same message and no input at the receiver.
  Check the picture and text after switching to Terminal and back.

  Check the controls in a short panel.

  1. Set the panel size to 320 by 220 points.
  2. Set **Text size** to **200 %**.
  3. While the test receiver shows work in progress, type four lines.
  4. Attach one picture. Check that the queue hint fits below the
     field even when the file count appears beside the model button.
  5. Press Enter.

     The refusal replaces the hint above the buttons. **Send** and **Stop**
     stay fully visible. Neither button covers the number of attachments.
     The receiver gets no input.

  6. If the refusal does not fit, scroll it to the end.
  7. Click the number beside the paper clip.

     Result: The picture appears. The receiver gets no input.

  8. Press Escape to close the pictures.
  9. In a new panel, repeat steps 1 to 8 at 50 % canvas zoom with ten pictures.
  10. When the receiver is idle, click the model button.

     Result: The model list opens if a catalog is available. The field
     keeps the text and all ten pictures.

  In a separate run, start with an idle test receiver and 120 pairs of
  synthetic messages. Type a line, paste two different pictures and
  scroll to a message near the middle. Note its first visible line.
  Hold **Send** as the agent starts work and release it. Check for the
  queue hint. Press the disabled arrow, hold it until the agent finishes
  and release it. The notice clears. The same line and both pictures
  stay in place.
  The receiver gets zero bytes across both gestures and
  the draft stays separate from any pending list. A fresh send delivers
  the text and both pictures once.
  On a separate test panel, use a receiver that records each input.
  Have it show a permission prompt immediately after the first paste.
  Send one line with a picture from an idle panel. Check for **Final
  Enter canceled. Check Terminal before retrying.** and the original
  draft with its picture. Use a test clock for the next run
  (`cargo nextest run -p horizon-ui -- prompt_after_paste_cancels_the_final_enter`).
  If a new draft and picture are in the field before the 250 ms delay
  ends, only that draft and picture stay in the field. Switch to **Terminal** and
  back. Let the receiver show an idle prompt. The notice clears.
  Press Up on the first row and Down on the last row, then click
  **Swap drafts** twice. Each draft shows its own picture and text.
  In a 320 × 220 panel at 200% text size, look for **Swap** or **↔**
  beside the attachment count. Check it with one and ten pictures.
  Check the same text on both pictures, then a picture alone
  in the first draft. Clear the current field and use **Restore draft**
  to bring the saved picture back without sending it.
  Run `cargo nextest run -p horizon-ui -- unsent::` to check a pending
  picture paste, a late file size check, a separate stopped prompt and
  the storage limit. Hold Send, press Up, then release Send. The
  earlier draft returns without sending it.
  In each run the receiver records one paste and no Enter. Check the
  notice in a short, narrow panel and in a wide panel.
  Start another long turn.
  Click **Stop**, and in a second run
  press `Esc` while the composer has focus. Result: the agent receives the
  interrupt byte (`\x1b`), the state returns to idle, the transcript shows the
  `Conversation interrupted` divider, and any draft stays in the field. In Claude Code, send a
  prompt and press `Esc` or click the stop button before the agent emits any
  reply. Result: the stopped prompt returns to the empty conversation composer,
  the terminal input field is cleared, and the next message sends without
  concatenated text. Repeat while the conversation composer already holds a
  second draft. Result: the second draft stays in the composer, the **Stopped
  prompt kept aside** banner offers **Swap into draft** and **Dismiss**, the
  terminal input field is cleared, and sending the second draft sends only the
  second draft. Switch to Terminal view, type text into the agent's input field
  without pressing `Enter`, switch back to Conversation view, and try to send a
  message from the composer. Result: Horizon refuses the send with a plain
  message, writes zero bytes, and leaves the terminal text intact. In Claude
  Code and in Codex, ask the agent to reply with spinner glyphs (`✽`, `✻`) and
  the text `esc to interrupt` in prose and in a fenced code block, and wait
  until the turn finishes. Result: the composer shows **Send** (not **Stop**),
  the answer text stays in the conversation, and the next prompt sends
  normally. During a working turn, click **Stop** three times and press `Esc`
  two times in one fast burst (in less than 600 ms). Result: the click on
  **Stop** keeps keyboard focus in the composer. The agent receives only one
  `\x1b` byte, also when it returns to idle in 100 to 150 ms and when focus
  moves to the panel terminal handler or to Terminal view. The agent does not
  open its transcript rewind browser. **Send** stays disabled for the 600 ms
  Stop window, so a click on the place of **Stop** cannot send a restored
  prompt. If a permission card or question card opens in that window, `Esc`
  cancels the card at once. If the person edits text in the composer in that
  window, **Send** and `Enter` operate again at once. Click **Stop** during a
  working turn, switch to Terminal view, wait until the turn stops, start a
  new turn in Terminal view, switch back to Conversation view while the agent
  works, and click **Stop**. Result: the agent receives one `\x1b` byte and
  the turn stops. During a turn that does not stop on the first **Stop**,
  click **Stop** again after 1 s. Result: the agent receives a second
  interrupt byte.
  In an isolated test panel, use the screen from
  `send_after_stop_distinguishes_the_queue_edit_hint_from_a_typed_draft`.
  Keep the queue visible and type a new message in Conversation.
  Do not send it yet. Click **Stop** and keep the screen
  unchanged for two seconds. With the cursor on the first letter of
  `Press up to edit queued messages` and every later letter dim, click
  **Send**. The receiver gets only the new message and one Enter after
  the interrupt. Repeat with the same words in normal type in Terminal.
  **Send** keeps the draft and writes nothing after the interrupt.
- **CV-37** With an empty field, press `Shift+Tab`. Result: the agent changes
  its mode. Type a word and press `Esc` while idle. Result: the agent gets no
  key. Start a turn so the agent works, keep text in the composer, and press
  `Esc`. Result: the agent gets `\x1b` (or `\x03` for Grok) and the draft stays
  in the field. Open `/status` or a permission prompt, keep text in the
  composer, and press `Esc`. Result: the open menu or prompt closes and the
  draft stays in the field. Press `Ctrl+Escape`. Result: the composer gives
  keyboard focus back to the panel.
- **CV-38** Ask the agent to run `ls`, edit a file with lines starting with
  `-`, fetch a URL, and present a plan in a mode that asks for permission.
  Result: the Bash card shows the command alone, the Edit card keeps unchanged
  `-` lines in neutral color, the Fetch card shows `url` and `prompt` as fields
  without key-hint chrome in the header, and the Plan card shows **Plan
  approval** with wrapped Markdown prose and the real options. Use a command
  that is wider than the card: the fade at its right edge stays inside the
  command box and does not cover the options below. Press `1` or
  click an option. Result: the chosen option runs.
- **CV-39** In Claude Code, ask for a single-question choice (`Ask · <topic>`
  with `Type something else`) and a multi-question `Ask <tabs> Submit` form
  with three single-select questions.
  Result: neither header leaks into the person bubble, the single-question card
  shows clickable options and free-text input, and no duplicate bottom reply
  bar shows. The multi-question card shows the tabs with the active tab
  highlighted, the `←/→ to switch` hint, the question and the options of the
  first tab. Click an option of the first tab. Result: the card shows the
  second tab as active, and the first tab has a check mark. Click the first
  tab in the tab strip. Result: the card sends `Left` and returns to the first
  tab. Answer the remaining tabs (including option `2`). Result: the card shows
  **Review your answers** with `Submit` active, one `<tab>: <answer>` row for
  each tab, and **Submit answers** highlighted to match the terminal cursor
  (never **Cancel**). The choices do not repeat the answers. Press `Enter` or click **Submit answers**. Result: your
  exact answers arrive at the agent. Ask for a single-question choice again.
  Type an answer that is not one of the options into the free-text input of
  the card and press `Enter`. Result: the answer arrives at the agent, the
  input becomes empty, no error shows and the card does not change into a
  confirmation. Ask for a form with three questions again. Double-click an
  option of the first tab. Result: only the first tab gets an answer, and the
  second tab waits for an answer. Ask for a single-question choice one more
  time, set the panel to 320 by 700 points and the text size to 150 %. Result:
  the choices wrap between words, and the card and the message field are in the
  panel together.
- **CV-132** Check the Codex questions that can wait (CONV-127).
  1. In the test workspace, start a local Codex panel with the stand-in
     below as its command. Use a terminal of 120 columns and 30 rows.

     ```sh
     python3 scripts/conversation-smoke/codex_queued.py
     ```

     The stand-in replays the four frames of
     `crates/horizon-conversation/tests/fixtures/codex-queued.pty`.
     Result: one card shows **The agent asks 2 questions**, **Which color?**,
     **Which shape?** and one **Answer** button. The reply above the card
     has no second copy of the questions, queue or `Working` row. The
     status line above the composer shows the `Working` status, and
     **Stop** shows to the left of Send (step 20).
  2. Type `2 ideas` in the composer.
     Result: the text stays in the field. The digit selects no option.
  3. Examine the card as the stand-in changes the count of seconds.
     Result: one quiet line changes from `20s` to `19s` and then goes
     away. The questions, **Answer** and the draft stay in view.
  4. Decrease the panel width to 380 points.
     Result: both questions fit inside the card. The composer stays in view.
  5. Click **Answer**.
     Result: the stand-in gets only `1b 5b 31 3b 32 44` (hexadecimal).
     The card goes away. The draft stays in the field.
  6. Select **Terminal**.
     Result: the form shows `1 of 2` and `Which color?`.
     Repeat steps 1 through 6 with `--activity` to change the activity
     label and its padding. The same card stays in view until you click
     **Answer**. The reply contains no status, count or shortcut.
  7. Repeat the test on an away desktop with **Full access** to a fresh
     stand-in panel on the home.
     Result: the home gets the same bytes. Both panels show the same form
     in **Terminal**.
  8. Run the boundary checks in the checkout.

     ```sh
     cargo nextest run -p horizon-conversation -p horizon-core -p horizon-ui -- codex_queue
     ```

     Result: one long question gives one card. An incomplete queue, a
     different turn or a code fence gives no **Answer** button.
     An interrupt, another group, unread terminal output or an open
     form between a message and its delayed Enter sends no Enter.
  9. On both desktops, start a new panel with a real agent in default
     mode. Use a model that supports asynchronous questions. Ask it to
     ask three questions together about the color, shape and type size of
     a badge. Ask for long questions that wrap at 72 columns.
     Use the true-color terminal with colored queue rows.
     Check the card while the working symbol changes and after the
     countdown ends. Make the panel shorter until the list scrolls.
     Result: the card stays in view. Scroll to the third question.
     The timer does not reset the list. **Answer** stays visible.
  10. Type a draft. Select **Answer**. If the panel still shows
      **Conversation**, select **Terminal** in the title bar. This tab
      stays in reach at 380 points.
      Answer each question in the terminal. Return to **Conversation**.
      Result: the agent receives the answers. The draft stays in the
      field. With **View & approve** access, **Answer** sends no key.
  11. Press **Answer** and hold the pointer button. Change the question
      group from another desktop. Release the pointer button. Repeat
      during a reconnect with the same questions.
      Result: the new group stays closed. If the view cannot prove
      which group is active, use **Terminal** to answer.
  12. Run `cargo nextest run -p horizon-core -- sync_queued_question`.
      Result: earlier input on the same panel blocks the opener. The
      subscriber sends no delayed `Shift+Left` after 500 ms or on any
      reconnect. Unacknowledged input for a different panel stays in order.
  13. Pause the away connection before the home receives **Answer**.
      Change the group on the home. Reconnect in less than 500 ms and
      repeat with a longer pause.
      Result: the new group stays closed. A new click opens the form once.
      Select **Terminal** and type a key. The home receives it once.
  14. Repeat on a local panel and an away desktop. Start the stand-in
      with `--ignore-first`. Wait for the countdown to disappear. Type
      `2 ideas` and click **Answer**. Leave the panel idle for two seconds.
      Result: the form stays closed. After one second the draft and
      **Answer** are available again. No automatic retry occurs. A fresh
      click opens the form once. Repeat with the pointer or Enter held
      during the pause. Releasing it must not open the form or send text.
  15. On the away desktop, delay outgoing traffic for more than one
      second after the click. Keep the connection and the group unchanged.
      Click **Answer** again before the first acknowledgement. Resume
      traffic within 500 ms of the second click.
      Result: the first opener expires. Only the second key reaches the
      terminal. Later input stays in order. If an earlier input is still
      pending, the card asks the person to check the connection and sends
      no key. A change of group or loss of access prevents a stale retry.
  16. Repeat the first two steps with `--activity --no-preview`. Wait
      for the timer to disappear. Check that the summary stays in view.
      A divider shows the count and shortcut. There is no **Answer**
      button or copy of the controls in the reply. The activity row is
      the panel status: **Stop** is available. Type `Draft` and push
      Enter. Check in **Terminal** that the stand-in shows no message
      and the group is still waiting. There is no Shift+Left or Enter.
      Press Shift+Left in Terminal. Return to **Conversation** and check
      that the draft is intact and the form appears once.
      Repeat with `--activity --no-preview --busy` on a fresh stand-in
      with a draft and with an empty field. The interrupt footer gives
      the same result. Enter sends the draft one time, because Codex adds
      a message to the turn that runs.
      Press Esc twice within 300 ms. Check that the stand-in shows no
      unexpected input and a draft stays intact. The captured terminal test
      `codex_queue_without_previews_keeps_the_live_status_escape_and_stop`
      checks the exact bytes for both footers.
  17. Start a real agent in default mode with a low automatic compaction
      limit. Ask it to ask one question about a fruit with two choices,
      and then to run short commands until it compacts its context.
      Wait for `Compacting context` and `Making room to continue.` above
      the queue.
      Result: the card shows **The agent asks 1 question** while the
      preview is in the last 80 rows. When the preview leaves these rows,
      the divider shows the count and shortcut. The reply contains no
      compaction status, queue or input box text. Run
      `cargo nextest run -p horizon-conversation --test codex_compaction_queue`
      for the captured screens.
  18. Use a terminal with a color theme that writes the Codex text in
      a gray, not in the default color. Start a real Codex 0.178 agent
      with a long task. Wait for the live status. Then let it ask three
      questions until only the count `? 3 questions` stays above the
      input field. Examine the panel in **Conversation** on the desktop
      and on an away device.
      Result: the reply ends with the last reply text or tool call. It
      contains no status row, `└` command row, queue rows or
      `› Ask Codex to do anything`. The status line shows the live
      status. **Stop** is available. With the queue, the divider shows
      `3 questions waiting. Use Shift+Left in Terminal.` Run
      `cargo nextest run -p horizon-conversation --test codex_themed_live_tail`
      for the synthetic screens.
      On a Device Sync client that shows an action for this divider
      (SYNC-170), use the action one time with **Full access**.
      Result: the question form opens in the terminal of the home and
      the client shows the open form. No answer is selected. Let the
      queue end, then send the request again from the same block.
      Result: the home writes nothing and the client gets a stale or
      expired result. Run
      `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -- waiting_questions`
      for the count on the wire, the refusal for an older home and the
      checks of the home.
  19. Repeat step 18 in a terminal without a color theme and with the
      theme. Ask the agent to run one short command and then to ask
      three questions in the same turn, so that the previews are
      directly below the command output.
      Result: the card shows **The agent asks 3 questions** with the
      three question texts. The reply ends with the command and its
      output. It contains no status row, queue rows or input field
      text. Run
      `cargo nextest run -p horizon-conversation -- codex_queue_after_a_tool_result codex_themed_queue`
      for the synthetic screens.
  20. Stop the agent while the card shows. Start a fresh stand-in panel
      with `--stop`. The stand-in counts each Esc key that it gets.
      1. Examine the composer while the card shows.
         Result: the card and **Answer** show as in step 1. The status
         line shows `Working`. **Stop** shows to the left of Send.
      2. Type `Draft`. Click **Stop**.
         Result: the stand-in removes the questions and the queue and
         shows `Interrupt keys received: 1`. The card, the status line
         and **Stop** go away. `Draft` stays in the field.
      3. Start a fresh stand-in panel with `--stop`. Type `Draft`.
         Push Esc two times in less than 300 ms.
         Result: the count is 1. `Draft` stays in the field.
      4. Repeat step 3 with an empty field.
         Result: the count is 1.
      5. Start a fresh stand-in panel with `--stop`. Type `2 ideas` and
         click **Answer**.
         Result: the form opens as in step 5 of this check. The stand-in
         shows no interrupt count. `2 ideas` stays in the field.
      6. Run the boundary check. A card whose status row the program
         does not prove must show no **Stop**, and Esc must follow the
         earlier rule.

         ```sh
         cargo nextest run -p horizon-ui -- codex_queue_card
         ```

         Result: the two tests pass.
- **CV-142** Open a waiting group during a local redraw (CONV-137).
  1. Follow CV-132 steps 9 and 10 on a local desktop with a fresh test
     panel. Type `Draft 23` while the questions wait. Click **Answer**
     once while the working symbol changes. Repeat with a second group
     after the countdown disappears.
     Result: a verified group opens once. The draft stays intact. The
     open form selects no answer. It is a question card (CONV-128), or
     **Question in Terminal** when the form does not have the known layout.
     The person must still choose each answer.
  2. Run the focused checks for the same recording with a worker read
     pending on the last layout pass.

     ```sh
     cargo nextest run -p horizon-ui -- codex_queue
     ```

     Result: a countdown tick before release sends only
     `1b 5b 31 3b 32 44` after the reader catches up. Changing the
     questions, opening the form elsewhere, further output, switching
     views, losing focus, scrolling, pressing again or waiting 250 ms
     sends no key. Typing `4` leaves `Draft 234` in the field and the
     terminal receives nothing. An ignored key needs a new click.
- **CV-133** Check the open Codex form (CONV-128).
  1. Follow steps 1 to 5 of CV-132 with the stand-in at 120 columns.
     After **Answer**, read the end of the reply in **Conversation**.
     Result: the reply ends before the queue. The card has `Question 1 of
     2`, `Which color?` and the choices as buttons. The draft stays.
  2. Select **Terminal**. Check the question, the choices and the row with
     the cursor against the card. Go back to **Conversation**.
     Result: the numbers of the choices agree. The draft stays.
  3. Repeat with the invented badge questions in step 9 of CV-132 and a real
     Codex 0.179 agent. Choose the second choice of the first question in
     the card. Type an own answer for the second question and push `Enter`.
     Result: Codex shows the second choice and the own answer after `↪ Re:`.
     No answer goes to a different question.
  4. Repeat step 17 of CV-132 and click **Answer**. Type an own answer in
     **Terminal** in the `Other` row, and do not submit it. Go back to
     **Conversation**.
     Result: the choices stay available. The card takes no second own
     answer. The reply contains no queue, question or status.
  5. Run both regression checks.

     ```sh
     cargo test -p horizon-conversation --test codex_question_once
     cargo nextest run -p horizon-core -- codex_queue
     ```

     A complete form keeps the same reply as the waiting frame. A cut
     footer or quoted example cannot establish a live form. The reader
     keeps a different preview. Full and incremental documents agree.
- **CV-39g** In Claude Code, open `/model`, expand `More models`, open `/status`,
  and dismiss each overlay. In Codex, open `/model` (`Select Model and Effort`)
  and the effort picker (`Select Reasoning Level`), check that a fresh Codex
  footer sets the model chip, check that `Explored`, `Ran`, and `Running` rows
  fold as tool rows, check that Codex permission cards separate `Environment:`
  and `Reason:` from the command box, and check that a streaming Codex answer
  with `esc to interrupt` in its footer shows the Stop button (`\x1b`). Result:
  each open overlay shows a neutral **Agent menu** card with **Open terminal
  view** (not a permission confirmation card and not inside the person bubble),
  submitting text while an overlay is open refuses without writing bytes, the
  refusal clears automatically when the overlay closes, and dismissed overlays
  leave no unnamed tool-call rows.
- **CV-308** In Claude Code, send one question and wait for the reply. Open
  `/config`. The focus is in the search field. Result: the card **Agent menu**
  shows with the title `Settings`, and the person bubble shows only `/config`.
  In Terminal view, push `Down` one time. Result: the card stays.
  Automated check: `cargo test -p horizon-conversation --test claude_menu_repaint`.
- **CV-309** Continue from CV-308. Use a panel with approximately 24 rows, so
  that the menu is taller than the space below the reply. Push `Esc` until the
  menu closes. Result: the question and its reply show one time, and no text of
  the start screen shows in a reply. Send the same question again. Result: the
  second question and its reply show below the first. The automated check of
  CV-308 also covers this procedure.
- **CV-39h** Start a synthetic agent script that enables DECSET 1004
  (`\x1b[?1004h`) and logs each received byte with a timestamp. Focus the
  panel, click the composer, and wait 4 seconds without input. Result: the
  byte log records `ESC[I` one time on focus entry and zero extra focus bytes
  during the 4 seconds. Click outside the candidate window to remove focus,
  then click back inside. Result: the byte log records `ESC[O` one time on
  focus loss and `ESC[I` one time on focus regain.
- **CV-39i** In Claude Code, ask for two multi-select questions in one form.
  Result: the card shows the two tab titles and the options of the first
  question with check boxes. The tab bar is not in the person bubble.
  Click two options, then **Submit**. Result: the terminal shows the same two
  ticks and goes to the second question. No other option gets a tick. Do the
  same for the second question, then push `1` on the review card. Result: the
  agent repeats exactly the options that the cards showed.
  Ask for one multi-select question. Tick one option, type an answer of your
  own and push `Enter`. Result: the agent gets the option and the typed text.
  Ask again. In Terminal view, move the cursor to the row `Type something
  else`. Go back to Conversation view and click the first option. Result: the
  option gets a tick, and the answer row stays empty.
  In Terminal view, move the cursor to the second option. Go back to
  Conversation view. Result: the second option has a light fill and no tick.
  Push `Space` with an empty field. Result: the second option gets a tick.
  Answer the question. In Terminal view, type `1. first`, push `Shift+Enter`
  or `Ctrl+J`, and type `2. Other`. Do not send the text. Go back to
  Conversation view. Result: no question card and no permission card shows.
  Remove the text in Terminal view.
  Automated checks:

  ```bash
  cargo nextest run -p horizon-conversation --test claude_question_rows
  cargo nextest run -p horizon-core -- question_plan
  cargo nextest run -p horizon-ui -- question_submit
  ```
- **CV-39j** Set the panel width to 380 points, then to 520 points. For each
  width, show a permission prompt whose second option names a long scope (for
  example `Yes, and don't ask again for commands that read files in
  /home/demo/tide-pool-survey from this project`), and a question whose
  options have descriptions of more than one line. Do the step at text size
  Auto and at 200 %, in the dark theme and the light theme.
  Result: each option label and each description shows its full text, the same
  words as in Terminal view. The text wraps inside its option. No text is cut,
  ends in an ellipsis, goes below a key badge or goes out of the card. The key
  badge is level with the first line of the label. Click the second line of
  the wrapped permission option. Result: that option runs.
  At a panel height of 640 points and a width of 380 points, the full card
  and the action row with **Send** are visible, and the message list is
  shorter.
- **CV-115** Set the panel height to its minimum, 220 points. Show a
  permission prompt that has a command of ten lines or more and a second
  option with a long scope. Do the step at the panel widths 380, 440 and 520
  points, at text size Auto and at 200 %, in the dark theme and the light
  theme, on a local panel and on a mirrored panel.
  Result: the card has the panel body alone. The draft field and the action
  row are not shown, and nothing is drawn outside the panel. The title of the
  card is one line. The choices show, with the selected choice in view. When
  not all choices fit, the list of choices has a visible scrollbar.
  Make the panel 900 points high and use a question of about 160 characters.
  Replay `scripts/conversation-smoke/fixtures/question-long.txt` for it. The
  files `question-one.txt`, `question-several.txt` and `question-multiple.txt`
  show the other card forms.
  Result: the question wraps and all its text is in view. Limit: the title of a
  card has at most four lines (CONV-110). At a panel width of 320 points and a
  text size of 150 % or more, the title of this question can end with an
  ellipsis. The full text is in Terminal view. Set the text size to
  Auto and compare the panel widths 520 and 2,400 points. Result: the text, the
  buttons and the key badges of the card are larger at 2,400 points, as the
  text of the conversation is.
  Turn the mouse wheel on the choices. Result: the list scrolls and each
  choice can come into view.
  Do the step again with a question that has a text of three lines and six
  options. Result: the same, and the card shows the line `Make the panel
  taller to write an answer`.
  Type some letters and push `Enter`. Result: the card stays open and the
  agent receives nothing.
  Make the panel 420 points high. Result: the card and the full action row
  with **Send** are inside the panel. The command preview or the question
  text shows one line or more and scrolls inside the card. The field is
  empty and has the keyboard focus.
  Type a draft, then make the panel 220 points high and then 420 points high
  again. Result: the draft is in the field, unchanged.
  Make the panel 220 points high. Push the key of an option of a permission
  card that is in view, with an empty draft. Result: that option runs, and
  when the card closes the composer is in the panel again.
  Make the panel 640 points high with a card open. Result: the card shows
  its full content and has no scrollbar.
- **CV-117** Open a 440 × 220 point panel. Use a synthetic question with
  six choices and a test program that logs every input byte. Leave the
  draft empty and start each case with option 6 outside the list.
  1. Hold `6`. The list shows option 6, marks it like a hovered choice
     and displays `Press 6 again to confirm`. The log must stay empty.
     Release the key and press `6` again. Check for one answer.
  2. Repeat with `Enter` to confirm. Try `Escape` instead. It should
     clear the mark and leave the card open with no input.
  3. Mark option 6 and press a different hidden option key. Check that
     the mark moves. In separate runs, scroll the mark out of view,
     click an empty part of the panel and move focus to another panel.
     Each action should clear the mark without answering.
     Repeat the click on empty space while pressing the confirmation
     key in the same frame. The byte log must stay empty. The
     `a_pointer_press_in_the_confirmation_frame_cancels_the_mark`
     test delivers both events in one frame for this check.
  4. Click a visible choice. Then try the key of a fully visible choice.
     Each should answer in one step.
  5. In a local panel, use a permission card with a long second option at 380 and 520
     points, at 100% and 200% text size. Check its last choice as well.
     A choice taller than the list should show its start and the note
     `Press 2 again to confirm. Scroll to read the whole choice.` for
     option 2. The first label line must be readable. Scroll that line
     out of view. The mark should clear, even if part of the description
     or border remains. A new card must not inherit the mark.
  6. Check the question cases in local and mirrored panels in both light
     and dark themes. For permissions on a mirrored panel, verify the
     switch to Terminal in CV-136. There is no mirrored card to mark.
  7. Use the synthetic `q4-two-questions.txt` fixture and a passive
     recipient that counts input without acting on it. Start at 520 × 340
     points, then drag the corner to 320 × 220. Verify the size in Canvas
     HUD. Repeat at Auto and 200 % text size with an empty draft, text,
     a staged image and both. Check that the tabs and first line of the
     label are visible. With an empty draft, press `1` for the tall first choice.
     Its label must remain readable after the confirmation hint wraps.
     Confirm once, then repeat with Enter in a fresh run. Check for one
     answer each. On a fresh mark, close the card without input. Reopen
     the same question. The first press must only mark it again.
  8. Repeat on the local permission fixture from CV-39f. Choose the
     refusal in the passive fixture. When the draft contains text or
     an image, option keys and Enter send nothing while the editor is
     hidden. Enlarge the panel and check the draft and attachment count.
     Scroll until only an edge of a choice is visible. A click on that
     edge must send nothing. Click the same option after its label is
     readable and check for exactly one answer. Run
     `cargo nextest run -p horizon-ui -- choice_confirm::short` to cover
     an edge that appears or disappears in the frame of a key or click.
  9. On a mirror, open the question with a passive tab summary at
     320 × 220 points. Repeat with full control and with permission
     to view and approve. Enlarge to 840 × 600, then return to the
     original size. The first label line stays visible. In the shorter
     view with a separate Reply field, the title may end with an
     ellipsis next to the tabs. At the larger size check the full
     title on its own line. Check that the fields and access still
     match the role and no input arrives at the sender during resize.
     Run `cargo nextest run -p horizon-ui -- short_mirror_shows` for
     the same check on a local pair.
  10. Keep the 320 × 220 point panel. Try canvas zoom at 50%, 100%,
      150% and 200% with both Auto and 200% text. Use a question with
      a passive tab summary and a permission prompt. Check the first
      label line with a draft and image. At 50%, repeat with an empty
      draft and a wrapped choice. Check the line again after a key
      marks the choice. Try a short refusal and a multiline refusal.
      Check that a long choice still has instructions for scrolling
      and confirming. Close the card silently in the fixture and
      count zero bytes. Check that the mark is gone on the next card.
      A passive tab summary may share a line with the title. Give
      interactive tabs a separate row even if the panel must grow
      before the answer is readable.
  11. Repeat step 9 at 50% canvas zoom with larger panel controls
      enabled. Full access still shows the label. With View & approve,
      only seven points can remain after the heading and separate
      Reply row. Check that the draft survives, the control remains
      available and the sender gets no input. Increase the panel to
      320 × 288 points and check the first label line again. Return
      to 320 × 220 points at 100%, 150% and 200% zoom and check the
      label and draft at each step.
- **CV-39b** For offline composer smoke without signed-in agent accounts, run
  the candidate binary in an isolated desktop with a synthetic agent script on
  `PATH` that enables bracketed paste and logs every received byte with a
  timestamp. Type and send a single-line prompt and a multi-line prompt, verify
  that the byte log records the bracketed paste followed by `\r` after
  `PROMPT_SUBMIT_ENTER_DELAY`, answer a question card by click and by digit
  key, trigger a working turn and click Stop, and switch to Terminal view.
  Result: every byte matches the expected sequence and Terminal view shows the
  same session state.
- **CV-39c** For offline command list and model control smoke without signed-in
  agent accounts, run the candidate binary in an isolated desktop with a
  stand-in agent script that replays a real recorded startup banner or status
  line with a model name and effort level (for example Claude Code's
  `c21-claude-wrapped-table.txt` banner `Opus 5.5 with medium effort · Claude Ultra`
  and footer `⏵⏵ auto mode on (shift+tab to cycle)`) and logs every received
  byte. Verify in both dark and light themes, at narrow panel width, and at
  canvas zoom 0.6:
  1. Type `/` in the composer. Result: the command list opens above the
     composer with the recorded commands for the agent kind.
  2. Type filter characters, press `Down` or `Up`, and press `Enter`. Result:
     the chosen command fills the draft and zero bytes are written until the
     next `Enter`. Press `Enter` again. Result: the byte log records the exact
     bracketed paste and delayed `\r`.
  3. Click the model control chip in the composer row. Result: the chip shows
     the current model and effort when known (never bare `Model` once known),
     and opens Horizon's anchored model picker when a catalog is loaded (or
     stays disabled with a reason and writes zero bytes when no catalog is
     loaded). Select another model from the picker. Result: the byte log
     records the model switch command and delayed `\r` while Conversation view
     stays in place, and when the agent prints a recorded confirmation line
     (for example `Set model to Sonnet 5.5 and saved as your default`), banner,
     or live status line, the chip updates to match.
  4. Press `Escape` while the command list is open. Result: the list closes,
     the draft stays, and zero bytes are written.
  5. Use a synthetic Codex catalog with a model named `Harbour`, ID
     `route-v2`, and levels `max` and `persistent`. Keep a draft visible.
     Replay `Harbour persistent fast · Context 38% left`, remove `fast`,
     then replace the status with `Model changed to route-v2 persistent`.
     The chip keeps **Harbour** and **Persistent** through all three updates.
     In a new run, also list a distinct model named `Harbour Persistent`.
     Replay `Harbour Persistent · context 38% left`. The chip shows the full
     model name with no separate level. Both runs keep the draft and write
     zero bytes to the terminal.
  6. Use a synthetic Pi catalog (`pi --mode rpc`) with `demo/pi-reasoner`
     (`Pi Reasoner`, levels `off` to `xhigh`) and `demo/pi-max` (`Pi Max`,
     levels `off` to `max`). Replay Pi's ruled editor and footer
     `↑1.2k ↓340 2.4%/200k (auto)   (demo) pi-reasoner • medium`. Click the
     model chip (`Pi Reasoner · medium`), select `Pi Max` and `xhigh`, and
     confirm `/model demo/pi-max` (`Model: pi-max`) and `/thinking xhigh`
     (`Thinking level: xhigh`) run and update the chip to `Pi Max · xhigh`.
     Then select `Pi Max` with `high` and confirm only `/thinking high` runs.
     With unsent text between Pi's editor rules, confirm a model switch refuses
     before the first key and keeps the draft intact.
- **CV-39f** For offline permission prompt and sub-pixel monospace glyph smoke
  without signed-in agent accounts, run the candidate binary in an isolated
  desktop with a synthetic agent script that renders a command permission
  prompt (with an agent description line outside the command), an edit diff
  permission prompt, and an unknown permission prompt. Verify in both dark and
  light themes, wide and narrow panels, and at canvas zoom 1.0, 0.8, and 0.6:
  1. The command code block contains only the exact command with dashed
     separator rules dropped; the agent description renders outside it in prose
     style labelled as the agent description. The edit diff box contains only
     the diff with dashed rules dropped, and long lines show a visible
     horizontal scrollbar.
  2. While a permission prompt is open, typing text and pressing `Enter`, or
     pressing `Enter` in an empty composer, keeps the draft, shows the refusal
     reason when text was submitted, and writes zero bytes to the byte log.
  3. Clicking an option button or pressing its option key writes only the
     option bytes to the byte log and advances to the next prompt.
  4. An unknown permission prompt shows a read-only card with **Open terminal
     view** and refuses free text, option keys, and `Enter`.
  5. At zoom 0.8 and 0.6, hyphens (`-`) and underscores (`_`) in commands,
     diffs, and tool output stay visible.
  6. Clicking **Terminal** shows the same session in Terminal view.
- **CV-39d** In Claude Code, ask for a command that needs approval, for
  example the removal of a build directory. When the agent asks for permission,
  type text in the composer and press `Enter`. Result: the draft stays, the
  composer shows why it did not send, and the agent gets no input. Open
  Terminal view. Result: the permission prompt is still open and unanswered.
- **CV-39e** In the checkout, run
  `cargo nextest run -p horizon-conversation -p horizon-core -p horizon-sync-protocol -E 'binary(permission_prompts) | test(permission)'`.
  Result: all tests pass. They replay the recorded permission prompts of each
  agent kind, prove that no screen with an open prompt accepts free text, and
  prove that Device Sync falls back to the terminal mirror while a permission
  prompt is open, refuses away composer submits (bracketed pastes, split-chunk
  pastes, paired follow-up Enters within `PASTE_ENTER_GRACE`, and
  `PromptDecision::ReplyText`) with zero PTY bytes, and passes direct terminal
  input (option digits, bare Enter, Escape, arrow keys, typed characters)
  unchanged. The home refuses one time an Enter that comes directly after one
  character without a name (SYNC-172). Text of two or more characters without the
  `direct_terminal_input` flag is a message, also from a device without the
  conversation capability, and the home checks it (SYNC-172).
- **CV-70** Open an agent panel in Conversation view with a code block or table
  that fills the text column. Resize the panel to 476, 700, and 936 points wide.
  At 476 points, type three lines in the composer. Result: at each width, the
  left and the right edge of the composer frame align with the left and the
  right edge of the text column above it within 1 point. Typing three lines
  grows the composer upward and keeps its two edges aligned.
- **CV-85** Verify agent startup, restore, and exit on both a local board and an
  away desktop paired with a home:
  1. **Local board:** Start Horizon with two restored agent panels. While panels
     start or restore before a conversation document exists, confirm they show
     Terminal view and no frame shows `This agent ended.`. Once live, confirm
     both panels show Conversation view with `Message the agent`. Exit one agent
     process for real. Result: only the exited panel shows `This agent ended.`,
     while the other live panel stays ready for input.
  2. **Away desktop paired with a home:** Open the home board on an away desktop
     while two live agent panels run at the home. Confirm no frame shows
     `This agent ended.` while connecting (panels show Terminal view until a
     document arrives), and once connected both synced panels with a document
     show Conversation view with `Message the agent`. Restart one live agent
     panel at the home: confirm the home emits
     `ConversationFallbackReason::Unavailable`, the away panel drops the stale
     transcript and shows Terminal view (never `This agent ended.` and never a
     stale live composer), and once the restarted agent is live again the away
     panel returns to Conversation view with the new transcript. Then exit one
     agent process at the home. Result: the home reports the exit
     (`ConversationFallbackReason::AgentExited`) so only that away panel leaves
     the live Conversation state, while the other synced panel stays in
     Conversation view with `Message the agent`.
- **CV-87** Verify composer write refusal while a Horizon-started model switch
  is pending (`CONV-83`) on both a local panel and an away panel:
  1. Open an idle agent panel in Conversation view with a loaded model catalog
     and start a model switch from Horizon's model picker.
  2. While the switch is pending (for example with a 3-second slow stand-in
     agent or a real Claude Code session), confirm Conversation view stays in
     place and the **Send** button is disabled.
  3. Type text in the composer and press `Enter`, click **Send**, try a slash
     command, try a paste, press forwarded keys (`Esc`, `Shift+Tab`), and press
     a permission-card key (`1`). Result: zero bytes from the composer reach the
     agent PTY (or away sync stream), the draft stays in the field unchanged,
     the inline refusal reads `A model change for this agent is already running.`,
     and the model switch still completes.
  4. When a real permission prompt opens while a switch is pending, confirm the
     prompt gets zero composer keystrokes during the switch and appears as a
     permission card in the same frame when the switch ends (success, refusal,
     or timeout). After the panel returns to idle, confirm submitting the draft
     succeeds normally.
- **CV-272** Check Up and Down in a long draft (`CONV-272`).
  1. Run `cargo nextest run --locked -p horizon-ui -p horizon-conversation -- history_steps composer::tests`.
     Result: all tests pass.
  2. In an isolated test panel, start an agent and send the message `first`.
     Wait until the agent is ready.
  3. Type one paragraph that uses four rows in the field. Do not use
     Shift+Enter. Press `Up` one time.
     Result: the caret moves up one row. The draft does not change.
  4. Press `Up` until the caret is in the first row. Press `Left` or `Right`
     to put the caret between two words. Press `Up` again.
     Result: the field shows `first`.
  5. Press `Down`.
     Result: the field shows the full paragraph, and the caret is between the
     same two words.
  6. Press `Up` to show `first`. Type `x`, and then press `Down` and `Up`.
     Result: `Down` does not change the text `firstx`. `Up` shows the
     paragraph.
  7. Do steps 3 to 5 again in a panel 40 columns wide, with a picture in the
     draft.
     Result: the results are the same, and the picture stays in the draft.
- **CV-273** Check the caret and undo in the composer (`CONV-273`,
  `CONV-274`).
  1. Type `one message` and press `Enter`. Press `Ctrl+Z` (macOS: `Cmd+Z`).
     Result: the field stays empty.
  2. Click in the field and click the `/` button. Type `mo`.
     Result: the field shows `/mo`, and the list shows only commands that
     match it.
  3. Clear the field. Send a prompt and press **Stop** immediately. Type `ab`
     before the banner **Stopped prompt kept aside** shows. Click
     **Swap into draft** and type `x`.
     Result: the `x` is at the end of the stopped prompt.
  4. Do step 3 again, but press `Ctrl+Z` (macOS: `Cmd+Z`) in place of `x`.
     Result: the field shows the stopped prompt, and `ab` stays in the banner.
- **CV-274** Check the arrow keys in the command list and the model list
  (`CONV-275`).
  1. Put the pointer above the composer, where the command list opens. Do not
     move the pointer. Type `/` and press `Down` two times.
     Result: the third command is selected.
  2. Move the pointer to a different row.
     Result: that row is selected.
  3. Make the panel so short that the command list shows only three or four
     rows. Type `/` and press `Down` until the last command is selected.
     Result: the list moves, and the selected row is always visible. `Enter`
     puts that command in the field.
  4. Clear the field and open the model list. Press `Up` one time.
     Result: the last row is selected and visible.
  5. Turn the wheel above the list.
     Result: the list moves and does not jump back.
- **CV-275** Check Enter with an input method (`CONV-276`).
  1. On a Wayland desktop with an active input method, type a message and
     press `Enter` without a composition.
     Result: the message goes to the agent after one `Enter`.
  2. Start a composition and press `Enter` to accept it.
     Result: the text goes into the draft. The message is not sent.

### 6.5 Images and embeds

- **CV-40** Ask the agent to name a PNG path inside the panel folder before the
  file exists, then create that PNG on disk and trigger a document update (or
  wait 2 to 30 seconds on an active frame). Also test a refused path outside
  allowed sources. Run this task in dark and light themes. Result: the missing
  path first shows `Image unavailable` without **Open**, in a box that has the
  same height as the loading placeholder. After creation, the picture loads
  off the UI thread, replaces `Image unavailable` in the same box at the
  correct aspect ratio with its dimensions and **Open**, and the text below
  does not jump. Record the screen Y coordinate of the text line below the
  picture in each state (loading, `Image unavailable`, picture). The
  coordinate must be the same in each state. Then scroll the picture fully out
  of view and back. Result: the picture has the box of its size, and the lines
  that were in view while it was out of view did not move. The refused path
  stays on `Image unavailable` and does not re-check.
- **CV-41** Scroll a conversation with 30 images. Result: no frame above the
  frame budget in the trace, and the texture memory stays below the budget.
- **CV-42** Ask the agent to name a file of a kind without a drawer. Result: a
  chip shows the file name and **Open**. Click **Open** three times on Linux,
  wait until each opened program started, then run
  `ps -o pid,stat,comm --ppid <Horizon PID>`. Result: no line has the state
  `Z`.
- **CV-43** Make the agent print a Markdown image with an `https` address.
  Record the network of the candidate (`ss -tnp` before and after, or the
  fixture network namespace with no route). Result: no request to that
  address.
- **CV-44** Run the standalone image gallery in dark and light themes and at
  150 % zoom with a 4096x4096 image next to other images:
  `cargo run --release -p horizon-ui --example conversation_gallery -- --images-demo --theme dark --width 1280 --height 960`,
  `--theme light`, `--images-demo --theme dark --zoom 1.5 --width 1280 --height 960 --scroll-y 2450`,
  `--bench-images-20`, and `--bench-images-30`. Result: two agent-sent
  pictures in one answer outside the working directory, plus wide, tall, tiny,
  4096x4096 huge, downscaled huge, and ten-in-one-message images render at the
  correct aspect ratio with rounded top corners, file name, and **Open** and
  settle without flicker; missing and refused paths show the same compact
  unavailable text without **Open**; unknown kinds show the file name and
  **Open**; `--bench-images-20` and `--bench-images-30` average less than 0.5 ms
  per frame.
- **CV-45** Run the automated checks of the file rule and the picture decode:
  `cargo nextest run -p horizon-core -- conversation_assets picture`.
  Result: all tests pass. A file inside an allowed source resolves. A path
  with `..`, a symbolic link out of its source, a named pipe, a network
  address and a file above the size limit are refused. A refused path gives
  the same text when the file is there and when it is not.
- **CV-46** Start the candidate binary on an isolated desktop with default
  settings and an agent panel that runs
  `scripts/conversation-smoke/replay_fixture.py --fixture scripts/conversation-smoke/fixtures/claude-images.txt`
  in dark and light themes at wide and narrow panel widths. Switch the panel
  between **Conversation** and **Terminal** with the row-2 view tabs (word-only
  labels with a 2 px accent segment on the hairline above the active word).
  Result: the Markdown picture in the panel folder and the agent sent-file
  picture outside the folder render with rounded top corners, dimensions, and
  **Open**; the missing file and the refused path show the same `Image
  unavailable` row without **Open**; the unknown-kind PDF shows its file name
  and **Open**; switching to **Terminal** shows the raw terminal and releases
  image textures, and switching back to **Conversation** restores the pictures.
  In a panel 2,400 points wide, each picture card is as wide as its picture,
  and a small picture has a card about 650 points wide. In a panel 520 points
  wide, each picture card fills the column. No card is an almost
  empty box across the panel.
- **CV-192** Check a picture path with a shell variable in a tool command
  (`CONV-144`). Run `cargo nextest run -p horizon-conversation -- tool_call_pictures`.
  Then start the candidate binary on an isolated desktop. Open an agent panel
  in **Conversation** with a stand-in script that prints two tool calls. Use a
  synthetic picture `<folder>/a.png` that is on the disk.
  1. Let the first command be `S=<folder>; cp $S/a.png out/`.
     Result: one card shows the picture. Its path is `<folder>/a.png`.
  2. Let the second command be `cp $UNKNOWN/a.png out/`.
     Result: no picture card and no `Image unavailable` row shows.
- **CV-69** Start the frozen candidate binary on an isolated desktop with a
  private home and two agent panels (one wide and one narrow) that run a
  stand-in script. The script prints a synthetic picture path whose file
  appears after 2 seconds and prints one text line directly below the picture.
  Run this task in dark and light themes. Also open a panel with 12 synthetic
  pictures in view (more than `MAX_IN_FLIGHT_DECODES = 8`) and capture a
  screenshot at about 300 ms after open. Result: while a picture loads or waits
  in the probe or decode queue on screen past the 120 ms anti-flash delay, it
  shows a rounded-8 skeleton placeholder with a subtle border and centered
  `Loading picture · <w> × <h>` (or `Loading picture`) text in readable
  `FG_SOFT` color that shimmers smoothly over a 1.4 s period, and no queued
  picture paints an empty body after 120 ms plus one frame. When the decoded
  picture replaces the placeholder, the screen Y coordinate of the text line
  below the picture shifts by 0 pixels in both wide and narrow panels and in
  both themes. With reduced motion active (`style.animation_time <= 0.0`,
  checked in `picture_placeholder_tests`), the placeholder shows a static
  skeleton fill and requests zero shimmer repaints.
- **CV-68** Start the candidate binary on an isolated desktop with synthetic
  files `~/work/out/tide-chart.png` and `~/work/out/tide-report.pdf` (887 bytes)
  outside the panel folder. Open an agent panel that prints a styled two-marker
  agent line with OSC 8 `file://` links and cyan SGR color:
  `› [image] ~/work/out/tide-chart.png (328.8KB) › [file] ~/work/out/tide-report.pdf (887 bytes)`.
  Switch the panel between **Terminal** and **Conversation**.
  Result: **Terminal** shows the raw styled marker line. **Conversation** shows
  one picture card for `tide-chart.png` and one file row for `tide-report.pdf`
  with **Open**. No raw marker text stays in prose, and no empty paragraph
  appears. Run `cargo nextest run -p horizon-conversation --test sent_file_markers`
  and `cargo nextest run -p horizon-conversation --test paged_document -- sent_file`.
  Result: all tests pass.
- **CV-97** Examine picture cards at rest and the **Open** control on local and
  mirrored panels (`CONV-93`):
  1. On a mirrored panel, exercise each stopped-request state: exhausted
     transient retries (`home is busy`), refused backend submit (`request
     refused`), home without `conversation-pictures-v1` (`home does not send
     pictures`), and unready stream (`stream not ready`).
     Result: each card shows its typed reason in the reserved box of the picture
     (never a bare static placeholder), requests zero repaints at rest, and is
     replaced when a later request succeeds (new stream or scroll back into
     view).
  2. Put a missing bare file name (`NotFound`) in view. Do not change the
     document and let the time advance.
     Result: the cache stops re-probing after `MAX_MISSING_REPROBES` (`4`)
     re-probes (`5` probes total) and stays at rest with zero repaints.
     Then let the document revision advance more than `4` times (for example
     with a streamed reply), write the picture file, and let the revision
     advance one more time.
     Result: each new revision sends one re-probe, within the per-picture rate
     limit. The picture loads after the file exists. A reconnect or wake also
     starts the re-probes again.
  3. On a local panel, click a ready picture, and then its **Open**. Click
     **Open** on an unknown-kind file row and on a failed picture (`TooLarge`
     or `DecodeError`).
     Result: the ready picture opens in the preview window of Horizon each
     time, and no other program starts. Push Escape to close the window. The
     file row and the failed picture open in the program of the desktop.
     On a mirrored away panel, hover over **Open** on an unknown-kind file row
     and click it.
     Result: **Open** is drawn disabled (not as an active link), shows
     `"This file is on the home device"` on hover and in assistive text, and
     opens nothing. For a picture on a mirrored panel, do
     [FOPEN-08](sync-mirror-file-open.md#68-fopen-08--click-a-picture-in-conversation-view).
  4. On a local panel, show a file row for a file with a name of 120
     characters. Set the panel width to approximately 380 pt, 620 pt, and
     900 pt. Hover over the name.
     Result: at each width, **Open** is fully in the card and the name does not
     overlap it. The name is on one line and ends with an ellipsis. The hover
     text shows the full name. A file row with a short name shows the full name
     at the left and **Open** at the right, as before.
  5. On a local panel, show a picture with a name of 120 characters whose file
     is not a valid picture (`DecodeError`). Set the panel width to
     approximately 380 pt.
     Result: the failed card is fully in the panel and has the height of the
     loading placeholder. The text `Could not decode image` is in the middle of
     the card. In the caption bar, the name is on one line and ends with an
     ellipsis, and **Open** is fully in the card after the name.
  6. On a local panel, write only the first half of a PNG file, and show it as
     a picture. Do not change the document and let the time advance.
     Result: the failed row shows `Could not decode image`. The cache sends no
     new request and requests zero repaints at rest.
     Then write the complete file and let the document revision advance one
     time (for example with a new reply).
     Result: the picture replaces the failure text in the same box. A file
     that stays corrupt gets at most one request for each new revision, within
     the per-picture rate limit, and keeps the failed card with no change of
     the layout.

### 6.6 Performance

Use `cargo build --profile profiling --features trace-profiling` and the same
board for the run before and the run after.

- **CV-50** Measure 12 idle conversation panels (`CONV-36`, `CONV-39`). The
  two results are open targets.
  1. Use a release build without tracing for the frame time. The spans of a
     traced build add time.
  2. Prepare three windows of the same size: no panel, 12 panels in the
     Terminal view, and the same 12 panels in the Conversation view. Give
     each panel the same text.
  3. Record the median time of 300 frames without a change in each window.
     Record the panel size, the commit and the machine.
     Result: the Conversation window takes less than 0.5 ms more than the
     window without panels. Record the difference from the Terminal window
     also. It does not decide the result.
  4. Leave the Conversation window without input and output for 30 seconds.
     Then count its frames for 30 seconds.
     Result: the regular poll asks for one frame each second, and nothing
     else asks for a frame. `CV-50a` needs this poll.
- **CV-50a** Put a local conversation in view, leave another outside
  the viewport and keep the pointer over empty canvas. After 8 seconds
  and again after 33 seconds of silence, let the programs write two
  lines together just after a poll. Record the time from the write to
  the first visible change and verify the new lines without moving the
  pointer. In the visible conversation the first unread event asks for
  one frame before the next regular poll. Further events before the read
  share it. The offscreen panel and a panel switched to Terminal make
  no such request. Check the requests with
  `cargo nextest run -p horizon-ui -- first_event_after_a_quiet_frame`.
  Check an event that arrives during drawing and a read that cancels a
  request with `cargo nextest run -p horizon-core -- terminal::wake::tests`.
  Measure idle and pointer costs separately in CV-50 and CV-53.
- **CV-51** One panel streams a long answer. Use an inert terminal
  that prints a reply with 320 numbered lines, one new line every 45 ms.
  Run once with each new line appended and once with the prompt and the
  growing reply redrawn from the top of the terminal on every update.
  Keep the viewport, text size and terminal width fixed. Include the
  last update. For each frame, sum the time spent in
  `show_conversation_body` across its passes and record the maximum and
  the count at or above 1 ms. Each frame must take less than 1 ms in
  both runs. Check that the view follows the last line, that the visible
  numbers agree and that the terminal received no input.
- **CV-280** One panel streams a long code block. Use the inert terminal, the
  measurement and the limits of CV-51.
  1. Print a reply with a Rust code block of 300 lines, one new line every
     100 ms, with syntax colors.
     Result: each frame takes less than 1 ms. The colors of a comment over 40
     lines stay correct.
  2. Drag over 40 lines of the code block and copy them. Search for a word
     that is on lines 4, 5, 10 and 40.
     Result: the copy has the 40 lines with their line breaks. Each match has
     its mark.
  3. Print a table of 40 rows and 6 columns, one row every 100 ms, and then
     text below it.
     Result: each frame with new text below the table takes less than 1 ms.
  4. Paste a draft of 500 lines in the message field and type 10 letters.
     Result: each letter shows in the next frame, and the field does not move.
- **CV-286** Open a tool group that gets more calls. Use the inert terminal
  and the measurement of CV-51.
  1. Print 20 tool calls with 20 rows of output each. Open the tool group.
  2. Print one more call each second, for 10 seconds.
     Result: each new call shows its name, its argument and its rows. The rows
     of the other calls do not change.
  3. Drag over three rows of output of the first call and copy them.
     Result: the copy has the three rows with their line breaks.
- **CV-52** Load the fixture conversation of 10,000 blocks and scroll through
  it with a script. Result: no frame above the frame budget.
- **CV-53** Move the pointer over the empty canvas with a script for 20
  seconds. Result: no conversation span in the trace. This result is an open
  target (`CONV-39`): on 2026-12-24 each frame drew all 12 conversations.
- **CV-54** Run this measurement separately from other CPU-heavy work.
  1. Run `cargo nextest run --locked --release -p horizon-conversation --test reader_fixtures --success-output immediate -- timing_budget`.
     Record the compiler, processor and the time printed for each fixture.
     After a warm-up, the fastest of five 2,000-line passes must be below
     5 ms for each of the four fixtures. The debug test has a different limit.
  2. Run `cargo nextest run --locked -p horizon-conversation --test incremental_differential -- overlapping_redraw_windows repeated_questions_and_answers`.
     Two successive redraws keep the later line IDs. A changed answer
     survives even when the prompt and completion status are the same.
     Ten identical exchanges without a redraw signal all remain visible.
     Check that each streamed prefix of the overlapping case agrees with
     a fresh read.
- **CV-150** Measure each movement of the text (`CONV-170`).
  1. Run
     `cargo nextest run -p horizon-ui --success-output immediate -- conversation_jump_tests`.
     Result: all tests pass. Each `JUMPS|` line shows a count of 0.
  2. Set `RUST_LOG=horizon=info,horizon::conversation_scroll=trace` for the
     candidate. Keep its log in a file.
  3. Open a Claude Code panel of 950 by 660 points with the command
     `scripts/conversation-smoke/replay_fixture.py` and the arguments
     `--live redraw,compact --start-after 14`.
     Result: the Conversation view shows 40 turns.
  4. Before the 14 seconds end, scroll up 14 wheel steps. Move the pointer out
     of the panel.
     Result: **Jump to live** is in view.
  5. Wait until the agent has printed its transcript again and has compacted it.
     Do not touch the panel.
     Result: the same messages stay at the same height on the screen in each
     frame. **Jump to live** stays in view.
  6. In the log, compare consecutive events that have `discarded=false`. The
     value `blocks` gives the content hash and the screen position of each
     visible message.
     Result: after the last wheel step, no message moves more than one physical
     pixel, and `following` stays `false`.
  7. Click **Jump to live**.
     Result: the newest message is in view.
  8. Open a new panel with the arguments
     `--live stream,tools,table,question,queue,status --start-after 14`. Do not
     scroll.
     Result: new text moves the older text up. No text moves down when the
     question, the queue row, the status line or a live tool row goes away.
     `following` stays `true`.
  9. Do step 8 again, but scroll up 14 wheel steps before the 14 seconds end.
     Result: no message moves.
  10. At the end of the conversation, type six lines in the composer. Then
      delete them.
      Result: the text moves up when the composer grows. It moves down together
      with the upper edge of the composer when the composer shrinks. No second
      movement comes after it. The distance from the last message to the composer
      is the same as before.
      Click the composer, and then click a different panel.
      Result: the composer gets smaller, and the text stays at its upper edge.
      Scroll up 14 wheel steps. Type six lines and delete them.
      Result: the messages do not move.
      Then open a new panel with the arguments
      `--live tall-question --start-after 14`. Do not scroll, and keep the
      pointer out of the messages.
      Result: the high permission card opens and goes away. No free space stays
      below the last message.
      Open a new panel with the same arguments. When the card is open, press the
      pointer button on a word above it and drag over the text. Keep the button
      down until the card goes away.
      Result: the text does not move below the pointer.
      Release the button and move the pointer out of the messages.
      Result: the text moves down one time, and the same words are selected.
  11. If you have recordings of terminal output, put them in one private folder.
      Each recording has three files. `NAME.bin` has the bytes. `NAME.idx` has
      one row for each read: the time in milliseconds, the offset and the
      length. `NAME.json` has `cols`, `rows` and `agent` (`claude`, `codex` or
      `agy`). Set `HORIZON_JUMP_STREAMS` to this folder and run
      `cargo nextest run -p horizon-ui --run-ignored only --no-capture -- recorded_sessions_do_not_move_the_text`.
      Set `HORIZON_JUMP_ONLY` to replay one recording.
      Result: each `REPLAY|` line shows a count of 0 after the width. If you
      have no recordings, write "not run".
  12. Set the panel height to a larger value.
      Result: the message area fills with text. No free space stays below the
      last message.
  13. Make the panel 2,700 points wide. If the minimap covers the lower right
      corner of the panel, push Ctrl+Shift+M. Scroll up 14 wheel steps. Note
      the first row that is completely in view.
  14. Drag the lower right corner slowly to 1,250 points, and then back to 2,700
      points.
      Result: the noted message stays at the top of the view. The text size
      changes in small steps. The outline closes and opens again without a step
      of the text column. At the end the noted row is at its first position.
  15. Open an agent that prints text before the person writes, in a panel of
      1,600 points or more. Scroll up. Send the first message from a different
      device or with the terminal of the panel.
      Result: the outline opens one time. The row at the top of the view stays
      in place.
  16. Scroll up in a conversation with more than one screen of text. Note the
      position of a row in the middle of the view. Press Ctrl+F, and then Esc.
      Result: the find bar covers the upper text. The noted row does not move
      when the bar opens or closes.
  17. Scroll to the first message of the conversation.
      Result: free space separates **No earlier messages** from the first
      message.
  18. Make a panel 1,600 points high with the arguments
      `--live long-group --turns 80 --start-after 14`. The agent prints 80
      turns, then 900 tool calls in one group, and then a reply of five lines.
      Do not scroll.
      Result: older messages fill the area above the tool group by themselves.
      The reply does not move while they come in. No request repeats after the
      panel is full.

### 6.7 Away devices

- **CV-60** Pair the second machine as an away device. Open a mirrored agent
  panel. Result: it shows the same blocks in the same order as the home
  workstation.
- **CV-60a** Keep the same older paragraph through a network break.
  1. Use a private test home with one inert recipient and an isolated
     away window. Let the recipient print 570 numbered pairs of questions
     and replies. At pair 407 repeat pair 234. Use both reader formats.
  2. Scroll up at least two pages without typing. Find 234 between 233
     and 235. Note the lines on each side and their positions. Have the
     recipient add 571. Type a short draft in the visible message field.
     The same reply must stay in view. No key may reach the recipient.
  3. Break only the test link for five seconds. Check that the home reports
     the device offline. Leave the home running. `CV-322` covers a home
     that stops.
     Compare the same two lines during the break and
     after the connection returns. Keep the draft and the same paragraph.
     The Conversation tab stays selected, with no empty document notice.
     Repeat with the Why strip enabled. No message or approval may reach
     the recipient.

     Repeat the break with a ready image in the draft. Remove it while
     offline. The tile disappears and the text stays. Paste a new image
     while the home remains offline. Expect an upload failure explaining
     why the new tile cannot stay. Try a drop and the file picker too.
     Press Enter. The draft stays, with no input at the recipient during
     the break or on reconnection.
  4. Click **Send** once after reconnection. Expect one message and one
     Enter at the recipient. The view must go to the end (`CONV-299`). The
     new message and its reply each appear once.
     Repeat at the bottom, where the view should follow the reply.
  5. Ask the recipient to show and withdraw an approval prompt without
     pressing a key. The prompt must be visible in Terminal. The panel
     must return to the same reply when the prompt closes. Run
     `cargo nextest run -p horizon-core -p horizon-ui -- sync_offline_reader_`
     to check subscription changes, refusals, stop and a home without
     conversation history.
  6. **CAUTION** The next step removes access for one device. Use only a
     new, disposable pair in the isolated test. Check both device names.
     Return to reply 234. Remove the test device from the test home.
     When the away window reports the refusal, the older page must
     disappear. The fallback view can show rows from the terminal mirror.
- **CV-296** Keep the live tail through short network breaks. Use the
  isolated home and away window of CV-60a. Stay at the live bottom and do
  not load an older page.
  1. Note the last lines and their positions. Break only the test link for
     five seconds.
     Result: the Conversation tab stays selected with the same lines at the
     same positions. The panel shows `Home offline. Check the connection.`
     The board also shows that the home is offline.
  2. Connect the link again.
     Result: the lines do not move. The offline sign goes.
  3. Do steps 1 and 2 two more times. Then print a new reply at the home.
     Result: the view follows the new reply.
  4. Turn the wheel up a small distance and do steps 1 and 2 again.
     Result: the place stays.
  5. Open a question at the recipient. The bar at the bottom of the away
     panel shows the text of the question. Click the text field. Break the
     link, wait ten seconds and connect the link again.
     Result: the bar keeps its height and its text, and the card does not
     move, during the break and at the return. The bar has no **Reply** field.
     Close the question and open it again. Do not click the text field. Break
     the link and wait two seconds. Then press `1`, `Enter` and `Escape`,
     and click a choice.
     Result: at the break, the card does not move and the text field keeps
     its height. The offline sign shows. The card takes no answer.
     No key reaches the recipient.
  6. Connect the link again and wait 10 seconds.
     Result: no key from step 5 reaches the recipient.
  7. Press `1`.
     Result: the recipient gets this answer one time.
  8. Open a question again. Hold the packets of the test link, press `1`
     and then break the link. Wait two seconds and press `1` again.
     Result: the card shows **Waiting for network** during the break and
     stays at its place. The second press sends nothing.
  9. Connect the link again.
     Result: the recipient gets this answer one time. The badge goes. If
     the question stays open, the card takes a new answer.
  10. Run `cargo nextest run -p horizon-ui -- sync_composer_waits_for_its_own_home sync_offline_`.
     Result: all tests pass. In a part of them the hub stays connected and
     only the home of the panel is offline. The offline sign shows, the card
     takes no answer and the composer holds the draft.
  11. Open a full-screen program in the terminal of the home panel. Wait until
     the away panel shows the terminal below the Conversation tab. Break the
     link.
     Result: the panel shows `Home offline. Check the connection.` in place of
     `Full-screen app`. Connect the link again: `Full-screen app` returns.
- **CV-302** Keep the place while the link gives no answer. Use an isolated
  home with a conversation of 600 numbered turns and an isolated away window.
  Connect them through the test link of `horizon-netsim`.
  1. Scroll up until turn 421 is at the top of the view. Stop the process of
     the test link with `kill -STOP` and wait 45 seconds.
     Result: the sign `Home offline. Check the connection.` shows. Turn 421
     stays at its position. The terminal and the last turn do not show.
  2. Continue the process with `kill -CONT`.
     Result: the sign goes. Turn 421 does not move.
  3. Click **Jump to live**. Scroll up quickly until
     **Loading earlier messages…** shows. Stop the process of the test link
     immediately and wait 45 seconds.
     Result: a status row about earlier messages stays in the view. The view
     does not go to the last turn.
  4. Continue the process. Do not use the mouse or the keyboard.
     Result: the older messages show without input.
  5. Run `cargo nextest run -p horizon-core -p horizon-ui -- sync_silent_link_ sync_offline_reader_`.
     Result: all tests pass.
- **CV-322** Keep the place while the home stops and starts. Use an isolated
  home with a conversation of 600 numbered turns and an isolated away window.
  1. Scroll up until turn 421 is at the top of the view. Click the message field
     and type `Ask about pier 7`. Do not press Enter.
  2. Stop the home normally with `kill -TERM` and its process number.
     Result: the sign `Home offline. Check the connection.` shows. Turn 421
     stays at its position in each frame. The draft stays, and the text cursor
     stays in the message field. The terminal and the last turn do not show.
  3. Start the home again with the same conversation and the same address. Do
     not use the mouse or the keyboard.
     Result: the sign goes. The view shows turn 421 at the same position. The
     last turn can show for a moment before that, until the older pages are
     loaded again. The draft and the text cursor stay. The agent gets no input.
     Wait 15 seconds before you stop the home again.
  4. Do steps 1 to 3 again with the view at the last turn.
     Result: the last turn stays at its position.
  5. Run `cargo nextest run -p horizon-core -p horizon-ui -- sync_away_a_stopped_home_ sync_offline_`.
     Result: all tests pass.
- **CV-61** Send a message at the home workstation. Result: the away device
  shows the new blocks. The trace of the away device shows only changed
  blocks.
- **CV-62** Connect an away device of the last release. Result: it shows the
  terminal mirror as before.
- **CV-140** Use an isolated home and a mirrored panel with a stand-in
  that records its input. Use a second window on the same desktop. Give
  the stand-in an active question prompt and an ordinary conversation
  document. Repeat with a request for text and with the three waiting
  questions from `CV-132`.
  1. With **Full access**, open **Conversation** on the board and in full
     screen. Check for one message field. The waiting questions still
     have **Answer**. If the prompt has details, hover over the summary
     and check that all the lines are available.
  2. Type a draft. Select **Terminal**, type a different draft in
     **Reply** and return to **Conversation**. Each field keeps its own
     text. Changing views sends no input. Send a message to the recorder
     once and check that it receives the text and one Enter.
  3. Repeat with **View & approve**. **Reply** and **Send** stay available
     for the prompt in both views. The ordinary composer stays out of
     view during the prompt. The question card remains visible and
     **Answer** stays disabled. Submit a synthetic reply once. Check that
     raw terminal typing stays blocked.
  4. Remove the document with no draft. Check that **Reply** stays
     available in the terminal fallback. End the prompt and restore the
     document. Check that the ordinary composer returns with its draft.
     Replace the prompt with a synthetic permission request. Verify the
     existing **Deny** and **Allow** controls without activating either.
  5. Confirm the exit in the mirrored conversation before refreshing
     the board summary with its pending question. Check that the exit
     notice replaces **Reply** and **Send** and that no input arrives.
  6. With the mirrored question open, keep different drafts in the two
     fields. Zoom out on the canvas to 50% and 57%. At each level resize
     from 840 × 600 to 320 × 220 points, then increase the height through
     255 to 291 points. Check **Auto** and **200%** text with the Why
     strip on and off. Keep the entire panel inside the window.
     The question title stays visible with either role. **View & approve**
     keeps the draft, role label and **Send** at their text size for
     that zoom. Click the field, add one letter and check that no input
     arrives. Enlarge the panel, open a seven-step Why plan, shrink the
     panel and press Escape to close the plan. Check the two drafts
     and the input count again. Switch to **Terminal** and back and
     check that the same field regains focus when clicked. Return to
     100%, 150% and 200% canvas zoom. The usual layout returns.
- **CV-145** Check a confirmed exit on the away desktop (`CONV-140`).
  Use the same candidate for a headless home and an isolated away desktop.
  Pair the desktop with a home running two synthetic agent programs.
  Use **Full access**.
  1. Start both in **Conversation**. Confirm that each shows its transcript
     and a live composer. End one program normally at home. Keep its panel
     open. On the away desktop, only that panel highlights **Terminal**
     with the label `· Ended`. The transcript stays above a single
     `This agent ended.` line. Hover over each tab for the explanation.
  2. Wait at least 30 seconds. The panel still says **Ended** without a
     spinner or **Starting…**. The second panel still accepts a draft.
     End its program and check the same label and line on both panels.
  3. Repeat with a draft in the first panel. Type more text after exit and
     press Enter. The field keeps the full draft and sends no input. Choose
     **Terminal** explicitly, then **Conversation**. The automatic notice
     and draft disappear in **Terminal** and return in **Conversation**.
  4. Choose **Terminal** before a fresh exit. Send one key to the live
     fixture and verify that it receives the input. After exit the panel
     stays in that view without an automatic notice until you choose
     **Conversation**.
  5. Run `sync_mirrored_exit_cancels_pending_enter_before_terminal_refresh`.
     It holds the terminal frame still while the home reports exit. Check
     cancellation of a pending Enter and a stale send, recovery on a new
     document and cancellation during a wait for another document.
     Use CV-85 for the separate restart and startup checks.
- **CV-63** Send three lines from the composer of the away device. Result: the
  agent gets the same paste as in `CV-31`.
- **CV-136** Use a headless home and an away device with **Full access** on
  the isolated desktop. Use the same candidate on both sides.

  1. Open a mirrored agent panel in **Conversation** at a width of 936 pt.
     Result: the panel shows the conversation.
  2. Ask the agent to write a test file in a folder that needs permission.
     Use a synthetic command prompt from `CV-39f` for an offline check.
     Result: the panel highlights **Terminal** and shows the prompt.
     The notice says that the agent needs approval and where to answer.
     The panel does not show **Starting…**.
  3. Put the pointer on each view tab in turn.
     Result: each tooltip explains why the panel shows the terminal.
  4. Click **Conversation**.
     Result: the prompt stays open. The agent gets no answer.
  5. Decrease the panel width to 380 pt.
     Result: a shorter notice fits between the tabs and the tools.
     If no notice fits, both tooltips still give the full explanation.
  6. Use the key for **No** in the terminal.
     Result: the prompt closes and the notice goes away.
     The panel shows **Conversation** again.
  7. Repeat the check with **Terminal** selected before you answer.
     Result: the panel stays in **Terminal** after the answer.
  8. Connect with **View & approve** and repeat steps 1 to 3.
     Result: the notice explains that terminal input needs **Full access**.
     A key in the terminal sends no answer.
  9. Connect with **Full access** again. Send a message that makes the agent
     ask for a permission after some seconds. Keep the keyboard focus in the
     empty field. When the prompt opens, type `yp1` and look at the terminal.
     Result: the field shows `yp1`, and the prompt stays open with the same
     option selected. The line above the field says
     `The agent waits for an approval in the terminal. Your draft is kept.`
     Press `Enter`. Result: the home refuses the message, the field shows the
     draft again and gives the reason. Type `yp1` again. Result: the text goes
     to the field and the prompt stays open. Click in the terminal and press
     the key for **No**. Result: the prompt closes.
  10. Repeat with a complete numbered question form from CV-132, then
     switch to the permission prompt and back. On both roles the question
     gives **Check Terminal** when space allows. Only the permission
     request gets the approval notice. Check both tooltips at both widths.
     With **Full access**, keep an unsent draft through the switches.
     Verify zero input on view changes and the same draft on return.
- **CV-147** Paste into an agent screen from the Terminal view of a mirror
  (`SYNC-167`). Use a home and an away desktop with **Full access** and
  the same candidate on both sides.

  1. On the home, start a Claude Code panel. For an offline check, run
     `replay_fixture.py` with the fixture `claude-status-overlay.txt`.
     With a real agent, type `/login` and select the account sign-in.
     Result: the panel shows an open agent screen. The composer of the
     mirror cannot send to this screen.
  2. On the away desktop, open the mirror of the panel and click
     **Terminal**.
  3. Copy the synthetic text `code-0000#state-0000` to the clipboard of the
     away desktop. Paste it into the terminal of the mirror and push
     `Enter`.
     Result: the away desktop shows no refusal notice. The terminal of the
     home panel receives the text and the `Enter`. With a real agent, the
     sign-in continues.
  4. Click **Conversation** and send a reply from the composer while the
     agent screen stays open.
     Result: the terminal of the home panel receives zero bytes of the
     reply.
- **CV-148** A collapsed tool row of Claude Code that works (`CONV-146`).

  1. Run
     `cargo nextest run -p horizon-conversation --test claude_collapsed_rows`.
     Result: all tests pass. The rows in this test are synthetic.
  2. In a Claude Code panel, give a task that makes the agent call a tool
     of a connected server or read three files in one step. Open the
     conversation view while the terminal shows a row such as
     `Calling <server>… (ctrl+o to expand)`.
     Result: the conversation view shows the row as a tool row group
     (**1 tool call**, or one more call in the group before it). The view
     does not show the text of the row as a reply paragraph.
  3. Look at the view until the tool call completes.
     Result: the tool row group stays in its position and keeps its height.
     The content above and below it does not move up and down while the
     marker glyph in the terminal blinks.
  4. Ask the agent to write the text `Calling the harbour office… (ctrl+o to
     expand)` as the first line of a reply.
     Result: the conversation view shows this line as reply text.
- **CV-96** Open a long synthetic conversation (600 turns, well above the first
  page) in four setups: a local panel and a synced away mirror panel, each with
  an idle agent and with an agent that keeps producing output. In each setup,
  move to the top of loaded content by scrollbar drag, mouse wheel, `Home`, and
  `PageUp`. Result: each input loads older history through the single
  scroll-position trigger path, `Home` until the first message is in view
  (`CV-269`) and the other inputs one page at a time, loaded content never
  waits for the network, the
  view keeps its anchor when older blocks arrive and steady frames request
  zero repaints. If the panel can fetch another page, the top shows
  **Scroll up for earlier messages** until a request starts. Delay one reply
  on the paired test home. While it is pending, the top shows
  **Loading earlier messages…**. A quick reply can arrive between frames.
  Set the text size to **200 %**. Make the panel 320 points wide.
  Check that **Scroll up** and **Loading…** fit on one line above the reply.

  Open a local conversation whose first loaded block holds the last 38
  of 97 calls. Put numbered answers below the group. With both the group
  and the next answer visible, scroll up one notch and let the earlier
  page arrive. Compare the numbers just before and after the notch, then
  again after the page settles. Repeat at **200 %** and in a wider panel.
  The two views share at least one answer. Shared lines move by one
  scroll step and stay there. If the next answer has changed, the answer
  after it stays in place. Run
  `cargo test --locked -p horizon-ui anchor_tests::paged_history::joined_group`
  for a middle page, the first page and a changed answer.

  On the mirror panel, press `PageUp` repeatedly while the agent writes
  new lines. Do not stop between updates.

  Result: The view continues toward older messages and loads the next page.
  It does not return to a message that you passed.

  Move to the start of the conversation in each setup.

  Result: The local panel shows `"Start of conversation"` at the top.
  The mirror panel shows `"No earlier messages"` at the top.
  At 320 points and **200 %**, read both labels through the last word.
  Check that each fits above the first message. The space between the
  **Why** row and the label must be as large as the space between two
  messages. Scroll away and return
  to the top, then widen the panel. The same words must remain visible.

  Use a fresh local panel with 38 rows, 120 columns and a 24,000-row
  scrollback. Write 668 numbered turns of four rows each. Let the view
  settle. In the same terminal write `ESC[3J`, `ESC[2J` and `ESC[H`,
  then 3,200 new turns numbered from 1. Use distinct old and new labels.
  Press `Ctrl+Home` one time and wait until no older page loads.

  The top says **Earlier messages are no longer kept** above the old
  screen rows. Scroll down to old turn 668 and new turn 1. **Screen
  cleared** separates the two. Find can still reach both turns. Go to
  the newest message and back to the top. The same rows and the same
  single divider return. Try again with a pause after the escape
  sequences and only 100 new turns.

  On fresh panels, repeat with only the new turns, append without
  clearing, then try the same erase with no `ESC[3J`. Each panel shows
  **Start of conversation** above its actual first turn, with no
  **Screen cleared** divider.

  On a local panel, let the agent write more rows than the scrollback keeps (24,000
  rows), then press `Home` one time and wait until the top status does not
  change. Result: the
  top shows `"Earlier messages are no longer kept"` and does not show
  `"Start of conversation"`. Repeat at 320 points and **200 %**.
  Check that **kept** is visible above the first remaining message.

  On the away mirror panel with
  the agent that keeps producing output, load two or more older pages, stay in
  the older history until the agent has written more than the live tail
  holds, then scroll down to the newest loaded older block. Result: a divider
  with the text `"Some messages are not loaded here"` shows between the older
  blocks and the live tail, and no blocks join without it. Go to the newest
  message and scroll up again. Result: the divider is gone and the history
  loads from the live tail without a hole. Stop the home while the away panel
  shows `"Loading earlier messages…"`, start it again after 20 seconds and do
  not touch the away panel. Result: the older history loads in at most 30
  seconds after the home is connected again, without a restart of the away
  device. On the away mirror panel of a conversation with more than 3,000
  turns, press `Home` one time and wait until `"No earlier messages"` shows,
  stay there until
  the agent has written 750 more turns at a slow rate, go to the newest
  message, press `Home` again and wait until the top status does not change.
  Result: each page shows the turns directly above the turns that were
  loaded before it, `"No earlier messages"` does not show directly above
  the live tail, and the oldest kept turn is in view at the end. On the away
  mirror panel of a Claude conversation, load one older page and stay at the
  top while `"Loading earlier messages…"` shows, then let the stand-in of
  `CV-122` do its clear on the home. Result: the older
  page stays and the text in view does not move. The next page loads. The line
  `"Conversation cleared"` shows in the live tail, and the messages above it are
  dimmed.
- **CV-122** Check a divider on a mirrored panel (`CONV-117`, `SYNC-163`).

  Use a paired home and away desktop with the same candidate.
  A headless home and an away window on one computer can use separate private settings and different node IDs.

  1. On the home, use this stand-in script as the command of a test Claude panel.

     ```sh
     #!/bin/sh
     stty -echo
     printf '❯ Repeat the label\n\n● Conversation cleared\n\n'
     read -r next
     printf '\033]2;HORIZON_CLEAR:%s\007\033[H\033[J' "$HORIZON_WORK_OWNER"
     printf '\033[38;5;209m ▐▛███▛█   Claude Code v2.1.99\n'
     printf '▝▜██████▀  Opus 5.5 · Claude Max\n ▝▝   ▝▝   Orchard\033[0m\n\n'
     printf '❯ Check\n\n● Ready\n'
     exec cat
     ```

     Result: The stand-in waits after the first answer.
  2. On the away desktop, open **Conversation** in the mirrored panel.
     Result: `Conversation cleared` shows as an ordinary agent answer.
  3. Select **Terminal**.
     Result: The terminal shows the first message and answer.
  4. Press Enter in the terminal.
     Result: The history has one row `Conversation cleared`. The screen shows the
     banner, `Check` and `Ready`.
  5. Select **Conversation**.
     Result: One centered `Conversation cleared` label shows between two rules in
     the accent color. `The agent no longer sees the messages above` is below it.
     `Repeat the label` and its answer stay above the line and are dimmed.
     The person message `Check` and the answer `Ready` follow it in that order.
  6. Make the panel wide enough to show **Turns**.
     Result: **Turns** lists `Repeat the label` and `Check`.
  7. Open the **Why** sheet.
     Result: The sheet shows only the request `Check`.
  8. Close the sheet and open the same board again from a new away window.
     Result: The line and all messages keep their order. The messages above the
     line are dimmed from the first frame that shows them.

  9. Run `cargo nextest run -p horizon-ui -- sync_conversation_divider`.
     Result: Both tests pass. A long label wraps inside the column.
     The view shows the whole label, including its last character.

  For the checks with an older peer, use
  [CONVO-SYNC-01](sync-conversation.md).

### 6.8 Find bar

- **CV-92** Open a Conversation view panel at 936 pt width with prose, headings,
  tables, and a code block that contain the word `hash`. Press `Ctrl+F`
  (`Cmd+F` on macOS) or click the Find magnifier tool in row 2 of the panel
  head. Type `hash`. Press `Enter` through all matches and `Shift+Enter` back.
  Click the `Code` chip, toggle `Aa`, and resize the panel to 476 pt and 380 pt
  width. Scroll away from the current match with the mouse wheel, then jump to
  a match at column 300 of a long code line. Then, with a table of 12 columns
  that is wider than the panel, find a word that is only in the last column,
  then a word that is only in the first column, then a word in a column that
  is in view. Result: the bar spans edge to edge
  inside the panel outline (the same horizontal extent as the why strip), sits
  flush under the panel head (or under the why strip when present) at 48 pt
  height (84 pt in two rows when view width is below 620 pt), aligns the search
  well left edge with the `Conversation` tab word and the Close right edge with
  the `Details` tool, and starts the transcript at its bottom edge without
  changing the transcript horizontal bounds; matches in view highlight in the
  frame of the key press, the counter shows `N of M` (or `No matches` for
  `zebra`), `Enter` and `Shift+Enter` wrap around and scroll to each match,
  scrolling away stays put, and the long code line scrolls sideways without
  moving the conversation vertically. The wide table pans to the right until
  the whole match in the last column is in view with a margin at the right
  edge, pans back to the left for the match in the first column, and does not
  move for the match that is in view. On a local or mirror panel with unloaded
  older history, the bar shows "Older messages are not searched" when it fits after the
  chips, "Older not searched" when only the short form fits (for example at
  540 pt with three-digit counts), and nothing when neither fits, without
  pushing out or cutting any chip.

  In a local panel with 120 numbered exchanges, type `Map` and attach
  a picture. Leave the draft unsent. Set the panel to 320 by 220 points
  and text size to 200 %. Press `Ctrl+F` and search for a word used
  once in each user message and nowhere else. Check the whole field,
  the counter, both arrows, Close and the five filters. Click each
  filter. **You** shows 120 matches and **Agent** shows none.
  Select **All**, click the field and use `Enter` and `Shift+Enter`
  to move in both directions. Close with `Escape`. The same text and
  picture return and the program receives no input.
  Repeat with automatic text, ten pictures and the why strip on and off.
  Try 380 by 260, 520 by 340 and 700 by 480 points. Scroll up, open an
  empty search, change the panel size and return to the starting size.
  Close Find and check the same message and offset. The bar needs
  84 points of clear height below 620 points of view width and 48 at or
  above that width. Add at least 18 for a closed summary. One point
  below the limit, no invisible field may take focus.

  At the default text size, start with a 744 × 584 pt panel and enough
  messages to scroll through several screens. Leave a draft. Search
  for a phrase that appears once near the middle of the conversation.
  With the match highlighted, resize to 520 × 340 pt. The count stays
  at one and the phrase stays highlighted without pressing `Enter`.
  Enlarge the panel and scroll away from the result. Shrink the panel
  again. The messages stay where you are reading. Press `Enter` in
  the search field to see the match again. Press `Escape` and check
  that the draft is intact and the program received no input.

  Check the search on a mirror panel at 1,180 pt width.
  Use a home and an away device that support older pages.
  Use 600 numbered turns of seven terminal lines each.
  Put a unique word in the first turn.

  | Step | Result |
  |---|---|
  | At the live bottom, use **Find** to search for the unique word. | The count shows **No matches**. The older messages notice shows. |
  | Scroll up to the first turn. | Find counts the word once. The notice goes away when all pages are present. |
  | Repeat the check with 1,800 such turns. | The 16 older pages cannot cover the full history. Find counts the word once. The notice stays while a gap separates the pages from the live tail. |

- **CV-93** Open a Conversation view panel with a working agent, an open
  permission card, and an empty draft. Press `Ctrl+F` and type `1`, `2`, `y`,
  `Enter`, `Enter`, `x`, and `Escape`. Focus the composer while the bar is open
  and the agent works, then press `Escape` two times. Switch to Terminal view
  and press `Ctrl+F`. Result: no key in the find bar reaches the PTY, answers
  the permission card, or changes the draft; the first `Escape` with the bar
  open closes the bar without stopping the agent, and the second `Escape`
  behaves as before; Terminal view hides the Find head tool and forwards
  `Ctrl+F` (`0x06`) to the program.
  Shrink the panel with an open approval to 320 by 220 points. Repeat
  with a question. If the whole bar no longer fits, the card keeps its
  space and Find gives up focus. An `Enter` from Find on the resize frame
  must leave the choice and draft alone. Enlarge the panel, open Find
  again and check that search works above the card.

- **CV-94** Open the find bar with a query on a panel with unloaded older
  history, then leave the window idle for 60 frames. Load older pages, search
  for a word in an older page, jump to the bottom, and then close the bar.
  Result: the bar shows "Older messages are not searched" while older history
  is unloaded (the live tail holds at most 2,000 lines, each older page holds
  512 lines, up to 16 older pages stay loaded; while the hold is active at the
  bottom, the worker composes the history view on each new tail revision),
  closing the bar or clearing the query releases older pages at the bottom, and
  60 idle frames request zero repaints. While live output or paging updates the
  document, worker resubmission tracks the document identity value rather than
  its memory address, so the counter, scope chips, scrollbar marks, and `Enter`
  navigation follow the new blocks.

- **CV-123** Check Find in divider labels (`CONV-118`).

  Use the repository root as the working directory for both panels.
  The two commands use test data. No agent sign-in is necessary.
  Make the first panel large enough to show both dividers with the find bar open.

  1. Open a local Codex panel in **Conversation** view.
     Use this command in place of the agent program.

     ```sh
     python3 scripts/conversation-smoke/replay_fixture.py --fixture scripts/conversation-smoke/fixtures/codex-dividers.txt --no-alt-screen
     ```

     Result: The panel shows the dividers `Conversation interrupted` and
     `Conversation compacted` between messages.
  2. Press `Ctrl+F` (`Cmd+F` on macOS).
     Result: The find bar opens with **All** selected.
  3. Type `Conversation` in the find field.
     Result: Find highlights both labels. The counter shows `1 of 2`.
  4. Press `Enter`.
     Result: The current match moves to `Conversation compacted`. The counter shows `2 of 2`.
  5. Press `Shift+Enter`.
     Result: The current match moves back to `Conversation interrupted`.
  6. Select **Agent**.
     Result: Both labels keep their highlights. The counter shows `1 of 2`.
  7. Select each of the other three scopes in turn.
     - **You**
     - **Code**
     - **Tools**

     Result: Each scope shows `No matches`. Neither label has a highlight.
  8. Select **All**.
     Result: Both labels have a highlight again.
  9. Replace the query with `differently`.
     Result: The counter shows `No matches`. Only the original terminal row contains this word.
  10. Press `Escape`.
      Result: The find bar closes. Both dividers stay in place between the messages.
  11. Open a second local Codex panel in **Conversation** view.
      Use this command in place of the agent program.

      ```sh
      python3 scripts/conversation-smoke/replay_fixture.py --fixture scripts/conversation-smoke/fixtures/codex-review-divider.txt --no-alt-screen
      ```

      Result: A long divider label starts with `Code review started`.
  12. Set the panel width to 460 pt.
      Result: The label wraps between the two replies.
  13. Press `Ctrl+F` (`Cmd+F` on macOS).
  14. Type `marina` in the find field.
      Result: Find highlights the word near the end of the label.
      The label and the highlight do not cover either reply.
  15. Increase the panel width to 936 pt.
      Result: The label has fewer lines. The highlight stays on `marina`.

- **CV-95** Examine fenced and syntax-colored code blocks from first line to
  last line (`CONV-91`):
  1. Run
     `cargo nextest run --locked -p horizon-conversation --test code_evidence`.
     Check a line starting with `-tide` and one starting with `1.25`
     directly below a colored expression. Give each line at least two
     code colors. Keep all lines in one block. Repeat with `- North`
     and `1. South`. Both items must stay outside code.
     Then run
     `cargo nextest run --locked -p horizon-conversation --test code_fence_first_line`.
     All 14 tests must pass. Check both reply formats with a short answer
     whose first row is the widest. On the very next row put `~~~text`,
     then a tip and two short numbers on separate lines, then `~~~`.
     The answer has one paragraph and one code block. Copy the block
     and check that all three lines and both line breaks survived.
     Repeat with a blank row before the fence and with backticks.
     Leave the last fence off once to check the streaming view.
     Then run
     `cargo nextest run --locked -p horizon-conversation --test code_run_first_line_blank`.
     Result: all 3 tests pass.
  2. Start the candidate binary on an isolated desktop with a private home and
     an agent session in the synthetic `tide-pool` folder.
  3. Ask the agent for code blocks covering:
     - a `///` doc comment first line in Rust with a blank line inside and a
       lone closing `}` before prose,
     - a `//` comment first line in Rust,
     - a `#` comment first line in Python and a multi-line call ending with a
       lone `)`,
     - a blank first line in Rust and a Lua function ending with `end`,
     - a Python example after a sentence, with the lines `import math`, a blank
       line, `def tide(t):` and an indented `return math.sin(t)`.
     Result: every line from the first line through the closing line renders
     inside its one code card during streaming and after the reply ends, and
     the prose paragraph after the blank line renders below the card.
  4. Switch the panel to **Terminal** view, then switch back to
     **Conversation** view.
     Result: every first line, interior blank line, and closing line stays
     inside its code card.
  5. Click **Copy** on the Python code card and paste into the empty composer.
     Do not send. Result: the pasted text starts with `import math`, has the
     blank line, and ends with `return math.sin(t)`.
  6. Close Horizon normally and start Horizon again on the same session.
     Result: every code card stays complete from first line to last line in the
     restored view.

- **CV-98** Open the find bar on a Conversation view panel that contains a
  closed run of 3 tool calls with 3 matches for `hash`, a run with no match, a
  background notice with `hash` in its result, and a run with a long list of
  names. Check dark and light themes at 936 pt, 620 pt (with counts that fit and
  counts that do not fit), 600 pt, 476 pt, and 380 pt, and select `Tools` and
  `Code`. Result: the bar shows five chips (`All`, `You`, `Agent`, `Code`,
  `Tools`), uses two rows below 620 pt and one row at 620 pt or wider, keeps the
  search well at least 140 pt wide (dropping all five chip counts to labels only
  when counts would narrow the well below 140 pt or overflow the narrow row),
  shows the `3 matches` badge on the closed tool run and `1 match` on the
  background notice in `All` and `Tools`, hides the badge in `Code`, and clips
  long names so the badge stays whole.
- **CV-99** With `hash` active, press `Enter` from prose above the closed tool
  run through its 3 matches and into prose below, then press `Shift+Enter`. Click
  a run before searching to open it as a user choice, then step through and past
  it. Click the header row of a run held open by find, then press `Enter`.
  Scroll down so a run held open by find is above the viewport, then press
  `Escape`. Result: `Enter` opens the closed run on its first match and closes
  it when leaving; `Shift+Enter` reopens it on its last match; a user-opened run
  stays open after the match leaves; clicking a `find_open` header dismisses it
  and shows the solid current badge until `Enter` reopens it; closing with
  `Escape` while the run is above the viewport keeps the visible text fixed.
- **CV-100** With a permission card open and an empty draft, press `Enter` in
  the find field to open a tool run and then press `Escape`. On a streaming
  panel where the agent appends tool calls to the active run, keep the current
  match inside that run. Result: zero bytes go to the PTY and the draft stays
  empty; during streaming the active tool run stays open, the current match
  stays on its text, and the counter grows.
- **CV-101** Open a Conversation view panel with an empty composer draft. Press
  `Ctrl+F` (`Cmd+F` on macOS) to open the find bar, move keyboard focus to the
  Close button, and press `Space`. Open the find bar again, focus the Close
  button, and press `Enter`. Result: each key closes the find bar and returns
  focus to the composer, the composer draft stays empty (no space is inserted),
  the composer height does not change, the placeholder `Message the agent` stays
  visible, and zero bytes reach the PTY.
- **CV-102** Open a Conversation view panel with at least 12 person messages
  (one longer than two outline lines and one containing a bidi override and a
  control character). Check the panel at view widths 936, 1296, 1457, 1458, and
  1816 pt at 100 % text size, and at 1250 pt at 80 % text size, in dark and
  light themes. Result: at 936, 1296, and 1457 pt (100 %), no outline shows;
  at 1458 and 1816 pt (100 %) and at 1250 pt (80 %), the `Turns` outline sits
  at the left of the reading column, the composer, status line, loading row, and **Jump to live** pill
  align to the column, and the why strip, find bar, and vertical scroll bar
  keep the full view width. Clicking or pressing `Enter` or `Space` on a row
  smoothly scrolls that turn until the top of its message is near the line of
  the `Turns` header (a small gap stays between the why strip and the message,
  and no part of the earlier block shows in that gap)
  and moves the 2 px accent bar to that row; a click in the space between two
  rows goes to the nearer row; `Tab` and `Shift+Tab` move focus through the
  rows, and when focus moves to a row outside the visible part, the outline
  scrolls to show that row in full; at a display scale of 125 % or 150 % the
  row text and the accent bar are sharp; scrolling the transcript updates the current row and
  keeps it in view; wheel events over the outline scroll only the outline (no
  scroll bar at rest), wheel events over the empty band at its left scroll the
  transcript, dragging from an outline row does not select transcript text,
  hostile characters render as visible escapes, long rows elide after two
  lines, and a drag from 1296 to 1611 pt moves x only, without a new line break
  in the prose or a shift of the reading position. Open the why sheet and click
  `Go to the message`. Result: the message stops with the same small gap below
  the why strip. Then open a panel 2,400 points wide with an agent that prints
  a reply before the person writes. Result: no outline shows, and the text and
  the composer fill the panel with equal padding. Send a message. Result: the
  outline opens one time with that message, and the text moves to its right.
  Open a conversation with more turns than the outline can show, and select
  **Jump to live**. Result: the outline shows the newest turn and marks it with
  the accent bar. Scroll the outline up with the wheel. Result: the outline
  stays where you put it. Scroll it down again and type six lines in the
  composer. Result: the newest turn stays in view in the outline.

<a id="cv-105"></a>

- **CV-105** Start a real agent in Conversation view. Send a few short
  messages first. Then ask for one reply of at least 2,600 lines of plain text
  with no tool call (for example, the numbers 1 to 2,600 with one number on
  each line). Look at the panel while the reply streams and after it stops.
  Scroll up to the top. Then send three short messages. Result: the panel stays
  in Conversation view during the full reply, the Terminal tab is not
  highlighted and no fallback reason shows. After the reply passes 2,000
  lines, the top of the transcript is a line of that reply, with no loading
  row and no start label, and the short messages before it are not in the
  transcript. The Terminal view shows the full reply. The three short messages
  show below the reply as usual.
- **CV-106** Set `features.keep_agents_through_restart` to `true` in the
  private settings store and start Horizon with a saved session, as in
  [the agent kept through a restart procedure](agent-kept-through-restart.md).
  Open a Conversation view panel with a stand-in session of at least 30
  messages. Scroll up until a message in the middle of the conversation is at
  the top of the view, with a part of it above the top. Record the message and
  the part that shows. Close Horizon with the window close button and start it
  again with the same private state. Result: the panel shows the same message
  at the top with the same part above the top, **Jump to live** shows when it fits, and the
  view does not move when the agent writes a new message. Click
  **Jump to live**, close Horizon and start it again. Result: the panel opens
  at the live tail. Scroll up again, set
  `features.keep_agents_through_restart` to `false`, close Horizon and start
  it again. Result: the agent program is new and the panel opens at the live
  tail. Known limits: a message on an older page that is not loaded after the
  restart is not restored (the panel opens at the live tail), and text in the
  composer that was not sent is not kept through a restart.
- **CV-107** Use an agent stand-in that records each byte that it receives.
  Open its panel in Conversation view, click the field and type `har`. Make
  the stand-in enter the alternate screen, then type `bor` and more keys.
  Result: the panel shows the terminal, the field stays at the bottom with the
  full draft `harbor`, the line
  `Conversation view is not available for this output. Your draft is kept.`
  shows above the field, and the stand-in received zero bytes. Click in the
  terminal. Result: the field and the line go away and the next keys go to the
  agent. Click the **Conversation** tab. Result: the field shows again with
  the same draft and has keyboard focus. Delete the full draft and type a key.
  Result: the field stays and the stand-in receives no byte. Make the stand-in
  leave the alternate screen. Result: the Conversation view shows the field
  with the draft. Do the fallback again with an empty field that has keyboard
  focus and no key. Result: the panel shows the terminal only, and the next
  keys go to the agent. Do the first part on an away panel. Result: the same.
- **CV-124** Start Codex in a Conversation view panel. Press `Shift+Tab`
  until the footer shows `Plan mode`. Send
  `Plan a label for notes.txt. Ask via request_user_input: Sand or Rock. One-line plan. No files or shell.`
  and wait for the question. Result: a question card shows the question and
  its options one time, and the reply above the card does not show them.
  Press `Ctrl+F` and search for `unanswered`. Result: Find reports no match
  in an agent message. Switch to the Terminal view. Result: the terminal
  shows one question. Press `Tab`. Switch to the Conversation view. Result:
  the **Unrecognized prompt** card shows the form with the notes field. Go
  to the Terminal view, press `Esc` and go back. Result: the question card
  shows again. Click the second option. Result: Codex continues with that
  answer. Do the task again with the panel at a narrow width, where the
  options and the key hints fill two or more lines, and with a prompt that
  asks two questions in one call. Result: each question shows one time, and
  two tabs show which question is open. Known limits: outside Plan mode
  Codex shows the question as `Queued follow-up inputs`, a different form,
  which this step does not cover, and a header that the terminal wraps keeps the earlier
  behavior (the lines show in the reply and in the card).
- **CV-113** Make an empty project directory and put a Claude Code settings
  file in it with a `UserPromptSubmit` hook and a `Stop` hook. Each hook
  writes one line of text to standard error and exits with status 1. Start
  Claude Code in that directory in a Conversation view panel that is 60
  columns wide. Send `Answer with the single word Ready.` and wait for the
  reply. Type `/tide` and press `Enter`. Send
  `Answer with the single word Next.` and wait for the reply. Result: the
  view shows two person messages and two agent messages, each with only its
  own words. No message shows a hook name, the hook text or
  `Unknown command`. The outline has two rows, and the why strip shows the
  second prompt only. Switch to the Terminal view. Result: the terminal
  shows the hook notices and the unknown command notice. Do the task again
  on a mirror panel of an away device. Result: the same blocks show.

  Check the two hook notices in a separate Codex 0.178.0 test profile.

  1. Use a local test server that returns `Tide acknowledged.` for the
     first message. Count the requests for the main reply.
  2. Add a `UserPromptSubmit` hook and a `Stop` hook to the test profile.
     Make each hook exit with code 1 on its first call and 0 thereafter.
  3. Send `Check the pier` once. Open **Terminal**.
     Check for a bold red bullet before each `Hook failed` label.
     The next row must show `└ hook exited with code 1` after two spaces.
  4. Select **Conversation**. Check for one notice before the reply
     and one after it. Open each notice. Each must show the exit detail.
     The server must have one request for the main reply.
  5. Make the server return `Hook failed` and the same detail as plain
     text. Send a second message. The two lines must stay in the reply.
     Repeat with a quotation and a code block.
  6. Reconnect the paired desktop. Check the same order and the two
     notices again. No additional request or approval must appear.
  7. Run `cargo test -p horizon-conversation --test hook_failure`.
     The checks include a partial redraw and a link on either row.
- **CV-120** Check the program recap on a local panel and an away panel.
  1. In a Claude Code test panel, play the
     [recap fixture](../../../crates/horizon-conversation/tests/fixtures/program-notices/claude-recap.txt).
     Replace each literal `\x1b` with the escape byte and use a carriage
     return and a line feed between rows.
  2. Open **Terminal**. Check the time summary and the muted recap.
     It has a bold lowercase label, italic text and a second line.
     A blank line is on each side of the recap.
  3. Open **Conversation**. Check that the reply says `Ready.` and the
     next prompt and reply are present. The recap adds no reply or tool.
  4. Repeat the fixture without the blank line after the recap. The
     text must stay visible. Repeat without the time summary. Use the
     same plain words in a prompt and a reply and check that both keep
     the text.
  5. In a fresh session ask for a short reply without tools. Check the
     prompt and reply on both panels. A recap may never appear in a
     fresh session, so use the fixture to check that case.
- **CV-116** Use a home and an away device with a test conversation of
  1,500 turns or more. Give each turn a different number.
  The automated companion
  `sync_away_view_uses_a_prefetched_predecessor_after_two_restarts`
  repeats a message after a different predecessor and checks that the
  original returns to the top on the second restart.
  Also run `cargo nextest run -p horizon-ui -- sync_away_view_keeps_the_older_of_two_equal_exchanges_through_two_restarts`.
  In 570 turns, turn 407 repeats both the question and reply of turn 234.
  Leave the older reply halfway above the viewport. After new output
  and each of two restarts, expect the same half of turn 234 and the
  following turn 235. The newer copy followed by turn 408 is a failure.
  Run `cargo nextest run -p horizon-core -- sync_history_reconnect_`.
  In a separate run of the 570-turn example, use a single reader.
  Add one reply and wait for it to arrive. Leave the home and its terminal
  running without further output. With 150 ms delay each way, interrupt
  only the away connection for five seconds. Check each frame from the
  reconnect through the first new revision. Reply 234 and question
  235 must remain visible at the same height. A brief jump to the last
  reply before recovery fails this check. Repeat with a clear during the
  break. The earlier messages must stay gone after the new full arrives.
  Run `cargo nextest run -p horizon-core -- the_streaming_reply_after_a_saved_question_does_not_delay_restoration`.
  Save a question halfway up the screen while the final reply is streaming.
  Let it finish during a disconnect. The first page with that question
  must restore it at the same offset even with older pages still available.
  Run `cargo nextest run -p horizon-core -- the_first_loaded_block_restores_before_the_predecessor_page_arrives`.
  Save the first loaded reply before the previous page arrives. Restart
  with that reply inside a page. Its known next block must select the
  correct copy immediately and after the last page arrives. A real
  first block wins a tie at the start of history.
  Run `cargo nextest run -p horizon-ui -- sync_away_view_restores_the_fraction_when_the_message_is_already_at_the_top`.
  This test saves a position halfway through a message.
  An interruption puts the start of that message at the top.
  The view must return to the saved position without user input.
  1. Open the mirror panel in Conversation view. Scroll up through at least
     two older pages. Put part of an older message above the top of the view.
     Record the number and the part that shows.
  2. Stop the home for 20 seconds. Start it again with the same transcript.
     Keep the away window open. Give the panel no input.

     Result: The view shows the same part of the recorded message at the top.
     **Jump to live** shows.

     Repeat the restart with only the first part of the transcript.
     Let the view load an older page. Print the transcript up to the
     recorded message. Wait until the view shows that message.
     Print the remaining turns in small groups until the message leaves the live tail.

     Result: The view loads the recorded message again. The same part shows at the top.
  3. Repeat the restart. Before the away device connects again, let the
     agent print the transcript and more than 512 new lines. Let the agent
     continue to print new lines while the view loads older pages.

     Result: The view loads older pages. It shows the same part of the
     recorded message at the top.
  4. Repeat step 3 with more than 8,192 new lines. Keep the recorded message
     in the history of the home.

     Result: The search continues after the view loads 16 pages. The view
     shows the recorded message at the same position.
  5. Click **Jump to live**.

     Result: The last new turn shows.
  6. Scroll up again. Restart the home. While the view shows the new live tail,
     turn the mouse wheel one step.

     Result: The view stays where you put it.
  7. Click **Jump to live**. Restart the home.

     Result: The view stays at the live bottom.
  8. Scroll up again. Record the message at the top. Stop the connection for
     20 seconds with the home still on. Connect again.

     Result: The view shows the same message at the top.
  9. Restart the home with a short transcript that omits the recorded message.
     Use enough messages to fill more than one screen.
     Print three more turns.

     Result: The last reply stays in view. The view requests no page
     when the home reports no more history. After 90 seconds the restore stops.

     Repeat step 1 with the original transcript.
     Repeat the restart with the short transcript.
     Before the 90 seconds end, print the recorded message and its
     predecessor in their original order.
     Print a second copy of the message after a different reply.
     Add enough text to fill one more screen.

     Result: The same part of the first copy returns to the top.

     Repeat this check. Before the copies appear, scroll up one screen.

     Result: The view stays where you put it.

     Run the four tests with a local test home.
     The fourth test moves the wheel on the first frame after the search
     starts.

     Result: The wheel moves the view up. The search stops.

     ```bash
     cargo nextest run -p horizon-ui -- conversation_paging_matrix_tests::restart::late::
     ```

  10. Repeat step 1. Minimize the away window. Have the test program
      show a permission prompt, then remove it without input. Open the
      window again. Keep the same home and session. Check the message
      at the top and its position. Repeat with the prompt visible.
      Print one more turn and check again. Scroll up to another message.

      The same part of the recorded message must return and stay in
      place until you scroll. Use the tests in
      `conversation_paging_matrix_tests::restart::fallback` for zero,
      one and ten frames with the prompt and for a scroll on return.

  Run `cargo nextest run -p horizon-core -- sync_history_` for two cases
  that depend on the order of the messages. An empty reply to a request
  made before the tail moved must leave the new history available. A
  reply for a line the view did not request must leave the request open.
- **CV-304** Check the place after a restart when the live tail starts at
  the message (`CONV-304`).
  1. Run `cargo nextest run -p horizon-core -p horizon-ui -- tail_edge a_match_with_a_neighbour_outside_the_part searches_a_gap_again ruled_out`.
     Result: six tests pass. In the first `tail_edge` test, the live tail
     starts at the recorded message and then moves on. In the second test,
     the message is gone. In the third test, only a copy of the message is
     at that place.
  2. Use a home and an away device with a synthetic conversation of 600
     turns. Open the mirror panel in Conversation view. Turn the mouse
     wheel up until the view shows an older page. Record the message at
     the top and the part that shows.
  3. Stop the home. Start it again. Let the agent print the same
     conversation in small groups of turns. Give the panel no input.
     Result: when the agent has printed the conversation, the recorded
     message is at the top and the same part shows. **Jump to live** shows.
  4. Do step 3 four more times.
     Result: the result is the same each time.
- **CV-307** Check the height of the text after a home restart (`CONV-307`).
  1. Run `cargo nextest run -p horizon-ui -- return_place seen_place`.
     Result: all tests pass.
  2. Use a home and an away device with a synthetic conversation of 600
     turns. Open the mirror panel in Conversation view. Turn the mouse wheel
     up until the view shows an older page. Stop at a place where a message
     starts a short distance below the top edge of the conversation.
  3. Make a screenshot. Stop the home and start it again with the same
     conversation. Give the panel no input. Wait until the recorded message
     shows again. Make a second screenshot.
     Result: the text is at the same height in the two screenshots.
  4. Turn the wheel by one step and do step 3 again. Do this four times.
     Result: the text is at the same height each time.
  5. Do step 2 again. Stop the home, make the panel narrower and start the home.
     Result: the recorded message starts near the top edge, and its first row
     shows.
- **CV-316** Check each navigation during the return after a home restart
  (`CONV-316`).
  1. Run `cargo nextest run -p horizon-ui -- live_end send_during_return short_jump send_while_scrolled_up`.
     Result: all tests pass.
  2. Do step 2 of **CV-307**. Connect the away device through a simulated link
     with a long delay.
  3. Stop the home and start it again with the same conversation. When the last
     reply shows and the older page still loads, press **Ctrl+End**.
     Wait 20 seconds.
     Result: the last reply stays in the view. The view does not go to the
     recorded message.
  4. Do steps 2 and 3 again, but press **Page Up** in place of **Ctrl+End**.
     Result: the view moves up by one page and stays there.
  5. Do steps 2 and 3 again, but click a turn in the turn outline in place of
     **Ctrl+End**.
     Result: the selected turn stays at the top of the view.
  6. Do steps 2 and 3 again, but send a message in place of **Ctrl+End**.
     Result: the view stays at the live end and shows the message.
  7. Do step 2 again. Stop the home and start it again. Give the panel no
     input.
     Result: the view goes to the recorded message.
  8. Press **Ctrl+End**. Stop the home and start it again.
     Result: the view stays at the live end.
  9. Do step 2 again. Use a script that sends **Ctrl+End** to the window and
     ends the process of the home 50 ms later, while the view still moves.
     Start the home again with the same conversation.
     Result: the view is at the live end, and it stays there for 20 seconds.
- **CV-127** Start an agent program in a Conversation view panel. Send
  `In three sentences of two lines each, say what the files notes.txt and todo.txt are for. Write each file name as inline code. Then show a shell example of three lines in a fenced block, and one sentence below it.`
  Result: the sentences show as normal text with the file names as inline
  code, and no sentence is in a code block. The shell example shows in one
  code block, and **Copy** gives its three lines only. Ask for a sentence
  with a link. Result: the sentence shows as text and the link opens. Do the
  task with each agent kind that is available, and on an away panel. Result:
  the same. Known limits: a paragraph whose last row does not end with a full
  stop, a question mark, an exclamation mark or a colon can show as a code
  block, and the rows of a paragraph can show as code while the reply
  streams, until the end of the sentence arrives.
- **CV-139** In Conversation view, ask the agent for two sentences about
  the weather. Ask for a semicolon between two clauses in each sentence.
  Ask for one word in each sentence in inline code. Start each sentence
  with a plain capital letter. End it with a full stop. Ask for two shell
  commands in a code block below the sentences. Each command must have
  a semicolon between two steps.
  The two sentences must show as text with the two words in inline code.
  Select **Copy** on the code block. Check that the copy contains only
  the two commands. Make the panel narrow and check the same reply.
  Repeat with each available reader and on a paired away device.
- **CV-153** Check the start of a long Codex session (`CONV-153`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test codex_replay_notice`.
     Result: all tests pass.
  2. In an isolated test panel of 90 columns, ask Codex for five replies of
     300 short numbered lines each. Close Codex.
  3. Start `codex resume --last` in the same panel. Open Terminal and scroll
     to the first row.
     Result: the notice `Earlier messages are available` is above the first
     rows of the replay.
  4. Open Conversation and scroll to the top.
     Result: no block contains the notice. The first rows below it are in a
     reply, or in a prompt of the person when the replay starts in a prompt.
     They are not a block of code.
  5. Change the width of the panel to 60 columns. Wait for the replay, then
     repeat steps 3 and 4.
     Result: the result is the same. The notice can use two rows.
- **CV-154** Check a wide Codex table in a narrow panel (`CONV-154`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test codex_table_records`.
     Result: all tests pass.
  2. In an isolated test panel of 200 columns, ask Codex for a table of four
     garden beds with five columns. Ask for a sentence of 20 words in two of
     the columns.
     Result: Conversation shows one table with five columns and four rows.
  3. Change the width of the panel to 90 columns, and then to 60 columns.
     Open Terminal at each width.
     Result: Terminal shows a label and a value for each field.
  4. Open Conversation at each width.
     Result: the table has the same columns, rows and text as in step 2. The
     text above and below the table is not in the table.
- **CV-155** Check paths and words with hyphens at the end of a row (`CONV-155`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test codex_split_words`.
     Result: all tests pass.
  2. In an isolated test panel of 70 columns, ask Codex to write a paragraph,
     a list and a table that contain the path
     `/work/garden/north-side/tools/beds/water-plan/summer.ts`.
     Result: Terminal shows the path on two or more rows in one or more places.
  3. Open Conversation. Select the path in the paragraph, the list and the
     table, and copy each selection.
     Result: each copied path is equal to the path in step 2 and has no space.
  4. Change the width of the panel to 120 columns.
     Result: the text in Conversation does not change.
- **CV-156** Check table records that use more than one row (`CONV-156`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test table_records`.
     Result: all tests pass.
  2. In an isolated test panel of 90 columns, ask Codex for a table of three
     garden beds with three columns. Ask for a sentence of 15 words in the
     first column and in the last column. Look at Conversation during the
     reply.
     Result: the table grows by one row for each bed. No row has only a part
     of a sentence.
  3. Do step 2 again in a Claude Code panel. Ask for different lengths of
     the sentences.
     Result: Claude Code shows text with vertical lines until the table is
     complete. Then the table has one row for each bed.
- **CV-157** Check that streamed blocks keep their kind (`CONV-157`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test text_rows`.
     Result: all tests pass.
  2. In an isolated test panel of 90 columns, ask Codex for a task list with
     one completed task and one open task, below a horizontal line. Look at
     Conversation.
     Result: the list has one checked box and one empty box. It is not a
     code block.
  3. Ask Codex for a sentence that starts with `Checks:` and holds a command
     of 80 characters with slashes in inline code. Look at Conversation
     during the reply.
     Result: the sentence does not become a code block at any time.
  4. Ask Agy or Claude Code for a numbered list of 12 items with two lines
     below each item. Look at Conversation when item 10 arrives.
     Result: the first digit of the number does not become a paragraph below
     the list.
- **CV-191** Check the queue of Claude Code 2.1.357 (`CONV-191`).
  1. Run `cargo nextest run --locked -p horizon-conversation -- queue`.
     Result: all tests pass.
  2. In an isolated test panel of 100 columns, ask Claude Code to run
     `sleep 60`. While it works, send two messages from Conversation.
     Result: the two messages show as queued. The text field is empty.
     Do this in a new conversation, so that the terminal has blank rows above
     the status. The conversation does not show `1 tool call` for the queue.
  3. Make the panel 30 columns wide.
     Result: the terminal shows the hint with `…`. The two messages stay queued,
     and the hint is not a suggestion.
  4. Send a third message.
     Result: the message is sent and shows as queued.

- **CV-193** Check the text above a wrapped Codex status line (`CONV-192`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test codex_wrapped_status`.
     Result: all tests pass.
  2. Run `cargo nextest run --locked -p horizon-core -- wrapped_codex_status_line`.
     Result: all tests pass.
  3. Make a project folder with a path of 70 characters. In an isolated test
     panel of 80 columns, start Codex in this folder. Look at **Terminal**.
     Result: the status line is one row.
  4. Type `Check the parcel` in **Terminal**, but do not press `Enter`.
     Result: the status line has two rows. The lower row has the end of the path.
  5. Look at **Conversation**.
     Result: the chat has no part of the text and no part of the status line.
  6. Write `Read the list` in the text field of **Conversation** and select
     **Send**.
     Result: Horizon sends nothing. It shows that the input field of the
     terminal is not empty. **Terminal** has only `Check the parcel`.
  7. Make the panel 60 columns wide. Do steps 5 and 6 again.
     Result: the results are the same.

- **CV-303** Check the wrapped status rows below a drawn input box (`CONV-303`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test codex_ruled_box_status`.
     Result: all tests pass.
  2. In an isolated test panel of 100 columns, start `tmux` and then Codex in
     a folder with a path of 40 characters or more. Look at **Terminal**.
     Result: the input box has a rule above it and a rule below it.
  3. Ask for a reply of one sentence. Look at **Conversation** while Codex
     works and after it.
     Result: the chat has no part of the status rows.
  4. Make the panel 80, 50 and 40 columns wide. Do step 3 at each width.
     Result: the status line wraps in the narrow panel. The chat has no part of
     it, and it has no code block below the reply.
  5. Ask for a reply whose last row is `Ready · 5 windows`.
     Result: the chat has that row.

- **CV-339** Check the rows below the shaded input box of Codex (`CONV-339`, `SYNC-214`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test codex_shaded_box_status`.
     Result: all tests pass.
  2. Run `cargo nextest run --locked -p horizon-core -- codex_rows`.
     Result: all tests pass.
  3. In an isolated test panel of 100 columns, start Codex 0.180.0 or later with
     the persistent effort. Look at **Terminal**.
     Result: the input box has a background color. A row with `Persistent` is
     below the status line.
  4. Ask Codex to run `sleep 60` and then to reply with one sentence. Look at
     **Conversation** while Codex works.
     Result: the chat has no part of the working row, the input box, the status
     line or the `Persistent` row. It has no code block with the status line.
  5. While Codex works, send a message of 65 characters with the letter `å` from
     the text field of **Conversation**. Then send one from an away device.
     Result: each message goes to Codex one time. No message stays in the input
     box of the terminal.
  6. While Codex works, type `Read the list` in **Terminal**, but do not press
     `Enter`. Look at **Conversation**.
     Result: the hint row is not on the screen, and the row with `Persistent` is
     the last row. The chat has no part of the working row, the draft or the
     status line. The text field has the **Stop** button.
  7. Send a message from **Conversation** and from the away device.
     Result: Horizon sends nothing and shows that the input field of the terminal
     is not empty. **Terminal** has only `Read the list`.
  8. Remove the text. Press `Ctrl+R` in **Terminal** and type one letter. Send a
     message from the away device.
     Result: Horizon sends nothing. The search stays open. Press `Escape`.
  9. Make the panel 60 and 45 columns wide. Do steps 4 to 8 again at each width.
     Result: the results are the same.

- **CV-190** Check the text above a tall Agy form (`CONV-190`).
  1. Run `cargo nextest run --locked -p horizon-ui -- conversation_jump_tests::covered`.
     Result: all tests pass. Each `JUMPS|` line shows a count of 0.
  2. In an isolated test panel of 100 columns, ask Agy for a reply of 60 lines.
     Then ask it to run a command of eight lines that needs a permission.
     Result: the form opens. The full reply is in Conversation, and its text does
     not move down.
  3. Scroll up in the reply. Then select an answer.
     Result: the text does not move when the form closes. No row of the reply is
     missing, and no row occurs two times.

- **CV-158** Check a Claude start notice without its logo (`CONV-158`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_start_notice`.
     Result: all tests pass.
  2. If Claude Code shows a notice such as `… · /<command> to open` below its
     logo, make the panel 60 columns wide. Send prompts until the logo is
     above the first row of the terminal. Look at Conversation.
     Result: no part of the notice is a reply or a code block.
- **CV-159** Check activity rows without their key hint (`CONV-159`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_activity_row`.
     Result: all tests pass.
  2. In an isolated test panel of 120 columns, ask Claude Code to read one
     file and to run one shell command. Look at the terminal and at
     Conversation during the work and after it.
     Result: each row such as `Read 1 file` is a tool row, also when the
     terminal does not show `(ctrl+o to expand)`. It is not a part of the
     prompt or the reply.
  3. Make the panel 50 columns wide.
     Result: the tool rows do not change.
- **CV-235** Check rows that look like a rule or an empty prompt (`CONV-235`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test section_rules --test code_groups --test codex_tool_rows`.
     Result: all tests pass.
  2. In an isolated test panel of 120 columns, ask Claude Code for a code
     block with the row `# Helpers ──────────` and for an HTML tag with its
     last `>` on a row of its own. Look at Conversation.
     Result: each code block is complete. It has the two rows, and it is one
     block.
  3. Send a message of three rows to Codex and to Agy. The second row is
     `# ──────────`.
     Result: the three rows are in the message of the person. No row of the
     message is in the reply.
     Then ask each program for a code block with the first row
     `# Helpers ──────────`. Result: that row is the first row of the block.
  4. Look at the end of the conversation with an empty input box, and again
     with a draft that has the row `# Helpers ──────────`. Do this at 120
     columns and at 50 columns.
     Result: no border, no empty prompt and no row of the draft is in the
     conversation.
- **CV-183** Check the conversation after the answer to a long plan (`CONV-183`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_answered_plan`.
     Result: all tests pass.
  2. In an isolated test panel of 120 columns and 30 rows, start Claude Code in
     plan mode. Ask for a plan with 30 steps.
     Result: the plan approval is open.
  3. Press `Esc` in the terminal. Look at Conversation.
     Result: your message has only your text. No row has `Ready to code?`. The
     tool row shows `Rejected Claude's plan:` and the start of the plan.
  4. Ask for the plan again and select **Yes, manually approve edits**.
     Result: your message has only your text, and the plan has a tool row with
     the name `Approved Claude's plan`.

- **CV-342** Check the conversation after the answer to a long command (`CONV-342`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_answered_form`.
     Result: all tests pass.
  2. In an isolated test panel of 120 columns and 30 rows, start Claude Code in
     manual mode in an empty folder. Ask for three paragraphs about a harbor.
     Result: the reply is in Conversation.
  3. Ask for one Bash command that writes a file of 45 lines with a heredoc.
     Result: the permission card is open and shows the full command.
  4. Select **No**. Look at Conversation.
     Result: no row of the command is text. The reply of step 2 and your message
     show one time. The Bash call shows one time and is interrupted.
  5. Ask for an agent in the background that runs such a command, and for four
     paragraphs of text at the same time. Select **No** for the command.
     Result: the four paragraphs are complete, show one time and have no row of
     the command between them.

- **CV-236** Check the indentation in a sent message (`CONV-236`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test message_indentation --test hidden_prompt_lines --test markdown`.
     Result: all tests pass.
  2. In an isolated test panel of 120 columns, send this message to Claude
     Code, to Codex and to Agy:

     ```text
     Explain this function:
     def total(items):
         return sum(items)
     ```

     Result: in Conversation, the last row is a line of its own and starts
     with four spaces. In Codex and Agy, the first two rows can be one line.
  3. Select the message in Conversation and copy it. Paste it in a text file.
     Result: the last row starts with four ordinary spaces (`20` in a hex
     dump, not `c2 a0`).
  4. Send one sentence that is longer than the width of the panel.
     Result: the sentence has one space between all its words.
- **CV-237** Check bold text and inline code in a table (`CONV-237`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test code_groups --test codex_table_records`.
     Result: all tests pass.
  2. In an isolated test panel of 120 columns, ask Claude Code and Codex for a
     table of two columns. Ask for one cell with inline code and one cell with
     a bold word.
     Result: the cell shows the code as inline code and the word in bold. The
     other cells and the heading have no inline code.

- **CV-194** Check the message above a question in plan mode (`CONV-193`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_plan_file_line`.
     Result: all tests pass.
  2. In an isolated test panel of 100 columns and 40 rows, start Claude Code in
     plan mode. Ask it to ask you one question with two options before it
     writes the plan.
     Result: the question is open. The terminal shows a row that starts with
     `Planning:` above the question.
  3. Look at Conversation.
     Result: your message has only your text. No block shows the path of the
     plan file. The question card shows the two options.
  4. Make the panel 40 columns wide.
     Result: the path has more than one row in the terminal. Conversation does
     not show a part of it.
  5. Make the panel 60 columns wide and 10 rows high. Ask for a new question,
     and answer it in the terminal.
     Result: no message in Conversation shows a part of the path.
  6. Send a message that starts with `Planning: notes.md`.
     Result: Conversation shows the full message.

- **CV-240** Check a numbered prompt in Agy (`CONV-240`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test agy_reply --test agy_forms`.
     Result: all tests pass.
  2. In an isolated test panel, start Agy. Send a prompt with the two rows
     `1. Write the word north` and `2. Write the word south`.
     Result: Conversation shows the two rows as your message.
  3. Ask Agy to run `date`. Wait for the permission form.
     Result: Conversation shows a card with the options of the form.
  4. Select an answer in the card.
     Result: no option of the form shows as a message.

- **CV-241** Check a numbered list above a key hint (`CONV-241`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test agy_reply --test codex_tool_rows --test permission_prompts`.
     Result: all tests pass.
  2. In an isolated test panel, start Codex. Ask for a list with two numbers,
     then the sentence `Then press Enter to confirm.`, then one more sentence.
     Result: Conversation shows the two items and the two sentences.
  3. Do step 2 with Agy.
     Result: the result is the same.

- **CV-242** Check a Codex warning below a tool call (`CONV-242`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test codex_tool_rows -- warning`.
     Result: all tests pass.
  2. In an isolated test panel, open a stand-in program as a Codex panel. The
     program prints a tool call with a result, and then a bold `⚠ ` row in the
     first column.
     Result: Conversation shows the warning as text below the tool call. The
     result of the tool call does not have the warning.

- **CV-243** Check a Codex reply that starts with `Calling` (`CONV-243`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test codex_tool_rows -- calling`.
     Result: all tests pass.
  2. In an isolated test panel, start Codex. Ask it to answer with only
     `Calling this done: the tests pass.`
     Result: Conversation shows the sentence as a reply and shows no tool call.

- **CV-350** Check the name, the picture and the indent of Codex tool calls
  (`CONV-350` to `CONV-353`).
  1. Run `cargo nextest run --locked -p horizon-conversation -E 'binary(codex_tool_rows) + test(broken_path) + test(file_url)'`.
     Result: all tests pass.
  2. In an isolated test panel, start Codex with one MCP server. Ask it to call
     a tool of that server with an argument that is longer than one row.
     Result: the tool call shows the name of the tool and the argument. The
     name is not `Called`.
  3. Open the tool call.
     Result: the result does not contain the argument.
  4. Put a generic picture in the folder of the panel. Ask Codex to look at it.
     Result: Conversation shows a tool call `Viewed image` with the full path,
     and one card with the picture. No reply contains `Viewed image`.
  5. Ask Codex to run `printf '   1 a\n  10 b\n'`.
     Result: the numbers in the result are in line on the right side.
  6. Ask Codex to run a command that needs permission. Refuse it.
     Result: the row with the refusal is below the tool calls and shows when
     the tool group is closed.

- **CV-330** Check a Codex request below an earlier answer (`CONV-330`).
  1. Run `cargo nextest run --locked -p horizon-conversation -p horizon-ui -E 'binary(codex_menu_below_old_answer) + test(buttons_below_an_earlier_answer)'`.
     Result: all tests pass.
  2. In an isolated test panel, open a stand-in program as a Codex panel. Set
     the terminal title to `[ ! ] Action Required | Sample`. Print the row
     `✔ You approved codex to run echo first this time` in the first column.
     Print two empty rows, and then an open command menu with the heading
     `Would you like to run the following command?`.
     Result: the panel shows **Deny** and **Allow** below the terminal.
  3. Click **Allow** one time.
     Result: the program gets one key, `1`.
  4. Do steps 2 and 3 again with the row
     `✗ You did not approve codex to run echo first`.
     Result: the result is the same.

- **CV-356** Check the messages that wait for an agent (`CONV-355`, `CONV-356`).
  1. Run `cargo nextest run --locked -p horizon-ui -- waiting_messages working_send`.
     Result: all tests pass.
  2. On an isolated desktop, open a panel with a stand-in agent that works until it
     gets its Stop key. It writes each message that it reads on its screen.
  3. In **Conversation**, send `Use blue for the gates`. Then send
     `Count only the locks`.
     Result: the agent reads nothing. Above the field are two bubbles with a dashed
     line, each with **Edit** and **Delete**. Below them are **2 not sent yet**,
     **When Claude is done** and the button **Send all now**. The stand-in agent has
     no hooks; with hooks, `CV-359` applies.
  4. Click the tab **Terminal**.
     Result: **2 not sent yet** is beside the tabs. The terminal keeps its size.
  5. Click **2 not sent yet**.
     Result: Conversation opens and shows the two bubbles.
  6. Type `Wait` in the field. Click **Edit** on the first bubble.
     Result: the field keeps `Wait`. The line below the bubbles says **The message
     field is in use. Send or delete what is there first.** for 5 seconds.
  7. Clear the field. Click **Edit** on the first bubble.
     Result: the text is in the field, and its bubble is gone. The line says
     **Not sent yet**, and the button says **Send now**.
  8. Change the text and send it. Click **Delete** on the first bubble.
     Result: only the changed message waits.
  9. Send `Count only the locks` again. Click **Stop**.
     Result: the agent stops and reads nothing. The line says **2 not sent** and
     **You stopped the agent**. In **Terminal**, the text beside the tabs is
     also **2 not sent**.
  10. Send `Go on`. While the agent works, send `And the bridge`.
      Result: the agent gets only `Go on`. The two messages from before keep their
      line, and the new message has its own line below them.
  11. Click **Send all now**.
      Result: the agent stops. Then it gets one text with the three messages in their
      order and an empty line between them. The bubbles are gone.
  12. Send eight messages of five lines. Make the panel small, then large.
      Result: the list shows the newest message and scrolls to the first one. The
      field and a part of the conversation stay visible.
  13. Do steps 3 to 11 again with the light theme, with Codex, and on an away
      desktop with the role **Full access**.
      Result: the results are the same. A bubble on the away desktop goes away after
      the answer of the home.
  14. Set the role of the away desktop to **View and approve**. Look at the bubbles.
      Result: the texts show. **Edit**, **Delete** and **Send all now** are off.
  15. Make a Grok preset with a start command of its own, for example a script that
      starts `grok`. Open a panel from it. Send a message while Grok works.
      Result: the message goes directly to Grok. Horizon shows no bubble and no
      count beside the tabs.
  16. Let Claude Code ask for a permission while a message waits.
      Result: the line says **When you have answered**, and there is no button to
      send the message. Answer the permission. The button comes back.
- **CV-357** Check the messages that wait for Grok and Pi (`SYNC-252`).
  1. Run `cargo nextest run --locked -p horizon-core -p horizon-ui -- turn_signal turn_report reported_turn second_stop`.
     Result: all tests pass.
  2. Prepare an isolated home with a local model server and the real programs:
     Grok 1.0.122 or newer and Pi 1.12.0 or newer. Trust the folder in Grok. The
     model runs a command of 60 seconds after `Check all garden gates`.
  3. Pair a second isolated Horizon with the home. Give it **Full access**.
  4. Open the panel of Grok. Send `Check all garden gates`.
     Result: the panel shows **Working** in less than 2 seconds.
  5. From the second Horizon, send `Use blue for the gates`. Then send
     `Count only the locks`.
     Result: Grok reads nothing. **2 not sent yet** is beside the tabs.
  6. Let the command end.
     Result: Grok gets one text with the two messages and an empty line between them
     (`SYNC-255`).
  7. Do steps 4 and 5 again. Press Ctrl+C in the terminal.
     Result: Grok stops. The two messages stay, and the text is **2 not sent**.
  8. Send `Go on`.
     Result: Grok gets only `Go on`.
  9. Set Grok to ask before a command. Send `Check all garden gates`. While Grok
     asks, send `And the bridge` from the second Horizon.
     Result: the home refuses the message, and the field keeps it. The answer in
     the terminal does not change.
  10. While Grok works with one waiting message, type `half a line` in the terminal
      and do not press Enter. Let the turn end.
      Result: the waiting message stays. Remove the text with Ctrl+U.
      Result: the waiting message goes out.
  11. Do steps 4 to 8 again with Pi, and use Escape in step 7.
      Result: the results are the same.
  12. Start Grok with a command of its own and do steps 4 and 5.
      Result: the messages go directly to Grok. Horizon shows no count.
- **CV-359** Check that an agent takes its messages between two steps (`SYNC-255`).
  1. Run `cargo nextest run --locked -p horizon-core -p horizon-ui -- message_pickup between_two_steps`.
     Result: all tests pass.
  2. Open a panel of Claude Code on an isolated home. Send this message: `Run
     "sleep 15; echo A", "sleep 15; echo B" and "sleep 15; echo C", each in its own
     tool call. Then say that you are done.`
  3. While the first command runs, send `Write BANANA as the last line`. Then send
     `Write in capital letters`.
     Result: two bubbles wait above the field. The line below them says **At
     Claude's next step**.
  4. Let the first command end.
     Result: the bubbles go away. The conversation shows one message of the person
     with the two texts, before the second command. The agent does not stop, and
     its last answer follows the two messages.
  5. Do step 2 again. While a command runs, send a message.
     Result: one bubble waits with the same line.
  6. Click **Edit** before the command ends. Let the command end.
     Result: the agent gets nothing. The text is in the field.
  7. Send the text and click **Stop** before the command ends. Send `Go on`.
     Result: the agent gets only `Go on`, and the first message stays.
  8. Let a subagent run a command while a message waits.
     Result: the message goes to the main agent, not to the subagent.
  9. Do steps 2 to 7 with Codex, Agy, Pi and Grok. Use the Stop key of the agent.
     Result: the results are the same, with the name of the agent in step 3.
  10. End the Horizon of the home while a command runs.
      Result: the agent goes on without an error of its hook.
- **CV-358** Check the message field below the terminal of Grok and Pi (`CONV-357`).
  1. Run `cargo nextest run --locked -p horizon-ui -- full_screen_field reported_turn`.
     Result: all tests pass.
  2. Prepare the isolated home and the second Horizon of `CV-357`, steps 2 and 3.
  3. Open a new panel of Grok at home.
     Result: in less than 3 seconds, **Conversation** is the active tab. The
     terminal of Grok is above the message field of Horizon. No text says
     **Full-screen app**.
  4. Type `Check all garden gates` and press Enter.
     Result: Grok gets the message, and the field shows **Stop**.
  5. Send `Use blue for the gates`. Then send `Count only the locks`.
     Result: two bubbles with a dashed line stand between the terminal and the
     field. Below them are **2 not sent yet**, **When Grok is done** and
     **Send all now**. Grok reads nothing and shows its whole screen.
  6. Click **Terminal**. Then click **2 not sent yet**.
     Result: **Terminal** shows the terminal alone. The click opens
     **Conversation** again.
  7. Click **Stop**.
     Result: Grok stops. The line says **2 not sent** and **You stopped the agent**.
  8. Click **Send all now**.
     Result: Grok gets one text with the two messages.
  9. Set Grok to ask before a command, and let it run one while a message waits.
     Result: the line above the field says **Grok waits for your answer in the
     terminal.** The line of the message says **When you have answered**. There is
     no button to send it.
  10. Type `no` in the field and press Enter.
      Result: the field keeps the text and shows **Not sent. Answer in the
      terminal first.** Grok still asks, and no command runs.
  11. Click into the terminal and choose an answer with its keys.
      Result: the command runs. The next letter goes into the field.
  12. Click into the terminal and type a letter. Click the field and type a letter.
      Result: each letter goes to the place of the click. The field stays visible.
  13. Make the panel small, then large. Write a message of six lines.
      Result: the field, the button and a part of the terminal stay visible.
  14. Do steps 4 to 12 again on the second Horizon, with Pi, and with the light theme.
      Result: the results are the same.
  15. Set the role of the second Horizon to **View and approve**.
      Result: the panel shows the terminal alone, **Full-screen app** and the count.
- **CV-343** Check the empty page of a new agent (`CONV-343`).
  1. Run `cargo nextest run --locked -p horizon-conversation -p horizon-core -p horizon-ui -E 'binary(start_screen) + test(start_page)'`.
     Result: all tests pass.
  2. On an isolated desktop, make a stand-in `claude` program. It prints a
     banner, waits for 2 seconds, and draws an empty field `❯` between two
     lines. It shows each key in the field. After Enter it shows the message as
     a row that starts with `❯`, a reply that starts with `●`, and an empty
     field.
  3. Open a new Claude Code panel that runs the program.
     Result: the terminal shows the banner. Then **Conversation** is the
     active tab, and the panel shows **No messages** and
     **Send a message to Claude.** in the middle, above the composer.
  4. Make the panel small, then large.
     Result: the text stays in the middle and does not cover the composer. A
     panel without room for a line does not show that line.
  5. Type a message in the composer and press Enter.
     Result: the panel does not show the terminal at any time. The message and
     the reply replace the empty page.
  6. Open one more panel with a program that shows
     `Not logged in. Log in with /login` above its empty field.
     Result: **Terminal** is the active tab with `No conversation yet`.
  7. Do step 3 again with the light theme.
     Result: the two lines are easy to read.
  8. Do steps 3, 5 and 6 with panels of a home. Look at them on an away
     desktop with the role **Full access** (`SYNC-246`).
     Result: the away desktop shows the same views as the home.

- **CV-341** Check the buttons for a long Codex command (`CONV-341`).
  1. Run `cargo nextest run --locked -p horizon-conversation -p horizon-core -p horizon-ui -E 'test(option_rows) + test(cut_options) + test(command_longer_than_a_row)'`.
     Result: all tests pass.
  2. In an isolated test panel of 120 columns, open a stand-in program as a
     Codex panel without hooks. The program must not run commands. Set the
     terminal title to `[ ! ] Action Required | Sample`. Print the menu of
     `sync_title_permission_has_buttons_for_a_command_longer_than_a_row`.
     Result: the panel shows **Deny** and **Allow**, and the card shows the
     full command.
  3. Click **Allow** one time.
     Result: the program gets one key, `1`.
  4. Do steps 2 and 3 again on an away desktop with the role **Full access**.
     Result: the result is the same.
  5. Print the menu again. Put one more space before `text` in the second row
     of choice 2.
     Result: the panel shows no buttons.
  6. Print the menu again. Put the row `  [… 12 lines] ^a view all`
     directly below the command.
     Result: the panel shows no buttons.
  7. In a disposable directory, start Codex 0.180.0 without hooks. Set it to
     ask before each command. Ask it to run an `echo` command of about 150
     characters that writes to a file. Use panels of 60, 80 and 120 columns.
     Compare the card with the command in **Terminal**.
     Result: the panel shows **Deny** and **Allow**, and the card shows the
     full command.
  8. Click **Deny** one time.
     Result: Codex does not run the command.

- **CV-336** Check the rows that a clear of Claude Code keeps (`CONV-336`).
  1. Run `cargo nextest run --locked -p horizon-pty-tap -p horizon-core -E 'package(horizon-pty-tap) + test(clear_keep)'`.
     Result: all tests pass.
  2. In an isolated test panel, start Claude Code in the demo project. Set the
     panel to the Terminal view with about 100 columns and 30 rows.
     Result: the title of the panel does not start with `HORIZON_CLEAR`.
  3. Ask Claude Code to write the numbers from 1 to 60, each on its own line.
     Result: the last numbers are in view.
  4. Type `/clear` and push Enter.
     Result: Claude Code shows its empty field. The title of the panel does not
     show `HORIZON_CLEAR` at any time.
  5. Scroll up in the Terminal view.
     Result: one row `Conversation cleared` is in the history. Each number from 1
     to 60 is above it one time.
  6. Click the row `Conversation cleared`, also with the key that opens a link.
     Result: nothing opens.
  7. Scroll to the end. Type `/clear` and push Enter again, with no message
     between the two clears.
     Result: the history has two rows `Conversation cleared`. The screen has no
     damaged row and no second message field.
  8. Make the panel two rows taller. Send a short message and wait for the
     answer.
     Result: the history has the same two rows `Conversation cleared`. No such
     row is in view. Each number from 1 to 60 is above them one time. Rows of the
     panel can be blank below the message field.
  9. Make sure that the `Goal` row shows above the terminal. Type `/clear` and
     push Enter. Then send one more message and wait for the answer.
     Result: the `Goal` row goes away at the clear and comes back with the
     message, so the terminal gets more rows and then fewer rows. The history has
     three rows `Conversation cleared`, one for each clear. The message of step 8
     is above the last of them.
  10. Make the panel so high that its terminal has more than 30 rows. Change to
      the Conversation view and back to the Terminal view, two times.
      Result: the history has the same three rows, and no such row is in view.
  11. Change to the Conversation view. Send a message, type `/clear` and push
      Enter. Then send two more messages, and wait for each answer.
      Result: the **Why** strip goes away at the clear and comes back with the
      message, so the terminal gets one row more and then one row less. The line
      `Conversation cleared` stays above the new messages at all times. All
      messages above it are dimmed. No message has the text `/clear`.
  12. Change to the Terminal view. Push `Ctrl+O`, so that Claude Code shows its
      transcript. Make the panel three rows taller and then two rows smaller.
      Push `Ctrl+O` again. Then change to the Conversation view.
      Result: the lines `Conversation cleared` and the messages above them are
      the same as in step 11.
  13. Ask Claude Code for the numbers from 61 to 160. Scroll up by 60 rows. Then
      send `/clear` and Enter to the panel from a second device or a script.
      Result: the rows in view do not move.
  14. Set `features.keep_agents_through_restart` to `true`. Open a new Claude Code
      panel, and restart Horizon while Claude Code runs. Do steps 3 to 11 again.
      Result: the results are the same. After one more restart, the rows
      `Conversation cleared` are still in the history.
  15. In a Codex panel, ask for the numbers from 1 to 60 and type `/clear`.
      Result: the panel has no row `Conversation cleared`.
  16. In a Shell panel, run `printf '\033]2;HORIZON_CLEAR:sample\007'; sleep 2`.
      Result: Horizon uses the text as a usual title, and the panel has no row
      `Conversation cleared`.
  17. In the Claude Code panel, type `/rename HORIZON_CLEAR:test` and push Enter.
      Result: Horizon does not hide this name in the title of the panel. The
      history gets no new row `Conversation cleared`.
- **CV-337** Check that a lower terminal keeps the rows of an answer (`CONV-337`).
  1. Run `cargo nextest run --locked -p horizon-core -- terminal::lower`.
     Result: all tests pass.
  2. In an isolated test panel, start Claude Code in the Terminal view. Ask it to
     write a list of the numbers 1 to 60, with one number in each row.
     Result: the end of the list and the field are visible.
  3. Hold the lower edge of the panel. Move it two or three rows up in less than
     one second. Wait until the program draws its field again. Scroll up through
     the full answer.
     Result: each number is there one time.
  4. Scroll down. Move the edge down again, and then up again. Do this three times,
     also with 10 rows. Scroll up.
     Result: each number is there one time. During the drag, the text can be a
     little smaller for a moment.
  5. Change to the Conversation view.
     Result: the answer shows each number one time.
  6. Change to the Terminal view and back three times. Scroll through the answer
     in the two views.
     Result: no number is missing.
  7. Type `/` so that the menu of commands opens. Make the panel two rows lower.
     Scroll up through the answer.
     Result: no number is missing. One or two numbers can be there two times.
  8. Delete the `/`. Send a short message. Do this again until one of your
     messages is the first text on the screen. Hold the lower edge of the panel,
     move it three rows up, and move it back. Do this three times. Scroll up.
     Result: each message is there one time in the two views.

- **CV-245** Check a Claude Code question below a list and a table (`CONV-245`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_question_after_list`.
     Result: all tests pass.
  2. In an isolated test panel, start Claude Code. Ask it to write a list with
     three numbers and then to ask you one question with two choices.
     Result: the card shows the text of the question and the two choices. The
     reply above the card shows all three rows of the list.
  3. Click the second choice.
     Result: the agent continues with the second choice.
  4. Do steps 2 and 3 with a table in place of the list, and then with a
     horizontal rule between two sentences.
     Result: the results are the same, and the reply shows the full table and
     the two sentences.

- **CV-246** Check a question that Claude Code shortens (`CONV-246`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_question_short_form`
     and `cargo nextest run --locked -p horizon-ui -- shortened`.
     Result: all tests pass.
  2. In **Settings > Agents**, turn off **Keep a wide terminal in agent
     panels**. When it is on, the terminal has a minimum of 30 rows and shows
     most questions in full. In an isolated test panel, start Claude Code. Ask it
     for one question with four choices, each with a description. Decrease the
     height of the panel until Terminal shows a row such as `+2 more options`.
     Result: Conversation shows the question and only the choices that Terminal
     shows. Below them are `More choices are in Terminal view.` and
     **Open terminal view**. The message field takes no answer.
  3. With an empty message field, push the digit of a choice that is not on the
     card.
     Result: nothing occurs in Terminal.
  4. Click the last choice on the card.
     Result: the agent continues with that choice.
  5. Do step 2 again. In Terminal, push `Down` until the first choice goes out
     of view.
     Result: the card shows the question, `More choices are in Terminal view.`
     and **Open terminal view**, and no choices.
  6. Increase the height of the panel.
     Result: the card shows all four choices.
  7. Turn on **Keep a wide terminal in agent panels** again.
     Result: the terminal has a minimum of 30 rows.

- **CV-247** Check an own answer that is already typed (`CONV-247`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_question_own_answer`.
     Result: all tests pass.
  2. In an isolated test panel, start Claude Code. Ask it for one form with two
     questions, each with two choices. In Terminal, go to `Type something` of
     the first question, type `purple` and push `Enter`. Go back to the first
     question with `Left`, and move the cursor to the first choice.
     Result: the card shows the question, the two choices and `purple` as the
     last choice.
  3. In Terminal, move the cursor to `purple`.
     Result: the card shows no choices and has **Open terminal view**.
  4. Move the cursor to the first choice again. In Conversation, click
     `purple`.
     Result: the second question opens, and the answer to the first question is
     `purple`.

- **CV-251** Check the keyboard after a fallback (`CONV-251`).
  1. Run `cargo nextest run --locked -p horizon-ui -- keys_after_fallback mirrored_question`.
     Result: all tests pass.
  2. In an isolated test panel, start Claude Code and click the field. Type
     `/config` and press Enter. When the panel shows the terminal, press
     `Escape`.
     Result: Conversation comes back, and the text cursor is in the field.
  3. Ask for a question with two choices. Press `1` and do not click.
     Result: the card takes the answer.
  4. On an away device, open the panel, click the field and stop the network
     for ten seconds. Start the network again. Ask for a question from the home
     and press `1` on the away device. Do not click.
     Result: the card takes the answer.
  5. Do step 4 again, but use another window while the network is stopped and
     started. Then come back to the Horizon window with the keyboard and press
     `1`.
     Result: the card takes the answer.
  6. Open the **Terminal** tab and press an arrow key.
     Result: the terminal gets the key.

- **CV-253** Check the keyboard after a click on a card (`CONV-253`).
  1. Run `cargo nextest run --locked -p horizon-ui -- card_click`.
     Result: all tests pass.
  2. In an isolated test panel, start Claude Code. Ask for one form with three
     questions, each with two choices. Click the title of the card and press
     `1`.
     Result: the card takes the answer and shows the second question.
  3. Click the text of the second question and press `1`.
     Result: the card takes the answer and shows the third question.
  4. Click the empty space at the right of the third question and press `1`.
     Result: the card takes the answer.
  5. Ask for a command that needs an approval. Click the text of the command
     and press `1`.
     Result: the command runs.
  6. Ask for a question again. Drag across a line of the transcript.
     Result: the text is selected, and the card has no answer.
  7. Open the **Terminal** tab and press an arrow key.
     Result: the terminal gets the key.
  8. Do steps 2 and 5 on an away device.
     Result: the results are the same.
  If a tool makes the clicks, hold the button for 0.1 s before the release.
  A press and a release in the same frame do not test this rule.

- **CV-250** Check that one painted card gets one answer (`CONV-250`).
  1. Run `cargo nextest run --locked -p horizon-core -p horizon-ui -- answer_once completes`.
     Result: all tests pass.
  2. In an isolated test panel, start Claude Code in an empty test folder. Ask
     it to run `touch one.txt` and then `touch two.txt`, each in its own call.
     Result: the card shows the first command.
  3. Press `1` two times quickly.
     Result: the card shows **Sent** for a short time and its height stays the
     same. Then the card shows the second command and waits for an answer.
  4. Click **Yes** two times quickly.
     Result: the second command runs one time. No other prompt gets an answer.
  5. Ask for two questions in one form. Press `1` two times quickly.
     Result: the second question is open and has no answer.
  6. Answer the second question as soon as you see it.
     Result: the answer goes out without a wait.
  7. If an away device is available, do steps 5 and 6 there.
     Result: the same, and the card can show **Sending** before **Sent**.

- **CV-305** Check the sign of an answer that got lost (`CONV-305`).
  Use an isolated test home and an isolated away desktop with **Full access**.
  Put a test proxy that can hold the packets between them.
  1. Run `cargo nextest run --locked -p horizon-core -p horizon-ui -- answer_sign two_key_answer lost_action sync_answer mirrored_question sync_offline_card`.
     Result: all tests pass.
  2. Ask the test agent for one question with three options. Open its
     Conversation on the away desktop. Hold the packets. Press `1`.
     Result: the card shows **Sending**. After 5 seconds it shows **Still
     sending**, the options are dimmed, and the sentence "No answer from the
     other device yet." is below the field. The card keeps its height. If the
     desktop finds the lost link first, the badge is **Waiting for network**,
     there is no sentence below the field, and the card does not move.
  3. Press `2` and click an option.
     Result: no second answer leaves the away desktop.
  4. Hold the packets until 35 seconds after step 2. Then release them.
     Result: the card shows **No result** and tells you to check the card. The
     options are not dimmed.
  5. Press `1`.
     Result: the agent gets this answer one time, and the sign goes.
  6. Open a question again. Hold the packets and immediately press `1` on the
     away desktop. Answer the question on the home so that the agent asks a
     different question. Release the packets less than 20 seconds after the key.
     Result: the agent does not get the old answer for the new question. The
     card shows the new question, **Not accepted** and "The question changed.
     Read it before you answer."
  7. Make the panel so low that it shows the card without the field. Do step 2
     again and put the pointer on the badge.
     Result: the badge does not cover the first option. Its hover text is the
     sentence.
  8. Do step 2 in the light theme.
     Result: you can read the badge, the sentence and the dimmed options.
  9. Ask Claude Code for one question that takes more than one choice. On the
     away desktop, set one tick and press **Submit** with a working link.
     Result: the agent gets the answer one time, and the card shows no sign of a
     failure.
  10. Ask the same question again. Set one tick. Hold the packets, press
     **Submit** and wait 5 seconds.
     Result: the badge is **Not sent**, and the sentence is "Answer not sent. Try
     again." Release the packets. The question is still open at the home.

- **CV-195** Check that a picture path without a file makes no card
  (`CONV-194`).
  1. Run `cargo nextest run --locked -p horizon-conversation -p horizon-core -p horizon-ui -- guess`.
     Result: all tests pass.
  2. In an isolated test panel, start an agent. Ask it to run
     `echo "ssh host ls /tmp/not-here/remote.png"` and then to answer `done`.
     Result: Conversation shows the tool call and `done`. No picture card and
     no empty space is between them.
  3. If an away device is available, open the same conversation there.
     Result: the away device also shows no picture card and no empty space.
  4. Put a generic picture at `/tmp/not-here/remote.png` and send a new message
     to the agent.
     Result: if the folder is one that the panel can read, the picture shows
     below the tool call. If it is not, no card shows.
  5. Ask the agent to write a reply with the Markdown image
     `![missing](missing.png)`.
     Result: the reply shows a card that says that the picture is not
     available.
  6. Delete the folder `/tmp/not-here`.

- **CV-196** Check the report of a finished agent (`CONV-195`, `CONV-196`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test agent_reports --test agent_report_styled_space --test program_notices --test wrapped_continuation`.
     Result: all tests pass. Then run
     `cargo nextest run --locked -p horizon-core --lib agent_report_history`.
     Result: the test passes.
  2. Run `cargo nextest run --locked -p horizon-sync-protocol --test conversation_agent_report`.
     Result: all tests pass.
  3. In an isolated test panel, start Claude Code. Ask it to start two teammate
     agents that each answer with one short sentence, and to wait for them.
     Result: Terminal shows `Teammate @<name> finished` for each agent.
  4. Open Conversation.
     Result: each report is text of the agent, with the name in bold and the
     sentence of that agent. It is not in a tool fold.
  5. Search for a word of one report, and copy the report.
     Result: the search finds the word, and the copied text has the name and
     the sentence.
  6. Open the same panel on an away desktop.
     Result: the two reports have the same text as on the home.
  7. Open the same panel on a client that reads the tool events of the wire
     (`CONV-195`), for example a phone. Use the panel of step 3 with the real
     output of Claude Code, not only the fixture, because a new version can
     paint the row differently. Write down the version of Claude Code.
     Result: the client gets one `Agent report` event for each of the two
     agents. No report is a reply of the agent.
  8. Ask Claude Code to start one more teammate agent, and stop that agent
     before it ends.
     Result: Conversation shows the row about the stopped agent as text.

- **CV-310** Check the report of an ended agent on two or more rows
  (`CONV-310`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test agent_reports --test agent_report_styled_space`.
     Result: all tests pass.
  2. In an isolated test panel with 60 columns, print the file
     `crates/horizon-conversation/tests/fixtures/program-notices/claude-agent-reports.txt`
     as the screen of Claude Code, with each `\x1b` as the escape character.
  3. Open Conversation.
     Result: each report is text in one paragraph. The row about the failed
     agent and the row below it are text too. There is no code box.

- **CV-184** Check that a picture does not come and go while Claude Code works
  (`CONV-184`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_tool_pictures`.
     Result: all tests pass.
  2. Put two generic pictures, `a.png` and `b.png`, in a test folder. In an
     isolated test panel, start Claude Code in a different folder and give it
     access to the test folder.
  3. Ask it to run `sleep 5` and to read `a.png` with its full path in the same
     step, then to run `sleep 5` two times, and then to read `b.png`.
     Result: the terminal shows `Reading 1 file…` with a marker that blinks and
     the path below it.
  4. Look at Conversation until the agent is done.
     Result: no picture comes and goes. The number of tool calls does not
     become smaller, and the content does not move up and down with the marker.

- **CV-185** Check the notice of a long background command (`CONV-185`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test program_notices`.
     Result: all tests pass.
  2. In an isolated test panel of 50 columns, start Claude Code. Ask it to run
     a shell command of 15 lines in the background. The command must contain
     only `echo` lines.
     Result: the command starts, and Claude Code answers.
  3. Wait for the command to end. Look at Conversation.
     Result: the notice is one quiet row or a part of a tool group. No reply of
     the agent contains the text `Background command`.
  4. Ask Claude Code to run a background command that starts with a path of 40
     characters or more without a space. Wait for the command to end.
     Result: Terminal shows `Background command` alone on the first row of the
     notice. Conversation shows one quiet row, as in step 3.
  5. Ask for a background agent that runs `sleep 30`, and let the turn end.
     Result: Terminal shows `Waiting for 1 background agent to finish`. No
     reply in Conversation contains this text, and the message field accepts a
     message.

- **CV-230** Check a reply that starts with a call (`CONV-230`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_marker_paint`.
     Result: all tests pass.
  2. On an isolated desktop, open a Claude Code panel in Conversation that runs
     `scripts/conversation-smoke/replay_fixture.py --fixture scripts/conversation-smoke/fixtures/claude-call-text.txt`.
     Result: the first reply starts with `build_order() now returns the total.`.
     It also has the text `It adds tax first` and `Two tests cover it.`.
     There is no tool row between the prompt and this reply.
- **CV-231** Check a code example with one call (`CONV-231`). Use the panel of
  `CV-230`.
  1. Look at the reply that starts with `Use this view:`.
     Result: the reply shows `Text("Hello")` and then `It shows the title in the
     default font.` in one message. There is no tool row in the reply.
- **CV-232** Check a command with a row that ends with a bracket (`CONV-232`).
  Use the panel of `CV-230`.
  1. Click the row `2 tool calls` below `Run the tests`.
     Result: the `Bash` call shows `cd $(git rev-parse --show-toplevel)` and
     also `cargo test --workspace`. The `Measure` call, which has a name that
     Horizon does not know, is a tool call with its result.
- **CV-318** Check a wrapped argument and a bold call in a reply (`CONV-318`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_marker_paint`.
     Result: all tests pass.
  2. On an isolated desktop, open a Claude Code panel in Conversation that runs
     `scripts/conversation-smoke/replay_fixture.py --fixture crates/horizon-conversation/tests/fixtures/claude-2-1-358-call-arguments-60-columns.txt`.
     Scroll to the start of the conversation.
  3. Click the tool row below `I write the notes.`.
     Result: the argument starts with `cat > notes.txt` and ends with
     `ls notes.txt`. It also has `Lake path, 7 km` and `Ridge way (south)`.
  4. Click the tool row below `I save a note with brackets.`.
     Result: the argument ends with `(red or blue) before the summer"`.
     Click the tool row below `I count in the plan.`.
     Result: the argument ends with `path: "/home/demo/garden"`.
  5. Look at the replies to `[sayblank]`, `[boldblank]` and `[boldcall]`.
     Result: each reply starts with `build_order`. There is no tool row below
     these three prompts.
- **CV-338** Check the approval of a command with a note about its danger (`CONV-338`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_command_note`.
     Result: all tests pass.
  2. On an isolated desktop, open a Claude Code panel in Conversation that runs
     `scripts/conversation-smoke/replay_fixture.py --fixture crates/horizon-conversation/tests/fixtures/claude-2-1-358-command-with-warning.txt`.
     Result: the card shows the command `rm -f "$pools/$TIDE.timer"`, the text
     `Dangerous rm operation` and the answers `Yes` and `No`. There is no card with
     the title `Question`.
  3. Do step 2 again with `claude-2-1-358-command-with-warning-long.txt`.
     Result: the card shows the start of the command, the same text and the same
     two answers.
- **CV-323** Check the approval of a tool of an MCP server (`CONV-323`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_mcp_prompt`.
     Result: all tests pass.
  2. On an isolated desktop, open a Claude Code panel in Conversation that runs
     `scripts/conversation-smoke/replay_fixture.py --fixture crates/horizon-conversation/tests/fixtures/claude-2-1-358-mcp-prompt-described-60-columns.txt`.
     Result: the card shows `demo — List Trails Tool: (MCP)`, the argument
     `region: "north"`, `Tool description: List the trails of a region` and three
     answers. The second answer is
     `Yes, and don't ask again for this tool in this project`. The word `Bash` is
     not on the card.
  3. Do step 2 again with `claude-2-1-358-mcp-prompt-form-in-argument-60-columns.txt`.
     Result: the card has the same name and the same three answers. The rows
     `About the demo` and `Read only` are in the box of the arguments.
  4. Do step 2 again with `claude-2-1-358-web-search-prompt-60-columns.txt`.
     Result: the card shows `Web Search`, and its description ends with
     `(ctrl+o to expand description)`.
  5. Use a real Claude Code panel with a synthetic MCP server that records each
     call. Ask for one call of its tool, and click `Yes`. Ask again, and click
     `No`. Ask again, and click the answer that starts with
     `Yes, and don't ask again`. Then ask one more time.
     Result: the server records no call for `No`, and one call for each other
     request. The last request shows no card.
  6. With the permission hook, open the same form in a panel in Terminal. Click
     **Allow** in the notice below the terminal.
     Result: the notice tells that it does not show the whole request. The form
     stays open, and the server records no call.
  7. Click **Deny** in the notice.
     Result: the form closes, and the server records no call.
- **CV-325** Check the activity row that starts with the thinking (`CONV-325`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_joined_thinking`
     and `cargo nextest run --locked -p horizon-ui an_open_tool_row_shows_and_copies_its_failed_calls`.
     Result: all tests pass.
  2. On an isolated desktop, open a Claude Code panel in Conversation that runs
     `scripts/conversation-smoke/replay_fixture.py --fixture crates/horizon-conversation/tests/fixtures/claude-2-1-358-joined-thinking-marker-60-columns.txt`.
     Result: the message of the person is only `Please do [xmixed]`. Below it
     there is one tool row.
  3. Do step 2 again with `claude-2-1-358-joined-thinking-blank-60-columns.txt`.
     Result: Conversation is the same as in step 2.
  4. Do step 2 again with `claude-2-1-358-joined-thinking-done-60-columns.txt`.
     Click the tool row.
     Result: the row shows `Read` and
     `1 file, listed 1 directory, called demo · 1 failed`. The next message is
     `All done.`.
  5. Do step 2 again with `claude-2-1-358-joined-thinking-not-run-60-columns.txt`.
     Click the tool row.
     Result: the row shows `did not run 1 other call`.
  6. Do step 2 again with `claude-2-1-358-joined-thinking-reply-60-columns.txt`.
     Result: there is no tool row. The reply starts with
     `Thought for 1s, called demo`.
  7. Use a real Claude Code panel. Ask for a task with some seconds of thinking
     and one call. Look at the message of the person while the marker blinks.
     Result: the message does not change, and the rows below it do not move.
- **CV-326** Check the row of a thinking without a call (`CONV-326`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_joined_thinking`.
     Result: all tests pass.
  2. On an isolated desktop, open a Claude Code panel in Conversation that runs
     `scripts/conversation-smoke/replay_fixture.py --fixture crates/horizon-conversation/tests/fixtures/claude-2-1-358-thinking-alone-marker-60-columns.txt`.
     Result: the message of the person is only `Please do [todohang]`. There is no
     reply below it. The live status shows `Marking each bench…`.
  3. Do step 2 again with `claude-2-1-358-thinking-alone-blank-60-columns.txt`.
     Result: Conversation is the same as in step 2.
  4. Do step 2 again with `claude-2-1-358-thinking-alone-ansi-theme-60-columns.txt`.
     Result: the second message of the person is only `Please do [thinkmd]`. The
     next message is `The plan is ready.`.
  5. Do step 2 again with `claude-2-1-358-joined-thinking-reply-60-columns.txt`.
     Result: the reply starts with `Thought for 1s, called demo`.
- **CV-317** Check an expanded call of an MCP tool (`CONV-317`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_marker_paint`.
     Result: all tests pass.
  2. On an isolated desktop, open a Claude Code panel in Conversation that runs
     `scripts/conversation-smoke/replay_fixture.py --fixture crates/horizon-conversation/tests/fixtures/claude-2-1-358-mcp-calls-60-columns.txt`.
     Scroll to the start of the conversation.
     Result: below `I look at the trails.` there is a tool row with the name
     `demo - list_trails (MCP)`. The next message is `Three trails are open.`.
  3. Click the tool row below `I save a long note.`.
     Result: the argument starts with `region: "north", note: "Mark each` and
     ends with `before the summer."`. The result has three trails.
  4. Look at the replies to `[prosebold]`, `[prosemore]`, `[proselist]` and
     `[prosecode]`.
     Result: each reply shows the text `demo - list_trails (MCP)(region: "north")`.
     There is no tool row below these four prompts.
- **CV-319** Check the time above the messages of Claude Code (`CONV-319`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_time_row`.
     Result: all tests pass.
  2. On an isolated desktop, open a Claude Code panel in Conversation that runs
     `scripts/conversation-smoke/replay_fixture.py --fixture crates/horizon-conversation/tests/fixtures/claude-2-1-358-message-times-60-columns.txt`.
     Scroll to the start of the conversation.
     Result: the message of the person is only `Please do [paren]`. No message
     of the person has a time below it.
  3. Click the tool row below `I save a note with brackets.`.
     Result: the result has three trails and no time.
  4. Look at the reply to `[stamp]`.
     Result: the reply shows `03:45 AM claude-opus-5-6` two times and then
     `That is the row.`.
  5. Click the tool row below `I print a time.`.
     Result: the result shows `03:45 AM`, `claude-opus-5-6` and `end`.
- **CV-321** Check the thinking and the footer of the detailed transcript of
  Claude Code (`CONV-321`).
  1. Run `cargo nextest run --locked -p horizon-conversation --test claude_thinking`
     and `cargo nextest run --locked -p horizon-core long_turn_pages`.
     Result: all tests pass.
  2. On an isolated desktop, open a Claude Code panel in Conversation that runs
     `scripts/conversation-smoke/replay_fixture.py --fixture crates/horizon-conversation/tests/fixtures/claude-2-1-358-thinking-60-columns.txt`.
     Result: the last reply is `I see your row.`. `Showing detailed transcript` is
     not below it.
  3. Scroll to the start of the conversation.
     Result: the message of the person is only `Please do [thinkparas]`. The next
     message is the reply `I take the north side.`.
  4. Click the tool row below `Please do [thinktool]`.
     Result: the result has three trails and no thinking.
  5. Look at the reply to `[quotesay]`.
     Result: the reply is `∴ I compare the north side and the south side.`.
  6. Change the panel to Terminal and scroll up.
     Result: the terminal shows each thinking and the footer.
- **CV-257** Copy selected text that is out of sight (`CONV-257`). Use Linux and
  a test receiver that records its input bytes. Use a synthetic reply of 60
  short paragraphs, and keep the agent at work.

  1. Click the empty composer field and scroll to the top of the reply.
  2. Drag across the first paragraph. Then turn the wheel until that paragraph
     is far out of sight.
  3. Press `Ctrl+C` two times.
     Result: the clipboard has the first paragraph. The receiver gets zero bytes
     and the agent continues its work.
  4. Scroll to the top again.
     Result: the first paragraph still shows the selection.
  5. Drag the scroll bar to the end. Press `Ctrl+C`.
     Result: the clipboard has the first paragraph.
  6. Drag across the last paragraph. Let the receiver print 12 more paragraphs.
     Then press `Ctrl+C`.
     Result: the clipboard has the paragraph that you selected. The receiver
     gets zero bytes.
  7. Scroll to the top. Press the primary button in the first paragraph and hold
     it. Turn the wheel until 20 paragraphs go past, and release the button
     above a later paragraph. Press `Ctrl+C`.
     Result: the clipboard has all the paragraphs between the two places.
  8. Click the empty composer field and press `Ctrl+C`.
     Result: the receiver gets one `Ctrl+C` byte (`0x03`).
  9. Click one word in the reply, but do not select it. Scroll far away and
     press `Ctrl+C`.
     Result: the receiver gets one `Ctrl+C` byte.
  10. Scroll to the end and drag across the last paragraph. Type a short prompt
      and press `Enter`.
  11. Drag across the reply with the middle button. Let the receiver print
      60 more paragraphs. Then press `Ctrl+C`.
      Result: the receiver gets one `Ctrl+C` byte.

- **CV-258** Select words, lines and larger parts (`CONV-258`). Use a reply with
  a heading, two paragraphs of two lines, a quote and a code block.

  1. Click a word two times. Copy.
     Result: the word shows the selection, and the clipboard has that word.
  2. Click the same word three times. Copy.
     Result: the clipboard has that line of the paragraph.
  3. Hold `Shift` and click a word in the code block. Copy.
     Result: the clipboard has the text from the line to the click.
     The language name of the code block is not in the text.
  4. Click an empty part of the panel.
     Result: no text shows a selection.
  5. Click a tool row to open it. Drag from its first line into the reply below
     it. Copy.
     Result: the clipboard has the same lines, in the same order.

- **CV-259** Copy a list and a table (`CONV-259`). Use a reply with a numbered
  list of three items, a task list with one item done and one item open, and a
  table with two columns and three rows.

  1. Drag from the first word of the numbered list to its last word. Copy, and
     paste the text into an editor.
     Result: each line starts with its number, for example `2. `.
  2. Do step 1 with the task list.
     Result: the item that is done starts with `- [x] `. The open item starts
     with `- [ ] `.
  3. Drag from the first cell of the table to the last cell. Copy, and paste the
     text into a spreadsheet.
     Result: the cells and rows are the same as in the reply.

- **CV-260** Press text at the end while new text arrives (`CONV-260`). Use a
  test receiver that prints a short paragraph each second, and go to the end of
  the transcript.

  1. Press the primary button on a word in the middle of the view and hold it.
     Wait until the receiver prints 10 paragraphs.
     Result: the word stays below the pointer, and no text moves.
  2. Drag to the end of the same line and release the button. Copy.
     Result: the view goes to the newest paragraph. The clipboard has the text
     of that line.
  3. Do step 1 again. Then turn the wheel up during the press and release the
     button.
     Result: the view stays at the place that you scrolled to.
  4. Go to the end. Press the primary button in the message field and hold it
     while the receiver prints 3 paragraphs.
     Result: the transcript shows each new paragraph.
  5. Move the canvas, set its zoom to 50 %, and do step 1 again.
     Result: the word stays below the pointer, and no text moves.

- **CV-261** Drag a selection past an edge (`CONV-261`). Use a synthetic reply
  of 60 short paragraphs, and scroll to its middle.

  1. Drag from a paragraph to a place just below the lower edge of the
     transcript. Hold the button and do not move the pointer.
     Result: the transcript scrolls down. The new paragraphs show the selection.
  2. Move the pointer 100 points further down.
     Result: the transcript scrolls faster.
  3. Move the pointer back into the transcript.
     Result: the scroll stops.
  4. Move the pointer below the lower edge again. Hold it there until the
     transcript is at its end, and release the button. Copy.
     Result: the clipboard has all the paragraphs from the first place to the
     end.
  5. Do steps 1 to 4 with the upper edge.
     Result: the transcript scrolls to its start. The clipboard has all the
     paragraphs from the start to the first place.

- **CV-262** Replace the conversation that has a selection (`CONV-262`). Use
  Linux and a test receiver that records its input bytes. Use a synthetic
  session with one prompt and two short paragraphs.

  1. Drag across the first paragraph.
  2. Let the receiver clear the terminal and its log. Then let it print another
     prompt and two other paragraphs.
     Result: no text shows a selection.
  3. Click the empty composer field and press `Ctrl+C`.
     Result: the receiver gets one `Ctrl+C` byte (`0x03`).
  4. Drag across the first paragraph again. Let the receiver clear the terminal
     and its log, print 20 new lines, and then print the same session.
     Result: the first paragraph still shows the selection.
  5. Press `Ctrl+C`.
     Result: the clipboard has the first paragraph. The receiver gets zero bytes.
  6. Restart the panel. Click the empty composer field and press `Ctrl+C`.
     Result: the receiver gets one `Ctrl+C` byte.

- **CV-252** Check the option that changes a plan (`CONV-252`).
  1. Run `cargo nextest run --locked -p horizon-ui -- plan` and
     `cargo nextest run --locked -p horizon-conversation --test prompt_rows`.
     Result: all tests pass.
  2. In an isolated test panel, start Claude Code in an empty test folder. Go
     to plan mode and ask for a plan with two steps.
     Result: the card shows the plan and its options.
  3. Press the digit of **Tell Claude what to change**.
     Result: the panel shows the Terminal view. The cursor is in the text field
     of that row.
  4. Without a click, write `use one step` and press `Enter`.
     Result: Claude Code gets the text and changes the plan.
  5. Go to **Conversation** and wait for the new card. Do step 3 again. Then go
     back to **Conversation** without text and click **Yes, manually approve
     edits**.
     Result: the card does not show **Sent**. The panel shows the Terminal view
     again. The field has no digit.
  6. Write `keep it short` in the field and do not press `Enter`. Go back to
     **Conversation** and press `2`.
     Result: the option still has the name **Tell Claude what to change**. The
     panel shows the Terminal view. The field has only `keep it short`.
  7. Make the panel narrow, so that the row `shift+tab to approve with this
     feedback` wraps below the field. Do step 6 again with the text that is
     in the field.
     Result: the result is the same as in step 6.
  8. Make the panel wide, and so low that the first rows of the plan are not
     visible. Do step 6 again with the text that is in the field.
     Result: the result is the same as in step 6.
  9. Make the panel high again. In the terminal, press `Ctrl+U` to remove the
     text. Go to **Yes, manually approve edits** with the arrow keys and press
     `Enter`.
     Result: Claude Code starts the work.

- **CV-149** Check the agent prompt suggestion in the composer (`CONV-148`).
  1. Open a local Claude Code, Codex, or Agy panel (or a live `conversation-v1`
     away mirror, `SYNC-171`) in Conversation view where the agent waits for
     input and draws a dim prompt suggestion inside its terminal input box.
     Result: the empty composer shows the suggestion text as its placeholder
     and displays `Tab or Space to use suggestion · Enter sends` in the action
     row. The terminal receives zero bytes, and the panel requests zero idle
     repaints when unfocused.
  2. Focus the empty composer and press plain `Space`.
     Result: the suggestion fills the text field as an editable draft with the
     cursor at the end. Zero bytes are sent to the terminal.
  3. Type additional words (including spaces) and press `Enter`.
     Result: typing works normally without re-triggering replacement, and
     `Enter` sends the edited prompt through the normal submit path.
  4. When a new dim prompt suggestion appears, press `Shift+Tab` on the empty
     field, then press plain `Tab`.
     Result: `Shift+Tab` forwards to the agent without filling the draft; plain
     `Tab` fills the suggestion into the draft, keeps focus in the composer,
     and writes zero bytes to the terminal.
  5. Repeat with a static placeholder (`Try "…"` or `Ask Codex to do anything`)
     or while the agent is working.
     Result: the composer keeps its normal placeholder and does not fill on
     `Tab` or `Space`.
- **CV-265** Turn the wheel over a short turn outline (`CONV-265`).
  1. Use an isolated panel with a width of at least 1,458 points and a synthetic
     conversation of 3 to 10 long turns. All rows of the outline must fit.
  2. Put the pointer on the outline and turn the wheel up.
     Result: the transcript scrolls.
  3. Use a conversation with more turns than the outline can show. Turn the
     wheel over the outline.
     Result: the outline scrolls. The transcript does not move.
- **CV-266** Press `End` during the momentum of a trackpad (`CONV-266`). This
  task needs a Mac with a trackpad.
  1. Scroll up in a long conversation. Make a fast flick with two fingers, lift
     the fingers, and press `End` while the text still moves.
     Result: the view goes to the newest message and stays there.
  2. Do step 1 again with `Home` and with **Jump to live**.
     Result: the view stops at the target of the command.
  3. Make a new movement with two fingers.
     Result: the view scrolls at once.
- **CV-267** Hold the scroll bar while older messages load (`CONV-267`).
  1. Use a synthetic conversation of more than 5,000 lines. Drag the scroll bar
     up until the view loads older messages. Keep the button down and hold the
     pointer still for 3 seconds.
     Result: the text does not move while the pages arrive.
  2. Release the button without a movement of the pointer.
     Result: the text does not move.
  3. Drag the scroll bar again. Then click on the track above the thumb.
     Result: each action scrolls the view.
- **CV-315** Drag the scroll bar to the live end and back (`CONV-315`).
  1. Use a synthetic conversation of more than 1,000 lines. Let the agent write
     a long reply. Scroll up until **Jump to live** shows.
  2. Drag the scroll bar to its end and hold the button. Move the pointer some
     points sideways and down.
     Result: the newest text stays in the view. The space of **Jump to live**
     below the text is empty.
  3. Release the button.
     Result: the empty space goes away, and the view follows the reply.
  4. Drag the scroll bar slowly up from the end. Do not release the button.
     Result: the text moves with the pointer and does not jump. **Jump to live**
     does not show.
  5. Release the button in the middle.
     Result: **Jump to live** shows, and the text does not move.
  6. Turn the wheel up and drag the scroll bar to its end immediately. Release
     the button.
     Result: the view follows the reply.
  7. Do steps 1 to 6 again in an away panel.
     Result: the results are the same.
- **CV-268** Get the first match of a search from new output (`CONV-268`).
  1. Open Find in a panel where the agent will write more text. Search for a
     word that is not in the conversation.
     Result: Find shows `No matches`.
  2. Scroll up and read. Let the agent write the word.
     Result: Find shows the count of matches. The text that you read does not
     move.
  3. Press `Enter`.
     Result: the view goes to a match.
- **CV-292** Check that the prompt suggestion does not blink (`CONV-292`).
  1. Use a terminal program that draws a Claude Code screen that waits for
     input, with a dim suggestion in its input box and more than 2,000 lines of
     conversation above it. The program writes the row below the input box
     again five times each second, with the same text.
  2. Open Conversation view and record the empty composer for five seconds.
     Result: the suggestion and `Tab or Space to use suggestion · Enter sends`
     are in each frame. `Message the agent` is in no frame.
  3. Scroll up until an older page loads.
     Result: the suggestion stays while the page loads.
  4. Stop the writes. Press `Space` in the empty composer.
     Result: the suggestion becomes an editable draft. The terminal receives no
     bytes.
  5. Delete the draft. Make the program remove the suggestion from its input
     box.
     Result: the composer shows `Message the agent`.
- **CV-269** Go to the first message with one press of `Home` (`CONV-269`).
  1. Use a synthetic conversation of more than 5,000 lines. Open the panel in
     Conversation view and put the focus on the messages. Press `Home` one time.
     Result: the view moves up in about 190 ms. While older pages load, it
     shows only **Loading earlier messages…**. Then the first message of the
     conversation shows at the top, without a second press.
  2. Press `End`, press `Home`, and turn the wheel down while the top shows
     **Loading earlier messages…**.
     Result: the text moves down from the oldest loaded message at once. The
     view is not empty at any time after the movement. It does not go to the
     first message.
  3. Do step 2 again with `End`, **Jump to live**, `PageDown`, a drag of the
     scroll bar and a click on the messages in place of the wheel.
     Result: the action occurs at once. The view is not empty after the action
     and does not go to the first message. `PageDown` and the drag start from the
     oldest loaded message. After the click, that message shows at the top.
  4. Do step 1 on a synced away mirror panel.
     Result: the same as in step 1, but the wait can be longer.
  5. Do step 1 with reduced motion on.
     Result: the view goes to the top without an animation and then waits in the
     same way.
- **CV-270** End the wait for older messages when none can arrive (`CONV-270`).
  1. Use a mirror panel of a synthetic conversation of more than 5,000 lines.
     Add a delay of 150 ms in each direction to the link of the away device.
     Press `Home` one time.
     Result: the top shows **Loading earlier messages…** until the first message
     shows. The delay alone does not end the wait.
  2. Press `End`, press `Home`, and stop the test home while the top shows
     **Loading earlier messages…**. Keep the hub in operation.
     Result: when the panel shows that the home is offline, the view shows the
     oldest loaded message. The row above it is **Scroll up for earlier
     messages**. The view does not show an empty area.
  3. Press `End` and then `Home`.
     Result: the view goes to the oldest loaded message and stays there.
  4. Start the test home again. Wait until the panel is online.
     Result: the oldest loaded message stays in the view. It can move up to the
     top edge one time.
  5. Press `Home`.
     Result: the first message of the conversation shows.
  6. Run `cargo test -p horizon-ui home_to_top::wait_end`.
     Result: all tests pass. They include a local page that fails, which a
     person cannot cause by hand.
- **CV-271** Scroll during the wait for older messages (`CONV-271`).
  1. Use a mirror panel of a synthetic conversation of more than 5,000 lines.
     Add a delay of 300 ms in each direction to the link of the away device.
     Press `Home` one time. When the top shows only **Loading earlier
     messages…**, press `PageDown`.
     Result: the text moves one page down from the oldest loaded message. The
     view is not empty at any time after the key.
  2. Wait 10 seconds.
     Result: the text does not move. The first message does not show.
  3. Press `End`. Do steps 1 and 2 again with a wheel movement down in place of
     `PageDown`.
     Result: the text moves some lines down from the oldest loaded message and
     stays there.
  4. Press `End`. Do steps 1 and 2 again with a drag of the thumb of the scroll
     bar down in place of `PageDown`.
     Result: the text moves down with the pointer and stays there after the
     release.
  5. Do steps 1 to 4 on a local panel. Give the input in less than one second
     after `Home`, because the pages load fast.
     Result: the same as in steps 1 to 4.
  6. Run `cargo nextest run -p horizon-ui -- conversation_view::history_top_tests`.
     Result: all tests pass. They include a page that arrives in the same frame
     as a press on the scroll bar, which a person cannot cause by hand.

- **CV-291** Check the why strip during a long turn (`CONV-291`).
  1. Run `cargo nextest run --locked -p horizon-conversation -p horizon-core -p horizon-ui -E 'test(why::memory) + test(why_long_turn) + test(sync::agent_why)'`.
     Result: all tests pass.
  2. In an isolated test panel, open a stand-in program as a Claude Code
     panel. The program prints the start banner, the message
     `Compare the tide tables`, and the reply
     `[lane tide] working | title: Tide report | plan: read; compare; report`.
     Result: the why strip shows the message and `0 of 3`.
  3. Let the program print 2,400 lines of tool calls in parts of 100 lines,
     with one second between the parts. Look at the strip during the output.
     Result: the message and `0 of 3` stay in the strip.
  4. Let the program print the reply `[lane tide] working | 1 done`.
     Result: the strip shows `1 of 3`. The open sheet shows the three steps.
  5. Let the program print the start banner again, and then the message
     `Draw a map`.
     Result: the strip shows `Draw a map` and no plan.
  6. Let the program print 2,400 more lines of tool calls.
     Result: the strip shows `Draw a map`. The older message and the older plan
     do not come back, and the open sheet does not show them.

- **CV-306** Check the why in the catalog of a home without a window during
  much output (`CONV-306`).
  1. Run `cargo nextest run --locked -p horizon-core -p horizon-ui -E 'test(bounded_lock) + test(sync::agent_why)'`.
     Result: all tests pass.
  2. Start an isolated home with `horizon home run`. Give it one Claude Code
     panel that is 5120 px wide and 600 px high, with the stand-in program of
     `CV-291`. Pair a second isolated device that decodes field `39`.
     Result: the catalog on the second device has the panel.
  3. Let the program print the start banner, the message
     `Compare the tide tables` and the reply
     `[lane tide] working | title: Tide report | plan: read; compare; report`.
     Wait 13 seconds.
     Result: `newest_ask` is `Compare the tide tables`. The lane has three
     steps.
  4. Let the program print 50 rows of tool calls each second for 60 seconds, in
     equal parts. Then let it print the reply `[lane tide] working | 1 done`.
     Wait 13 seconds.
     Result: `newest_ask` does not change. The lane has three steps, and the
     first step is done.
  5. Do steps 2 to 4 again with 8 panels and 40 rows each second.
     Result: each of the 8 panels has the message and the lane.
  6. Do steps 2 to 4 again with one panel and 200 rows each second.
     Result: field `39` is not in the catalog. This is the known limit.

- **CV-335** Clear the context of an agent from the composer (`CONV-335`).
  1. Run `cargo nextest run --locked -p horizon-conversation -p horizon-core -p horizon-ui -- clear_context clear_command command_menu sync_stop only_an_agent_with_a_proved_command`.
     Result: all tests pass.

  > **CAUTION:** USE A NEW TEST PANEL. THE AGENT FORGETS THE CONVERSATION OF THE
  > PANEL IN THIS TASK.

  2. In an isolated test window, open a Claude Code panel in Conversation view.
     Send `Remember the word harbour` and wait for the answer.
     Result: **Clear context** shows directly to the left of **Send**. It has the same
     thin frame and the same fill as `+`, `/` and the model name.
  3. Type `next draft` in the composer and attach one picture. Click
     **Clear context**.
     Result: a card opens above the composer. Its text is `Clear context?`,
     `The agent forgets this conversation.` and `You can still read it here.`
  4. Press `Escape`. Open the card again and press `Enter`.
     Result: the card closes each time. The message field has the focus. The agent
     gets no command, and the draft stays.
  5. Open the card again. Press `Tab` and then `Enter`.
     Result: Claude Code clears its context one time. The text and the picture stay
     in the composer, and no message goes out.
  6. Send the draft. Then send `Which word did I ask you to remember?`
     Result: the agent does not know the word.
  7. Send a prompt that runs for some seconds. Hold the pointer on
     **Clear context** during the turn. Then let the agent ask for a permission and
     hold the pointer there again.
     Result: the button is off. The tooltip gives a different reason each time.
     After the answer, the button is on again.
  8. Change to the terminal view and type `terminal draft` without Enter. Change to
     the Conversation view and hold the pointer on **Clear context**.
     Result: the button is off. The tooltip says that the terminal input has unsent
     text. `terminal draft` stays in the terminal. Remove the text.
  9. Make the panel narrow in steps, down to its smallest size (320 x 220).
     Result: the label becomes an icon with the tooltip `Clear context`. The icon stays
     in the smallest panel. **Send**, **Stop** and the count of files stay complete.
  10. Pair a second isolated device. Do steps 3 to 5 on its copy of the panel.
      Result: the agent at the home clears its context one time. The draft of the
      second device stays.
  11. On the second device, disconnect the network and hold the pointer on
      **Clear context**.
      Result: the button is off and says that the home is not connected.
  12. Do steps 2 to 6 with a Codex panel.
      Result: the results are the same, but the card says
      `The messages also disappear here.` After step 5, the old messages are gone.
  13. Open a panel of each other agent kind.
      Result: the composer has no **Clear context**.
  14. Do steps 2, 3 and 9 with the light theme and with the dark theme.
      Result: the button and the card are easy to read in both themes.
  15. Give the isolated Claude Code of the test a `SessionEnd` hook that runs `sleep 3`.
      Start a new panel, send one message, and wait for the answer. Click
      **Clear context** and confirm. Press `Escape` in the composer two times in the
      next two seconds.
      Result: the agent clears its context one time. The input line of the terminal is
      empty after that. Send a message. Only that message goes to the agent. Remove the
      hook.

## 7. Pass criteria

- Each task has the result that it names, for each agent kind that is
  available.
- The report lists no open difference from the design.
- No private name, address or credential is in a screenshot or a log.

## 8. Cleanup

1. Close the test window and stop the fixture.

   Result: no process of the fixture runs.

2. Delete each rented machine and make sure that the provider lists none.

   Result: the cost stops.
