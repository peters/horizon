# Conversation view of an agent panel

- **Status:** Accepted (2026-12-07). `features.conversation_view` now defaults
  to `true` and stays available as a kill switch.
- **Scope:** `crates/horizon-conversation/`, the conversation body of a panel in
  `crates/horizon-ui/src/app/panels/`, and the `conversation-v1` capability of
  Device Sync.
- **Contract:** [the conversation contract](conversation-contract.md) holds the
  requirements `CONV-01` and up, with their checks and statuses.
- **PTY width policy:** [fixed PTY width for Conversation view](conversation-pty-width.md)
  records the minimum PTY size policy behind `features.conversation_pty_width`.

## Context

An agent panel shows the terminal of the agent. A terminal is correct, but it
is hard to read: tables are drawn with box characters, long text wraps at the
terminal width, tool calls fill the screen, and an image is only a file path.

A person reads the work of an agent as a conversation: a message, the answer,
and a question that waits. Horizon must show that conversation as the default
view of an agent panel. The terminal stays one click away.

Three conditions limit the design:

- Horizon shows many panels at the same time. A panel that does not change
  must cost no work in a frame.
- An away device must show the same conversation as the home workstation. A
  correction of the reader must reach each device without a second
  implementation.
- The output of an agent is untrusted input.

## Decisions

### 1. Two views of one session

An agent panel has two views of the same session: **Conversation** and
**Terminal**. A segmented control in the title bar and the **Toggle conversation
view** command in the command palette change the view. The action has no default
key binding; you can bind a key in **Settings > Shortcuts**.

- Conversation is the default view for the agent kinds Claude Code, Codex,
  Agy, Pi and Grok. Terminal is the only view of a shell
  panel, an SSH panel and a command panel.
- When Horizon resumes an exact Codex session with the default command
  and no remaining arguments after the automatic mode check, it passes
  `--no-alt-screen` before `resume`. This also covers a saved panel that
  predates the preset option. Keep the saved arguments and session ID
  intact. A custom command or other saved arguments retain their screen
  choice. If a program actually enters the alternate screen, Terminal
  still takes over until the program leaves that screen.
- Each agent panel has its own view and its own Conversation text size (stops
  from 80 % to 200 % of the automatic size; 100 % is **Auto**), kept across a
  restart in the local runtime state. The **Text size** tool in row 2 of the
  panel head and the command palette actions **Conversation: Larger Text**,
  **Conversation: Smaller Text**, and **Conversation: Automatic Text Size**
  change the text size of the focused Conversation panel without changing the
  terminal size or writing to the agent. Text size is local to the device and
  not sent over Device Sync.
  Apply the choice before the panel draws the messages and the draft in
  the same frame. A quiet panel can otherwise show the old size until
  another frame. A change of size needs new heights. Reuse the content
  hash and the embed flag of each block if the revision, history
  generation and block count stay the same. Only a change of document
  needs a search for the old reading position by content.
- The focused panel can cover a menu in its own layer and take a click
  on a choice. The **Text size** menu uses the top layer for paint and
  input (`CONV-104`). The menu keeps its right edge at the tool where
  possible. The shared `place_popup` rule uses window coordinates and
  keeps 8 points clear at each edge. It tries the full menu below the tool,
  then above it.

  If neither side has enough space, the menu uses the larger side.
  The current choice starts in view. A wheel step over the menu scrolls
  its contents even where the menu extends outside the panel.
  The board stays in place.
- A new agent panel always opens in Conversation while
  `features.conversation_view` is on. A change of view applies only to that
  panel. It does not change another panel or the view of a new panel.
  Reason: one look at the terminal of one panel must not make each later panel
  of the same agent kind open in Terminal.
- Earlier builds kept a view for each agent kind in
  `features.conversation_views`. Horizon does not read that key, and the next
  write of the settings removes it. Limit: to open all agent panels in Terminal,
  set `features.conversation_view` to off.
- A fallback (alternate screen or no conversation form) never changes the
  chosen view of a panel.
- The terminal continues to run in the two views. A change of view does not
  change the size of the terminal and sends nothing to the agent.
- A change of view in the focused panel is not a change of focus for the
  agent. The keyboard target of the panel changes from the Conversation widget
  to the terminal widget, or back, and the two belong to the same panel. The
  panel sends a focus report (DECSET 1004) only when the focus goes to a
  widget outside the panel or comes back from one.
- If the reader finds no conversation in the terminal, or if the terminal enters
  the alternate screen or starts up, the panel shows the terminal. The **Terminal**
  tab highlights as the active view, one quiet inline reason appears beside it in
  the panel head (`No conversation yet`, `Full-screen app`, or `Starting…`), and
  the tooltip on both tabs gives the full reason. No text is lost, and the stored
  view choice does not change.
- A new agent that is ready for its first message is the exception
  (`CONV-343`). The panel stays in Conversation and shows **No messages** and
  **Send a message to Claude.** above the composer, with the name of the
  agent. Reason: Conversation is the default view, and the terminal of a new
  agent asks for nothing that the composer cannot do. A document without a
  conversation proves nothing, because a sign-in, an unknown menu, an error
  and an unknown program have none either. Thus the reader needs a positive
  proof on the current screen: the known input field is there, it is empty or
  has only a dim hint, few rows are below it, no row above it is an option or
  has the words of a sign-in or an error, and the input of the reader is not
  cut at its start. The worker thread finds the proof, only while the document
  has no conversation.
  - The first message stands in the field of the agent before the program
    takes it. If the field was empty in the read before, the page stays while
    the field holds text. Without this rule the panel shows the terminal for a
    moment on each first message. Text that was there from the start gives no
    page.
  - The document keeps `has_conversation_form = false`, so an open page is not
    a result for the attention board.
  - An away desktop shows the same page (`SYNC-246`). The home sends the proof
    as a flag of the fallback, because the away device has no terminal text
    that the reader can use.
  - Limits: the rule applies to Claude Code, Codex and Agy. Grok draws its
    start on the full screen, and the reader knows no input field of Pi.
    An away desktop with a home from before `SYNC-246` shows
    the terminal of that home.
- When a live panel waits for its first conversation document, keep the
  terminal visible. Give the reader 350 ms to finish before adding a
  notice beside the tabs. This avoids a flash on fast openings and leaves
  the terminal, the draft and the reading position alone. The notice
  says **Loading conversation…**. A small marker moves only when there
  is room and motion is enabled. After 12 seconds the notice becomes
  **Still waiting for the conversation.** with no animation. A later
  document still opens normally. Selecting **Terminal** stops the wait.
  A disconnected home, an agent that has not started, an empty result,
  a prompt and a completed session keep separate notices. Loading an
  older page uses the existing history row.
- On the local board, the active tab and the panel body use the same
  document update (`CONV-139`). This also applies when the **Why** strip
  is off. On the first frame of a fallback, the panel hides **Find** and
  **Text size** and shows the reason where it fits. On the first frame
  with the document again, the reason goes away and the tools return
  where they fit.
  Tab selection needs no extra poll or repaint. During the first load,
  schedule the next text change and, only while the marker is visible,
  a repaint every 80 ms. Reduced motion keeps the text alone and
  requests a frame only at the two deadlines. The G3 table records the
  frame clock reset and the end of the animation. No background job
  starts here. After 12 seconds the notice requests no more frames.
- A fallback never sends the draft to the agent. Keyboard focus does not move
  from the field to the terminal by itself. If the field holds a draft at the
  moment of the fallback, or holds keyboard focus and receives a key in that
  frame, the field stays at the bottom of the panel below the terminal, and
  one quiet line above it says
  `Conversation view is not available for this output. Your draft is kept.`
  Each key goes to the draft, and Horizon writes zero bytes to the agent. Send
  uses the usual delivery path. The kept field goes away after a send, after a
  click into the terminal (the draft stays stored), or when it loses keyboard
  focus with an empty draft. A click on the **Conversation** tab shows the
  kept field again. When the Conversation view comes back, the field and the
  draft are there, and the field has keyboard focus (`CONV-251`, below). If the
  field has no draft and receives no key, the fallback
  shows the terminal only, and the terminal gets keyboard focus. The kept
  field reserves its height with the same layout input and the same height
  limit as the composer of Conversation view (`CONV-99`), thus the two
  cannot differ in a short panel. The checks are
  `fallback_mid_word_keeps_draft_and_writes_nothing_to_agent`,
  `first_key_in_the_fallback_frame_goes_to_the_empty_composer`,
  `conversation_tab_after_a_terminal_tab_shows_the_hidden_composer_again`,
  `fallback_without_draft_or_typing_gives_the_keys_to_the_terminal` and step
  CV-107 of the procedure.
- **The keyboard comes back with the conversation (`CONV-251`).** Decision: when
  the Conversation view of the active panel comes back after a fallback, the
  field takes keyboard focus. Reason: the terminal had the focus during the
  fallback, and it kept the focus when it was not visible any more. The digits
  for a question card then went to that hidden terminal or to nothing, until a
  click. A new connection of an away device always makes a short fallback. The
  field takes the focus after the keys of the first frame, thus a key that the
  person pressed for the terminal cannot answer a card that is new in that
  frame. Two rules of the card give the same protection. An answer to a card
  that no earlier frame showed is dropped, and an option key only marks a
  choice that has no place from an earlier frame. The card and the conversation
  come back in one frame when the terminal showed no conversation. After a
  full-screen program, the view first shows the older document, and the card
  comes in a later frame. A key that the person presses between the two frames
  is text for the field. When the window is in the background at that time, the
  field takes the focus when the person comes back to the window. Limits: the
  field does not take the focus from another text field, the search or the
  **Why** sheet, and it does not take it after Ctrl+Escape gave the keys to the
  terminal. The Terminal tab is not a fallback and keeps the
  focus. The checks are
  `sync_digit_answers_the_question_after_a_new_connection_without_a_click`,
  `the_field_has_the_keyboard_again_when_the_conversation_comes_back`,
  `the_field_gets_the_keyboard_when_the_person_returns_to_the_window`,
  `a_key_for_the_terminal_does_not_answer_the_card_that_replaces_it`,
  `the_terminal_view_keeps_the_keyboard_that_the_person_gave_to_it` and step
  CV-251 of the procedure.
- **A click on a card leaves the keyboard in its field (`CONV-253`).** Decision:
  when the field has keyboard focus, a click on a question card, a permission
  card or a docked draft does not take the focus from the field. This includes
  a click on the title, the text and the empty space. Reason: `egui` takes the
  focus from a field when a click ends beside that field. The press of the click
  gave the focus to the field, and the end of the same click took it away. No
  field and no program got the next key, so a digit did not answer the card,
  and the person had to click the field. The rule is in one place,
  `click_claims_field`, and it reads the frame in which the click ends. It does
  not ask for the focus in each frame. Limits: a click on the transcript, on the
  **Terminal** tab, on a popup or on another text field moves the focus as
  before. A click on **Send**, **Stop** or the model name does not give the focus to
  a field that did not have it. The checks are
  `a_digit_answers_the_question_after_a_click_on_its_text`,
  `a_digit_answers_the_permission_after_a_click_on_its_text`,
  `sync_a_digit_answers_the_mirrored_question_after_a_click_on_its_text`,
  `a_docked_draft_keeps_the_keyboard_after_a_click_beside_its_text`,
  `a_click_outside_the_card_takes_the_keyboard_from_the_field`,
  `a_text_selection_that_ends_on_the_card_stays`,
  `the_field_does_not_take_the_keyboard_after_ctrl_escape_or_from_find` and step
  CV-253 of the procedure.
- One exception applies on an away device. The home sends no document while a
  permission prompt or a question form is open. The panel then shows the
  terminal with that prompt, and one letter can choose an option. If the field
  has keyboard focus at that moment, it keeps the focus, also with an empty
  draft. It also keeps the focus after a send, because the home can refuse the
  message and give the draft back. The line above the field says
  `The agent waits for an approval in the terminal. Your draft is kept.`
  A click into the terminal or Ctrl+Escape gives the keys to the terminal.
  Limit: a field without keyboard focus does not take it, thus a person who
  works in the terminal can answer immediately. The checks are
  `a_message_typed_after_an_approval_opened_never_answers_it`,
  `the_next_message_after_a_send_into_an_open_approval_stays_a_draft`,
  `a_click_into_the_terminal_lets_the_person_answer_the_approval` and step 9 of
  CV-136.

### 2. One reader crate, at the home workstation

The crate `horizon-conversation` owns each step from terminal lines to blocks.
It has no dependency on the UI and does no I/O.

Readers share the test for an accent color and the measurement of text in
terminal columns. Each reader still decides what a colored foreground or
background means in its own program. When a local command wraps, measure
the next word with the same column rules as the previous line.

1. **A reader for each agent kind** finds the messages of the person, the text
   of the agent, the tool calls, a question that waits and the status line.
   The input is the last 2,000 lines of the terminal with their styles.
   A marker at any line of this input makes a conversation. Thus a long reply
   that has one marker at its start stays in Conversation view while it
   streams.

   One terminal line can wrap across more than 4,096 cells. To keep the
   line and block IDs stable, keep one line for all rows that the
   terminal joins with `WRAPLINE`. Use the first bounded part for all
   tests of the speaker, controls and status. Only after the reader
   identifies a message, include the remaining text and styles in its
   paragraph. Do not insert a space at a boundary between parts.
   The same rule applies to older pages. A notice in the paragraph
   identifies a cut at the text limit. Terminal keeps the source rows.

   A program can omit the middle of a long message from the person
   (`CONV-124`). A horizontal rule on the shaded prompt can show the
   number of hidden lines. Keep this rule as its own paragraph. Without
   it, two excerpts can look like a complete message. Do not infer the
   missing text or a new turn.

   A bounded read can start in a tool result, a reply or a prompt
   (`CONV-126`). The worker knows when the copied rows had earlier physical
   rows. The reader also knows when its own limit or a page cut removed
   lines. In these cases, keep unmarked leading rows in **Terminal** until
   the start of their block is known. The first row can be a result
   that comes before the next command. At a known cut, keep that result
   in **Terminal** until the earlier page supplies the command.
   A later marker proves only its own block. Keep its original line
   number. A prompt band (`CONV-121`) and a
   continued reply (`CONV-100`) still identify their blocks. The rest of
   one long reply also identifies itself. A wide terminal has the smallest
   first read (384 rows at 260 columns), and one reply can fill it. Without
   this rule the panel shows only **Terminal**, and it does not request the
   older rows that hold the marker. Show the rows as a reply when they have
   the text indent of a reply and no band, and the first text is not the
   output of a tool. The input field of the agent program or a prompt with
   a band must come directly after them. A later answer is not sufficient,
   because the rows can then be the end of a prompt. The reader
   looks at zero extra cells. Without evidence of a cut, it keeps ordinary
   text at the beginning even when a restart changed the line numbers.

   Codex cuts its own replay too (`CONV-153`). It writes only the last part
   of a long session when it opens the session and when the terminal width
   changes. One dim notice at the first column is above that part. The first
   row below the notice can be in the middle of a prompt, a reply or tool
   output, and the notice touches it. Without a rule, the notice and the rest
   of the prompt become one block of code from the agent. Start the reader
   input below the notice, and use the same rules as for each other cut. Do
   not add rules for the notice itself.

   A live terminal can reattach in the middle of a control sequence.
   When its replay reaches the 2 MiB limit, the client checks at most
   the first 256 bytes once. If a synchronized update lost just the
   leading escape byte, require `[?2026h` followed by a cursor hide,
   a control sequence and a cursor show immediately before the matching
   end. A later update cannot supply the missing end. The grid must
   still show exactly `[?2026h` on its first line.
   A tail of numeric style parameters followed
   by visible text and an intact style change can leave the parameter
   tail on the grid as ordinary text. The worker treats this run as a cut
   only while it matches the whole first line of the live or older copy.
   A replacement or a longer line restores the usual first-line rules. This check is
   conservative. It misses other byte cuts and can match literal text
   with the same shape. Terminal retains the original grid.

   When one text reply of the agent has more than 2,000 lines, its marker
   leaves the input. The document builder of the panel keeps a memory of that
   reply: the line of its marker and the state of a fenced code block at each
   of its lines. With this memory the reader gives the first lines of the
   input to the same reply. The panel stays in Conversation view, the block
   keeps the id of its marker, and an input that starts in a fenced code block
   stays code.

   The builder remembers a reply only when the reader saw its marker.
   Unmarked text and pictures from tools can also produce agent blocks,
   so an agent block alone cannot establish that proof. Use the memory only
   when the first eight lines of the new input are equal to the same lines of
   the last input. An agent program can remove rows below its last output,
   for example a status row. The input then starts above the last input. The
   builder continues the reply in this case only when the input starts at
   most 256 lines above the last input, the first eight lines of the last
   input are equal to the same lines of the new input, and the memory holds
   the state of each line between the two starts. It drops the memory when the lines do not continue the last
   input, when a clear command is in the input, when the terminal goes to the
   alternate screen, when the terminal restarts or changes its width, and
   when the worker starts again. Then the usual rule applies: lines with no
   marker are not a conversation.

   Limits of the continued reply:

   - While the first block of the input is a continued reply, Conversation
     view shows only the input. Older history does not load, because a page
     above the input cannot name the lines of that reply. Older history loads
     again when the rest of that reply has left the input. The module
     `paging/reply_cut.rs` is the only place that holds this rule.
   - A local panel shows no top status row during that time. A subsequent
     change adds a line that names the Terminal view as the place of the
     earlier part, on local panels and on away clients.
   - Only a text reply of the agent continues. A tool block of more than
     2,000 lines does not.
   - A change of the panel width during a continued reply drops the memory,
     and the panel shows the terminal until the next marker.
   - When the agent stops and a new agent starts in the same terminal, the
     lines continue the last input, and the memory stays. The rest of the old
     reply stays one block with the id of the old marker, above the turns of
     the new agent. No line of the old reply goes into a turn of the new
     agent (`agent_restart_in_the_same_terminal_keeps_the_old_reply_out_of_the_new_turns`).
   - When nearly 2,000 lines or more arrive between two updates, the new
     input has no lines of the last input. The builder then drops the memory.
   - The builder reads the full input at each update during that time. It
     cannot join the new lines to the last document.
2. **Each reader writes Markdown** (CommonMark with tables, fenced code and
   task lists). A character from the terminal that has a meaning in Markdown
   is written with an escape. A property test proves that plain text in gives
   the same plain text out.

   Each reader identifies the speaker and the source line. All readers
   use `ActiveBlock::start_prose` for the first marked paragraph so a
   table or code fence starts the same way across formats. Only an
   unquoted reply can start a table. The first row of a prompt keeps
   its pipe characters as text.

   In a space-aligned table (`CONV-11`), a long cell can continue on
   the next line. The final columns can be empty without trailing spaces.
   Look for a heavy heading rule and a light rule between records with
   the same column boundaries. Each record starts in the first column.
   A continuation starts in a later column. Join its text only to
   the cell in that column. Use the same rule for a heading that spans
   two lines. A blank row or a new heading ends the table. Preserve
   existing limits on rows, columns, links and text. A different layout
   keeps the usual table rules. In the last 64 rows, two nearby rules
   can resemble an input box. Keep the final record only when the
   matching heading and record boundaries identify the table. The
   ordinary input box still hides the draft.

   Codex changes the form of a table that is too wide (`CONV-154`). It
   draws a record for each table row: a label and its value beside it, or
   the value below the label. Without a rule for this form, the labels and
   values became one paragraph or a block of code. The reader makes the
   same table as in a wide terminal, so a change of width does not change
   the kind of the block. The proof is the style of the labels, the column
   of the values and the same labels in each record. Two bold rows are not
   sufficient, because a reply can have two titles with a blank row between
   them. `tests/codex_table_records.rs` examines both forms, a heading above
   the table and two bold rows that must stay text. It also compares the
   full, streamed and paged documents.

   Codex can end a row inside a word, after a slash or a hyphen
   (`CONV-155`). A space at each join made copied paths incorrect. The
   reader joins these rows without a space, in text and in table cells.
   Only the characters at the join and the styles of the two parts are
   proof, because the terminal does not keep the space at the end of a row.
   Thus a folder name in the code color before plain text keeps its space,
   but a space between two plain parts can be lost. The incorrect path was
   much more frequent in recorded replies than this loss. Claude Code ends
   a row at a space, so the rule does not apply there.
   `tests/codex_split_words.rs` reads one reply in two widths and compares
   the text with the source. It also examines the joins that keep a space.

   A record of a table can use more than one row (`CONV-156`). A Codex cell
   in the first column can continue too, and each of its rows became a
   record. A table of 12 records had 84. A streamed table with its first
   record had the same fault for a short time, so the table changed its form
   when the next record came. The rules of the program are the proof. Codex
   and Claude Code draw a rule between all records, so the rows between two
   rules are one record. A box with one inner rule has no such proof, because
   a person or a tool can draw rows without rules. There the reader needs the
   form of Claude Code: cells in the vertical center and words that do not
   fit on the row above. `tests/table_records.rs` examines each step of a
   table while it streams, and a drawn box whose rows must stay separate.

   The widest row of the input gives the width of the terminal, and this
   width shows which rows the program wrapped. The reader measured the
   records after it joined them. One record could have 500 columns, so no
   row counted as wrapped when the prompt had no color band. Prompts then had
   incorrect line breaks and paths had incorrect spaces. A table row now
   counts with the width that the program drew. The fixture
   `c21-claude-wrapped-table` has such a prompt above its table.

   A submitted prompt can contain a link (`CONV-133`). The reader
   applies the link after the Markdown step so the parser cannot change the
   target. The full label of an OSC 8 link must equal the target byte for
   byte, and the target must pass the shared HTTPS check. Codex writes OSC 8
   for an address in a prompt and Agy does not, so the same message had a link
   in only one of them. Now a complete visible HTTPS address is also a link.
   The visible text is the target, so it cannot show one address and open
   another. A local HTTP address stays text there. The program can cut a long
   address at a wrap, so an address at the end of a wrapped row also stays
   text. A terminal style change inside
   the label does not split the link. If the Markdown step changes the
   text, the reader discards the link offsets for that paragraph. At the
   inline limit, the rest of the text stays visible as plain text.

   In a text-only person message, the selectable label includes the right
   padding of the bubble. This lets a drag finish beyond the last glyph
   without dropping a character. A link still requires a click on its
   glyphs. The text keeps the same width for wrapping and Find. Run
   `cargo nextest run -p horizon-ui -- person_link_selection_tests` to
   check a drag, a click beside a link and a click on the last character.
3. **One Markdown step makes typed blocks** with `pulldown-cmark`: paragraph,
   heading, list, quote, code, table and embed.
4. **One step adds syntax token classes** to code, so each surface colors code
   from the same tokens. When an agent omits the fence language, the reader maps
   terminal SGR colors on those lines to the same bounded `TokenClass` tokens so
   colors stay intact across dark and light themes and over Device Sync.
5. **Scrollback redraw cleanup.** An unclosed outer-bordered boxed table
   fragment that starts with a top border and is immediately abutted (with zero
   blank lines) by a second boxed table with the identical top border whose data
   rows start with the fragment's rows is dropped. Complete tables, blank-line
   separated tables (even unfinished ones), and repeated code lines stay intact.
   Known limit: a redraw leftover outside an immediately abutted boxed table
   (for example a single code line left in scrollback during a terminal redraw)
   stays visible rather than being heuristically removed, so real code is never
   dropped.

Each reader removes agent chrome so UI hints do not appear as blocks:

- **Tail trim.** A complete or unclosed live input box bounds the trim for
  Claude Code, so the reader stops at the upper border and keeps answer text
  above it (and scans at most 24 footer lines below the lower border without
  crossing transcript markers). For Codex, a live composer span (paired borders
  or borderless shaded input band with `BOLD`-only `›`, plus immediately
  attached slash, `@` file, queued-input, bottom-band overlay, and footer rows)
  bounds the trim. Some themes put a neutral RGB foreground on both live and
  submitted prompts. On a neutral full-width RGB band, a bold chevron followed
  by a plain space of a neutral foreground marks the live field. The color of
  the marker is not evidence, because Codex draws it in a color of its own at
  the max effort. A link
  on that row rules out this match. The bold and dim prefix on a submitted
  turn stays distinct. This keeps the busy timer and queued previews attached
  to the field, so Enter cannot interrupt an active turn through a mistaken
  idle state. When Codex draws a live composer or Claude Code draws a live
  input box, trailing question and permission detectors do not fire on draft
  text. This also applies while Claude Code has not yet drawn the lower border
  of the input box. Claude Code writes a no-break space after the marker of the
  input box, and an ordinary space after the cursor of an option. Thus a draft
  that starts with `1.` is not the first option of a form. The start of a box
  or a table gives a question only together with a cursor or a key footer,
  because a reply can contain a diagram. For Agy, Grok, and Pi, paired composer borders bound the trim.
  Without a complete box, the reader trims only borders, empty prompts, dim
  placeholders, and footer hints at the tail.
- **Line-format body (Codex, Agy, Grok).** Outside fenced code and quotes, the
  reader drops borders, empty prompts, and timed progress markers. A progress
  marker starts with `▸`, `▾`, `○`, or `●` and then `thought for` or
  `worked for` with an exact duration token (`<1s`, milliseconds, seconds,
  minutes and seconds, or hours). It also drops Agy heavy-rail blocks with
  `esc to dismiss` and Grok `╶╶ ` or `▾ ` lines. In Codex, submitted status is
  decided once at the first row of the turn, also for a numbered list.
  The marker `› ` has `BOLD` and `DIM` on a neutral or default background.
  Codex can set an explicit foreground instead of the terminal default.
  Without this form, a submitted prompt can appear as code and lose its link.
  Accept it only on a neutral RGB band. The marker and the start of the text
  must have the same neutral RGB foreground. Both attributes must stop at
  the start of the text. Codex paints a picture as `[Image #n]` in the accent
  color of its theme. Without a rule for this color, a message that starts with
  a picture becomes a part of the reply above it. So whole pictures, with `n`
  from 1, can stand in another color at the start of the text. The first other
  text after them must have the color of the marker. Codex can break a row at the
  blank in `[Image #n]`. The row then ends with `[Image`, and at least one
  whole picture must stand before it. The next row must start with the rest `#n]`
  in the same band and style. The reader does not compare the accent color with
  a fixed value, because the theme can change it. The same proof keeps a sent
  message between two drawn rules apart from the input box of `CONV-303`. A live
  input box with only `BOLD` and a chromatic popup row cannot start a turn. The
  link itself gives no evidence of submission. After
  that first row, the submitted turn runs in every color mode until the next row
  that starts something else (an agent marker row, a tool row, a chrome row, or
  the live input box); a blank row never ends a submitted person turn by itself,
  and the background band where shown is extra evidence for extent, never the
  only evidence (`CONV-73`). The `› ` row of a long Codex prompt can be above
  the reader input, for example in the first lines that a panel reads. Then
  the input starts in the band of the prompt. The reader gives these rows to
  the person when each row from the first row of the input is on one band
  that has no colour, each row with text has the two-space indent of a
  prompt, and the first row with text below the band is a reply marker, a
  tool row or the live status (`CONV-121`). A plan and a draft use a band
  too, but no marker of the agent follows them, so they do not become text of
  the person. When a cut prompt has no band, use **Terminal** to read
  the leading rows until older history loads the `› ` row.
  Codex also skips
  startup welcome commands before the first real marker. A Codex model change
  notice (`• Model changed to ...`, which Codex also prints when the mode
  changes) is a status of the session: the notice does not start a
  conversation, and the reader skips each notice before the first real
  marker. After the first real marker, the notice stays in the transcript as
  before. Rows that the Codex program writes between the turns are not text
  of a reply (`CONV-106`). The startup tip below a Codex banner (`Tip: ...`
  with the two-space indent of the banner) and the rows that it wraps to,
  until the first blank row, are removed. The reader removes the tip below
  each banner, not only before the first marker, because Codex can print the
  banner and a tip again later in the same terminal. A setting row directly
  below the path of the banner, for example `  permissions: YOLO mode`, is
  removed with the tip. The dim note about background terminals that still run
  after an interruption is removed when it has the exact words of the program
  and an empty row on each side. A bold `Questions` label with a dim
  `<n>/<m> answered` count starts a tool call, and the questions and answers
  below it are its result. Four rows become a quiet
  divider (`BlockBody::Divider`): `■ Conversation interrupted ...` gives
  `Conversation interrupted`, the row with exactly the text
  `• Context compacted`, alone or with a duration (`• Context compacted · 49s`),
  gives `Conversation compacted`,
  `>> Code review started: <target> <<` gives `Code review started: <target>`
  and `<< Code review finished >>` gives `Code review finished`. The reader
  finds the interruption row and the review rows by the fixed first words of
  the program in the first column, where text of the agent and of the person
  never starts, and never by the marker alone. A wrapped interruption row
  takes at most three more rows that start with a word. A wrapped review row
  takes at most 16 rows and must end with its closing marker; a start row
  that does not close stays as text. A row with these words in a reply or in
  a code block stays as text. A divider is not a reply: the outline and the
  why strip do not count it. A restored conversation has three more rows of
  the program (`CONV-120`). The row that ends a restored turn without a
  duration holds only the time, dim, with an indent of two spaces, between
  two empty rows (`3:00 PM`, `Dec 11 at 3:01 PM` or
  `Jun 14, 2025 at 15:02`): the reader removes it, as it removes the
  `Worked for <duration>` row. The row with exactly the text
  `• <EXTERNAL SESSION IMPORTED>` gives the divider
  `External session imported`. The row with exactly the text
  `• Proposed Plan`, in bold and alone in its paragraph, gives the divider
  `Proposed plan`, and the plan below it stays one reply. A paragraph of a
  reply that has exactly one of these forms is not different from the row of
  the program, so the reader handles it in the same way. Codex also strips `esc again to
  edit` footers, drops
  `Worked for <duration>` (including `<1s`, seconds, minutes and seconds, and
  hours, with or without a `•` or `·` 12-hour, 24-hour, or date-prefixed clock
  timestamp) only when the line is all dim
  (`DIM` or `Ansi(8)`) and alone (between blank lines or window edges, with at
  most 2 leading spaces), parses tool headers (`• Explored`, `• Ran`,
  `• Running`, `• Edited`) into tool rows when followed by a `└` result hook or
  when the tool verb alone is styled bold (keeping unbolded prose and all-bold
  sentences as agent prose, and keeping `└` hooks out of code blocks), keeps
  the rows of one tool call in that tool call (`CONV-107`), and
  recognizes live `esc to interrupt` footers strictly below the live composer
  footer boundary so draft text containing `esc to interrupt` never sets active
  working status. Stated limits: on an ambiguous half-drawn frame caught
  mid-redraw, the reader emits nothing for that region and waits for the next
  frame so a false turn cannot switch views or steal keys; in completely
  unstyled plain text (`!has_ansi()`), no structure separates a submitted prompt
  from a live draft, so an unstyled Codex tail without borders, a footer, or a
  following marker fails closed to zero turns and an unstyled `› 1. ...` /
  `  2. ...` prompt stays indistinguishable from an embedded cursor menu (real
  Horizon panels never run Codex in unstyled plain text because `open_pty`
  initializes the PTY environment with `alacritty_terminal::tty::setup_env()`,
  real Codex keeps `BOLD` and `DIM` vs `BOLD`-only even under `TERM=xterm` and
  `NO_COLOR=1`, and real Codex refuses `TERM=dumb`).
  Codex shows one tool call as one cell, and the reader keeps the rows of the
  cell in one tool call (`CONV-107`). A command of two or more lines has a
  `  │ ` row for each later line; the reader adds each row to the argument of
  the `Ran` or `Running` tool call as a new line. Codex uses the same row for
  a command line that it wraps, so a wrapped command line also becomes a new
  line. For a command header without the style of the program, the reader
  reads at most 64 of these rows before it looks for the result hook; with
  more rows, the header and its rows stay text of a reply. A file change has the header `• Added`, `• Edited` or `• Deleted`
  with the change count `(+A -R)`. The header is a tool call when a diff row
  (four spaces, a line number, then `+`, `-` or a space) or a `└` result hook
  is directly below it, and the diff rows are the result of the tool call. A
  change without lines (`(+0 -0)`) has no diff row; its header is a tool call
  when the verb is bold in the default color and the count has a color. A
  change of two or more files has a `  └ path (+a -r)` row for each file; each
  of these rows stays in the same result. A web action is one row with a
  label from the fixed set of the Codex web cell (`Browsing the web`,
  `Searched the web`, `Searching the web`, `Opened`, `Opening`,
  `Opened page`, `Opening page`, `Searched for`, `Searching for`,
  `Searched page`, `Searching page`). The row is a tool call with the label
  as its name only when it has the style of the program: the label is bold in
  the default color, the text after it is not bold, and the space after the
  bullet is not dim. The bullet of a reply is dim together with its space, so
  a reply that starts with the same words, bold or not, stays a reply. A row
  without styles is not read as a web action.
  A command that Codex leaves running in a background terminal has the
  header `• Started` and the same `  │ ` rows as `Ran`; a row that sends
  input to a background terminal is `• Interacted with` and the name of the
  terminal in backticks. Both are tool calls in the same tool row group as
  the other commands. The shared verb list of all agents does not have
  `Started`, because a reply of another agent can start with that word. For
  Codex, `• Started` is a tool call only with the style of the program: a
  bullet with a color that is not dim, the verb bold in the default color and
  a command with a syntax color or a bold bullet. `• Interacted with` is a tool call only when
  the label is bold in the default color, the text after it is in backticks,
  the opening backtick has a color and no text after the label is bold. Codex
  shows code in a reply without its backticks, so a reply with the same
  words stays a reply. Limit: a background command row without styles stays
  text of a reply.
  Codex 0.180 draws a command without syntax colors when it is large, for
  example when one word has more than 256 bytes. While the command runs, it
  also has no result hook. The reader then uses the bullet: the program draws
  the bullet of a command bold and in a color, and the bullet of a reply dim.
  This rule applies only to the verbs of a command (`Ran`, `Running`,
  `Started` and `You ran`). Limit: when the animations of Codex are off, the
  bullet of a command that runs is dim. Such a command stays text until its
  result comes.
  Codex 0.180 writes one row when a subagent starts, stops or ends:
  `• Started`, `• Interrupted` or `• Completed`, then the path of the subagent
  in backticks. These rows are tool calls with the same proof as
  `• Interacted with`, and the path must be the only text after the label.
  Limit: a path that wraps to a second row stays text of a reply.
  A command that the person runs with `!` has the header `• You ran`. It
  becomes a `Shell (you)` call, as in Claude Code, because the agent did not
  run it. It needs the same style as `• Started`.

  A Codex hook can fail before or after a successful answer. The same
  words can occur in the answer. Read `• Hook failed` at column zero as
  a background notice only when the bullet alone is bold red (ANSI 1).
  The next row must start with two spaces and contain exactly
  `└ hook exited with code 1` after those spaces. All other cells must
  have the default style. Neither row can have a link or a soft wrap.
  Keep examples in code fences. Each pair keeps its place and its
  original detail. The rows do not identify which hook ran or whether
  the message arrived. They cannot cause a retry.
- **Claude Code body.** The reader drops borders, empty
  prompts, collapsed thinking previews (italic muted previews ending with
  `(ctrl+o to expand)`, `∴` thinking previews, and standalone 2-space-indented
  muted `Thought for <duration>` rows), program notice spans, and footer hint
  lines when no block is active. A program notice span is a group of rows that
  the program writes between the messages, for example a hook result, an
  unknown command status or a collapsed message notification. The reader finds
  a span from its position and its style, not from its words. A span starts at
  column 0 with a `∷ ` row that has a colored glyph and italic text, or with a
  fully muted `› Message from ` row. It continues on each subsequent row that
  has an indent of two or more spaces and no cell in the default upright text
  style. It stops at the first empty row. The reader drops each row of a span
  in a person block, an agent block and a tool result, so a span does not
  change a prompt, a reply, the outline or the why strip. A span does not
  start in a code fence or on a soft-wrapped row, and the compacted notice
  stays a divider. A row with the same words in the default text style stays
  conversation text.

  A recap has a stricter rule (`CONV-115`). Check the complete notice
  before dropping its first row. The reader must have recognized a
  completed time summary with a muted upright `✻` two rows above it.
  A blank terminal row must precede the recap and another must follow
  it. The first row starts at column 0 with
  `※ recap: ` and some text. The symbol is upright, the lowercase label
  is bold and the text is italic. At least one continuation follows,
  or the first row ends with the hint `(turn off recaps in /config)`.
  In a wide terminal the complete recap is one row, and the hint is the
  proof that the row is complete.
  Each continuation has two leading spaces and italic text. All visible cells have
  a muted foreground and the default background. A link, a code fence,
  a soft wrap at the start or any missing evidence leaves the text in
  the conversation. The terminal keeps the complete notice. A trailing
  recap leaves the time summary and the last real question in place.

  Chromatic
  `●` or `⏺` background command, agent, monitor, and task completion notices
  (single-line or wrapped onto 2-space-indented continuation rows) become tool
  events (`ToolCall` with `name = "Background"`, quoted label as `argument`,
  and outcome in `preview`) so they join an adjacent tool group's count or
  render as a quiet one-line row (with failure outcomes in the existing failure
  color) when standing alone, never as agent prose or a person turn. Program-
  appended muted parenthesised key hints (`(ctrl+o to expand)`,
  `(↓ to manage)`, `(↓ to manage · ctrl+o to expand)`, `(^t to view
  transcript)`, and similar `<key> to <action>` hints) are stripped from tool
  arguments, tool result previews, and notices while identical text inside
  normal agent paragraphs and fenced code blocks stays verbatim.

  On first launch the welcome screen can leave a dotted line that would
  otherwise appear as a code block above the first message. At the uncut
  start, with no reply continuing from above, the Claude Code reader omits
  that line only between a colored welcome title and the regular three-row
  logo. It requires exactly 58 plain periods at column zero, a blank row,
  the same muted version on the title and logo, the same accent color and
  a shaded first prompt after the optional startup notice. The rows keep
  their positions in Terminal. Other text before the first prompt can be
  output from a resumed session, so ambiguous lines stay visible.

  Immediately after a proved Claude Code startup or redrawn banner
  (column 0 or 1 with styled block-drawing logo cells, or column-0 boxed or
  leading banner before the next conversation marker), it drops proved banner
  notice lines (`⚠ ... · run /...` at column 0 with warning color, muted
  `<N> more notice(s) hidden (ctrl+o to expand)`, indented banner notices, and
  column-0 muted italic `∷ Auto mode ...` blocks) and bounded generic
  start-screen notice chrome (at most 8 non-empty notice-like lines, indented 1
  to 2 spaces or prefixed with a left bar or notice glyph, that are not
  conversation markers, borders, hints, or code fences) and never turns a
  digit-leading notice count into a tool call. When the 3-line logo banner has
  scrolled off the top of a long session before the first prompt, or when an
  Ink redraw cuts in at ANSI-styled start-screen notices immediately before a
  column-0 `❯ ` prompt, those proved notices are stripped under the same cell
  styling rules while plain unstyled content before the first prompt on a
  resumed session survives. One notice does not need a style (`CONV-158`): the
  first text of the page that ends with `· /<command> to open`. The service
  supplies this notice, and it wraps on a narrow panel, so a page can start
  at its second row. Its last words are the proof, and
  `tests/claude_start_notice.rs` examines it and replies that look almost the
  same. A proved 3-row styled redrawn banner (`Claude Code
  v<digit>` at column 0 or 1 with colored block-drawing cells on all three rows
  and no closing fence within 24 lines before the next non-`/clear`
  conversation marker) also breaks out of an unclosed code fence from an
  earlier session, while a banner quoted inside a closed fenced block of an
  answer stays content. At the marked row of a clear, the reader keeps the
  earlier turns, emits a `Conversation cleared` divider (`BlockBody::Divider`)
  below them, restarts fence state for the new session, and keeps the model
  name. [The clear line](#the-clear-line-conv-334) gives the rules for the row
  and for the turns above it.
  When `∷ Conversation compacted` appears at column 0 with muted `∷` and muted
  italic body cells immediately after a redrawn banner while no prose block is
  active, the reader emits a quiet `Conversation compacted` divider, skips the
  muted `Earlier messages are saved in ...` line below it and the muted rows
  that a long path wraps to, and hides proved
  column-0 `/compact` + muted `⎿ Compacted` echoes outside code fences. Across
  full-screen Ink redraws (such as `/model`, expanded `More models`,
  `Switch model?`, Rewind, or question overlays), the reader strips proved
  orphaned `/model` result lines, strips multi-block orphan tails that match an
  earlier completed turn's suffix and completion status (while keeping the
  turn's own preceding blocks), and collapses superseded multi-turn or
  single-turn redraw replays only when every earlier block is preserved in the
  later frame and a proved redraw signal holds (a proved redraw seam such as a
  stripped `/model` echo, orphaned `/model` result, redrawn banner/notice
  cut-in, or collapsed orphan tail; a mid-turn cutoff before a completion
  footer; a stale earlier status; or a multi-turn replay sharing a completion
  footer). Single-turn replays with equal text and completion status require a
  proved redraw seam, and continuation-boundary `Agent` prefix matching is restricted
  to unfinished turns across a proved redraw seam, so genuine repeated user
  prompts (even within the same minute), verbatim repeated agent paragraphs,
  and repeated identical tool runs stay intact.

  When a tall menu such as `/config` closes, Claude Code draws its start screen
  and the conversation again from the first message (`CONV-309`). A redrawn
  banner is thus stronger proof than another redraw signal: also one turn
  directly below it can replace its copy above it. The copy above must have the
  same question. When that copy has no turn footer, its reply can stop at any
  row, but each row that it has must be in the later reply. When it has a
  footer, the two footers must have equal text. One local command echo without
  a result can be between the copies. A turn with another reply or another
  footer stays. The repaint can also start inside the banner. Notice rows with
  a colored `▎ ` at column 0 are part of the start screen only directly below a
  proved banner or a proved part of it.
  Limit: when a person stops a reply, starts Claude Code again in the same panel
  and sends the same question, the first copy goes away if the new reply starts
  with all its text. The Terminal view keeps it.

  Clearing a screen can leave an entire previous reply in scrollback,
  including its empty input field. For a growing plain reply, require
  adjacent copies with identical controls, an inverse cursor in each empty
  field, matching full-width rules and an identical shaded question. Keep
  the later copy only when it preserves every earlier answer row with all
  styles and adds at least one whole nonblank continuation row. This keeps
  the latest row IDs and prevents an old control hint from joining the
  answer. Keep equal-length replies and any changed digit. A partial redraw,
  code fence, tool or link cannot supply this proof.
  A repaint from scrollback can
  repeat one local command echo on the next row, put an echo directly below
  tool output, or leave a stale status footer below an echo and its result. The
  reader hides each of these echoes with its proved result row and updates the
  model chip from that row. A bare overlay echo without a proved result
  stays visible. `tests/claude_real_recordings.rs` reads 433
  snapshots of real Claude Code sessions and fails if the reader shows a person
  turn that the earlier reader did not show. It parses both multi-question tab
  bars with check boxes and single-question `Ask · <topic>` headers (including
  `Type something else`) into typed question cards without leaking the topic
  into the person bubble. While an own answer is in the free-text row of a
  question, Claude Code shows the typed text in place of the row label and
  changes the footer to `enter to submit`. The reader keeps that screen a
  question and does not read it as a confirmation, so the `Enter` that follows
  the typed answer is sent
  (`claude_own_answer_in_the_edit_row_stays_a_question_and_gets_its_enter`).
  When Claude Code shows its multi-question
  `Ask <tabs> Submit` tab bar above a form with a `←/→ to switch` footer, the
  reader keeps the tab bar out of the person bubble and reads the tab titles (a
  title that ends with ` ✔` is answered), the active tab (identified by SGR
  inverse styling on the unique active label), and the question and options of
  the open tab into a typed question card. An answered tab has a check mark
  before its title, and an open tab shows only its title, in the composer and
  in the transcript (`QuestionTab::label`). The card highlights the active tab,
  lets you click an inactive tab to send the recorded `Left` or `Right` arrow
  keys when the active tab is proved, and shows `←/→ to switch` in the hint
  line. A digit answers the open tab, and Claude Code then shows the next tab.
  When all tabs are answered, the `Submit answers` / `Cancel` screen becomes a
  review card with one `<tab>: <answer>` row for each tab and `Submit` as the
  active tab. The choices do not repeat these rows. If the reader cannot
  prove the rows, the text of the review stays in the first choice. On every question tab and review screen, the highlighted option
  always equals the terminal's `❯` cursor row (with no local UI override); if
  the cursor row cannot be determined with certainty, no option is highlighted
  and `Enter` is not offered or forwarded. A multi-select tab is a card with
  ticks; see [the checked row](#submit-of-a-multi-select-question). All readers derive
  active working state only by position and positive structure in each program's
  live region directly above or below the input box (`live_status.rs`), never by
  matching status text mid-body. In Claude Code, a live status row directly
  above the `❯` input box may be followed by any number of contiguous indented
  sub-lines (such as `⎿` and active todo rows, ending only on a blank or
  column-0 row), and accepts every recorded spinner frame glyph (`·`, `✢`, `*`,
  `✳`, `✶`, `✻`, `✽`, and braille); ASCII `*` requires the Unicode ellipsis `…`
  plus either end-of-line or a balanced parenthesised status clause (timer,
  tokens, interrupt/key hint, `thinking`, or `hooks`) so Markdown bullets such
  as `* Working...` or `* Loading… (see below)` stay prose. When Claude Code or
  Codex streams prose with no
  spinner row and no completed turn marker, question, or permission prompt, a
  footer segment equal to `esc to interrupt` below the input box (or below the
  last tail border) sets the active working status (`Working…`) unless the
  footer also shows `? for shortcuts`. Wrapped drafts inside the input box, idle
  answers that quote spinner glyphs or `esc to interrupt` in prose, quotes, tool
  results, or code blocks, and lines that start with conversation or prompt
  markers stay idle and keep their text verbatim.
- **Shared chrome.** All families skip startup banners at the top and remove
  embedded boxed banners outside fenced code blocks, model/effort and dismissed
  overlay command echoes with their `⎿` result lines, and embedded prompt menus.
  The same hint or time text inside an answer stays as content.
- **Interactive agent overlays.** Interactive menus and dialogs of the agent's
  own UI (such as Claude Code `/model`, expanded `More models`, `/status`, and
  bordered navigation overlays like `Rewind` with `to navigate`,
  `Enter to continue`, and `Esc to cancel`, and Codex `/model` `Select Model
  and Effort` and `Select Reasoning Level`)
  are not permission prompts, not person text, and not tool calls. Any
  unmodeled interactive overlay maps to `PermissionPromptKind::AgentOverlay`
  (`PanelAgentState::OverlayOpen`), trims its terminal lines out of the
  conversation body, and shows a neutral **Agent menu** card with the menu
  title and an **Open terminal view** button. Free-text submit, the slash
  command popup, and the model control stay refused while the overlay is open,
  while `Esc` and `Ctrl+C` (empty draft) close it. A menu with tabs, such as
  `/config`, has no close hint while its search field or its tab bar has the
  focus. Its footer then has the hints `to navigate` and `to switch tabs`, and
  the reader accepts these two hints together in place of `Esc to close`
  (`CONV-308`). The full-width rule above the menu and the position directly
  below the command stay necessary. When the panel leaves a
  blocking state and returns to `WaitingForInput`, any state-blocking composer
  refusal clears automatically. While the Conversation view is active, Horizon
  hides the legacy terminal bottom prompt bar so no second reply bar shows.
- **Codex screens without an input field (`CONV-164`).** Codex shows a lock
  when another app has the conversation open, and it has a command center with
  a list of agents. Both screens ignore a paste, and single letters and
  `Enter` are commands there. Horizon read them as a ready agent, so it cleared
  the draft and the message was lost. Each screen is now an agent overlay with
  the title of the screen. The composer keeps the draft and gives the reason.
  The reader accepts the lock only with its row of keys below it, and the
  command center only from its row of keys. It examines them only when Codex
  has no live composer, so the same words in a reply change nothing. The keys
  of these screens have no buttons on the card: a person uses the terminal.
- **Rows of an approval prompt (`CONV-30`).** Claude Code draws a command
  between two dashed rules, with the gutter ` │` before each row. The reader
  removes this gutter only when each row between the rules has it. The frame
  character of a question box between the rules is content. Outside the rules
  it shows that the prompt is a question. When an option label ends because
  the first word of the next row had no room, that row is part of the label.
  Claude Code 2.1.355 keeps two free columns at the right edge in some rows, and
  the check permits this.
  A row that had room, such as a key hint, is not. A wrapped command row
  stays a separate row, because the terminal does not show if a line break is
  part of the command. The card thus never changes the text that the person
  approves. A Codex command keeps the indentation of each row. A Codex edit
  prompt with only `Description:` and `Destination:` shows these as a
  description and a field. A prompt that also holds diff rows shows the rows
  as code.
- **A title can ask for attention (`CONV-130`).** Both a question and an
  approval can set the terminal title to `Action Required`. That title alone
  keeps **Needs you** without a second reply or approval bar. Conversation
  still handles ordinary drafts and opens queued questions. A permission
  hook for the current launch takes precedence. Without hooks the desktop
  and headless home use the same bounded background reader. Only a settled
  command or edit approval with the known one-time confirmation and
  cancellation choices on the live screen gives **Deny** and **Allow**.
  The home checks the command or edit marker, complete numbered choices
  and confirmation footer at the bottom of the live screen. A pending
  read cannot enable them. The check stops at 32,768 cells.

  **One ID (`CONV-331`).** The program blinks its title each second and can
  draw the same menu again. An away device knows a request by its ID, so an
  open request keeps its ID and its controls through this. A size change
  after the ID went out gives a new ID, because the size is a part of the
  proof.

  **A long command (`CONV-341`).** The second choice of a command menu
  holds the command, so Codex cuts a long one into rows. The home accepts
  such rows only when it can join them again to exactly the label that the
  reader has. The first row must be full: the first piece of the next row
  has no room on it. Each later row starts with five spaces and stands
  directly below the row before it. Codex drops one space at some cuts and
  nothing at other cuts, for example after `/` or a hyphen. The two look
  the same on the screen. The command above the choices must show which one
  it was: it holds the two words with a space, or it holds them without a
  space, but not both. If the command does not show this, a row that ends
  where Codex never cuts a word also proves a space. All other checks of
  the menu stay the same. The key and the text of the first and the last
  choice are exact, no other row stands between the choices and the footer,
  and the digest covers each row of the screen. **Allow** sends `1` and
  never the second choice.

  The reason for this strict rule is that the buttons approve a command from
  another device. A doubtful cut gives no buttons, and the person answers in
  the terminal. These menus have a doubtful cut:

  - The command holds two spaces in sequence, and the choice has more than
    one row.
  - One word is wider than a row, and Codex cuts it at the same place in
    the command and in the choice.
  - A later row of the choice starts like a numbered choice or holds the
    text of the footer.
  - The terminal changed its size, and Codex did not draw the menu again.

  The title of the menu must stand in one row. In a narrow panel, for
  example at 44 columns, Codex cuts the title, and the menu has no buttons.

  The person must see the full command before **Allow** is available. Codex
  can put a row such as `[… 12 lines] ^a view all` in place of a part
  of a tall command. The home then gives no buttons. It also gives no
  buttons when the heading of the menu stands two times on the live screen,
  because the reader can then start at a heading inside the command. A menu
  that is taller than the panel has its heading above the live screen, and
  it has no buttons.

  Codex 0.180.0 cuts the rows with the default rules of the Rust library
  `textwrap` 0.16.2. A release of Codex with other rules can only take the
  buttons away.

  **The first ID (`CONV-333`).** The row of the controls takes space from
  the terminal, so the first proof of a request can change the size and end
  itself. Thus the empty row takes its place first, and only the publication
  of the ID waits. During this wait the controls, the catalog and an answer
  at the home have no ID. **Needs you**, its cause and the alert do not
  wait. These rules end the wait:

  - The next frame draws the terminal at the same size. The ID goes out one
    frame after its proof. This is the usual case in a low panel, because an
    agent keeps its smallest grid there.
  - The next frame gives the terminal another size. The ID ends and never
    goes out. The next proof at the new size is a new request with its own
    ID. Nothing goes from the first proof to it. The menu stays complete in
    the [lower terminal](terminal-lower.md), so this proof usually comes
    before the program draws its menu again. The drawing of Codex 0.180.0
    has the same rows, thus the ID stays.
  - The frame leaves the change of the size to a later frame, for example
    while the zoom of the canvas changes or while other terminals change
    their size. The ID waits for that frame, but not more than 1 s.
  - No window draws the panel. Then the ID goes out at once. If the window
    stops during the wait, the ID goes out in the next pass that has no draw
    of the panel.

  When the row has its place already and no change of the size waits, a new
  ID does not wait.

  Limits of this rule:

  - A request that got its ID while no window drew its panel gets a new ID
    when the panel comes into view and the row changes the size.
  - The program can need a moment to draw its menu again. If the home proves
    the menu at the new size before that, and the new drawing has other
    text, the request gets a second ID. Codex 0.180.0 does this when its
    menu is about as high as the terminal, because it then leaves out empty
    rows.
  - If the size changes only after the limit of 1 s, the request gets a
    second ID.
  - The first Goal line of a session can appear after the ID went out. The
    line makes the terminal smaller, so the request gets a second ID. This
    can occur when the first request comes soon after the first message. An
    answer with the first ID is refused, and the person must answer again.

  The home looks at the live screen again after new output. A look has one
  of these results:

  - *The same request.* The rows, the size, the end of the title and the
    number of counted inputs are the same as at the proof. Output that
    comes during the look changes nothing, but the home looks again after
    16 ms.
  - *No answer.* Another thread holds the grid. The request stays, and the
    home looks again after 16 ms. The home ends the request when 500 ms
    went by after the first such look, without a look that got an answer.
    Then the away device loses the card. If the menu is still open, a
    later look gives it a new ID and a new card.
  - *Another screen.* The request ends at once.

  Each answer to a menu is a counted input to the process. So each look
  compares the number of inputs first, also when it cannot read the rows.
  Another number ends the request at once. Then the home gives no new ID
  for 400 ms, because the answered menu can stay on the screen for a
  moment. After this time a new ID needs new output of the program. Thus a
  key that does not answer the menu, for example an arrow at the home, can
  hide the controls until the next blink.

  An answer does its own look at that moment. It goes out only when this
  look gives the same request. A click at the home looks one time and never
  waits for the grid. When another thread holds the grid, the click sends
  nothing, the controls stay and the person can click again. An answer from
  an away device waits at most 50 ms for the grid, on the thread of the
  publisher. The write uses the number of inputs as a condition, so no other
  input can go between the look and the digit. The terminal keeps its last
  title beside the output counter for these looks. The title is not sent,
  shown or logged from there.

  Limits:

  - The program can change its screen between the look and the digit. No
    terminal can prevent this.
  - Two equal menus are one request for the home when no counted input went
    to the process between them. This occurs only when the program closes
    its menu by itself and opens an equal one before the next look.
  - An input that comes before the first proof of a menu does not count
    against that menu.

  **The row of the controls (`CONV-332`).** The controls can disappear
  briefly when the text on the screen changes. Their row stays empty while
  the title still asks for attention. If the row went away, the terminal
  would get its rows back and the program would draw its menu again. The
  controls would then take the row again, and this could repeat without an
  end, with a new ID each time. The empty row needs no new frame. After the
  wait ends or the program exits, the row stays for 500 ms or until a longer
  press inside it ends or loses focus. This keeps the terminal from sliding
  under a press. The space holds no prompt text, decision or authority. The
  price: when the menu changes to a question under the same title, a row of
  46 px stays empty until the question has its answer. A request that never
  had controls gets no row. An example is a menu in a terminal of 40
  columns, where the footer has no room: the home does not know this menu,
  and the person answers in the terminal.

  **Allow** sends the first numbered choice, `1`. **Deny** sends the
  last one, `2` or `3`. Each choice takes effect immediately, so no Enter
  follows. The middle choice in a three-item menu grants persistent
  access and is never sent. Another text on the screen ends the proof, even
  under the same title. A redraw of an answered command cannot grant a second
  answer. A working title or 400 ms of plain title must end the wait
  and a live screen read must show that the menu has gone before the
  same command can be offered again. Use **Terminal** to inspect the
  request and handle other forms or custom key bindings.
  [Device Sync](device-sync.md) describes the home and client checks.
- **A stop before a reply in Claude Code (`CONV-116`).** The person can
  press **Esc** after a request and before the first reply. The program
  can put a stop notice under the request. Keep the request once. The
  notice adds no tool or reply. The Terminal view keeps the original row.

  The request starts at column zero with `❯ ` on the prompt band. Each
  continuation has an indent of at least two spaces and the same band.
  Look back at most 24 rows. The next row has two spaces, `⎿`, a space,
  a nonbreaking space and the complete text
  `Interrupted · What should Claude do instead?`. All visible cells of
  the notice have muted upright text on the default background. A link,
  an intervening row, a fence or a command prevents this match.

  Only a notice at the end of the body gives the current turn a stop
  marker. It uses the same checks as a stop during a reply. If no notice
  appears, a quiet prompt alone gives no such evidence. Check both cases
  with `CV-121` and the tests in `tests/claude_prompt_interrupt.rs`.
- **Local actions in Claude Code (`CONV-114`).** A local action does not
  ask the agent a question. A person block for that action would add a
  false turn to the outline. The reader hides `❯ /rename <name>` and
  `❯ /remote-control` with the result directly below and its continuations
  at an indent of five spaces or more. The exact `❯ /remote-control` echo
  can occur alone. Other slash prompts can ask the model for a reply.
  The reader does not use the absence of a reply as proof of a local action.

  A column-zero `! <command>` with a result directly below starts one
  `Shell (you)` call. The name identifies who ran the command. The normal
  tool preview keeps the output with the command, also after another tool.
  A picture name in a shell command or its output stays in the call.
  It gives no evidence that the agent sent a picture. A subsequent reply
  marker starts a new agent block.

  In a styled recording, these echoes start on the prompt band. The
  `❯` has the normal prompt color and the `!` has an accent color.
  The result starts with the muted `⎿` at column two. In a plain recording,
  the reader requires the same columns and the two spaces after `⎿`.
  A plain rename also needs a confirmation with the same name.
  The reader leaves indented examples and fenced code outside this rule.
- **A proved Codex question form shows one time (`CONV-119`).** A trailing
  prompt that the reader does not recognize shows in the fallback card, and
  its lines also stay in the reply, because the reader finds such a prompt
  from weak signs (a numbered list with a key hint, a line that ends with
  `[y/N]`) and the lines can be text of the reply. The Codex question form is
  the exception, because it has a proof: the header line
  `Question <n>/<m> (<k> unanswered)` alone on its line, and below it a line
  with `enter to submit answer` or `enter to submit all`. The header must be below
  the last person or agent marker, and the hint must be in the last lines of
  the prompt, below its last blank line, so an older header in the history is
  not a proof for a later guessed prompt. With both signs the
  reply ends above the header, and the form shows only in the card. Real Codex
  0.177.3 paints the header on one line at 36, 60 and 160 columns, for one
  question and for two. The key hints change with the width and the state:
  one line at 160 columns, two lines at 60 columns, four lines at 36 columns,
  `enter to submit all` on the last of several questions, and
  `tab or esc to clear notes | enter to submit answer` while the notes field
  is open. The rule lives in `reader/line_format/unknown_prompt.rs`. It does
  not cover a header that the terminal wraps, the `Queued follow-up inputs`
  form that Codex shows outside Plan mode, or the question forms of Agy and
  Grok. These keep the earlier behavior.
  The same rule covers the form `Submit with unanswered questions?`, which
  Codex 0.179.0 shows before it sends skipped questions.
- **An open Codex question form is a question card (`CONV-150`).** The
  person answers the form in the view, not in the terminal. In Codex 0.179.0
  a digit selects an option and submits it, so a wrong option number gives a
  wrong answer. The reader thus needs the full form: the dim header, the
  question, the option rows, the key hints, and nothing below them. The
  options have the numbers 1 to 9 without a gap, and one option has the
  cursor. The label and the description are two columns. The description is
  dim, or not bold on the row of the cursor. The reader uses this style,
  because the column width changes with the panel and both columns wrap. All
  rows must be on the screen: a short panel shows `option 1/4`, and that
  number must agree with the options. A form with an open notes field, hidden
  options, a wrapped header or no style stays in the fallback card
  (`CONV-119`). A digit has another function in the form
  `Submit with unanswered questions?`, so that form also stays there.
  Typed text goes to the notes of an option, so the card has no free text.
  The card does not show the description of `None of the above`, which names
  a key of the terminal. Several questions give one tab each. The terminal
  shows no titles, so the tabs are `Question 1`, `Question 2` and so on. The
  color of the question tells if the open question has an answer. The header
  gives only the number of other answers, and the card marks them from the
  first tab. If the person skips a question, the marks can be on the wrong
  tabs until the answers are complete. The rule lives in
  `reader/line_format/codex_question_form.rs`.
- **A list and a table in a reply are not a question (`CONV-150`).** A
  question of Claude Code can show a box, and a table starts with the same
  characters. A numbered list looks like the options. Before, a finished reply
  with both became an open question when no input field was below it, and the
  text after the first list row was lost. A box is thus a question only with an
  option that has the cursor `❯`, or with the footer that names the keys. A box
  without its last border also counts, because the program can still paint it,
  but not a table border with `┬`. The limit is a form in a closed box before
  its cursor and its footer are on the screen: the next read shows it. The rule
  lives in `reader/claude/question.rs`.
- **Wrapped continuation rows (`reader/wrap.rs`, `CONV-74`).** Both Claude Code
  and Codex wrap long prose lines with hard newlines (`WRAPLINE = false`) and a
  2-space continuation indent rather than terminal soft wrap. Block kind is
  decided once at the row where the block starts: a row that is a wrapped
  continuation of the row before it stays in that row's block whatever its
  leading characters are (`|`, `- `, `* `, `+ `, `1. `, `> `, `▎`,
  `# `, ```` ``` ````, `───`, syntax-colored words, single-space `⎿`, or collapsed
  tool phrases). One function (`reader::wrap::is_wrapped_continuation`) decides
  wrapped continuation for every reachable reader, layout, banner, tail-trim,
  and fence pass, combining three checks: (a) no blank row between the rows and
  neither row is a border, normalized table, or pipe-table header followed by a
  separator row; (b) exact continuation indent matching the active block's start
  row (preventing sibling list items from merging and preserving Claude's
  double-space `⎿  ` / NBSP result hook); and (c) display-width wrap test
  `prev_display_width + 1 + first_word_display_width >= wrap_cols` using
  Unicode display widths (wide CJK and emoji count as 2, combining marks as 0).
  Directly after a reply marker row, a separate line of at least three
  backticks or tildes, with at most a language tag, opens a code block even
  when the width test suggests a wrap. An inline example with further words
  stays subject to the wrap test. A language tag can contain ASCII letters,
  digits, or the characters `_ - + # .`.
  A person can paste text with a fence that has no end, for example the
  row ```` ```</result> ````. Rows in a fence are not wrapped rows. Thus the
  open fence made each row of all later replies a new row, and their wrapped rows
  became lists or code. Now the fence ends with the background band of the
  prompt, and a prompt with a band ends a fence that a reply left open. A
  prompt without a band keeps the earlier behavior.
  `wrap_cols` comes from the current turn's padded full-row prompt background
  band when present (surviving terminal resizes and staying turn-local across
  paged joins), or otherwise the window maximum non-border display width floored
  at 40 columns. Both the readers and `document/table.rs` also require pipe
  table rows to start and end with `|` (`is_pipe_table_row`). Paged and
  incremental joins preserve exact one-shot equivalence through
  `LayoutStability::min_soft_wrap_threshold`, `earliest_max_line_width_line`,
  and `max_line_width_line`.
  A row that is not a wrapped row can still belong to the same paragraph. The
  reader joined such a row with a space, unless the row above ended a sentence.
  Thus a pasted log, a list of names or a short verse became one long line.
  Now `RowFlow` has three values. `Wrapped` joins with a space. `Authored`
  keeps the line break. A row is `Authored` when the prompt band proves the
  width of the turn and the first word of the row fits on the row above with
  8 columns to spare (`WRAP_MARGIN_COLS`). The margin is necessary because the
  programs keep some columns free at the right edge. A terminal that is
  narrower than the rows of the program continues a band row and fills it to
  the edge, so its width proves nothing. The extraction marks such a line
  (`mark_soft_wrapped`), and the band then gives no proof. A band with rows of
  different widths gives no proof either. All other rows are
  `Unproved` and keep the earlier rule. The test
  `a_short_row_keeps_the_line_break_of_its_author` examines both speakers, a
  wrapped row, a turn without a band, a continued band row and paged reads. The
  test `all_conversation_fixtures_match_through_real_60x50_terminal` examines
  a terminal that is narrower than the program.
  Stated limits: (1) a tight unspaced block (bullet
  list, numbered list, syntax-colored code block, or separator-free pipe table)
  with no blank row immediately after a full-width prose row renders as prose
  (prefer prose over breaking a sentence into a table or list); (2) in
  completely unstyled plain text across a terminal resize to a wider width with
  no padded prompt band, a narrow earlier turn uses the window maximum width
  (ordinary Horizon panels always carry ANSI styling and prompt bands).
- **Question titles in a Codex reply (`CONV-129`).** The program prints a
  question above the choices. It can repeat the title above the submitted
  answer. Keep each occurrence in place as a paragraph with its own quiet
  `?` or `↪ Re:` mark. The accent belongs to the whole title. It gives
  no evidence of code. The choices and answer keep their usual layout.
  The live question card takes precedence.
  The reader checks the first column after a blank within a turn.
  The title uses one accent color. A submitted title may be uniformly
  dim from `Re:` through the last word on the last row. The `↪` and
  its space can stay at normal intensity. Reject other style changes
  and links.
  Each continuation starts with two spaces. A blank ends the title. For `?`,
  a choice bullet follows. For `↪ Re:`, an indented answer follows in
  the same background band, at least 20 columns across on the answer
  row. Look ahead at most 40 rows including the title.
  A submitted title with its answer also ends a tool above it. The program
  indents all tool output, so output cannot start in the first column with
  this band. A `?` title below tool output stays in the output, because it
  has no band. The program paints the words of the answer. Ignore this text
  color on the rows of the band, because it gives no proof of code. The band
  ends at the first row without it. A cut or different
  shape, a prompt from the person, tool output and a code fence keep their
  usual reading. A literal example with exactly this shape can look the
  same. Recognition changes presentation only.
- **Headings in a reply (`CONV-11`).** After joining wrapped rows, the
  document builder can recognize a heading in a separate prose paragraph.
  It needs one to six bold hashes at the start, a space and a bold title.
  A marker with a link or code style stays literal. A title of only
  spaces and hashes also stays literal. The builder passes the level
  and the existing inline runs to the heading writer.

  A reply can also start with a bold title and plain text on the next
  row, without a blank row. The reader keeps the end of the first row
  after the reply marker. A wrapped continuation cancels this boundary.
  The first paragraph must start with one bold span without a link.
  Its text must match the complete first row after the marker.
  The next span must start with the row separator and a plain letter
  without a link.

  The builder can then move the title to a separate heading. It uses
  the parsed text and keeps all later nodes. If the block has no space
  for one more node, the paragraph keeps its original form. The same
  text in a prompt, a quote or a fenced block keeps its hashes.
  A bold example with exactly the same shape as a heading can look
  like one. **Terminal** keeps the original text.
- **Indented examples (`CONV-125`).** The program can print an example
  and the surrounding reply in one color. Keep the example in a code
  block when a blank row precedes a label that ends in a colon at the
  usual two-space offset. Require at least two rows with two more
  spaces. Each row, including the label, must start with a letter
  after the spaces. The text must have the same non-default prose
  color, without extra styles, a background or links. Keep the
  relative indentation. A single indented row or a list is not
  sufficient. A paragraph with the same layout can look like an
  example. Terminal keeps the source rows.
- **Indentation in a message of the person (`CONV-236`).** Claude Code,
  Codex and Agy put two margin columns before each row of a sent message.
  Remove only these two columns. The other spaces are text of the person, for
  example the body of a function. The shared text writer keeps them too:
  it writes the first space of a line as `&#32;`, so the line cannot become a
  code block in Markdown and the text has only ordinary spaces. A row
  that the terminal wrapped has no such spaces and joins the row above it.
- **Styles in a table cell (`CONV-237`).** A cell uses the same rule for bold
  text and inline code as a paragraph. Find the text color from all rows of
  the table, because a cell or a row can hold only code. The heading keeps
  only its links: a program paints its labels, and that paint is not code.
- **Inline code across a wrap (`CONV-344`).** A program drops the space at the
  end of a row that it wraps. The reader put a plain space between the two
  parts, so one command showed as two codes, and a copy of one code was not
  complete. `RawParagraph::append_wrapped` now adds the space to the code when
  the code ends the first row and starts the next one. Text and table cells use
  this one rule. A link is not code. Limit: two codes with only the wrap between
  them become one.
- **Lists inside a reply (`CONV-123`).** For Claude Code and Codex, first
  apply the wrap rule above. Keep the column of each separate list marker
  after the two spaces at the left of the reply. Count spaces only.
  Store the column with the start of the row in the paragraph. This keeps
  the text and the positions of links and styles unchanged.
  The first marker sets the outer level. A move of at least two spaces
  to the right opens one level, even when the marker changes from a
  number to a bullet or a task. A blank row before an indented marker
  keeps the list open if the last line was a list item.
  A heading with one to six leading hashes or a hard prose row to
  the left of the item text ends this relationship. The next indented
  marker starts its own list. The reader keeps the existing prose
  joining rule, so the heading can still appear as literal text in
  the previous item. A continuation at the item text column can keep
  the parent. A program can draw a task as `☑` or `☐` without a bullet.
  Treat that box as a task on an indented row after a list item, or when
  the box has a color of its own (`CONV-157`). Another box stays text.
  One space keeps the current level.
  A move to the left returns to the nearest earlier column at or to the
  left of the marker. A marker to the left of the first column sets a
  new outer column. Each level keeps its column until the list leaves
  that level. At `DocumentLimits::MAX_NESTING_DEPTH`, keep deeper items
  in the last list. A marker that meets the wrap test stays text in
  the current item.

  In a reply, keep each printed list number at each level. This
  includes zero. Use one list for consecutive numbers. At a gap,
  repeat or restart, start a new list with the printed number.
  Each list has a start number in the document and on the wire.
  Each restart counts toward the limit on nodes per container.

  A list can hold 1,024 items. When another item follows, start
  a second list at the same level in the same reply. Keep the next
  printed number. A child of item 1,024 stays under that item.
  The reader can keep one column per source row within its limit
  of 2,000 rows. The block still has room for only 1,024 top-level
  nodes. If another plain numbered list needs a slot, use the last
  slot for plain text. Put each item on a separate line with its
  printed number. For example, after an introduction and 1,025 items
  that all start with `1.`, the first 1,022 items keep their lists.
  The last three items share one paragraph. Keep the last list intact
  if no new list follows. Only plain, flat lists can start this
  paragraph. Keep simple closing lines after a blank line. Stop
  at links, styled text, nested items or the text limit. As on
  other full pages, further groups may be absent from the reply.
  Use Terminal to check for more text.

  Keep a marker with more than nine digits or a zero before another
  digit as text. This keeps all digits when the list format cannot
  show them. Keep numbers in the item text unchanged. The parser can
  group items across blank lines. Check the printed value at each
  item in a parsed reply list.
- A line in a colored expression can start with a minus sign or a
  decimal number (`CONV-91`). Keep it in the code when it immediately
  follows a colored code row of the reply. Require at least two code
  colors across all of its text, without a link or a background band.
  A minus sign must touch a letter or digit. A decimal point must have
  a digit on each side. A list marker followed by a space is separate.
- Claude Code colors only the keywords, names, strings and comments of its
  code (`CONV-151`). A rule that examines one row at a time loses the rows
  without a color, and it loses the indentation when the first row is one of
  them. Thus the reader examines the rows that touch each other as one group.
  One proven row makes the group a code block. A plain sentence or a list
  item ends the group, also without a blank row, because Claude Code draws no
  blank row between code and text in a list. Do not apply the rule to an
  agent that colors all of its code: there, an uncolored row is text.
  Limit: two code blocks with one blank row between them are one block. Claude
  Code draws the same rows for one block with an empty row in its code. A
  sentence between the blocks keeps them apart.
  `tests/code_groups.rs` examines this limit, 40 blocks from the real program,
  text that touches code, and colored sentences that must stay text.
- The column of a rule decides if it is content (`CONV-235`). The programs
  draw their rules, the borders of the input box and the empty prompt from
  the left edge. Two or more spaces before the row put it in the text column.
  Keep a titled rule and a lone `>` there. The text of the row alone is not
  sufficient evidence, because a section comment in code can look the same as
  a titled border. Claude Code also draws separators in the text column, for
  example around a notice. Thus an indented row that starts with a rule sign
  stays in a Claude Code message only in an explicit fence or a tool result.
  The first row of a message starts at the left edge with the marker of the
  program, such as `•`, `›` or `>`. A row that starts with a marker is never a
  drawn rule, because a program starts its rules with a rule sign.
- A row with only inline code looks like a row of code, and a row of YAML or
  of a diff looks like a list item. The color of one row cannot separate
  them. Thus the reader uses the form of each program (`CONV-152`). Codex
  puts a blank row around each code block and colors all of its characters.
  Claude Code gives inline code one accent color, and code the basic palette.
  A list marker has the color of its space, but the `-` of code has its own
  color. Codex paints strong text bold and in a color. Highlighted code has
  no such run beside uncolored text, so that row is text. A paragraph can end
  with a file link, which Codex draws as a title and a path in brackets. A
  bracket after a path thus ends a long text, as a full stop does.
  Do not use these rules for an agent that draws code in a different
  form. `tests/text_rows.rs` examines replies of both programs, and it
  examines the document after each streamed row.
- A block that changes its kind while a reply streams moves the text below
  it. Real recordings showed three causes (`CONV-157`). Codex paints a task
  box without a bullet, and the rows below a rule became one code block, also
  in the complete reply. A list marker without text was a paragraph for one
  step. A sentence with an inline name on two rows was code until its last
  word arrived. The color of the marker and the place of the name at the row
  end are the proof. Do not use the text alone: `42.` can be a full reply,
  and a command can have a long colored string on two rows.
  `tests/text_rows.rs` examines these replies and the two opposite cases.
- **The next number of a list can arrive one digit at a time (`CONV-157`).**
  Agy draws `1` and, one step later, `10. Text`. The digit was a paragraph
  below the list for one step, and the rows below it moved up when it became an
  item. `document/prose/next_number.rs` remembers the last number of each open
  level. Digits alone on the last row, in the column of these numbers, are an
  item without text when they are the start of the next number. With a full
  stop they must be the full number. Other digits stay text, because a reply can
  end with a number.
- A syntax-colored code run can start at an indented line that has one code
  color and fewer than three uncolored words, for example `import math` with
  only `import` in color. Such a line is not code evidence by itself. When
  blank lines follow it, the reader holds the line and the blank lines until
  the next line. If that line has code evidence, the first line and the blank
  lines go into the same code block, and **Copy** gives the full example. If
  not, the first line stays prose. A line that ends with an uncolored sentence
  stop or colon, or that has three or more uncolored words, is prose and is
  not held. Stated limit: a prose line of fewer than three uncolored words with
  one inline span and no sentence stop, directly before a blank line and a
  code block, goes into that code block.
- **A running Agy command or subagent strip is not prose or an approval
  (`CONV-143`).** Agy 1.6 shows a running command in two places. The tool row
  `● Running (<command>) (ctrl+o to expand)` has a dot that blinks between
  `●` and `○`. While a command or a subagent runs, Agy puts one or two strips
  between the composer and the footer rule: task rows
  `● [HH:MM:SS] <command> running`, subagent rows `● Agent(<role>) · …`, and
  an overflow row `↓ <n> more` at the bottom of a strip. Without the subagent
  strip, `paired_composer_span` missed the composer, so `esc to cancel` in the
  footer triggered an unknown approval fallback to the terminal. Now the
  reader accepts `○` for an Agy row only when the row is a tool call
  (`reader/line_format/agy_rows.rs`), and before the composer cut it moves the
  lower composer rule above one or two strips of task and subagent rows
  (`reader/agent_common/tail.rs`). A task row has at most two leading spaces,
  an optional `●` or `○`, a clock with two digits for each part in square
  brackets, and text. A subagent row has at most two leading spaces, an
  optional status mark (`●`, `○`, `✓`, `✗`, `✘`), `Agent(<name>`, and `)` or a
  right-edge ellipsis. A `↓ <n> more` row requires at least one task or
  subagent row above it in the same strip. Stated limit: each strip accepts at
  most four task rows and at most four subagent rows (including its `more`
  row), and an unproved strip fails closed. A row that counts tasks
  (`● Checking 1 task`, `● Killed 2 tasks`) and `● Listing tasks` are also tool
  calls. The full form is the proof, because a reply can start with the same
  words.
- **Agy 1.6.1 working footer and live activity tail (`CONV-147`).** While
  Agy 1.6.1 runs a tool, its paired composer footer shows `esc to cancel`
  instead of `? for shortcuts`, and the rows directly above the composer can
  stack a braille live status row (with no blank line above it), an indented
  `└ Tip: ...` row, and one or more wrapped queued entries
  `▸ ... (alt+m to send immediately)`. The unknown-prompt check in
  `reader/permission/mod.rs` treated `esc to cancel` as an unrecognized
  prompt and emitted `ConversationFallbackReason::Unavailable`, while the
  reader emitted the status, tip, and queued rows as reply prose. Now
  `has_live_agy_composer` (`reader/agent_common/tail.rs`) exempts a paired
  Agy composer whose inner rows hold no numbered options (`1. ...`) and
  whose footer holds `? for shortcuts`, `esc to cancel` or
  `Press up to edit queued messages` with no
  prompt-navigation hints (`enter to select`, `to navigate`,
  `enter to confirm`, `press enter to confirm`). Directly above a proved
  live Agy composer, `reader/line_format/agy_activity.rs` reads up to 24
  tail rows (inside the 26-row mutable tail, and clamped in
  `ReaderStability`): it moves queued entries (`▸ ... (alt+m to send immediately)`,
  joining wrapped `-`/`/` path breaks cleanly without extra spaces) into
  `queued_previews`, strips `└ Tip: ...` (and up to two indented
  continuation rows) only when a proved Agy live status row sits directly
  above it, and records that status row in `doc.status` even when no blank
  line precedes it. `strip_agy_dismiss_tips` moved to `agy_rows.rs` to keep
  `line_format/mod.rs` below the line guardrail. Stated limits: a queued
  entry longer than 8 rows or a tail older than 24 rows stays in the reply,
  and a standalone `└ Tip:` without a live status row directly above it is
  not removed.
- **Agy 1.6.2 forms (`CONV-160`).** Agy closes its composer when it needs
  an answer. It paints a form at the same place: a bold heading at column 0,
  a rule of the full terminal width, the text, one or two rows of key hints
  and the footer `esc to cancel`. The reader knew none of these forms. A
  permission prompt was thus an unknown prompt without answers, a question
  was reply text, and the list of a menu was a message of the person.

  `reader/permission/agy/` reads a form only with this proof: the footer or
  hint row is the last row, the hint block stands directly above it, and the
  heading is bold and stands directly above its rule. Text of a command, of a
  diff or of a reply does not give this proof. The forms are:

  | Form | Result |
  |---|---|
  | `Command`, `Pending edit`, `Create file`, `File access` and other headings with a numbered list of answers | A permission card with the command, the diff or the fields, and one button for each answer |
  | `Question`, with one or several questions, with or without checkboxes | A question card with the options, the ticks, the cursor row and one tab for each question |
  | An open text field (`Your answer:`, or **Amend** of a command) | A card with the text and no answers, because a digit is text there |
  | A menu such as `Switch Model` | A menu card that opens the terminal |
  | The trust question for a folder | No conversation form. The panel shows the terminal, because the form takes only arrow keys and stands before the first message |

  The answers must have the numbers 1 to n without a gap, one cursor, and a
  text that Agy uses for a yes or a no. If one of these is missing, the card
  shows the raw text without answers and opens the terminal. This rule costs a
  click when Agy gets a new form, but it cannot send a wrong answer.

  A row `? ` with a bold mark is a question that Agy asked before. It is text
  of the agent, and the `> ` row below it is the answer of the person.
- **Agy 1.6.2 queue footer and 1.6.7 task hook (`CONV-147`, `CONV-176`).**
  With messages in its queue, Agy 1.6.2 shows `Press up to edit queued messages`
  in the footer and the key hint `(alt+m to send immediately)` on the newest
  entry only. Agy 1.6.7 uses `press ↑ to edit queued messages` in the footer
  and draws `└` (with one or two spaces) as well as `⎿` on its live task list,
  tip row and `Sending to agent...` row. Now the four footers are one list
  (`AGY_COMPOSER_FOOTERS`) for the composer check and the model name, the
  model status reader skips subagent and task counts (`4 subagents`,
  `1 task(s)`) and `/agents` or `/tasks` commands when a narrow terminal omits
  the model, and `agy_activity.rs` accepts both `└` and `⎿` hooks. An entry
  without the key hint is a queued message only directly above an entry that
  has it. A `▸ Worked for 12s` row and a live status row end the queue.
- **The columns of an Agy reply (`CONV-171` to `CONV-175`, `CONV-178`,
  `CONV-179`).** The reader used the colors and the wrap rules of the other
  programs for Agy. Code without colors became paragraphs, nested items lost
  their level, and the rows of a table cell became records. Agy 1.6 sets each
  part of a reply in a fixed column, so the column is the proof:

  | Column | Part |
  |---|---|
  | 2 | Prose, a heading, a rule, a table or the first list level |
  | 6, 10 and so on | A deeper list level. Its wrapped rows stay in the column of its marker |
  | 4 or more, below a blank row and not in a list item | Code or a diff |

  In a list, the column of the marker can hold a wrapped row, the next item or
  text of the parent item. The reader compares the first word with the free
  space on the row above. Only a word that did not fit continues the item. Agy
  wraps an item up to two columns before the edge that prose reaches, so this
  test permits two columns.

  Agy also ends a row after a hyphen, a period or a comma in a word
  (`CONV-174`). In prose, a space can follow each of these signs, so the reader
  joins the parts only with more proof in the words. When the styles show that
  both parts are one inline code, the sign is the proof: the reader joins
  `run.py --` and `count 3` to `run.py --count 3`. A second `--` below, and a
  period alone such as in `cp a .`, keep their space.

  A table has one rule below its heading. A row continues the record above it
  only when this comparison succeeds for each filled cell. A row that fills
  all columns must also start in the middle of a sentence. If the proof is
  missing, the row stays a record: two records in one are a worse error than
  a record on two rows. The table is not a proof of the wrap width of the text
  near it, because it can be wider than that text.

  Agy paints a heading and a task without their Markdown signs. Bold with a
  space at each end is level one, bold with an underline is level two, and
  only bold is a deeper level. The full row must have the style.

  Limits: a bold row of its own is a heading for the reader also when the
  source has only bold text. Code has no language. Two code blocks with one
  blank row between them are one block. Nested tasks and the paragraph of an
  item below its nested items lose their level.
- **Keep Agy progress separate from the reply (`CONV-172`, `CONV-176`,
  `CONV-177`).** Agy 1.6 paints its thought, its task list, its tips, its
  counts and its command list in the area of the reply. `line_format/agy_screen.rs`
  clears a row only when its form and its neighbor prove it. For example, the
  last row of a thought must stand directly below `▸ Thought for` and have its
  muted color, and a stop notice below a tool stays the result of that tool.
  The live row stays the status, and a message on its way stays in the queue.
  The title that `/compact` draws in a rule is a boundary of the session, so it
  becomes the divider `Conversation compacted` (`BlockBody::Divider`) that Claude
  Code and Codex also have. The rule is as wide as the terminal. The reader
  replaces the row with a short one, because the wide row would change the width
  that shows which rows the program wrapped.
- **Progress during long tool runs (`CONV-172`, `CONV-176`).** Agy can
  replace many tool rows with one count. Without that count, a long run
  looks like a few calls and a failure can disappear. Keep the count and
  its detail on a quiet line between the two tools. The first tool can
  have one or more result rows. Use the open tool or result to keep
  those rows with the call. A blank line ends this context. Keep the
  description and time of a `○ Thought for` row directly above a tool.
  A time alone gives no description. Never add a call for a missing row.

  Below a live status with a step count, show the tasks with a solid dot
  in the task column on one `Now` line. Use the existing check for a live
  task list above the input box. Replace this line when the tasks change.
  Remove it when the list goes away. Keep the status text separate because
  the **Stop** control reads it. Use the existing divider block on the home
  and away devices. Each label is plain text within the status byte limit.

  Claude Code uses its activity rows. Codex uses its tool cells and
  status row. Pi and Grok use their own tool rows and live status.
  Only the Agy reader interprets these marks as progress.
- **One command of Agy (`CONV-346`).** Agy draws one command in parentheses,
  `● Ran (<command>)`, and writes `failed` after it when the command failed. The
  parentheses were a part of the argument, so a copy did not run. Now
  `line_format/agy_rows.rs` removes them, and `failed` is the result of the
  call. The key hint `(ctrl+o to expand)` is a sign of the program and leaves
  each tool row of Agy.
- **Rows below a tall Agy form (`CONV-190`).** Agy draws a form in the place of
  its composer. When the form is higher, Agy writes the last part of its screen
  again from the first row, and it does not scroll the terminal. The rows above
  that part are then in no row of the terminal. The conversation lost them while
  the form was open, and the text moved. `line_format/agy_covered.rs` remembers
  the transcript rows of the last screen with a composer. It finds the place of
  the visible rows in them and gives back the rows above. Rows that go into the
  scrollback leave the memory, so no row occurs two times. For a taller composer,
  the first three rows of the screen must be equal as proof. A tool row changes
  its verb when the tool ends, so a similar tool row also shows the place. A
  complete tool row with text below it does not change: a similar row is then a
  new tool, and all remembered rows are above it. `panel/conversation/covered_rows.rs` keeps
  one memory for each Agy panel and puts the rows between the scrollback and the
  screen. The memory holds at most one screen. The terminal itself does not
  change. Limit: a panel that opens while a form is open has no memory of the
  rows below it.
- **The queue hint of Claude Code 2.1.357 (`CONV-191`).** While messages wait,
  Claude Code shows `Press up to edit queued messages` in its empty field.
  Older versions paint the first letter with the cursor. Version 2.1.357 paints
  all letters dim, without a cursor cell, and cuts the text with `…` in a
  narrow terminal. The reader did not know these two forms, so the waiting
  messages were not in the queue of Conversation, and the cut hint could be a
  suggestion. Now `is_queue_edit_hint` (`reader/claude/pending.rs`) accepts both
  forms. The proof is the style: each letter after an optional cursor cell must
  be dim or have the muted color of the theme. The marker must have no bright
  color, and the cut text must be longer than `Press up to edit `. The same words
  that a person types have the normal style and stay a draft. Limit: a terminal
  that is too narrow for one letter after `edit ` gives no proof.
  While the screen is not full, version 2.1.357 also keeps the status at the
  field. Then blank rows come between the queue and the status, and for some
  seconds the effort shortcut (`◐ medium · /effort`) uses the blank row above
  the field. The reader expected one blank row in each place, so the queue
  became one tool call and sent prompts. Now `pending::take` accepts blank rows
  above the status, and the shortcut only in the muted color at the right end
  of the row. Other text in these places still refuses the queue. Limits: the
  reader looks at the last 68 rows, and a terminal with 256 colors, such as a
  panel inside `tmux`, has other colors and gives no queue.
- **The wrapped status line of Codex (`CONV-192`).** Codex 0.180.0 cuts its
  status line to one row while the input box is empty. While the box holds text,
  the line takes up to two rows. The lower row can hold only the end of a path,
  such as `  windows`, and that row alone does not read as a status line. The
  reader then found no input box, so the text of the box was unknown. This is
  the usual case in a narrow window and with a long folder name. Now
  `reader/agent_common/codex_status_rows.rs` reads the two rows together. The
  proof has three parts. The rows stand directly below the last shaded row of the
  box. The first word of the lower row does not fit behind the upper row in the
  width of the window. The joined rows read as a status line by the rule for one
  row. Hint rows can stand below the two rows. Text that looks like a status line
  stays in the draft, because each row of the draft is in the shaded box. Horizon
  can now see that the box holds text and refuses a message that would go behind
  it. Limit: a terminal without background colors has no shaded box and gives no
  proof, so the exact text of the box stays unknown there.
- **The wrapped status rows below a drawn input box (`CONV-303`).** With a
  background color that it does not know, for example in `tmux`, Codex 0.180.0
  draws a rule above and below its input box, not a shaded box. The status line
  below the box also wraps while the box is empty. At 50 columns it has three
  rows and a hint row, and a row such as `  · /home/sample/garden/` does not
  read as a status line. The reader then found no box, and the rows became a
  code block below the reply. Now the place of the rows is the proof, not their
  words: from one to six indented rows are the last rows of the screen, and they
  stand directly below the lower rule of the box. The two rules of the box start
  at the left edge and have the same width, and the box starts with `›`. A
  reply stands above the box and Codex indents a rule in a reply, so no row of a
  reply has this place. Without the box, and with an empty row below it, the
  rows are read by the rule for one row, as before. An open question, list or
  screen in these rows is not a status line: the reader examines them with the
  same rules as a question without a box, and then does not remove them. For the
  rows below a shaded box, see `CONV-339`.
- **All rows below the live shaded box of Codex (`CONV-339`).** The row below
  the status line of Codex 0.180.0 has many forms: `Persistent (34s)` while Codex
  works, `∞ Persistent` while it is idle, a count of warnings, a goal, or the
  mode of the editor. Its words come from the settings and from the state of the
  program. The reader knew the row by its words. With another form it found no
  box. The text of the box was then unknown, and the working row, the box and the
  status line became a part of the reply. Now the place is the proof here too,
  because a list of words is never complete. From one to six indented rows
  without a background color are the last rows of the screen. They stand directly
  below the last shaded row of a box, and the `›` of that box is bold and not dim.
  The box of a sent message has a dim `›`, so the reply below it is not in this
  place. Codex also draws the box dim or without bold while another part of its
  window reads the keys, and the older rules then apply. An open question, list
  or screen in these rows stays open, also with a hint row below it. If a row in
  this place is a part of a reply, the conversation does not show it while it
  stands there. The reader keeps no memory of this row, so it is in the
  conversation again when it has another place. Two searches of Codex use a row
  below the box and read the keys: the search in the history
  (`reverse-i-search:`) and the search in the draft (`/` or `?` in cyan). `Enter`
  then does not send the text of the box, and the history search shows an earlier
  message in the box. So the input field has the text of the search row while a
  search is open. Horizon refuses a message as it does for any other text in the
  field. The attention state, **Clear context**, the messages that wait and the
  desktop composer read the box with the same function. Limits: the rule of
  `CONV-192` stays for a box with a dim `›`, and a terminal without background
  colors has no shaded box.
- **A long command in an Agy answer (`CONV-180`).** The label of the answer
  that permits a command again contains the command and can use more than one
  row. The reader joined `ls` and `-v` without a space. In a command, a row
  that starts with `-` now keeps its space. The person must see the exact
  command that the answer permits.
- **The diff in an Agy edit form (`CONV-181`).** Agy keeps three columns for
  the sign of a row. The reader removed the margin only from a row with a
  sign, so the other rows moved to the right and their indentation was wrong.
  It now removes the same columns from each numbered row. Agy continues a long
  source line below the text, without a number. The reader joins these rows,
  because a row without a sign looks like an unchanged line. The code box
  scrolls to the end of a long row. The `···` row between two parts of the
  file stays a row.
- **Muted words in a paragraph are not inline code (`CONV-142`).** In a
  prose row, the reader marks a run as inline code when its color is not the
  prose color of the row. Claude Code shows some program notices in gray
  between words of the prose color, for example
  `Task "<title>" still running in background` after `/compact`, with the
  title in bold. The gray words became inline code, and the phone showed them
  as monospace code spans with wide gaps. Thus a run with a gray foreground
  color (`is_muted_fg` without the dim attribute: ANSI color 8, ANSI 240 to
  250, or an equal-channel gray from 80 to 195) is never inline code. The run
  stays plain text, and bold and italic stay. The dim attribute alone does not
  stop inline code, because a Codex question title in dim accent color must
  keep its code span. The rule lives in `reader/raw.rs`. Stated limit: an
  agent that shows real inline code in a
  muted gray loses the code style for that span; the text stays the same.
- **A paragraph with a colored word is not code (`CONV-122`).** The agent
  programs give inline code, links and file names a color. Thus the rows of a
  normal paragraph can look like a syntax-colored code run, and the reader
  showed two or more such rows as a code block. Before a row starts or joins
  a code run, the reader examines its paragraph: the row and the wrapped rows
  below it. The paragraph is prose when all of these are true: it has a
  colored part, it has three or more uncolored words, no row has an uncolored
  code sign except the separator in CONV-134, no row is colored as a whole,
  and its last row ends with an uncolored sentence end. For a full stop,
  a question mark or an exclamation mark, one color is sufficient. The
  reader accepts more colors if the first character of the paragraph is
  uncolored. For a colon, the first
  character must be uncolored. Directly below a code row, the first character
  must be uncolored in each case, because a command such as `echo` can end
  with a full stop. The rows of a prose paragraph end an open code
  run, so a sentence directly below code is not in the code block. The proof
  is positive evidence of a sentence, not a word count alone: a shell command
  with plain words, a diff row, a log line, a comment in code, a block
  statement that ends with a colon and code with color on keywords only stay
  code. The rule lives in `reader/layout/prose_row.rs`. Stated limits: (1) a
  paragraph whose last row has no uncolored sentence end (it ends with a
  colored word, a bracket or no stop) keeps the earlier behavior; (2) a
  paragraph with two or more colors that starts with a colored word, and a
  colon row that starts with a colored word, keep the earlier behavior,
  because a log line has the same form; (3) a row of one color that starts
  with a colored word, has three uncolored words and ends with a full stop is
  prose when it is not directly below a code row, also when it is a log line; (4) while a reply streams, the rows of
  an open paragraph can show as code until the row with the sentence end
  arrives; (5) a sentence directly above code with no blank line between
  them takes the first code row into its paragraph, as before.
  Technical replies also have plain code signs in normal sentences, for
  example `(a = b)`, `[1]` or `f(x)`, and lists of links have few plain words.
  Two more proofs apply to them. In the first, links have the only color of
  the paragraph. In the second, the paragraph is a long text: 12 or more
  uncolored words, a plain or strong start, one accent color besides links and
  strong text, and an uncolored sentence end. Each sentence with a code sign
  must have 12 or more uncolored words itself, and three or more for each
  sign. A command or a statement with one accent color is shorter. The number
  is for one sentence, because several short commands together can have many
  words. These proofs do not apply to a paragraph that touches a code row.
  A title with inline code has a third proof, because it has no uncolored
  words: bold hashes and a space, one color for the bold text and one accent
  color for the code. The document builder then makes a heading of it and
  keeps the inline code. `a_title_with_inline_code_is_a_heading` examines a
  code name inside, after and as the title, and a title with ordinary text
  behind it, which stays a paragraph.
  Limits: a short sentence with a code sign and a colored word, and a list of
  colored names with few plain words, can still show as code.
- **Semicolons between clauses (`CONV-134`).** In a paragraph with one
  accent color, a plain semicolon can separate two parts of one sentence.
  The sentence must start with an uncolored capital letter. This keeps
  lower-case command names with colored arguments in the code block.
  Each part starts with an uncolored letter and has at least two uncolored
  words. A letter or digit comes before the semicolon. A space or a row
  wrap follows it. A plain full stop, question mark or exclamation mark
  at the end of a row ends the sentence. A single colored name such as
  `ship.speed()` may contain code punctuation. Keep the earlier code
  rules for another plain code sign, command syntax, several separators
  before the row ends a sentence, or a paragraph directly below code.
  This rule cannot distinguish a command from a sentence with the same
  text and styles. A sentence without an initial capital can still show
  as code.

The first source is the terminal, because it works for each agent kind. A
later source can be the transcript file of an agent, which is Markdown
already. A new source feeds step 3 and changes no surface.

### 3. Blocks with stable IDs

A conversation is a list of blocks: a person block, an agent block, a tool run,
a question, and a session divider (`BlockBody::Divider`, such as
`Conversation cleared` or `Conversation compacted`). The ID of a block is the
absolute line number of the terminal log where the block starts.

- A block above the first changed line keeps its ID and its content.
- A reader pass reads only the tail again when the lines above did not change.
- A surface keeps its layout for a block while the ID and the content are the
  same.

#### Paged history document (`document/paged`)

The `horizon-conversation` crate adds a pure paged layer in
`crates/horizon-conversation/src/document/paged.rs` with leaf modules
(`page.rs`, `window.rs`, `stability.rs`, and `join.rs`). This layer does no
I/O and starts no threads. `horizon-core` wires it through `ConversationSource`
paging and `horizon-ui` wires it into the desktop Conversation view below.

- **Invariant.** For each page size (`>= 1`) and each history within
  `ReaderLimits::MAX_PARSED_LINES`, the joined paged document equals a one-shot
  `document::build` of the same lines with the same evidence at the start.
  Each block appears one time, in order,
  with the same `BlockId`. Block IDs never change, and `has_conversation_form`,
  `status`, `permission_prompt`, and `agent_sent_files` stay equal.
- **Command at a page boundary.** An older page can read the first
  row of the next page to find the end of a turn. At the line limit,
  this row can be a command. Exclude that command before grouping the
  calls. A check of the group start alone can keep the extra command.
  Keep equal commands on different rows.
- **Turn-boundary join and seam check.** Each older page aligns on a
  `BlockBody::Person` turn boundary (`join_before_line`) and appends that line
  as an end sentinel during the parse. `check_page_join` examines each seam
  against `ReaderStability`. It checks tail look-back windows, open fences,
  sentinel parity, session chrome, redraw duplicates, ANSI layout, the
  band color of Pi, boundary tables, and embed budgets. If a seam is not safe,
  `build_paged_document` reparses across the seam up to
  `ReaderLimits::MAX_PARSED_LINES` instead of an approximation.
- **Window rule for memory.** `select_pages_to_release` and
  `PagedDocument::enforce_window` bound loaded pages around a caller
  keep-range. This layer does not drop the oldest blocks above a block cap. The
  window rule can release far pages on each side of the keep-range. It never
  releases a page that overlaps the keep-range, and it never releases the live
  tail page.
- **A `/clear` is not the end of the pages (`CONV-334`).** `insert_older_page`
  accepts a page above a `Conversation cleared` divider as each other page. A
  seam next to a divider is parsed again with the rows on its two sides. Thus a
  clear at a page edge gives the same blocks as one build. An older version of
  this layer refused each page above the divider, and the person could not read
  the text that the agent had forgotten.
- **Constants in one place.** `CONVERSATION_HISTORY_PAGE_LINES` (`512`) and
  `MAX_LOADED_HISTORY_PAGES` (`16`) are provisional defaults; the owner did not
  set final values yet. `MAX_HISTORY_PAGE_LINES` (`1,999`, equal to
  `ReaderLimits::MAX_PARSED_LINES - 1`) reserves one line for the end sentinel.
- **Stated limits.** A turn or a cross-edge reparse longer than
  `MAX_HISTORY_PAGE_LINES` stops at that line bound, splits at a line edge, and
  sets `HistoryPage::truncated_turn`.

#### The clear line (`CONV-334`)

After `/clear`, the agent does not see the messages above the command. Before
this rule, Horizon removed these messages from the Conversation view. The person
then lost text that they could still need, with no sign of the reason.

- **Two lines with different meanings.** `Conversation cleared` is a line in the
  accent color across the column, 2 points thick. Below it is the text
  `The agent no longer sees the messages above`. `Conversation compacted` stays a
  thin, quiet line with no second row, because the agent keeps a summary.
- **What is dimmed.** The view dims each block before the newest
  `Conversation cleared` divider, also in the older pages. A compact line dims
  nothing. The person can select and copy dimmed text, open its links, find it
  and go to it from **Turns**.
- **One index for the document.** The view looks for the newest divider only
  when the document changes, and keeps its index. A frame compares two numbers
  for each block that it draws. The view changes the opacity of the shapes that
  a block painted. It does not use `Ui::multiply_opacity`, because that function
  copies the mesh of each cached text in each frame.
- **Contrast.** The opacity is 0.60 in the dark theme and 0.65 in the light
  theme. With these values the body text keeps a contrast of 4.5:1 on the panel
  and in a person bubble. Limit: quiet text and links above the line have less
  than 4.5:1. The **Terminal** view does not dim the text.
- **The same words from the agent are text.** Only `BlockBody::Divider` with the
  label `Conversation cleared` is a clear line. A reply with these words dims
  nothing.
- **One marked row is the proof.** At a clear, Horizon writes one row into the
  history of the terminal. The core compares the link of that row with the value
  of the terminal and tells the reader only the answer
  (`TerminalLine::is_clear_mark`). Text is never a proof. A `/clear` that waits
  in the queue of Claude Code shows the same `❯ /clear` row while nothing is
  cleared, and a real clear can leave no such row.
- **One place decides.** `take_clears` in
  `reader/claude/history/clear_mark.rs` is the only function that decides
  that a row is a clear.
- **The copied screen above the row.** The rows directly above the marked row are
  a copy of the screen at the clear. Its last rows are controls: the command,
  the live status with its tip, the input field and the footer. The reader
  removes them, so that the last answer is the last text above the line. It also
  removes a prompt that waited in the queue, because the new session sends that
  prompt again below the line. Without colors, only the row directly above the
  queue notice is sure to wait.
- **The parts do not mix.** The reader looks for redrawn copies only between two
  clears. A prompt that the person writes again after a clear thus stays at both
  places. Two clears give two lines. Two clears with no turn between them give
  one line.
- **The limit of blocks removes the oldest.** A document above
  `ReaderLimits::MAX_BLOCKS` loses its oldest blocks. The newest text always
  stays.
- **What stops at the line.** The **Why** strip, the lane plan and the open
  question use only the blocks after the newest divider. The status of the old
  session and an open code fence end there too.
- **Limits.** Without the marked row, the view shows no line and dims nothing.
  This is so for a clear in a terminal of an older Horizon. The row `❯ /clear` in
  such a terminal is a message of the person. Codex gets no line. When the older
  page is not loaded and the part above the line is only the end of an answer,
  the reader can take a maximum of four of its rows for a wrapped footer. The
  rows show when the page loads.

#### ConversationSource paging (`horizon-core`)

`crates/horizon-core/src/panel/conversation/paging.rs` and
`crates/horizon-core/src/panel/conversation/paging/` connect the pure
`PagedDocument` layer to `ConversationSource` and `ConversationWorker`, and
`horizon-ui` drives them from `app/panels/conversation_paging.rs`:

- **A page starts at a block (`CONV-288`).** Two pages join at a prompt. A long
  turn can have no prompt inside the page limit. Then the page on the right
  starts at the first line that certainly starts a block, and the page on the
  left gets the rows above that line.
  The reason is `CONV-126`. A page that starts inside a block leaves out the
  rows above its first marker, because it cannot know which block they
  continue. If the page on the left stops at the same line, no page shows these
  rows, and text is missing in the middle of the turn.
  A result without its command, and a reply on the first row of a page, do not
  prove a start. The rule applies when an older page loads, when lines leave the
  live tail, and when a long part splits into pages (`block_join_line` and
  `whole_block_rows`). The page ranges stay next to each other. The rule moves
  rows only from a page to the page on its left. It does not change a block ID,
  thus a scroll position stays on its text.
  Limit: a block that is longer than `MAX_HISTORY_PAGE_LINES` stays cut at that
  limit, and the rows below the cut can be missing.
- **Bounded lock reads and worker-only composition (I2).**
  `ConversationSource::request_older_page` and `request_page_containing` copy
  raw scrollback rows under the terminal lock through one `GridRowReader`
  bounded by `conversation_lock_row_budget(cols)`. When a burst fills the
  tail budget with older rows still above it, the last read checks whether
  the row above the copy wraps into it. This applies even when the previous
  screen had no scrollback row to match. A partial first line belongs to
  the older page, which can load it without another terminal update.
  A generation sampled before the lock can miss a scroll, even when
  history remains at its limit. For nonempty history the reader checks
  the tracked row's identity and content
  under the same lock and counts the probe against the same budget. It uses
  the row's current position to locate the requested page. If the row cannot
  be verified, the copy waits for a new snapshot. Unpacking, parsing,
  `check_page_join`, sliding-tail bridging, scrollback-cap eviction, window
  release, and `to_document` composition run only on the `horizon-conversation`
  worker thread in a per-panel page queue beside the tail queue. The calling
  thread only swaps in a finished `Arc<ConversationDocument>`.
  `ConversationWorker::wait_until_idle` stays not idle while any page job or
  its trailing repaint hook is queued or running.
- **Atomic snapshot and worker-side epoch gate.** `ConversationSource` stores
  one atomic `HistorySnapshot` pairing `history_view()` and its matching
  `PagingStatusSnapshot` (`loaded_page_ranges`, `oldest_loaded_line`,
  `older_page_count`, and `reached_grid_top`), built in
  one place on the worker. `PageJobOutcome` carries `Option<PageSnapshotUpdate>`,
  making a status update without a matching document unrepresentable; a no-op
  outcome sends no update. The worker gates both tail and page mutations against
  live per-panel `reset_epoch` and `page_load_epoch` values before parsing and
  again before committing, so stale jobs never mutate worker state, and every
  change of the loaded page set bumps `history_generation`.
- **One-shot parity and composite key (I1, I3).** For every contiguous loaded
  span within `ReaderLimits::MAX_PARSED_LINES`, `ConversationSource::history_view()`
  matches one-shot `document::build` with the same evidence at the start
  across live streaming tail slides, cap
  eviction, `/clear` boundaries, and page release and reload. The view key is
  `HistoryViewKey { tail_revision, history_generation }` so `history_view()`
  never invents a synthetic `ConversationDocument::revision`.
- **Tail isolation for sync and cards (I4).** `ConversationSource::current()`
  stays the live tail document only. Composer cards, working state, and
  `ConversationPublisher` stay unchanged, and away devices receive identical
  wire bytes whether or not older pages are loaded locally. The Find worker
  counts matches in the document that the view draws. It searches prose,
  code, divider labels and the names, arguments and output previews of tool
  calls. It writes nothing to the source, the conversation worker or the
  paging state. At the live bottom, the view keeps older pages while the
  find bar is open with a non-empty query.
  On a mirror panel, Find uses the history extent and gap state of the
  same snapshot as the loaded pages. It reports unsearched messages if
  the home reports more history above or a gap separates the pages from
  the live tail. Reaching the oldest page resolves only the first condition.
  Find and reading position recovery use the missing line that the receiver
  records when it composes the pages. A home can send an ordinary divider
  with the same text as the gap notice. That divider leaves the loaded
  range intact. If the panel head has already selected the live tail,
  Find uses its extent until the view selects a new document.
- **Bounded memory and top reachability (I5).** `release_outside(keep_range)`
  and `enforce_history_window(keep_range, max_older_pages)` release far older
  pages through `PagedDocument::enforce_window`. The live tail is never
  released, and the top of a 24,000-line history stays reachable page by page.
- **PTY resize and restart rules (U8).** Row-only resizes (`cols == prev_cols`)
  and scrollback eviction at the cap keep surviving older pages and preserve
  `BlockId`s. A PTY column width change (`cols != prev_cols`) or monotonic
  restart bumps `history_generation`, cancels in-flight page jobs, drops loaded
  older pages so `history_view()` returns to the post-resize tail, and records
  `coordinates_preserved` in `last_history_generation_change()`.
- **Stated limit.** When the terminal width changes while older history is
  loaded, `ConversationSource` drops the loaded older pages and returns
  `history_view()` to the post-resize tail. In the desktop UI
  (`app/panels/conversation_paging.rs`), bounded `request_page_containing` calls
  restore the saved reading anchor when `coordinates_preserved` is true. When
  `coordinates_preserved` is false, the view finds the text again by its content.
  See **Hold during a new transcript** under
  [Scroll anchor](#scroll-anchor-virtual_list-and-premeasure). The view returns
  to the newest messages only after a column width change that leaves no message
  near the reading position.

### 4. The desktop draws blocks with its own egui renderer

Horizon does not use a ready-made Markdown widget. A ready-made widget lays out
the full document in each frame and has no block model.

- The reader runs on a worker thread. The UI thread only replaces one
  immutable document with a newer one
  ([the UI thread guide](ui-thread.md)).
- The renderer draws only the blocks in view. It keeps the height of each
  block and keeps the scroll position when a height changes.
- The renderer keeps the text layout of a block. The key is the block ID, the
  content, the wrap width, the zoom and the theme.
- A terminal can paint a growing reply again at a different absolute
  line. Measuring the last reply can use the previous reply's shaped
  text from the same panel to avoid shaping every line again. Keep one
  block ID and look it up within the existing cache limits. Prefer the
  current block's own layout. Across IDs, compare the layout context,
  the key at the same position and the full text layout job. A match
  shares only the shaped text. The new block supplies the ID, links,
  chunk counts and geometry. An eviction or a change of width can
  require shaping the whole reply.
- An update shapes only the text that changed (`CONV-280`). egui keeps the
  lines of a text only while a frame asks for that text. Horizon keeps the
  layout itself and does not ask, so egui forgets the lines and one new line
  in a code block of 600 lines shaped all lines again.
  - **Code.** A code block is one label with one galley. The selection, the
    copy, the find marks and the horizontal scroll area see the full text.
    Only the shaping has parts: `line_parts.rs` cuts the layout job after
    each `LINES_PER_PART` lines, takes each part that did not change from the
    layout before, and joins the parts with `Galley::concat`. The joined
    galley is equal to the galley of the full text. A token can cross the
    edge of a part and keeps its color. The parts share their rows with the
    joined galley.
  - **Tables.** Each cell is one label with its own key: its text, width,
    font, colors and scale. The second pass over the wide columns goes row by
    row. It starts at the place of the last heading cell in the layout
    before, because a new row moves all entries of the second pass.
  - **Tool rows.** In an open tool group, the name, the argument and each row
    of output have their own key (`CONV-286`). Before, only the name had a key,
    so one more call shaped the output of all calls again. The rows keep their
    order, so a call that goes away at the top of the group shapes all rows
    again. The two texts of a notice row have no key, because a notice is one
    row.
  - **Limits.** The join and the comparison still read the full code block,
    so a cost stays that grows with its length. With syntax colors it is
    about 1 microsecond for each line, and a block of 600 lines stays below
    the target of 1 millisecond. A longer part shapes more lines for each
    update, and a shorter part adds joins. A change that moves the
    lines, for example a new line at the top, shapes the block again. A
    change of a column width shapes the cells of that column again.
- The composer measures the lines of a draft with the text color of the field
  (`CONV-281`). The color is part of the key of egui, so another color shaped
  the full draft a second time for each key.
- Below 100 % zoom, only the rows in the clip area get the bars that keep
  thin glyphs visible (`CONV-282`). The rows above it are counted, so each bar
  keeps the color of its own character.
- A panel that is not in view does no reader pass for the desktop.
- The conversation and the composer fill the panel. A fixed limit for the line
  length left large empty areas in a wide panel, so there is no such limit.
  The text column is the view width less 1.5 em of padding on each side, and
  less the turn outline when the view has space for it. Three rules keep a
  wide panel readable:
  - The body text size comes from the view width: 15 points below 688 points,
    then 16, 17 and 18 points from 688, 731 and 774 points. Above 1,800 points
    it grows by one point for each 550 points of width, to at most 22 points.
    The per-panel text size factor (80 % to 200 %, rounded to half points)
    multiplies this size. For a factor above 100 % the growth starts at the
    factor times 1,800 points. The canvas zoom has no effect.
  - A message of the person uses at most 85 % of the column and at most 64 em.
    It stays a bubble at the right edge of the column.
  - A cell of a table stays on one line while the table fits the column. In a
    wider table only the wide columns wrap, all at one width, which is not
    less than 150 points at 14-point text. A table with too many columns for
    that width scrolls sideways. Spare width goes to the columns in proportion
    to their text, up to 54 em or 1.6 times the width of the text. The cells
    of a row stay near each other in a very wide column.

  All horizontal positions come from one pure geometry source (`ViewColumns` in
  `conversation_view/style.rs`, which holds the results of `text_layout`,
  `column_bounds` and `wide_layout`). The panel body calculates that value one
  time for each frame, gives it to the composer and sends it to the view in
  `ConversationViewOptions::columns`. The view uses it only when the width
  and text size agree. At 72 em (1,296 points at 100 % text size) space for
  the turn outline (`conversation_view/outline.rs`) starts to open at the left
  of the column. The space takes each additional point until it is 17.5 em
  wide (1,611 points): 14.5 em for the outline and a gap of 3 em. The column
  keeps its width in this range, so the text does not wrap again. Rows show
  when the space is at least 9 em (1,458 points). Until 4.5 em the space is
  equal on the two sides. Then the right part closes while the left part
  opens, so no width moves the column by a step. Above 1,611 points the column
  gets each additional point.
  The outline lists the messages of the person. An agent that started without
  one has no rows, and an open space at the left would be an empty area. Thus
  the panel body asks the view for the geometry of the document
  (`ConversationView::columns_for_document`). Until the loaded history has a
  message of the person, `ViewColumns::without_outline` gives the space to the
  column. The first message opens the space, and the text wraps again one
  time. The space then stays open while the same history grows, also when that
  message leaves the loaded part. An agent that prints its transcript again
  starts a new history, and the last page of a long turn has no message of the
  person. The space stays open until the complete new history shows agent text
  without such a message. Thus a redraw does not make the text wide and then
  narrow again
  (`app::panels::conversation_jump_tests::width`). The draft field that stays below the
  terminal (`CV-107`) has no outline beside it and uses the full width too
  (`text_has_the_space_of_the_outline_until_the_person_writes`,
  `first_message_opens_the_outline_in_the_painted_view`).
  Premeasure, viewport paint, the loading row, the
  composer, the status line, and the **Jump to live** pill all read their
  column x from that one source, while the why strip, the find bar, and the
  vertical scroll bar keep the view width. While the outline
  opens, only the x positions change. Reuse text layout when the wrap width
  stays the same.
  The outline keeps the top and bottom of each row (`row_spans`) for one
  galley key. A binary search finds the current row and the first visible
  row. A new text size can change all the row heights. Give each row
  without a measurement one line, the minimum height. Measure the rows
  that can be in view and one row at each end for keyboard focus.
  Correct the positions before paint. This keeps the current turn in
  view without text layout for all the earlier turns. A scroll can
  bring more rows into view. A steady frame reuses the measurements.
  When the panel goes out of view, release its galleys. Keep the row
  heights for the same key so the list returns to the same position.
  At the end of the conversation, the current row is the newest turn and the
  list shows it. The reading line is at the top of the view, so it gives an
  older turn when the last turns are short, and the list then hid the turn that
  the person had just written. The person can still scroll the list. When the
  list gets lower, for example because the composer grows, the list shows the
  current row again if it was in view. Limit: a click on a turn so near the end
  that the view stops at the end marks the newest turn. Verify with
  `at_the_end_the_outline_shows_and_marks_the_newest_turn` and
  `at_the_end_the_person_can_scroll_the_outline`.
  The outline takes the wheel only when it has rows out of view (`CONV-265`).
  While all rows fit, the wheel over it scrolls the transcript, because a wheel
  step that does nothing looks like a fault. Verify with
  `the_wheel_over_an_outline_that_fits_scrolls_the_transcript`.
  `ViewColumns::placed` puts the left edge of the outline and of the column
  of a wide view on whole physical pixels. An outline click and the jump
  from the why sheet use `BlockAlign::TopInset`: the top of the message
  stops one `scroll_pad_top` below the top of the transcript, or the gap to
  the earlier block when that gap is smaller. The code text is
  0.78 em of the body text size, so a code line of 80 characters fits in a
  column of 40 em. The why sheet uses the full view width too, less its own
  padding, because its text edges must agree with the strip above it.
- Keep the status line above the message field (CONV-18). Leave the
  space for the draft and controls unchanged (CONV-99). In a short
  panel, a line at the selected size can be taller than its space.
  When the list has no height, the status can use the free padding
  below the panel head. Leave the padding to the search bar or the
  summary while either one is visible, including the closing frame.
  Keep the usual size if it fits. Otherwise, use the largest size
  in half-point steps that leaves two pixels for vertical padding.
  Measure the font so that a change in the text does not change
  the size. Scale the mark and the space around it with the line.
  A long label ends with an ellipsis. If the line still cannot fit
  at the 11-point hint size, omit the line and its mark. Do not
  move the messages or change the text size of the panel.
- The person bubble stays on the right and uses up to 85 % of the text
  column. Each side has 0.95 em of inner space or one sixteenth of the
  column width, whichever is less. Round this distance to the nearest
  whole point. The view uses this space when it measures and draws the
  text. A word wider than the text area can still use several lines.
- Ordered lists widen their marker column to fit multi-digit numbers (`10.`,
  `100.`) with a fixed clear gap after the period while 1-digit lists keep the
  default indent. Colored OSC 8 hyperlinks stay proportional prose links
  instead of inline code boxes, and surrounding punctuation stays unlinked.
  Emphasised prose runs in conversation blocks and composer plan cards use the
  bundled italic UI face (`InterVariable-Italic.ttf`, registered as its own
  family with the proportional fallback chain behind it), while monospace runs
  and contexts without that family keep `TextFormat::italics`.
- A code block without a fence language omits the left language label and keeps
  only the **Copy** control in its header. Every horizontally scrollable code
  block or permission command box shows a visible horizontal scrollbar and a
  right-edge fade cue whenever a line exceeds the box width. The two boxes
  share one function for the cue (`overflow_cue.rs`). The cue ends at the last
  line of the content: egui reports the space down to the largest box height,
  and a cue of that height covers the choices below a short command
  (`fade_of_a_long_command_stays_inside_the_command_box`).
  For code, compare the width of the longest unwrapped line with the
  available width inside the padding, rounded up as in the scroll area.
  Reserve the full height of the bar in the first frame if the line
  overflows. Otherwise draw the code directly. A bar that grows over
  several frames moves the reply below it while the reader is still.
- A table that is wider than the text column uses the same bar and the same
  fade as a wide code block (`CONV-283`). Before, the last visible column
  looked like the end of the table. The table width is known before the scroll
  area starts, so the bar has its full height from the first frame. A table
  that fits has no bar and no fade. In a prompt the fade has the color of the
  bubble.
- The caller gives the height of the text in view to the fade. The scroll area
  reports the space that it had before the text. In the transcript that space
  is zero or negative, and the fade was not visible there, also not on a code
  block. The handle of the bar has the color `FG_DIM`. The usual fill of a
  widget is almost the color of the panel.
- **Copy** on a code block shows **Copied** for 1.5 seconds (`CONV-285`). A
  copy has no other visible result. The button always has the width of the
  longer label, so it does not move. The view asks for one frame at the end of
  the time and runs no animation. The two labels are shaped each time, because
  a kept layout must have the same entries in both states. The label tells
  that Horizon sent the text to the clipboard. It does not prove that the
  clipboard of the desktop accepted the text.
- A long result of a background notice ends with an ellipsis (`CONV-287`).
  Before, the panel edge cut the result, and the reader could not see that
  there was more. The label keeps a width of 60 points, or its own width if it
  is shorter, and the result gets the rest of the row. The open row shows the
  full result. Limit: a badge with the number of matches still covers the end
  of the row without an ellipsis.
- There is no continuous animation loop. The status line changes only when the
  terminal changes, the picture loading placeholder shimmers on a bounded
  32 ms cadence only while a visible picture is queued, probing, decoding, or
  awaiting upload, and a conversation scroll jump (`Jump to live`, `Home`,
  `Ctrl+Home`, `End`, `Ctrl+End`) runs a bounded `190 ms` ease-out animation
  that stops repainting as soon as it lands, is cancelled, or reduced motion
  is active.

#### Scroll anchor (`virtual_list` and `premeasure`)

One scroll-anchor rule governs every document and layout change in the desktop
conversation renderer:

- **Invariant.** While the view does not follow the tail, the anchor block
  stays at the same screen pixel in the same frame across any document or
  layout change. While the view follows the tail, new text moves the older text
  up. Text never moves down by itself, except as given in **Stated limits**.
- **The anchor is the text, not the line (`CONV-170`).** A `BlockId` is a line of
  the terminal log. An agent that clears the scrollback and prints its transcript
  again gives each message a new line. A pin on the line number then moves the
  person to other text. When the ID of the anchor does not continue in the next
  document, `surviving_anchor.rs` finds the message by its content hash. Equal
  neighbors identify a message that occurs more than one time. If the anchor
  message changed, the nearest message that survives holds its own pixel:
  first a visible one, then one outside the viewport. The content index is
  built only when an ID does not continue, so a usual frame does not pay for it.
- **Hold during a new transcript.** A clear of the scrollback removes the text
  before the agent prints it again, and the new transcript arrives in parts.
  `place_hold.rs` keeps the last painted document on the screen until the new
  document, with its older pages, holds the reading position. If the new
  transcript is only shorter, the hold ends after 0.5 seconds without a change.
  If a compaction removed the text, the hold continues until the person goes to
  the newest messages. The person then reads complete text, and
  **Jump to live** stays available.
- **Free space below the end.** The end of a conversation gets shorter when a
  status line, a queue row or a live tool row goes away. These rows often come
  back in the next redraw. A view that follows the end exactly then moves the
  text down and up again. `tail_slack.rs` keeps the first visible message in
  its place and leaves the space below the last message free. New text fills
  that space before the view scrolls again. The space has no use when the rows
  do not come back, and a person sees it as a hole. Thus one eased move of
  190 ms removes all of it. It goes in one direction, and new text during the
  move takes the space that is left. The move starts 0.2 seconds after the text
  got shorter, also when no new output comes: the view requests that one frame.
  It waits while a pointer button is down, and until the pointer over the text
  is still for one second. The text thus stays below the pointer while a person
  selects it. A finished selection does not stop the move, because it can stay
  for hours. It moves with its text and marks the same words. The widget ids of
  a block therefore come from the id of the block, not from its place on the
  screen. With animation off, the space goes away in one frame. A new panel
  height, a new width or a jump to the end removes the space, because the person
  asked for a new layout. The interface rounds each position to 1/32 point.
  Growth of the space of at most 0.1 points in a frame is rounding, not shorter
  text, and the view ignores it. Without this limit the space grew a little in each idle frame.
- **New text during a press.** A view that follows the end moves all text up when
  new text arrives. A person who then starts a selection gets a different line
  (`CONV-260`). While the primary, middle or secondary button is down after a
  press in the message area, `tail_slack.rs` keeps the text in its place. The free
  space is then negative: the end of the list is above the new text. Thus each
  function that goes to the end stays at the held text, and the view continues
  to follow. The frame of the release also has the held text, because the last
  position of the pointer is from it. The next frame shows the end. A press
  outside the message area, for example in the composer, holds nothing. The
  canvas moves and zooms the layer of a panel, and the pointer has a window
  position. Thus the view changes that position to its layer first.
  Limits: after the release the view goes to the end in one step. New text is
  out of view during the press, and no sign shows it.
- **The end follows the composer.** The composer gets smaller when the person
  clears the draft or goes to another panel, and a card goes away after its
  answer. The panel gives the upper edge of the composer or the card to the list
  (`ConversationViewOptions::list_end`). A view at the end goes down with this
  edge in the same frame, because the edge is the cause of the movement. While a
  pointer button is down, the end does not follow the edge: the text can be below
  the pointer of a person who selects it. The hold above then applies. Rows
  between the list and that edge, such as the queue, do not change the edge, and
  the hold above applies to them. A reader higher up stays in place.
- **A row above the list covers text and does not move it.** The **Why** strip
  comes with the first message of the person, and the find bar comes when the
  person opens it. Each of them moves the top edge of the list. The panel gives
  that edge to the list (`ConversationViewOptions::list_top`), and
  `reading_row.rs` adds the difference to the scroll offset in the same frame.
  At the end of the conversation the last row keeps its place instead. The list
  remembers the place that the first such change left. When the edge returns at
  the same width and text size, the view goes back to exactly that place, also
  if the panel had a different size in between. A scroll or a jump of the person
  removes the remembered place. Limit: a view at the start of the conversation
  has no text above it, so the text moves up with the edge when a row of this
  type goes away and no place is remembered.
- **The reading row at a change of width or text size.** A message that the top
  edge cuts gets a different number of lines, and the part of it that stays in
  view gets a different height. An anchor in that message moves all rows below
  it. Thus the anchor is the first message that starts in the upper sixth of the
  view. If no message starts there, the anchor is the cut message, by the
  fraction of its height. The view holds this row until the person scrolls or
  jumps, so a slow drag of the panel edge has one anchor, and a drag back
  returns the same row. A larger part than one sixth is not used, because a
  person who reads a long message then loses the line. The position that a panel
  saves before a change of width does not replace a held row, because it is from
  an earlier frame.
- **Hold at the end during a redraw.** An agent can erase its live rows in one
  write and print them in the next one. If the document between the two writes
  is too short to hold the text, the view keeps the last painted document for at
  most 0.2 seconds.
  The view compares the height of the new document with the text on the screen.
  A block that changed has no measured height yet, so `estimate.rs` gives one.
  An estimate alone is not good enough: the estimate of a reply with a long
  script was much lower than the reply. Then one more word looked like a loss of
  text, and new words came late, and the text moved down when the hold ended.
  Thus `height_after_change` multiplies the last measured height by the ratio of
  the new estimate to the last one, and the estimate counts each line of code
  and each table row. A reply that loses most of its lines still starts the hold.
- **Frame trace.** `RUST_LOG=horizon::conversation_scroll=trace` writes one event
  for each frame (`scroll_trace.rs`): the offset, the heights, the follow state
  and the screen position of each visible message. An event identifies a message
  by its content hash and contains no text. The trace makes no text without this
  target.
- **Return to the last reply.** The **Jump to live** strip takes space
  below the text. Reserve at most 35 % of the message area, up to 36 points
  at normal text size. The button needs at least 16 points with a point of
  space on each side. Below 18 points, give the whole area to the messages
  so the control cannot cover a search result. Use the same height when
  measuring a page step. The button returns when there is room.
  Keep the requested text size when it fits. Otherwise use the largest
  half-point size of at least 11 points that leaves a pixel at the top
  and bottom. Scale the arrow and its spacing with the label. Only a
  visible button can receive a click.
  When the person scrolls down, use the bottom position
  of the view without the strip as the limit. Otherwise the text can
  move past its final position and move back when the strip goes away.
  Keep the smaller area for the text until the strip goes away. An
  upward step still stops the view from following new output.
  A taller panel can leave the scroll area at its limit with the strip
  still visible. In that case a downward step over the replies must
  resume following even if the offset cannot change. Resizing alone
  or scrolling inside a nested area must preserve the reading position.
- **One type and one pin.** `ScrollAnchor { block_id, within_px, within_fraction }`
  with `capture_anchor` and `restore_anchor` in
  `crates/horizon-ui/src/conversation_view/virtual_list/` handles every cause:
  a new revision, blocks added above (prepend), blocks removed above
  (eviction), a height change above the viewport (first measurement, picture
  header probe or failure, streaming growth, tool-run toggle), a layout-context
  change (width, zoom, font, or theme change identified solely by
  `LayoutInputs`, restored by `within_fraction`), and a viewport height change
  (composer focus growth per `CONV-51` and panel resize).
- **First measurement during a scroll.** A step up can put the top of
  the view inside a paragraph whose height is still an estimate. If a
  measured block is still visible, keep its position while measuring the
  earlier text. Otherwise the change in height can move text past the view.
  Use the first visible block if no measured block is visible or the view
  starts in the top padding or in the space for unloaded history. This rule
  applies only to the local measurement. It does not change a saved position,
  an explicit jump or the rule for following new output.
- **A page completes the first block.** A group of calls can start
  above the loaded window. Loading the rest changes the first line and
  therefore the block ID. Treating the partial block as an eviction would
  take the reader to the top of the new page. For an exact pixel anchor
  on that first block, keep the next block at its pixel if both are
  visible and the first surviving block has the next block's ID and
  content hash. Require older history above the previous window and an
  earlier start in the new document. If the next block changed too, use the
  content match of `surviving_anchor.rs`: the view keeps the nearest message
  that survives at its pixel and does not go to the top. Leave explicit jumps,
  reflow and tail following
  alone. Verify both outcomes in `anchor_tests::paged_history::joined_group`
  and [CV-96](../testing/procedures/conversation-view.md).
- **Same-frame convergence.** Before the `ScrollArea` paints,
  `premeasure::converge_visible_heights_before_paint` measures any unmeasured
  or embed-changed visible and overscan blocks off-screen in bounded passes
  (at most `MAX_PREMEASURE_PASSES = 4`) and resolves the active pin. The height
  estimate of a paragraph that is not measured comes from its byte length, the
  wrap width and the body size. The
  embed-height probe calls the same pure width helpers and `MAX_RENDER_DEPTH`
  cutoff in `blocks.rs` as the paint path (person bubble, quote inset, list
  marker columns for plain, task, and ordered items, and depth cutoff), so the
  probe sum matches the painted sum for every container kind. On a steady frame
  where all visible and overscan slots are already measured and no embed height
  changed, the pre-measure step returns at once with zero off-screen
  re-measures. If a visible or
  overscan block still changes height during paint, pass 0 records the exact
  height, restores the anchor, and calls `ctx.request_discard` once so the
  same frame settles before presentation.
- **Sub-pixel and long-transcript precision.** Slot prefix sums accumulate in
  `f64` (`recompute_offsets`) so a 24,000-line transcript at high zoom avoids
  `f32` accumulation drift. `viewport.rs` combines `scroll_pad_top`, the
  `ScrollArea` pixel-rounding residual, and `top_spacer` in `f64` into one top
  spacer allocation so painted block positions match the anchor to exact zero
  pixels.
- **Hooks for paged history.** `VirtualListState::scroll_to_block` (and
  `ConversationView::scroll_to_block`) accepts `(BlockId, BlockAlign)` and
  returns `ScrollToBlock::Scheduled` or `ScrollToBlock::NotLoaded` on the same
  pin without renumbering `BlockId`. `ConversationViewOutput::first_visible_block`
  reports the first visible `BlockId` for each frame.
- **Stated limits.** If the anchored block itself is evicted from the loaded
  document and no message near it survives, `restore_anchor` resets the view to
  the top (`0.0`, or the top of loaded content right below any unloaded top
  reserve). At the end of a conversation, the text moves down one time, with an
  eased move, when rows at the end go away and do not come back. If a redraw
  takes more than 0.2 seconds, the text can move down and up again. On a live
  width drag, `LayoutInputs` restores the anchor by `within_fraction` within
  the same block rather than clamping pixel offsets.

#### Keyboard navigation (`nav_keys`)

When the toolbar **Menu** is open, it owns the Escape tap that closes
it. This applies in both Conversation and Terminal. The canvas copies
input before the toolbar runs. Remove that tap from both copies and
consume repeats until release. Preserve other text, a preceding key
release and a second deliberate tap, even within one frame.

One pure ownership table in `crates/horizon-ui/src/conversation_view/nav_keys.rs`
routes `PageUp`, `PageDown`, `Home`, `End`, and their `Ctrl` (or `Cmd` on macOS)
variants in Conversation view:

- **Invariant.** Each navigation key has one owner per frame and writes zero
  bytes to the PTY in Conversation view (`CONV-65`). Terminal view keeps its
  existing key forwarding unchanged, and `StopGuard` keeps its `Escape` and
  `Ctrl+C` path unchanged.
- **Single-owner table.** `resolve_nav_key_owner` checks context in strict
  order: inactive panel, focused find field (`find_field_focused`), other
  focused widget (such as the toolbar search bar), open model picker, open
  permission or question card, and focused composer. When the composer or the
  find field holds focus, plain `Home` and `End` stay with that field to move
  its caret, while `PageUp`, `PageDown`, `Ctrl+PageUp`, `Ctrl+PageDown`,
  `Ctrl+Home`, and `Ctrl+End` scroll the conversation. When neither field is
  focused and no overlay or other widget owns focus, all eight navigation keys
  scroll the conversation. The Find editor runs before the list measures
  its viewport. Keep list navigation events out of that edit, then return
  them in order so the panel can apply its usual focus and scroll rules.
  Otherwise a jump can also move the caret or clear a selection, changing
  where the next character goes. `Cmd` on macOS works like `Ctrl` here.
  Leave plain `Home`, plain `End` and selection with `Shift` in the editor.
- **Find bar shortcuts.** `Ctrl+F` (`Cmd+F` on macOS, without `Shift` or `Alt`)
  opens or re-focuses the docked find bar in Conversation view and writes zero
  bytes to the PTY (it no longer forwards `0x06` to the agent program in
  Conversation view; Terminal view keeps forwarding `0x06`). While the find bar
  is open and no higher overlay (details drawer, Text size menu, why strip
  sheet, slash popup, or model picker) is open, the first `Escape` closes the
  find bar and writes zero bytes to the PTY, even when the composer has focus.
  In the find field, `Enter` and `Down` move to the next match, and
  `Shift+Enter` and `Up` move to the previous match, keeping keyboard focus in
  the find field.
- **Find in a short panel (`CONV-88`, `CONV-99`).** A draft and its
  picture tiles can leave a few points for a two-row search bar. Giving
  a clipped field focus makes the query invisible. Reserve the entire
  bar in the panel before fitting the draft. It takes 84 points below
  620 points of view width, otherwise 48. Allow one line for a result.
  Keep the existing order for folding the tray and shortening the field.
  If the minimum editor still cannot fit, let Find use its space.
  Keep the draft and files, with no editor, drop target or send button
  until the bar closes. Keep the current reading position unless the
  reader moves it or navigates to a match.
  A closed summary can use its 18-point line when an off-screen result
  would leave the viewport in a gap between messages. Show the activity
  line only when there is also room for a line of the transcript.
  Give an active question, approval or reply field its normal space
  first. If the remaining height cannot hold the full bar, close Find,
  release its focus and discard edits meant for the disappearing field.
  The user can reopen Find after enlarging the panel. This introduces
  no minimum panel height and changes no terminal dimensions.
- **New output while Find is open (`CONV-268`).** A new search goes to its first
  match. When a search has no match and later output has the word, Find marks
  the match and shows the count, but the view does not move. The person can have
  scrolled to other text, and only `Enter`, `Down` or a new search asks to go to
  a match. Verify with
  `new_output_with_the_first_match_keeps_the_reading_position`.
- **Find when a panel changes size (CONV-88).** A resize can wrap
  earlier messages or move the filters to a second row. The count can
  stay the same even when the highlighted words leave the visible area.
  Remember the fully visible match and the panel size for one frame.
  If a size change hides that same match, use up to three frames to
  bring it back into view. Resizing alone starts no count. Stop as soon
  as the match is visible, the reader scrolls or a jump begins. When
  the reader scrolls away, later resizes respect the reading position.
  A panel needs room for the highlighted text to show the whole match.
- **Find in divider labels (`CONV-118`).** The agent program can print a
  longer notice than the label that the reader keeps. Find uses the label
  in `BlockBody::Divider` so that each match has text to highlight.
  The worker and the view use the **Agent** scope for this text because
  the agent program supplies the notice. This rule applies only to Find.
  The divider stays out of the replies in the turn outline and the why strip.
  The view measures the full label before it places the divider. A long
  label can wrap in a narrow panel. Its matches must stay inside the
  divider when Find scrolls to them and when the panel width changes.
- **Find shows the whole match in a wide table (from the 2026-12 smoke
  round).** A table that is wider than the panel scrolls sideways. When Find
  goes to a match in a cell that is not fully in the visible part of the
  table, the table pans the smallest distance that puts the whole match in
  view with a margin of 3 em on each side (a smaller margin when the match is
  almost as wide as the visible part). A match that is fully in view does not
  pan the table. The pan is immediate, has no animation and does not move the
  conversation vertically. One mode value (`find::HorizontalReveal`) tells the
  highlight paint step how the scroll area of the text pans: `Nearest` for a
  table cell, `Center` for a code block (not changed), `None` for text that is
  not in a horizontal scroll area.
- **Anchor-only scrolling.** `dispatch_conversation_nav_actions` applies every
  move strictly through the unified scroll anchor (`scroll_by_page_anchor` for
  instant `PageUp` and `PageDown` by one viewport minus one body line of
  context via `page_scroll_step`, and `animate_to_history_top` /
  `animate_to_latest` via `scroll_anim.rs` for `Home`, `Ctrl+Home`, `End`, and
  `Ctrl+End`), with zero direct offset writes and zero steady-frame
  allocations.
- **Hook for paged history.** `Home` and `Ctrl+Home` call the single exposed
  function `crate::conversation_view::jump_to_history_top`, which starts the
  scroll animation to the first message of the history. It requests no page.
  The scroll position is the only trigger for a page (`CONV-92`).
- **Stated limit.** Plain `Home` and `End` belong to the composer whenever the
  composer holds keyboard focus.

#### Scroll animation (`scroll_anim`)

Long jumps in Conversation view use one bounded state machine in
`crates/horizon-ui/src/conversation_view/scroll_anim.rs` driven by
`virtual_list/scroll_state.rs` (`CONV-67`):

- **Curve and travel cap.** **Jump to live**, `End`, `Ctrl+End`, `Home`,
  `Ctrl+Home` and a sent message run a `190 ms` (`SCROLL_ANIM_DURATION_SECS`) cubic ease-out
  (`1 - (1 - t)^3`) animation that completes within `220 ms` with zero
  overshoot. Travel is capped at `1.5` viewports
  (`SCROLL_ANIM_MAX_TRAVEL_VIEWPORTS`): a jump longer than `1.5` viewports
  starts `1.5` viewports from the target so the motion always reads as arriving
  rather than a long ride. `PageUp` and `PageDown` stay instant so rapid
  repeated page presses remain responsive.
- **One anchor rule.** Every animation step moves the viewport strictly through
  `ScrollAnchor` (`pin_offset_via_anchor` -> `ScrollPin::Anchor`), and landing
  resolves through `apply_jump_to_latest(false)` or `scroll_to_loaded_top` /
  `scroll_to_block`. There is no second scroll path and no direct offset write.
  The animation start position also records a `ScrollAnchor` so off-screen
  height refinements or window evictions above the start point keep progress
  coherent.
- **Live target.** When animating to the live bottom (`ScrollAnimTarget::Bottom`),
  each frame recomputes the bottom target from the current document extent. If
  new streaming output arrives while the animation runs, the curve tracks the
  growing bottom and enables tail-follow when it lands. While animating toward
  the bottom, the **Jump to live** strip hides so viewport height does not jump
  at landing, and returns at once if the animation is cancelled.
- **Home goes to the first message.** `Home` and `Ctrl+Home` go to the first
  message of the whole history with one press (`CONV-269`), because a person who
  presses `Home` does not know which part is loaded. The animation is one state
  of the view, "going to the top" (`ScrollAnimTarget::HistoryTop`). It lands at
  the top of the reserved space. When older history is not loaded, the view
  waits there (`ScrollAnimState::WaitingForHistory`) and shows only the loading
  row. The scroll position asks for the next page, as for all other input. The
  last page ends the wait at the first message.
  - **What ends it.** A wheel movement, the scroll bar, a navigation key,
    **Jump to live** or a press on the messages ends the state at once.
  - **Where the view starts then (`CONV-271`).** The space above the oldest
    loaded message is empty. Thus each of these inputs starts from that message,
    as if the view was there during the wait. `cancel_scroll_animation` is the
    one path for this rule. If an input only ended the wait, the view would stay
    in the empty space, load all the pages and go to the first message.
    `ArrowUp` and `ArrowDown` do not scroll this view and do not end the wait.
  - **The scroll bar in the wait.** The thumb is at the top of the bar in the
    wait, but the text starts from the oldest loaded message. Thus this drag
    moves the text by the movement of the pointer, and it stops at the oldest
    loaded message. During the drag, the thumb can show a different place than
    the pointer. A press low on the bar goes to that place. The next drag is a
    usual drag. When a page arrives in the frame of the press, `egui` gives an
    offset at the top of the bar, and the top of the loaded text is then above
    the painted message. Thus the press uses the painted place, or the offset of
    `egui` when that is lower.
  - **Upward input in the wait.** An upward wheel movement can show a part of the
    empty space. The view then loads the next page, as for all other input.
  - **Why each page loads.** The first page alone is not enough. The reader
    removes the copied input field above a clear with the marked row below it,
    and a wrapped row can continue over a page boundary. The reader finds both
    only when it reads the pages in order, 512 lines at a time.
  - **Cost.** The reader works on its own thread and keeps a maximum of 16 older
    pages. In a release build, a history of 10,000 rows took 0.10 seconds and
    100,000 rows took 1.06 seconds. The longest frame was 1.6 ms for both, in
    a test without a display. The wait asks for no repaints of its own. A page
    that arrives paints one frame.
  - **When no page can arrive (`CONV-270`).** The wait also ends when a request
    of a local panel gives no page, and when the home of a mirror goes offline
    (`ConversationViewOptions::history_stalled`). The view then shows the oldest
    loaded message and **Scroll up for earlier messages**, because an empty area
    with a loading row for an unlimited time is not true. The oldest loaded
    message stops one top inset below the edge, so the row above it is visible.
    While this state continues, `Home` goes to the oldest loaded message. When
    the device loses its link to the hub, the view cannot load older pages. The
    wait ends in the same place, and no row shows until the link returns. A page
    that is only slow does not end the wait. The view reads the state from the page request and
    from the offline sign of the composer. It has no timer, because a time limit
    cannot tell a slow link from a failed page.
  - **Limits.** A mirror needs one round trip for each page. A view that cannot
    load older pages goes to the first loaded message. After a failed page, a
    local panel does not ask again until its text changes. A short loss of the
    home also ends the wait, and the person must press `Home` again. When the
    home is online but does not give the page, the mirror asks again and the view
    waits until the next input. When the home returns and the mirror restores
    its reading position, the text keeps its height (`CONV-307`).
  - **`PageUp` is different.** It moves one page and has no wait. On a mirror a
    quick series of presses can reach the top of the loaded text before the next
    page arrives, and those presses have no effect. In a test of 100 presses
    with a delay of 25, 50 and 150 ms in each direction, 1, 4 and 16 presses had
    no effect. A local panel lost none.
  - **Verification.** `conversation_view::history_top_tests` covers the wait, its
    end, and each input that ends it with the place where the text stops. Two of
    its tests press the bar in the frame in which a page arrives: a press on the
    thumb keeps the oldest loaded message at the top, and a press low on the bar
    goes to that place.
    `conversation_paging_matrix_tests::home_to_top`
    covers a local panel, a mirror and `End` during the wait. Its `wait_end` tests
    cover a failed page, an offline home, a slow link and Find during the wait.
    They also send `PageDown`, the wheel, a drag of the scroll bar, `ArrowDown`
    and `End` to a local panel and to a mirror. No frame after the input is empty, and a later page
    moves the text by a maximum of one point.
    `a_page_request_that_gives_no_page_asks_for_a_repaint` in `horizon-core`
    makes sure that a failed page paints the frame that ends the wait.
    `measure_home_in_long_histories` there prints the cost.
- **Immediate cancellation.** Any scrolling user input cancels an active
  animation within 1 frame: mouse wheel up or down, touchpad scroll, scrollbar
  thumb drag, scrollbar track click, or a navigation key. Upward wheel and
  touchpad input keep the follow-tail release rule (`CONV-19`). Non-scrolling
  inputs (`Shift+wheel`, `Ctrl+wheel`, horizontal swipe, and the coast of a
  wheel movement from before the jump) do not cancel the animation.
- **Coast of an earlier wheel movement (`CONV-266`).** After `End`, `Home`,
  **Jump to live** or a page key, the view ignores the wheel until the person
  makes a new wheel movement. macOS continues to send wheel events after the
  fingers leave the trackpad, and winit marks these events as momentum
  (`MouseWheelSource::Momentum`). They are not a new movement. Without this
  rule, a flick followed by `End` stops the animation. Limits: Linux does not
  mark momentum, so such an event there is a new movement. An automated test
  sends the marked events; a trackpad test needs a Mac. Verify with
  `momentum_of_a_flick_does_not_cancel_end`.
- **A sent message (`CONV-299`).** A person who sends a message waits for
  the reply, so a scroll up before the send must not hide it. When the
  message goes to the agent or to the home, the view moves to the live
  bottom and follows it. A view that already follows the end does not
  move. Only `ComposerAction::Submit` does this, after the panel accepts
  the message. A refused send, a stop, a model change and an answer in a
  card keep the reading position. Text that the person types as the answer
  to an open question is also a `Submit`, but it completes the card, so it
  does not move the view. The wheel and the scroll bar stop the move at
  once. A send with a pointer button down also moves the view to the end.
  The press then holds the text there (`CONV-260`), and the release shows
  the message and the reply. The panel accepts the message before its
  Enter goes out. If that Enter is cancelled, the view stays at the end.
  A mirrored message that goes with its Enter as one input (`SYNC-204`) is
  sent only when its result says so. The view then moves at the result: when
  the home delivered the message, or when its text goes out again as two
  inputs. A refused, not submitted or unknown message does not move it. The
  result can come seconds after the send. When the person scrolls or jumps in
  that time, also with search or a key, the result does not move the view.
  A move to the end or to the top also stops the return to a reading
  position after a width change, because that return would pull the view
  back.
- **First output after a quiet interval.** A reply can arrive just
  after the last poll and stay out of view for up to a second. When
  the next poll is at least 250 ms away, ask for a frame on the first
  unread event of each visible local conversation drawn in that frame.
  The next read clears the request. This covers an event queued during
  drawing as well as an event that arrives later. Leave the regular
  poll in place for other work. Hidden panels, mirrors and the Terminal
  view keep their own update rules.
- **Reduced motion and idle budget.** When reduced motion is active
  (`ui.style().animation_time <= 0.0`), the jump completes in the same frame
  with zero animation frames. While an animation runs it calls
  `ctx.request_repaint()`; once it lands or is cancelled the next frames
  request zero repaints.

#### Frames of an idle window (`CONV-36`, `CONV-39`)

- **Decision.** The regular poll of live panels can draw a frame in an idle
  window. It asks for a frame after 100 ms while output is recent. The time
  grows to one second after 30 seconds without output. The poll also finds
  work that has no wake of its own. A conversation at rest must not ask for
  more frames.
- **Comparison.** The limit of 0.5 ms applies to the time that 12 conversations
  add to the same window without panels. A comparison with the Terminal view
  gives a smaller number, because it leaves out the cost of the panels. Record
  it, but do not use it for the limit.
- **State on 2026-12-24.** Both rows stay `Not built`. The app draws the full
  window for each frame, so each frame draws each conversation in view, also
  after a pointer move over empty canvas.

**Verification.** `CV-50` and `CV-53`. The table gives the median of 300 frames
on commit `6667035d3`, in milliseconds. The build was a release build without
link-time optimization and without tracing, on a rented Linux machine with 16
virtual processors. The time covers the full app frame without tessellation
and raster.

| 12 panels of | No panel | Terminal view | Conversation view | More than no panel | More than Terminal |
|---|---|---|---|---|---|
| 390 by 220 points | 0.04 | 0.37 | 0.59 | 0.55 | 0.22 |
| 620 by 430 points | 0.04 | 0.37 | 0.77 | 0.74 | 0.40 |

Both sizes miss the limit. In 60 pointer frames the app drew 720 conversation
bodies, where the target is 0. A pointer frame took 0.01 ms more than an idle
frame. At rest the regular poll was the only cause of a frame.

#### Reading position through a restart (`reading_position`)

A person who scrolls up to read keeps that place when Horizon starts again and
the agent program of the panel ran on
([the panel holder](panel-holder.md)). Before this
rule, each start opened the panel at the live tail.

- **What the position is.** `horizon_core::ReadingPosition` names the message
  at the top of the view and the part of its height above the top of the view,
  in thousandths. It does not hold pixels: the width of the panel, the text
  size and the block ids can all be different after the restart.
- **How the message is named.** The line numbers of a terminal log can
  change when the program starts again. The position fingerprints the
  message and its predecessor. Two complete exchanges can also repeat.
  Save the fingerprints immediately before and after the pair when
  available. Skip the following block if it is the last one. A reply
  there can grow while the mirror is disconnected, so requiring that
  fingerprint could keep the reader waiting for unrelated older pages.
  Zero marks an omitted neighbour, also in older saved positions. Among
  messages with the same content, prefer a matching predecessor, then
  the most matching outer neighbours.
  If they still tie, use the newest copy. Identical surrounding text
  cannot establish which occurrence the reader saw.
- **What is saved.** The runtime state saves `reading_position` for a panel
  only while the view is off the live tail. The saved value holds up to
  four fingerprints and the offset. It holds no message text, and Horizon saves no
  draft text for this function. A scroll does not start a save: the position
  goes into the next save of the runtime state and into the save when Horizon
  closes. After a stop without that last save, the panel can open at an older
  position or at the live tail.
- **When Horizon restores it.** One time, on the first frame that shows the
  conversation of the kept agent program. The view puts the message at the top
  with the saved part above it, does not follow the tail, and shows
  **Jump to live** when its strip fits. The restore goes through the one anchor rule
  (`ScrollPin::Anchor`), so later height changes do not move the message.
- **When Horizon drops it.** The panel opens at the live tail, as before, in
  each of these cases: the agent program is new (the keep function is off, the
  agent stopped, or the session was resumed in a new program); the message is
  not in the shown part of the conversation (for example it is on an older
  page that is not loaded, or the agent cleared its screen); the panel is a
  mirror of a session on another home.
- **Cost.** The view gives its top message each frame. The panel calculates
  fingerprints only when the top message or the document revision changes; a
  scroll in one message changes only the offset. A fingerprint reads at most
  64 KiB of one message.

#### Paged history prefetch and scrollbar estimate (`scrollbar_estimate` and `conversation_paging`)

`crates/horizon-ui/src/conversation_view/scrollbar_estimate.rs` and
`crates/horizon-ui/src/app/panels/conversation_paging.rs` wire
`ConversationSource` paged history into the desktop Conversation view through
the single S3 scroll-anchor path (`CONV-69`):

- **Invariant.** One visibility rule (`visible_loaded_slot_range` in
  `virtual_list::scroll_state`) decides anchor existence and
  `visible_line_range`: whenever at least one loaded block is visible on screen
  (including when a short top reserve is visible at `scroll_offset_y = 0`), an
  anchor exists. When no loaded block is on screen, only a view that the wheel
  moved has an anchor (see the next rule). A
  page that arrives moves zero visible pixels (0.0 px screen-Y shift under
  `ScrollAnchor` whenever the post-page offset stays within scroll bounds), and
  the scrollbar thumb fraction changes by less than the measured bound (0.00000
  on uniform density; at most 0.021 on 24,000 lines with bimodal code-to-prose
  shifts and at most 0.075 on 6,000-line extreme density shifts).
- **A wheel movement past the tail (`CONV-301`).** In a high away panel, a short
  live tail can go out of view before the first older page arrives. The view then
  shows only the reserve. When the page joins, the measured height of its
  messages replaces a part of the estimated reserve. An offset that does not
  change is thus a different place in the text: the first step of the wheel
  landed 40 to 100 replies above the last reply. The first loaded message below
  the view is therefore the anchor (`anchor_below_view` in
  `virtual_list::slots`), and the view moves only by the distance of the wheel.
  Limits: the scroll bar shows a part of the whole history, so a place from the
  scroll bar keeps its offset. The top edge is the start of the history and keeps
  its offset too. A page key does not go into the reserve.
- **Live-tail isolation and composite key.** Local panels render
  `ConversationSource::history_view()` when older history is loaded and the live
  tail (`current()`) otherwise. Synced away mirror panels render the remote
  paged document (the live tail with prepended older pages fetched over
  `conversation-history-v1`) when older history is loaded. Composer cards,
  working state, `StopGuard`, and away-device live-tail publishing read
  `current()` only. Both `VirtualListState` and `PanelConversationImageCache`
  key document syncs on `(doc.revision, history_generation)` so older-page loads
  and releases always refresh slots and embeds even when `tail_revision` does
  not change.
- **Unloaded top reserve and status row.**
  `HistoryScrollbarEstimate` estimates unloaded height from loaded physical rows
  (`loaded_history_rows` and `unloaded_older_rows` from one atomic
  `PagingStatusSnapshot` on local panels or from the synced history extent on
  away panels), keys solely on `LayoutInputs` (`same_layout_context`),
  recalibrates on layout changes, uses smoothed density calibration
  (`CALIBRATION_SMOOTHING_ALPHA = 0.08`), and caps unloaded height at
  `MAX_UNLOADED_SPACER_HEIGHT = 4_000_000.0` so 24,000 rows at 4x zoom do not
  clip. A local panel whose loaded text is shorter than the view loads older
  pages by itself until the text fills the view, all rows are loaded, or the
  page limit applies (`conversation_paging.rs`, `has_room_above`). A view without
  a scroll range is always at the end, and the end was the condition that
  stopped the load, so a high panel showed a short reply below an empty area
  until the person scrolled. The visible text does not move: the pages come in
  above it. The pages stay while the tail alone is shorter than the view. Limits:
  an away panel waits for a scroll, because a request uses the network of the
  person (`CONV-138`). A reply that is longer than the parse window blocks older
  pages while it continues (`CONV-59`), but that reply fills the view. Verify
  with `conversation_jump_tests::short`; the boundary case there is a history
  that is shorter than the view. In the visible part of the top space,
  `viewport.rs` paints one static row,
  even when no message is in view. The reserve sets the position. It cannot
  tell whether the panel has requested a page. When paging is available,
  `top_status` selects `"Scroll up for earlier messages"` if there is another
  page and `"Loading earlier messages…"` while a request is pending. This
  includes the wait for a retry on a mirror. A request can finish between
  frames. A narrow column uses `"Scroll up"` or `"Loading…"` if the full
  text would be cut off. If the visible space is too low for the text,
  the view hides the row. The cached row never covers a block, animates,
  requests a page or requests a repaint. When no older history can load above the
  oldest loaded block and no request is pending, `viewport.rs` paints one
  cached plain static status row inside the top padding band with zero extra
  layout height and zero idle repaints. The end of the label can tell
  the reader whether the source lost messages. Keep the full wording
  on a narrow panel. Wrap the text and reduce its size only as needed
  to fit its band. At a body size of 14 points, the band is 18 points
  high. The space above the band (`top_label_above`) is the gap of a block, so
  the label does not touch the **Why** row. The 10 points below the band
  (`top_label_gap`) stay free, so the label does not touch the first message. The padding is the same with and
  without a label, so a label that appears does not move the text
  (`fitted_history_tests`). Base the fit on the full band so the
  text does not change size as it scrolls out of view. One pure function,
  `top_status::top_status`, selects the row from `has_more_above`,
  `loading_older` and the proof state `HistoryStart`:
  - `"Start of conversation"` shows only when the source proves that the
    first loaded line is the true start. A local panel has this proof while
    `ConversationSource::history_start_is_kept()` is `true`: the scrollback
    dropped no row, was never full and the terminal did not attach with
    a replay at the holder limit.
  - `"Earlier messages are no longer kept"` shows on a local panel after the
    scrollback dropped rows or became full. This state stays until the
    terminal restarts, also when the history becomes smaller again.
  - `"No earlier messages"` shows on an away panel. The home sends no fact
    that proves or disproves the true start: the first line of a stream epoch
    is the oldest row that the home kept when the epoch started, and rows can
    be dropped before that line.

  Clearing terminal scrollback can leave rows from the last screen at
  the start of the new history. On a local panel `HistoryRetention`
  checks the same history row at the same width, counting from the top.
  Normally this is the oldest row. If the first tail copy needs its
  entire row budget, keep its existing history anchor for the next
  check. This leaves the original first page intact. A match can
  reflect recycled rows with identical text. If the last screen
  now begins at the top, earlier rows have been lost.

  A full holder replay leaves the first row unverified even if the
  program kept repainting a single line and the scrollback is empty.
  Use **No earlier messages** until evidence of loss or another restart.

  A burst can restart the line count. Growing the panel can also
  bring history back onto the screen. Neither change alone proves
  loss. The check shares the tail copy's lock and row budget. If a
  width change or a large screen leaves the first row unverified, use
  `"No earlier messages"` until a restart or evidence of loss.

  After loss, keep every surviving message. When the loaded page reaches
  the physical beginning, show the divider **Screen cleared** in the
  existing gap only if the previous screen matches the new prefix by
  row identity and content, and the first new nonblank line starts a
  separate block. Count wrapped rows as one logical line. A new tail
  must have reached the view after the clear. Recheck rows still on
  the editable screen. Width reflow, eviction or an incomplete match
  removes the evidence for the divider. This mark
  adds no height, text to Find, block ID or session boundary. It dims no
  message, and the mirrored document is unchanged.

  Wheel input over the top reserve
  stays inside the conversation panel and never chains to the canvas, and
  scrollbar track clicks and thumb drags keep egui's standard behavior,
  with one exception (`CONV-267`). While the person holds the scroll bar and
  does not move the pointer, the text does not move. egui calculates the offset
  from the pointer and the total height in each frame of a drag, so a page that
  arrives or a new height estimate moved the text under a still pointer. The view
  keeps the offset that it painted and ignores the offset of egui for that
  frame. Above the loaded messages there is no text to keep, so there the thumb
  stays below the pointer. A press on the track and a movement of the pointer
  scroll as before. Limit: the first movement after the total height changed
  uses the new height, so that step can be larger than the movement of the
  pointer. Verify with the tests in
  `conversation_paging_matrix_tests/held_thumb.rs`.
- **The held scroll bar decides (`CONV-315`).** While the person holds the scroll
  bar, only the bar moves the text. Two other causes wait or end:
  - The **Jump to live** strip keeps the state that it had at the press. The view
    opens or closes it after the release. The strip changes the length of the
    bar, and egui gives an offset for the place of the pointer on the bar. When
    the strip closed at the end of a drag, the next movement of one point moved
    the text up by some pages, and the view did not follow the live end.
  - The rest of an earlier wheel movement ends at the press, as for a jump
    (`CONV-266`). Without this rule, a wheel step up directly before a drag to
    the end stopped the follow state.

  `held_scroll_bar` in `frame.rs` is the one place that says if the bar is held.
  It uses the same condition as egui, so the frame of the release is a part of
  the drag. Limits: while the bar is held at the live end, the space of the strip
  stays empty below the last message. After a drag up from the live end, the button
  shows only after the release. Wheel events during a drag do not scroll. The
  activity row below the text also changes the length of the bar. If that row
  opens or closes during a drag, the next movement uses the new length, and the
  text can move by some pages. Verify with
  `conversation_view/history_top_tests/held_bar.rs`. The normal case is a drag
  past the end that then follows a new message. The boundary cases are a sideways
  movement at the end, a release in the frame of a movement, a slow drag back up
  and a drag up from the live end.
  `sync_away_a_wheel_step_up_before_a_drag_to_the_end_does_not_leave_the_end`
  covers a mirror.
- **Wheel input when a conversation fills the window.** Keep the wheel
  motion with the panel that received it. A wheel step can still move the
  view for several frames after a person presses **F11**. Use the same
  panel ID and wheel calculation on the board and in full screen. Discard
  the remaining motion when the panel changes. A finger still on a trackpad
  belongs to the first panel until the gesture ends or a new one starts.
  On return to the board, accept a new wheel step under the pointer
  without waiting for a pause. This rule applies to Conversation and
  its loading state. Other views keep their input rules.
- **Short trackpad swipes.** A panel can receive an entire swipe between
  two frames. On a normal lift, keep the movement from the start and
  moves of that contact. Deliver it once, even if a second contact is
  cancelled in the same frame. Cancellation still discards that second
  contact's pending movement. Leave zoom, canvas panning and wheel
  smoothing without a touch start unchanged.
- **Single scroll-position trigger, page window, and width-reflow restore.**
  Every scroll input (scrollbar drag, mouse wheel, `Home`, `Ctrl+Home`, and
  `PageUp`) flows through one trigger path (`should_prefetch_older` ->
  `ConversationViewOutput::request_older_history` ->
  `drive_conversation_paging_post_show`), decided from the scroll position
  (`PREFETCH_OLDER_VIEWPORTS = 2.5` viewports from the top of loaded content)
  and never from the input kind. Requests are guarded once per
  `(tail_revision, history_generation, target)` so there is no loop at the top.
  A scroll back to the live bottom releases older pages when the live tail
  fills the view (`CONV-138`).
  If a scroll loads more than `MAX_LOADED_HISTORY_PAGES` (`16`), the view
  keeps the pages near the visible range. The view reloads the other
  pages when the person scrolls back.
- **Reading after a local width change.** The top block and the fraction
  of its height above the view form one `ReadingTarget`. When the PTY
  changes width, the same block can have a different height. The view
  uses the saved fraction only if the coordinates and the block ID still
  match. Line breaks can change.
  If the page is absent, `conversation_paging` keeps the target for at
  most `MAX_REFLOW_RESTORE_STEPS = 64` steps of `request_page_containing`.
  A different block at that line starts at the top. A scroll by the
  person or a return to the bottom cancels the restore. If the coordinates
  change, `jump_to_latest()` shows the newest messages.
- **Away retry rule.** On an away panel, a history request that the home
  answers with `Unavailable` or `StaleEpoch`, or does not answer in time, stays
  alive in `SyncSubscriber`. The time is 15 seconds. It starts again with each
  part of the page and is longer on a slow link
  ([Device Sync decision 41](device-sync.md#41-a-slow-older-page-keeps-its-request-sync-199)).
  The subscriber sends it again by itself after a backoff of 1 second that doubles to at most 30 seconds, and the
  panel shows `"Loading earlier messages…"` during that time. The view sends
  zero requests and zero repaint requests while it waits, and a temporary
  cause never ends the paging. A reconnect, a new stream epoch, a fallback and
  a return to the live bottom end the retry; a new full document of the same
  epoch makes it due at once.
- **Away restart rule.** A home restart or a burst of output that the home
  cannot follow starts a new stream epoch. The receiver drops its older
  pages. Block ids can change. The first document can be short while the
  agent prints the transcript again.

  Above the live bottom, a connected mirror keeps the reading position
  (`ReadingPosition`) of the message at the top. It keeps fingerprints of
  that message, its predecessor and their outer neighbours, and the
  fraction of the message above the top. An older page can supply missing
  neighbours without changing the live tail. The mirror records them when
  the history generation changes, even if the same message stays at the
  top. While the block, live revision and history generation stay the
  same, only the offset changes. At the live bottom there is no position
  to restore.

  A network break can leave the subscriber with more text than the
  terminal mirror. To keep the current paragraph on screen, use the exact
  document the view painted in this board session. This is the live tail,
  or the tail with its loaded older pages. Without the tail, each short
  break builds the conversation again from the mirrored terminal. That
  text can differ from the text of the home, and the terminal shows when it
  gives no conversation. Keep only a weak reference so
  the view cannot extend the life of a released document. A new
  connection or a change to the document ends this use. The normal restore
  then applies. See [the sync decision](device-sync.md).

  A dead link can accept the connection of a retry and then give no answer
  (`CONV-302`). This retry is part of the same break, so the kept document
  stays. Without this rule, the panel went to the end of the conversation
  after the first retry. When the view is above the loaded text, the row
  `"Scroll up for earlier messages"` stays there, because an empty panel
  looks like a lost conversation. The view asks for the older page after the
  return, without input. Limit: the row cannot load a page during the break.

  The kept conversation can look live. Thus the panel shows the sign
  `Home offline. Check the connection.` for the whole break. A narrow
  panel shows a shorter form. The sign is in the title area and does not
  move the text. The sign and the refusal of input use the same condition.
  Thus the sign also shows when the hub stays connected and only the home
  of this panel is offline.
  A card stays at its place during the break, but it takes no key and no
  click. The field below it does not take the keyboard focus.
  The composer sends no answer, Stop or model choice, and it does not keep
  one for later: the screen of the agent can be different when the link
  returns. The draft stays editable. A model choice from an older paint gets
  the usual refusal. After the return, the card takes an answer if the home
  still shows the same question. An answer from the time before this device
  saw the break is a normal input, and the outbox sends it after the return.
  Input in the Terminal view keeps its replay after a break.

  The mirror terminal supplies the process state for the draft, as in
  the fallback view. The local reader may never have started while the
  home supplied documents. A retained page cannot authorize input to
  the agent. Keep local draft actions so a paste or a drop reaches the
  file handler and the reader can remove a ready attachment. If a new
  file cannot reach the home, the upload error explains why the tile
  left the draft.
  Keep the text. Reconnecting never submits the draft.

  At a new epoch, the view searches each new document once for the saved
  message. Output during a disconnect can add many pages after that
  message. Thus the old distance from the end cannot bound the search.
  The view requests one older page at a time while the home reports
  `has_more_above`. A partial match in the loaded pages can belong to
  a newer copy. Wait for the saved neighbours while there are more pages.
  If a disconnect stopped prefetch at the first loaded message, the
  missing predecessor gives no evidence against a match. Keep checking
  its known neighbours even when the last page arrives. At the start
  of history a zero predecessor lets the first block break a tie.
  When the home reports the start of history, try the best available
  match again, even if the last page added no blocks. The agent can
  still print a missing message later.

  The end of history applies to the line that the view asked about.
  If the live tail has moved forward since then, the empty answer
  leaves the extent of the new tail in force. This lets the view load
  messages between the old and new lines.

  New output or the 16-page limit can leave a gap between the loaded
  pages and the live tail. The view records the lines it searched without
  a match up to the live end. If this range covers the gap, the view
  keeps its pages and continues toward older messages. A new search
  from the live end on each update could prevent the view from reaching
  older messages.

  While the agent prints its transcript again, the live tail can start or
  end exactly at the saved message. A saved neighbour is then not loaded,
  and the view cannot tell the message from a copy. Do not record that
  line as searched. If you do, a gap that opens there looks searched, and
  the view goes past the message to the start of the history. The next
  contiguous part holds the neighbours and decides the line. A line that
  a complete search decided stays decided, also when a later tail starts
  there. Thus a streaming home does not start the search again on each
  update, and the search for a message that is gone ends (`CONV-304`).

  A match in the live tail clears this range. New output can move that
  message into the gap before an older page holds it. If the gap can
  contain the message, the view releases the pages and searches the gap
  from the new tail. This also applies if the tail skipped lines between
  two updates.

  A brief disconnect of the last reader can leave the home terminal
  unchanged. When the home verifies the same source, generation and
  coordinates, the next full revision keeps the loaded text pages in the
  same epoch. The reader stays on the message throughout this refresh.
  The [home checks](device-sync.md) determine when this is possible.

  Until the message arrives, the view shows the new live tail.
  The same line number can now refer to a different message.
  If the new stream has no match, the view releases the old position.
  This also applies if a match leaves the live tail.
  The view checks for a match after it draws each new document.
  The next frame shows the result.

  If the first document has a match, the view keeps the message in view.
  If Find has a query, this change does not move the view to the live tail.
  The next wheel event takes precedence over the return to live output.

  When the message arrives, the view puts it at the height where the person
  saw it (`CONV-307`). `SeenPlace` holds that height in memory: the part of the
  message above the top edge, or the distance from the edge down to the message.
  The saved reading position has only thousandths of the message height, and
  zero for each place in the gap above a message. The text then moved by up to
  that gap at each return. The part is not rounded, because a thousandth of a
  long message can be more than one line.
  Another width or text size changes the heights. The part then gives the same
  relative place. The distance is not more than the free space at the top of
  the view. The first loaded message has all of this space above it. After the
  return, an older page can put the end of another message there. The restore
  examines the place of its own message, so it ends in this state also. The view
  does not send the place to the home and does not save it.
  The first message on a page can already be at the top at the wrong height.
  If the difference is more than half a point, apply the place once for that
  document.
  A short document can limit the movement. Use the resulting position
  on the next frame if the same message stays at the top.
  The restore ends when a retained older page holds the message because
  new output cannot remove it from that page. A scroll or a jump by the
  person also ends the restore. A new epoch keeps the same target.
  The 90-second limit bounds the search in each epoch if the message
  never returns (`CONV-111`).

  When the connection fails and the painted document cannot stay, the
  panel reads the text again from its terminal mirror, or shows that
  mirror. This can move the view. Only a scroll by the person during the interruption
  clears the reading position. When the mirrored document returns in the
  same epoch, the view restores the message once. An interruption in the
  same epoch does not extend the time limit. The frame that completes a
  restore records the position. A cached document can finish a restore
  just before the home sends a new epoch.

  A prompt can open and close between frames. The receiver discards
  older pages at fallback. The next full document can have the same
  stream epoch. For a position in an older page, keep the identity of
  the last full document. Start the same restore if a newer full
  document in that epoch starts after the saved line and the home
  still has earlier messages. A lower revision, a page that still
  holds the line or a scroll by the person prevents this restore.

  A live update can replace the document while the mirror draws a frame.
  The frame still shows the mirror. The view counts the frame, but does
  not record a position from the older document against the new revision.
  This keeps a live update from interrupting `PageUp` (`CONV-92`).
- **Short history (`CONV-138`).** Many blank rows can put the first
  message outside the live tail. If the reply and the history row both
  fit, a local or away panel waits for an upward scroll over the messages.
  A wheel or trackpad gesture that moves a code block sideways stays in
  that block. The view requests one page and waits for it. A jump to
  live ends the wait for the first page.

  At the live bottom, the view releases the older pages to save memory.
  In a tall panel, the live tail can be shorter than the view. A release
  then removes text that the person can see and leaves an empty area.
  Local and away panels use one condition: keep the loaded pages while
  older text is in view, or while the tail alone has room above it. It
  does not matter if more history remains above the loaded pages. This
  rule only keeps pages. At the live bottom, an away panel still asks for
  no page by itself. On an away panel, the pages must join the tail.

  If a new document arrives during the frame, check its height in the
  next frame. New output that makes the tail fill the view releases the
  pages. Find can still keep the page.
- **A jump to live above a short tail (`CONV-311`).** A jump to live and a
  scroll back to the end give the same picture. The jump keeps the loaded
  pages by the condition of `CONV-138`. Before this rule, the jump released
  them on an away panel. The view was then almost empty, and the person had
  to scroll up to see text that was already loaded.

  The view does not ask for a page to fill the empty area at the live
  bottom. Such a request costs traffic in each panel with a short tail,
  and `CONV-138` permits no request without a scroll.

  The rule does not change the limits on memory and traffic. The limit of
  `MAX_LOADED_HISTORY_PAGES` applies. A panel that is off the screen has no
  subscription and no open request, and the limits on its kept state are
  the same.

  Limits: more loaded pages than `MAX_LOADED_HISTORY_PAGES` leave a gap
  above the tail. A jump then releases all pages, because the older text
  does not join the tail. The tail shows alone, and one scroll up loads a
  page. If no older page is loaded, there is no text to keep. A jump then
  cancels the request for the first page.
  After a restart of the home at the live end, a short tail also shows alone
  with **Scroll up for earlier messages**, the same as at a first connection.
  The next scroll up loads a page.
- **A navigation ends a return (`CONV-316`).** After a home restart or an
  interruption, the view returns to the message that the person read
  (`CONV-111`). If the person moves the view during the return, the return
  ends, and the view stays where the person put it. The last input of the person
  decides. The scrolls of the program do not end a return. Before this rule, a
  movement without animation, or from the live end itself, did not end the
  return. The view then went back to the old message.

  Such a movement does not show as a scroll or as an animation in the frame.
  Thus the code that reads the input records it with `note_navigation`. There
  are four such places:

  - The Conversation keys (**Page Up**, **Page Down**, **Home**, **End**) and
    **Find**: `conversation_body.rs`.
  - **Jump to live**: `conversation_view/frame.rs`.
  - The link to a message in the session why strip: `conversation_why.rs`.
  - A message that went out: `show_sent_message` in the composer.

  The wheel, the scroll bar and a click in the turn outline need no record.
  They show as a scroll or as an animation in the same frame.

  The functions that move the view must not make the record. The return uses
  `follow_new_tail` and `restore_seen_place`, and a return that records its own
  scroll ends itself. `remote_restore` consumes the record once in each frame,
  before a return can start. An old navigation thus cannot end a later return. If a
  return starts in the frame of the navigation, the navigation ends it too.
  A navigation to the live end also deletes the saved reading position, because
  there is no message to return to. While a jump to the live end runs, the view
  saves no reading position. If it saved the messages that the jump passes, and
  the link went before the jump ended, no later frame would delete the position.
  The view would then go back to such a message when the home is back. The
  scroll bar has no animation. It puts the view at the live end in the frame of
  the input, and that frame saves no position.

  After another navigation, the new place becomes the reading position at once,
  also if the page of the old message is not loaded. A second restart then
  returns to the new place. A local view returns to no message, so it deletes
  the record in each frame.

  A message that goes out as one input has its result later than the Send.
  `end_one_input_message` moves the view to the live end on a delivery, if the
  view was not at the live end at the Send or if a return was active then
  (`is_returning`). The view can show the live end and still go back to its
  message, so its position alone does not decide. The delivery can come before
  the page of the message or after the return. The scroll of the return does not
  cancel the movement to the live end, but a scroll of the person after the Send
  does. If the message did not go out, or if its result is not known, the return
  continues. If the message goes out in two inputs, the return ends when the
  text goes out.

  Limits: if a **Find** target is in a page that is not loaded, the rule gives
  no guarantee. **Home** and a click in the turn outline also run as an
  animation. If the link goes during this animation, the saved position is a
  message that the movement passed, and the view returns to that message.
  **Page Up**, **Page Down**, a **Find** match and the link in the session why
  strip have no animation, so they do not have this limit. A click in the text
  is not a navigation, and a selection that the person drags past the edge does
  not end the return.
- **Away hole rule.** The home moves the start of its live tail forward while
  the agent writes, and the page limit can drop the older page next to the
  tail. Then some lines are in no loaded part. The away receiver keeps the
  older pages and puts one divider, `"Some messages are not loaded here"`,
  between the older pages and the tail, so the two parts never join silently.
  A return to the live bottom releases the older pages and removes the
  divider, also when the tail is short. The next scroll up loads the history
  from the tail again.
- **Home page rule.** The home answers a history request with the page that
  ends directly below the requested line. When its history source has a gap
  at that line, the home loads the page for that line first. It does not
  answer from an older loaded range below the gap, and it does not end the
  history there. Thus `"No earlier messages"` shows on an away panel only
  when no kept line is above the loaded lines.
- **Stated limits.** An away panel connected to a home or hub without
  `conversation-history-v1` keeps the live tail with zero history requests.
  An away panel cannot fill a marked hole in place.
  Unloaded height is an estimate calibrated from loaded rows, and the top
  status rows are plain and static.

#### Session why strip (`why_strip` and `conversation_why.rs`)

When `features.conversation_why_strip` (default `true`) is enabled in
Conversation view, an agent panel shows one 34-point fixed row flush below the
panel title bar whenever the session summary (`WhySummary`) is non-empty.

- **Summary source from the earlier pull request.** Local panels read
  `ConversationSource::why_summary`, which `ConversationWorker` derives off the
  UI thread with `horizon_conversation::why::derive_why_summary` (see
  `crates/horizon-conversation/src/why.rs` for the derivation, sanitisation,
  and bound rules, checked in `CV-66`). Remote synced panels call the same
  module through `app/panels/conversation_why.rs` and cache `Arc<WhySummary>`
  on `WhyStripState` keyed by
  `(node_id, remote_panel_id, stream_epoch, doc.revision, agent_active)`
  without a change to `ConversationDocument` or sync wire messages.
- **A long turn does not remove the summary (`why/memory.rs`,
  `why_summaries.rs`, `CONV-291`).** The reader parses the last 2,000 lines of
  a terminal. When the agent works on one message for longer than that, the
  message and the `plan:` line leave the reader input. The strip then went away
  while the agent worked, and a later `1 done` line made a lane without steps.
  So the worker keeps a `WhyMemory` for each panel. It joins the kept messages
  and lanes with each new document. It does not parse more lines, because the
  cost of each read must not grow with the length of the turn.
  - The memory holds at most 9 messages (`WHY_MAX_ASKS`) and 4 lanes, with the
    same text limits as the summary. The worker removes it with the panel.
  - The memory belongs to one line stream of one agent program. A terminal
    reset or another agent program starts an empty memory. Lines that went past
    between two reads can hold the start of another session, so they also start
    an empty memory.
  - The reader of the model name already finds the start of a session. It now
    also gives the line of that start: a start banner, a start of the agent
    below a shell prompt, `/clear` or a resume notice. The summary ends at that
    line, also for rows that are still in the reader input: a clear can have
    no marked row, and Claude Code then draws only its banner. The document
    itself still shows the older rows.
  - Claude Code draws its banner again when it compacts a session. The notice
    of the compaction then shows that the session goes on, and the memory
    stays.
  - A person can cancel `/resume`. Claude Code and Codex draw their banner when
    a session starts again, so for these two the banner is the start and the
    command row is not. For the other programs, the command row is the start.
  - Limits: the first read of an already long turn has no earlier messages, and
    a new width of the terminal starts an empty memory. A program without a
    start banner starts a new session without a sign when the shell prompt does
    not end with `$ `. Its older messages can then stay until 9 newer messages
    replace them. A mirrored panel makes the strip from its own document, which
    can hold less than the document of the home. It does not know the start
    banner, so it can show a message of an older session until the next message.
    `CONV-314` gives the strip of a mirrored panel whose document has no
    message.
  - Verification: `why::memory::tests` (rules and limits),
    `conversation::tests::why_long_turn` (a terminal with 2,400 lines of tool
    calls, a new session, `/clear`, `/resume`, a terminal restart and a
    compaction) and
    `CV-291`.
- **An away panel takes the summary of the home in a long turn
  (`app/panels/conversation_why.rs`, `CONV-314`).** The home sends only the
  tail of the conversation. In a long turn the message of the person is above
  that tail. The strip of the away panel then went away in the middle of the
  turn, although the home still had the message in its catalog (`SYNC-169`).
  - **Rule.** When the document of an away panel has no message of the person,
    the strip shows the value of the catalog. `summary_from_agent_why` makes a
    `WhySummary` from it, and `RemoteMirrorState` keeps that summary. The
    document wins when it has a message, because it is newer and has the lines
    of its messages. There is no new wire field and no second memory on the
    away device.
  - The strip reads the tail first. It reads the loaded older pages only when
    the tail has no message, and the catalog only when the pages have none.
    Thus a reply that streams does not make the strip read all the pages again
    while the tail has a message. A page joins without a new revision, so the
    cache of the summary also has the first block in its key. When a hole is
    between the pages and the tail, the strip does not read the pages, because
    the newest message can be in the hole.
  - The strip reads the pages only when the catalog has a value. Otherwise the
    strip is not there before the page joins. A page that added it would move
    the text by the 34 points of the strip while the person reads (`CONV-170`).
  - A tail with no older rows above it is the start of a session. The value of
    the catalog can then be from the session before `/clear` or before a new
    agent, so the strip does not show it.
  - A `/clear` can leave the old rows in the terminal. The document then has the
    divider **Conversation cleared**, and the home says that older rows are
    above it (`SYNC-206`). The older rows are not a reason to show the value of
    the catalog here, because the agent does not see them.
    When a long reply moves the divider out of the tail, a page that joins the
    tail can have it. When the tail or such a page has this divider and no
    message after it, the strip does not show the value of the catalog. The
    divider **Conversation compacted** does not end the session, so the strip
    stays. The result is in the cache of the summary, so the strip does not
    look for the divider in each frame.
  - The rule is also for a held document during a break of the link. The strip
    has a height of 34 points. If it went away at the break, the question card
    below it would move two times (`CONV-111`).
  - A message from the catalog has no line in the document. Its block number is
    in no document, so the sheet has no **Go to the message** for it, and a
    click on its rows does nothing. A message has the link when it is in the
    document that the view paints. This includes the loaded older pages, also
    in a local panel.
  - Limits: the catalog has at most two messages. An open question is not in
    the catalog, so the strip shows the plan and not the question, and the
    question card shows the question. The value can be 10 seconds old. A new
    message that leaves the tail in that time shows only after the next value.
    A home that restarts into a long tail can show its old value for that time.
    The same is true for a new session that has older rows above its tail and
    no divider in its document: a new start of an agent, or a clear without the
    marked row of Horizon. Only the home sees the
    banner. It is also true when the divider has left the tail and no loaded
    page has it. During a break of the link, the old value stays until the next
    value arrives after the break.
    Output that is too fast for the reads of the home removes the value from
    the catalog (the limit of `CONV-306`). The strip then goes away until the
    next message or `plan:` line.
  - Verification: `sync_away_why_strip_stays_when_the_message_leaves_the_tail_of_a_long_turn`
    (the strip, and a new message that wins),
    `sync_away_why_strip_keeps_its_text_and_place_when_a_page_joins_and_leaves`
    (each frame of the join, the link, and the release of the page),
    `sync_away_the_first_page_joins_directly_above_a_tail_that_the_wheel_moved_out_of_view`
    (a home that names no message),
    `sync_away_why_strip_does_not_go_back_to_a_message_above_a_gap`,
    `local_why_sheet_goes_to_a_message_in_a_loaded_older_page`,
    `remote_summary_cache_reuses_arc_until_revision_or_epoch_changes`
    (the order of the tail and the pages),
    `sync_away_why_sheet_of_a_long_turn_has_no_link_and_a_click_does_nothing`,
    `sync_away_why_strip_does_not_show_an_old_message_in_a_new_session`,
    `sync_away_why_strip_does_not_show_an_old_message_after_a_clear_in_a_long_terminal`
    (with the link and during a break),
    `sync_away_why_strip_does_not_show_an_old_message_when_only_a_page_has_the_clear`,
    `sync_away_why_strip_stays_when_the_agent_compacts_its_session_in_a_long_turn`,
    `remote_summary_is_empty_after_a_clear_and_unknown_after_a_compaction`,
    `sync_away_question_card_keeps_its_place_through_a_break_in_a_long_turn`
    (each frame of a break of the link and of a home that goes offline),
    `a_wire_message_without_a_request_or_a_lane_state_gives_no_summary_or_no_lane`
    and `CV-314`.
- **A home without a window keeps the summary while an agent writes much
  (`grid_copy.rs`, `app/sync/agent_why.rs`, `CONV-306`).** One read copies at
  most 100,000 cells below the terminal lock, so a wide panel gives few rows
  for each read. A window reads a visible panel many times each second. A home
  without a window read each panel one time in 10 seconds (`SYNC-169`). When
  more rows went past than one read can copy, the next read had a gap, and the
  rule of `CONV-291` started an empty memory. The value then left the catalog
  for the rest of the turn.
  - **Rule.** The home examines an agent panel each 250 ms when its last read is
    at least one second old. It reads the panel before the 10 seconds are over
    when the rows since its last read fill a third of the history rows of one
    read.
  - The check copies nothing and adds no counter. It looks for the newest
    history row of the last read among the newest rows of the terminal. No
    existing counter gives the number of rows: the length of the history stops
    at its limit, and the content generation counts events.
  - A row is the same row only when its storage address and its text are the
    same. This is also the rule of the read. A full history gives the storage of
    its oldest row to the newest row, so the address alone is no proof. The same
    storage with the same text is possible only after as many rows as the
    history and the screen hold, at least 24,000 for an agent panel. The check
    then sees no output, and the read after 10 seconds corrects that. That read
    has the same limit: it can take the new row for the old one and not see the
    gap.
  - A new width, a shorter history and a clear hide the last row. Each asks for
    one read, because that read takes the new width, length and row. A redrawn
    footer and the alternate screen add no history rows, so they ask for none.
  - **Lock.** The check never waits for the terminal lock, because it runs on
    the thread that paints in a home with a window. A busy lock counts as due:
    output runs at this moment, and one skipped check can lose the value at
    5120 px. Only a read waits for the lock.
  - Why a third: a rate just below the limit has at most two thirds at the next
    check, so a late check still finds the last read. With half, the next check
    can come when all rows are full. One test with half lost the value of a
    panel of 5120 px at 60 rows each second.
  - One second is the shortest time between two reads of one panel. A home
    starts at most one read each 250 ms, thus at most 4 each second. One frame
    has at most one read, because a read copies the rows on the thread that
    paints: about 1 ms for each read, and four reads in one frame took up to
    6 ms with 20 panels of 5120 px. The longest measured read took 2.7 ms, with
    20 panels of 1000 px at 400 rows each second. The panel with the oldest
    read goes first. Thus panels with much output share the reads, and a quiet
    panel gets its turn. The check of the panels each 250 ms never wakes the
    home: it is part of a catalog plan.
  - A panel with less output, and an idle panel, keep the 10 seconds. The cell
    limit of one read and the rule for a gap do not change.
  - **Limit.** The history rows of one read are 100,000 divided by the columns
    (at most 2,048 rows), minus the rows of the screen, minus 2. More rows than
    that between two reads are too fast, also in one burst. In a panel of 30
    rows, that is 121 rows at 651 columns (5120 px), and 781 at 123 columns
    (1000 px). The time between two reads can be up to about 1.2 seconds, so the
    safe rate is lower. Measured with one panel and 60 seconds of steady output:

    | Panel | Kept in each run | Not in each run | Lost in each run |
    |---|---|---|---|
    | 5120 px, 651 columns | 90 rows/s | 110 rows/s | 130 rows/s |
    | 1000 px, 123 columns | 600 rows/s | 700 rows/s | 850 rows/s |
    | 420 px, 49 columns | 1,700 rows/s | | 2,200 rows/s |

    While the conversation view is on, a panel of 420 px can have a terminal of
    120 columns. Then its limit is the limit of a panel of 1000 px. A higher
    panel has a lower limit. With more than 4 panels that need a read each
    second, each panel waits longer. Eight panels of 5120 px keep the value at
    40 rows each second and lose it at 60. After a loss, the value comes back
    with the next message or `plan:` line.
  - Verification: `rows_near_the_budget_of_one_read_are_seen_at_every_width_and_at_the_scrollback_limit`,
    `a_redrawn_screen_and_the_alternate_screen_are_not_passed_rows`,
    `a_reused_row_address_with_other_text_is_not_the_row_of_the_last_read`,
    `a_reused_row_address_with_the_same_text_looks_like_the_row_of_the_last_read`,
    `a_resize_and_a_clear_ask_for_one_read`,
    `a_busy_terminal_lock_asks_for_a_read_at_once`,
    `a_redrawn_footer_and_the_alternate_screen_start_no_early_read_and_a_clear_or_a_resize_starts_one`,
    `the_catalog_keeps_the_why_of_a_wide_panel_when_60_rows_pass_in_each_second`,
    `panels_with_much_output_share_the_requests_of_a_home_and_an_idle_panel_keeps_its_turn`
    and `CV-306`.
- **Attached file paths are not part of an ask (`why/attachments.rs`,
  `CONV-145`).** A person often attaches a picture before the question. The
  composer puts the upload path before the message, and the path can fill the
  one-line summary before the question starts. So the derivation removes the
  leading attachment paths (the same rule that makes the picture cards of the
  message) and each quoted path that names a file. The words of the person
  stay. A message with only attached paths is not an ask. The removed paths do
  not use the ask limit. A bare path in a sentence, a quoted value that is not a
  file path and a quoted path inside a word stay.
- **A collapsed tool row of Claude Code is a tool call in each frame
  (`reader/claude/collapsed_row.rs`, `CONV-146`).** While a collapsed tool
  group works, Claude Code shows a summary row such as
  `Calling <server>… (ctrl+o to expand)`, and the marker glyph of the row
  blinks. The reader made the row reply text while the glyph showed, because
  the row is not a `Name(argument)` tool call. It made the same row a tool call
  in the blank frame of the glyph after a reply, and reply text again after a
  tool result. Thus the block changed its kind and its height while the agent
  worked, and the content below it moved up and down. The reader now makes the
  row a tool call in each frame. The block id is the line of the row, so the
  completed row keeps the block. The words alone are not proof, because a reply
  can contain them. With the marker glyph, the row must have the cell styles of
  the program: a muted marker glyph, or a muted key hint at the end of the row.
  Without the glyph, the rule of the completed collapsed row applies. The
  limit: a reply row that starts with a tool verb, ends with the key hint and
  has one of these styles is read as a tool call.
- **A picture from a tool call stays in place while the agent works
  (`document/mod.rs`, `CONV-184`).** Two things made such a picture come and
  go. First, while a tool group works, Claude Code shows the file of the
  moment below the summary row (`Reading 2 files…`), and removes that line
  after a moment. The reader made a picture from the line. The document now
  makes no picture from a tool group whose verb says that it still works. The
  line stays in the result text of the call. This rule must know the summary
  row in each frame of its blinking marker. Below a tool result, the reader did
  not know the row in the blank frame. The line with the file then became a
  part of the call above, and the picture came and went with the marker. The
  reader now takes a row with an indent of two spaces and a muted key hint as
  the row of the group (`reader/claude/collapsed_row.rs`). A row of a result
  has a deeper indent and stays in the result. Second, the block with the
  pictures of a tool run had the line of the last call of the run as its id.
  Each new call changed the id, and a client loaded the picture again. The id
  is now the line of the call that names the first picture. If that call opens
  the run, the id is the line after it. The limit: a completed group
  (`Read 2 files`) names no file, so a picture that Claude Code only reads in a
  collapsed group does not show. A picture in a result, in an expanded call or
  from a file that the agent sends shows as before.
- **A completion notice can hold a command of any usual length
  (`reader/program_notices.rs`, `CONV-185`).** When a background command ends,
  Claude Code writes the full command in the notice, as one block of rows. The
  reader stopped after five rows. A longer notice then showed as a reply of the
  agent. The reader also stopped at the first row with an outcome, so the end of
  a wrapped outcome, for example `code 0)`, went into the text. The reader now
  reads all rows of the block, and then takes the last closing quote that has
  an outcome after it. The limits: a notice with a colored marker has at most
  256 rows. A notice without cell styles has at most five rows, because only
  its words tell it from a reply. A command can also start with a word that is
  too long for the first row, for example a long path. Claude Code then writes
  only `Background command` on the first row, and the quote and the command
  start on the next row. The reader looked for the quote on the first row, so
  the full command showed as a reply. It now looks for the name and the quote in
  the joined rows. This applies only to a row with cell styles and a colored
  marker. While only the name is on the screen, the notice is not complete, and
  the incremental reader reads it again.
- **The wait for background work is not text of the agent
  (`reader/claude/notice_span.rs`, `CONV-108`).** When a turn ends while
  background work still runs, Claude Code writes
  `✻ Waiting for 1 background agent to finish` in the place of the time summary.
  The row has no duration, so the reader did not know it as a summary and added
  it to the reply. The row is now a program notice span, and it stays in
  Terminal. It does not become a status: the agent accepts a new message, and the
  turn has no time to show. The limits: the row must be fully muted, start at
  column 0 and contain the word `background` on its first row. A row with an
  ellipsis stays the live status of a turn.
- **The paint of the marker decides the kind of a Claude Code row
  (`reader/claude/tool_paint.rs`, `CONV-149`).** The marker of a reply has the
  color of reply text. The marker of a tool is muted while the tool waits or
  runs, and it blinks. In the blank frame the program paints a muted space in
  the first or the second column. A continuation row of a reply starts with unpainted spaces.
  The reader used the words of the row and the block above it. Thus one row
  changed between a tool call, reply text and a preview row while the agent
  worked, and the content below it moved. The reader now puts the marker back
  into a blank frame when the paint and the form of a tool label prove it. A
  row with a tool marker and only bold words, for example `● Updated plan`, is
  a tool call without an argument. A muted collapsed row below a tool result is
  its own tool call, because the rows of a result have a deeper indent. Before
  the first word of a reply arrives, the program shows the marker alone. That
  marker adds no block and does not go into the message above it. The limit:
  text without cell styles gives no proof, so the rules for the words apply.
- **The text `name(...)` alone does not make a tool call
  (`reader/claude/marker.rs`, `reader/claude/blank_marker.rs`, `CONV-230` to
  `CONV-232`).** Reply text and code have the same form as a tool row. The
  reader used only that form. Thus a reply that starts with `build_order()`
  became a tool call and lost its next rows, an example such as `Text("Hello")`
  cut a reply into parts, and a command lost each row below a row that ends
  with `)`. Three rules correct this.
  - The paint of a `● name(...)` row decides between a tool and a reply. A tool
    has a muted or colored marker, and a reply has a marker in the reply color.
    Only for a marker without a color, a bold name before a bracket that is not
    bold proves a tool. The words of the name are not part of this rule, so a
    tool that Horizon does not know stays a tool. A row without paint, for
    example restored text, is a reply only when more text follows the end of the
    call, the name is not a known tool or an `mcp__` name, and no result is below
    it. The history pass, the body and the interrupt marker use this one
    decision.
  - An indented `Name(...)` row is a tool when a result is below it. In rows with
    paint, the blank frame of a marker already has its own proof (`CONV-149`).
    Thus a row without that proof and without a result is a code example. In
    rows without paint, a known name is the only other proof.
  - The program puts each next row of an argument six columns in, and the text of
    a result five columns in. A row with an indent of six or more columns opens
    a closed call again, and the `)` above it becomes a part of the argument.

  The limits: in rows without paint, a tool with an unknown name, no result and
  text after its bracket is read as a reply. A reply that is only `name(...)`, or that starts with the name of a
  known tool and a bracket, is read as a tool.
- **A wrapped argument touches its call
  (`reader/claude/call_rows.rs`, `reader/claude/tool_paint.rs`, `CONV-318`).**
  Claude Code puts each line of a command six columns in, and it keeps the empty
  lines of the command. It puts the wrapped rows of other arguments only two
  columns in, for example for an MCP tool or a search. The reader accepted only
  the indent of six columns below a row that ends with `)`. Thus an argument with
  such a row in the middle lost its last rows. The text of a reply has an indent
  of two columns too, so the indent alone is no proof. The reader now continues
  an argument at two columns when two conditions are true: the paint proves the
  call, and no empty row is between the call and the row. A row with an indent of
  three to five columns is not a part of the argument. The rest of an erased box
  can be there, directly below the call. In all recordings, the wrapped rows go to
  the result without an empty row. An empty row ends only this rule. A row with an
  indent of six columns below it is still a part of the command. This rule comes before the recovery of a reply with a
  hidden marker. Thus a call that waits for a permission keeps its argument too.

  The color of the marker now decides before the bold name. A reply can start
  with a bold name and a bracket, and the reader showed that reply as a tool
  call. The marker of a reply has the reply color in each theme of the program,
  and no recorded tool has it. The bold name decides only when the marker has no
  color.

  The limits: rows without paint keep the rule of six columns. Where the program
  breaks a long word at the end of a row, the argument has a space.
- **The label of an MCP call is a tool only with the marker of a tool
  (`reader/claude/marker.rs`, `CONV-317`).** In the expanded view, Claude Code
  writes `● demo - list_trails (MCP)(region: "north")` for a tool of an MCP
  server. This label has spaces, and the reader accepted only a name without
  spaces. Thus the call became reply text, and its result had no name. The
  reader now accepts a label with ` - ` before ` (MCP)(`. The name of the call is
  the text up to `(MCP)`, and the argument is the text in the bracket. The label
  consists of usual words, and a reply can have the same words, also in bold.
  Thus the marker alone decides: the program gives a tool a muted or colored
  marker, or the blank frame of that marker, and it gives a reply the reply
  color. The history pass, the body and the interrupt marker use this one
  decision.

  The limits: a label without a tool marker, for example restored text without
  paint, is not a call by this rule. When a long title of a tool continues on the
  next row, the call shows only the first row of the title.
- **The time above a message is not conversation text
  (`reader/claude/history/time_row.rs`, `CONV-319`).** In the detailed
  transcript, Claude Code writes the time and the model directly above each text
  message, for example `04:20 AM claude-opus-5-6`. The row is at the right edge.
  The reader joined it to the message of the person or to the tool result above
  it. The history pass now clears the row before it looks for turns. Four signs
  together prove the row: each word is muted, the indent is twelve or more
  columns, the row has only a time and one word, and the first row of a message
  is directly below it. A command can print the same muted words, and a reply can
  contain them, thus no sign is sufficient alone. The indent does not depend on
  the width of the window, because an old row keeps its indent after a resize.
  The row is only cleared, so the position of each other row stays.

  The limits: the row stays text without cell styles, and in a panel that has
  fewer than about 37 columns, where its indent is less than twelve. All
  recordings have the time with `AM` or `PM`, also with a Norwegian, a British and
  a German locale. A different format stays text. Tool output that has all four
  signs loses that row.
- **The full text of a thinking is not conversation text
  (`reader/claude/history/thinking.rs`, `CONV-321`).** In its normal mode, Claude
  Code writes one collapsed row for a thinking, and Conversation does not show
  that row. In the detailed transcript and with the verbose option, Claude Code
  writes the full text. The reader joined it to the message of the person, to the
  reply or to the tool result above it. Now Conversation does not show the full
  text either, the same as the collapsed row. Terminal shows it. The history pass
  clears the thinking before it looks for turns, so the position of each other
  row stays. A thinking starts with a muted `∴` and a space at column 0, below a
  blank row. Its text can have code, links and its own paint, thus only the marker
  needs the muted color. It ends at the next row that is not blank and is not in
  the text column. All markers of a message, a call, a prompt, a form and a status
  are at column 0. It also ends at a result row, because Claude Code writes the
  result of a call that it refused directly below the thinking, without a call
  row. Thus a thinking never hides an approval, a question or an error.

  The limits: the text stays without cell styles. When the terminal no longer has
  the marker row, the rows of the oldest thinking stay. When a thinking has a row
  that looks like a result, the rows from there stay. A page seam in a thinking is
  not a limit, because a page starts at the start of a block.
- **The footer of the detailed transcript is not conversation text
  (`reader/claude/input_box.rs`, `CONV-321`).** Claude Code draws a rule and one
  row, `Showing detailed transcript`, in place of the input box. The reader joined
  them to the last message, and the completed status above them was lost. The tail
  trim now removes them as it removes an input box. The row is the footer only
  when it is muted, is directly below a rule that starts at column 0 and is at
  the end of the screen. `working` or `dialog waiting` can come first, with a
  color. In a panel with fewer than about 32 columns, Claude Code cuts the words
  and the row stays.
- **An activity row does not need its key hint
  (`reader/claude/activity_row.rs`, `CONV-159`).** Claude Code writes
  `(ctrl+o to expand)` at the end of an activity row in some sessions and omits
  it in others. The reader used that text to find the row. Without it, the row
  became a part of the prompt or the reply above it. The paint now finds the
  row: muted text, bold numbers and an empty row above it. The reader then adds
  the key hint to its own copy of the text, so all later rules see one form.
  The same pass joins an activity row that wraps on a narrow panel. The limit:
  no recording with styles shows a row without the key hint. The reader expects
  the same paint in both forms. Text without cell styles gives no proof, so
  such a row stays text.
- **The thinking at the start of an activity row is not a part of the tool row
  (`reader/claude/activity_row.rs`, `CONV-325`).** When Claude Code thinks and
  calls tools in one group, it writes one row for both, for example
  `Thought for 5s, read 1 file, called demo (ctrl+o to expand)`. The row does not
  start with a tool verb, so the reader joined it to the message of the person or
  to the reply above it. While the group worked, the marker blinked: in one frame
  the row was a reply, in the next frame it was a part of the message of the
  person. The pass of `CONV-159` now removes the thinking from its own copy of the
  text and joins the rows of a wrapped row. The rules for a tool row then do the
  rest, so the message, the **WHY** row, the notices, the copied text and a page
  of older history have the same result. The check for a stopped turn
  (`reader/interrupt.rs`) reads the terminal rows itself. It uses the same pass on
  the rows above the stop.

  The paint is the proof, because a person or an agent can write the same words.
  A finished row is muted. The ANSI themes do not mute its bold numbers, so a bold
  number or a bold duration is also permitted. While the group works, the text has
  the color of a reply. Then only the marker is the proof: it is muted, and in the
  blank frame it is a painted space with the muted color. The marker of a reply is
  not muted. The name of a server can start a wrapped row with a capital letter.
  Such a row is joined only when the key hint comes at its end.

  The consequences: the time of this thinking is not in Conversation. Terminal
  shows it. The argument has all text after the first verb, thus a count of failed
  calls and `did not run 1 other call` are complete in the open row and in the
  copied text. A row that starts with `did not run` has the name `Did not run`. A
  number must follow these words, because other text can also start with them.

  The limit: a closed row shows only the first word of the call. Thus it does not
  show `· 1 failed`, the same as a row without a thinking. It also does not show
  `did not run 1 call` when another part is first, as in
  `read 1 file, did not run 1 call`. The person opens the row to see them. The
  name of a tool row is not in the copied text, the same for each tool. Thus the
  copy of `Did not run 1 call` is `1 call`. A name that the panel breaks in a word
  has a space at the break. The other limits are in the contract row.
- **The row of a thinking without a call is in no block
  (`reader/claude/activity_row.rs`, `CONV-326`).** Claude Code writes
  `Thinking for 5s… (ctrl+o to expand)` while it thinks, and then
  `Thought for 5s (ctrl+o to expand)`. The rule for a thinking row
  (`is_claude_collapsed_thinking_line`) finds a row only when all its text is
  muted. Two rows did not agree with it. The ANSI themes do not mute the bold
  duration of a finished row, so the row became a part of the message of the
  person. The text of a row that works has the color of a reply, so the row was a
  reply in one frame of the blinking marker and a part of the message in the next.

  The pass of `CONV-325` knows the two paints and the wrap of such a row. It now
  makes this row an empty row in its own copy of the text. Thus the rows above and
  below it keep their place, and a tool row directly below it has the empty row
  that it needs. The key hint is necessary, because the row has no call that
  proves it. The proof by the paint is the same as for `CONV-325`: a reply and a
  message of the person with the same words stay text.

  The consequence: while Claude Code only thinks, Conversation shows the live
  status row and no other row. Terminal shows the time of the thinking.
- **The rest of an answered plan form is not conversation text
  (`reader/claude/answered_form.rs`, `CONV-183`).** Claude Code erases an
  answered plan form only on the screen. When the plan is longer than the
  panel, its first rows are already in the scrollback and stay there. The row
  of the answer follows them directly. The reader joined these rows to the
  message or to the tool row above them. It now removes them before it looks
  for turns. It finds the form by its solid rule in the first column, the two
  heading rows `Ready to code?` and `Here is Claude's plan:`, and the dashed
  rule in the first column. Claude Code indents the text of a message, a reply
  and a tool result, so that text cannot start such a form. The form ends at a
  row that starts in the first column or at the result row of the answer. A
  form without an end stays, and `stable_before_line` is not above its first
  row, because an answer can still come. The limits: a page or a scrollback
  that starts below the heading of the form gives no proof, so these rows stay
  text. The heading is the English text of Claude Code 2.1.357.
- **The rest of an answered command or file form is not conversation text
  (`reader/claude/answered_form.rs`, `CONV-342`).** A form for a command, a new
  file or an edit also leaves its first rows in the scrollback when it is longer
  than the panel. This occurs also when Claude Code refuses the command without
  the person. The form of an agent or a workflow can stand below a reply that is
  not related to it, so the reader showed the command as text of that reply.
  - **The proof is the drawing, not the words.** The reader needs a solid rule in
    the first column, a bold heading in the color of the rule directly below it,
    and a dashed rule in the first column at most 12 rows below. Each row of the
    command or the file has a marked cell in the second column: a dim cell, or
    the red or green background of a changed line. The first row without this
    cell ends the form. A reply has no such cell, and the band of a message of
    the person is gray.
  - **Text that occurs two times shows one time.** Below the rest of the form,
    Claude Code draws the end of the conversation again. When the rows directly
    above the form are equal to the rows directly below it, the reader removes
    the copy above. The copy below has the result of the call. The search has a
    limit of 300 rows, which is more than the rows of a screen.
  - **A form without an answer stays.** The reader removes a form only when a row
    of the conversation follows it. Until then, and until 300 rows follow the
    form, `stable_before_line` stays above the rows that can occur again.
  - **Limits.** Text without cell styles gives no proof. A page or a scrollback
    that starts below the heading gives no proof. The arguments of an MCP tool
    have no marked cell. When the form is only a few rows longer than the panel,
    the dashed rule is not in the scrollback. In the last two cases rows of the
    form stay text.
- **The path of the plan file is not conversation text
  (`reader/claude/plan_file_line.rs`, `CONV-193`).** In plan mode, Claude Code
  draws a rule and the row `Planning: <path>` above the tabs of a question form.
  The card of the question starts below this row. The reader joined the row to
  the message or to the reply above the form. When the form is taller than the
  panel, the row also goes to the scrollback and stays there after the answer.
  The reader now removes the label and the rows of the wrapped path before it
  looks for turns, so one rule covers both cases. The proof is a solid rule in
  the first column, the label directly below it with an indent of two, and
  muted text in all cells of the row. The path ends at `.md` or at the first
  row that is empty or is not muted. A person can thus write `Planning:` at the
  start of a row, because the text of a message is not muted and has no rule in
  the first column. The limits: text without cell styles gives no proof. A page
  or a scrollback that starts below the rule gives no proof. In these cases the
  rows stay text. The label is the English text of Claude Code 2.1.358.
- **The style of a row tells the text of Codex and Agy from a menu or a tool
  row (`CONV-240` to `CONV-243`).** The words of a row are not enough proof,
  because a person or an agent can write the same words. The reader removed
  such text or put it in a wrong block. It now uses the cell styles of the
  program, in the same way as for a prompt of Codex that starts with `1. `.
  - **A prompt of Agy (`CONV-240`).** Agy draws a sent prompt in bold. The
    cursor of its menus has the same `> ` mark and is not bold. A bold row that
    starts with `> ` is thus a prompt, also when a numbered list follows the
    mark. The reader does not compare the color, because a theme can change it.
  - **A list above a key hint (`CONV-241`).** The reader removes an answered
    menu above later text. In a view with cell styles, the proof is a cursor on
    an option. A sentence below a list, such as `Then press Enter to confirm.`,
    is not a proof. Codex and Agy draw a cursor in each menu.
  - **A warning of Codex (`CONV-242`).** Codex writes a notice, such as a usage
    limit, as a bold row that starts with `⚠ ` in the first column. This row
    ends the tool call above it and is agent text with its wrapped rows. Codex
    indents the output of a tool, so an indented `⚠ ` row stays in the result.
    The answer to a permission request (`✗ Request denied for codex to run ...`
    or `✔ You approved codex to run ...`) follows the same rule. Its proof is a
    mark with a color in the first column. In a closed tool group, nobody could
    see that a command was refused.
  - **A reply that starts with `Called` or `Calling` (`CONV-243`).** Codex
    draws the verb of a tool header in bold. A row with cell styles and a verb
    that is not bold is a reply.

  The limits: a view without cell styles gives no proof and keeps the result
  that it had. A `⚠ ` row that is not bold stays in the result above it. A
  Codex reply that quotes a list with a cursor mark (`› 1. `) still reads as a
  menu.
- **A Codex tool call has its name, its picture and its indent (`CONV-350` to
  `CONV-353`).** Claude Code shows the name of a tool and the path of a picture
  in the header of the call. Codex can put them in other places. The reader
  brought such a call to the person without them.
  - **A long call to an MCP tool (`CONV-350`).** When the call does not fit, the
    header is only `• Called`, and the call is below it: a `  └ ` row and rows
    with eight spaces. The reader joins these rows. The call ends at a `)` that
    is not dim, because Codex draws the arguments dim and its own `)` normal. A
    `)` in the arguments is thus not the end. The rows with four spaces are the
    result, also when an empty row is between them and the call. If the rows are
    not a call, the header keeps the name `Called`. In
    the arguments, a row that ends in a word follows `CONV-155`.
  - **A picture that Codex viewed (`CONV-351`).** The row
    `• Viewed image pier.png` shows only the name. The folder is in the link of
    the name. The reader makes a tool call with the path from the link. The
    proof is a bold label and a dim name, because a reply has no dim text. A
    link to another computer gives no path and no card, because a file with the
    same name in the folder of the panel is a different file. When the name does
    not fit on the row of the label, it is on the row below, and only its link
    proves it. The path is one path and not a command, so no sign in it has a
    meaning. The path is a guess, so `CONV-194` decides if a card shows.
  - **A picture path on two result rows (`CONV-352`).** Codex breaks a long JSON
    result after a slash or a hyphen, also in a path. The second part looked
    like a path in the folder of the panel. The search for pictures now joins
    the rows when the first row ends in an open double quote with an absolute
    path. A quote directly after a word closes a text, so it opens no path. The
    search reads at most four rows for one path. The shown result does not
    change. A path without quotes has no proof: a list of folders has the same
    form.
  - **The first row of a result (`CONV-353`).** Codex writes `└` and one space.
    Claude Code writes `⎿` and two spaces. The reader removed two spaces for
    both, so the first row of a Codex result was one column to the left.
- **The row of an earlier answer is not the heading of an open Codex menu
  (`CONV-330`).** Codex keeps a row in the history after each answer, such as
  `✔ You approved codex to run ls this time` or `✗ You did not approve codex to
  run ls`. An open menu can stand directly below this row, for example after a
  change of the terminal height. The row has the word `approve`, so the reader
  took it as the heading. The heading then did not agree with the menu on the
  live screen, and `CONV-130` gave no controls. The search for the start of a
  Codex menu now stops at a row that has `✔ ` or `✗ ` in the first column, as
  it does at `• `. Codex starts each row of an open menu, also a row of the
  command, with two spaces or with the cursor `› `. A mark in the command, in the
  reason or in an option is thus never in the first column. If Codex did draw one
  there, the menu would lose its heading and the reader would give no request.
  It would not give a wrong one. The checks of `CONV-130` do not change. The
  limit: an indented row above the menu that has the word `approve`, such as the
  second row of a long earlier answer, can still read as the heading. The
  terminal then gives no controls.
- **A picture from a tool call shows only when its file is found
  (`embeds.rs`, `CONV-194`).** Horizon finds a picture path in the text of a
  command. The command can run on another computer
  (`ssh host 'ls /out/pad.png'`) or name a file that is not there. The card
  then said that the picture is not available, and the person could do nothing
  about it. More rules for the text of commands cannot remove this fault,
  because only the file answers the question. `AssetRef` now carries the mark
  that the path is a guess (`is_guess`). The home publishes a guess only when
  the picture worker found the file and gave its dimensions, so the away
  devices need no change. The publisher keeps the worker document with all
  guesses (`source_doc`), and the picture comes with the next stamp revision
  after the file appears. The desktop view gives a guess no space until the
  header of the file gave its size, and it asks for the file as before. The
  publisher thread still reads no file. A picture in the text of a message, an
  attached file and a sent file are a statement of the person or the agent, so
  they keep the failed card. The limit: an older history page has no guesses.
  The home gave no picture bytes for such a picture before this rule, so its
  card always failed there.
  A painter without a picture cache (`UnavailableEmbedPainter` and
  `PlaceholderEmbedPainter`) follows the same rule. The list gives a guess no
  height, so a painter that draws a card for it moves all text below by the
  height of the card when the row comes into view, and moves it back when the
  row leaves. The window then also paints frames without a stop. An away device
  uses such a painter when it reads the conversation from the mirrored
  terminal.
- **The report of a finished agent is an event on the wire
  (`reader/claude/agent_report.rs`, `document/agent_report.rs`, `CONV-195`).**
  When a teammate agent of Claude Code ends, the program writes the row
  `Teammate @name finished` and the start of the report below it. A client
  could not separate these rows from a reply without a rule for English words.
  The home now sends each report as one tool event: `name = "Agent report"`,
  the agent as `argument` and the text of the report in `preview`. The preview
  is empty when the program shows no text. The wire format does not change.
  The desktop does not change. In the document, the report stays the agent text
  of before, outside the tool folds, and find, copy and the summary read it.
  Its first span has a mark without a visible effect. The sync protocol crate
  changes a marked block to the event, and an away desktop makes the same agent
  text of the event again. The mark itself is not on the wire.
  The colors are the proof that the program wrote the rows. The bullet has an
  accent color, the name is bold with its own color, all other words have the
  default style, and each row of the text is muted. A row can also be wrapped
  in the middle of a long name. If one part is different, there is no mark.
  Claude Code 2.1.353 to 2.1.358 has two renderers, and they paint the space
  after the name differently. One moves the cursor over the space, so the space
  has the default style. The other writes the space in the bold name. The reader
  and the document accept both forms, because a rule for one form only shows the
  reports of the other form as replies. They accept only spaces at the end of
  the name. A name with a space in it is not the name of an agent. The event has
  the name without the space, and the desktop text keeps the space where the
  program wrote it.
  An agent that failed or was interrupted gets no mark, so that a client cannot
  fold it away.
  The layout pass reads two muted rows below each other as code. The rows of an
  ended agent are thus not a part of its search for code (`CONV-310`), also when
  the agent failed or was interrupted. The accent bullet and the styled name
  start these rows. The first row with another style or a blank row ends them.
  The limits: the program shows only the start of a report, at most about 200
  characters, and the event holds no more than that. A report with a second
  paragraph, a list or a picture in its block stays text. An away desktop
  shows the rows of a report as one paragraph, because the event has no row
  breaks. An older client shows the event as a tool call. The words are the
  English text of Claude Code 2.1.358. A later version can paint the row in a
  third form, and its reports are then text again. No synthetic row can show
  this, so the procedure `CV-196` has a step with the real program.
- **Text below a lane line starts its own row (`reader/wrap.rs`, `CONV-196`).**
  Without a prompt band, the width of the terminal is not known, and the reader
  joins a short row to the row above with a space. Below a lane line, the text
  for the person then became a part of the status line, and a client that hides
  the status line hid the text too. For a row below a lane line, the widest row
  of the window is now sufficient proof that the terminal did not wrap it. The
  rule is only for a lane line, because a wrong break in other text divides a
  sentence. A row that starts with `|` stays in the lane line. The limit: when
  the lane line is the widest row or ends near the edge, the rows are joined as
  before.
- **The row before a dialog is status (`reader/claude/waiting_row.rs`,
  `CONV-149`).** Before a dialog opens, a muted row such as
  `Waiting for permission…` replaces the live status row for some frames. The
  reader made it the last paragraph of the reply. It is now the live status.
  The row must be directly above the top rule of the input field, with a blank
  row above it, a muted style in all cells and an ellipsis at its end. The same
  words in reply color stay reply text.
- **Flush row, overlay sheet, and cached layout.**
  `app/panels/conversation_why.rs` (called from `show_conversation_body`)
  allocates the strip row above the scrolled list while leaving
  `body_rect.height()` untouched for composer sizing (`CONV-51`) and letting
  `VirtualListState` keep its scroll anchor unchanged. Both
  `dispatch_conversation_nav_actions` and `ConversationView::show` receive the
  same post-strip `list_rect` in the same frame so `PageUp` and `PageDown` step
  by the visible list viewport minus one body line. Clicking or pressing
  `Enter` or `Space` on the focused strip opens an elevated overlay sheet (at
  most 60 % of body height, scrolling inside when longer) over the top of the
  list without pushing it. The quote box spans the full text column width with
  elevated panel fill mixed with 10 % accent, a 1-point border mixed with 28 %
  accent, radius 9, and padding 10 x 13. Jump links call
  `ConversationView::scroll_to_block` only; entries whose block is not loaded
  show no link style and do nothing. Strip and sheet galleys cache by summary
  revision, width, zoom, theme, and font atlas epoch so hover and idle frames
  do zero text layout and request zero repaints.
- **Closed strip in a short panel (`CONV-66`, `CONV-99`).** The quote uses
  a 13-point font. Allow 18 points for a line with accents and descenders.
  If the strip has less space, use only the necessary part of the spare
  bottom margin of the composer. Keep the planned field, tray and action
  row. The open sheet, **Find**, cards and recovery banner keep their space.
  If the margin is insufficient, the strip can still be shorter than a line.
  Click **WHY** to read the complete quote.
- **Sheet in a short panel (`CONV-103`).** The composer can use all the
  space for the transcript. The sheet uses the panel body to set its height.
  It starts below the fixed strip and ends at or above the bottom of the
  body. The 60 % limit in `CONV-66` still applies. The panel draws the sheet
  after the transcript and the composer. Only the sheet gets clicks and
  wheel input in the area that it covers. If the space below the sheet
  cannot hold the action row and its margins, hide the rest of the composer.
  This prevents a click just outside the sheet from operating the exposed
  edge of **Send**. The up arrow stays outside the scroll area.
  The composer keeps its draft and gets keyboard
  focus when the sheet closes in the active panel. A request to open
  **Find** gives focus to **Find**.
- **Plan, ticks, and live state (`why_strip/plan.rs`, `CONV-72`).** When
  `WhySummary::lane` is present, the closed strip adds plan progress ticks
  (`16 x 5` pt segments, radius `2.5`, gap `3`, scaled by zoom, capped at
  `110` pt with segment width at least `6` pt), a mono `<done> of <steps>`
  count, the sentence-case semibold state word (`Working`, `Needs you`,
  `Waiting`, `Parked`, `Done`) in the shared `theme::lane_state_word_color_for`
  color that the quiet lane row uses, and single-line elided `now_text()`.
  A live permission prompt shows `Asked you` and keeps ticks and count; a stale
  lane (`fresh == false`) hides the state word and keeps ticks and count. Fresh
  `needs_you` uses the accent left edge; fresh `working` or an active agent uses
  the green left edge. `split_lane_middle_widths` beside `split_middle_widths`
  keeps at least 40 % of the middle width for the quote and drops right items in
  strict order: text, count, state word, ticks. The open sheet adds a `PLAN`
  section with `"from the agent"`, an optional right-aligned elided title,
  19 pt step circles (`1.5` pt ring; two-line vector green check mark for done),
  wrapped semibold step text, optional notes, a 10 % accent active-step row with
  a mono `working` or `waiting` pill, and a `1` pt `NOW` box when fresh. From
  `700` pt content width, the sheet uses two columns (Why and Earlier on the
  left, Plan on the right, ratio `1 : 1.15`, gap `30` pt); below `700` pt, it
  stacks one column in order Why, Plan, Earlier. Plan rows are plain display
  text (not links and not focus stops), share the same sheet scroll area, cache
  all galleys in `build_strip_layout` and `build_sheet_layout`, and request zero
  idle repaints.
- **Goal row replacement and unchanged PTY geometry (`CONV-86`).** One helper
  (`HorizonApp::prepare_panel_goal_and_why` in `app/panels/conversation_why.rs`)
  decides each frame whether the why strip takes the place of the 26-point
  panel `Goal` row. Both the canvas panel renderer (`app/panels.rs`) and the
  fullscreen panel renderer (`app/panels/body.rs`) call it once before painting
  the `Goal` row and pass the resolved summary and conversation document down
  to `show_conversation_body` and `show_why_strip_row`. The `Goal` row hides if
  and only if the panel is in Conversation view,
  `features.conversation_why_strip` is on, and the resolved summary is
  non-empty (both local panels and synced away mirror panels resolve in the
  same frame). When hidden, the Conversation body starts `insets.goal_height`
  higher so the strip sits flush below the title bar and the message list gains
  26 points, while `pty_body_size` stays equal to the original body size so PTY
  rows, PTY columns, and sync fit geometry do not change across summary arrival
  or view switches. In Terminal view, with `features.conversation_why_strip`
  off, or when the summary is empty, the panel draws the `Goal` row unchanged.
- **`STARTED WITH` section (`why_strip/started_with.rs`,
  `horizon_conversation::started_with`, `CONV-86`).** When the sheet opens,
  Horizon passes `AgentBrief::goal` (from `HorizonApp::panel_brief_by_parts`,
  covering local attention briefs and synced briefs of away mirror panels) as a
  borrowed string and sanitises and bounds it through `sanitize_started_with`
  only when the text changes. One pure zero-allocation function
  (`started_with_place`) decides where the goal appears: `Hidden` when empty or
  equal to the newest ask, `Ask(i)` (`i >= 1`, oldest match wins) when it
  matches an earlier ask after whitespace removal, dropping one trailing `…`,
  and exact comparison, or 16-character prefix comparison only when the shorter
  text ended in that `…` (expanding non-whitespace deceptive characters so raw
  brief format characters match escaped ask text), or `Standalone` when no ask
  matches. A goal that is only the start of a longer, different ask does not
  match. The `STARTED WITH` heading sits at the
  top of the left column above `WHY` with the same heading typography as
  `EARLIER IN THIS SESSION` and natural wrapping to at most 2 lines with `…`
  when cut. For `Ask(i)`, the earlier list omits row `i - 1` (and omits its
  heading when empty), and the section text acts as a jump link with the same
  hover, cursor, loaded-mask check, and `ConversationView::scroll_to_block`
  action as an earlier row, first in sheet keyboard order. For `Standalone`,
  the section shows plain text with no hover, click, or focus stop. For
  `Hidden`, the sheet layout matches baseline. `SheetLayoutKey` carries a
  `GoalFingerprint` (length and FNV-1a hash computed only when the goal changes
  and the sheet is open); closed strips touch no goal state, and steady idle
  frames build zero layouts and request zero repaints.
- **Limits.** There are no clock times anywhere, the plan comes only from lane
  lines that the agent writes, plan rows are not links, and older messages
  outside the loaded document may be `NotLoaded`. When the first message was
  pasted text, the transcript holds the full text and the terminal shows a
  placeholder, so the two texts do not match, `STARTED WITH` shows as plain
  text (`Standalone`), and the earlier list can still show that ask. In a
  session with more than 9 asks, the first message is outside the summary, so
  `STARTED WITH` shows as plain text without a link. A mirrored panel whose
  home sends no brief shows no `STARTED WITH` section.

#### Lane line (`horizon-conversation::lane`)

A lane line is one line of plain text that an agent writes last in a message to
state its task, its plan, and its progress. Horizon reads it from the
conversation, the same text that the terminal shows. Horizon does not ask the
agent for it and does not write it. A person adds the format to the instructions
of the agent.

Format:

```text
[lane <slug>] <state> | title: ... | plan: step; step; step | next: ... | waits: ... | 2 done | 3 waits: ...
```

- `<slug>`: 1 to 48 ASCII characters from letters, digits, `-`, `_`, and `.`.
- `<state>`: one of `working`, `needs_you`, `waits`, `parked`, or `done`.
- After the state: end of text, or one or more fields separated by `|` with at
  least one ASCII space on each side. Each field is trimmed.
- Fields: `title: text`, `plan: step; step; ...` (steps split on `;`, trimmed,
  empty steps dropped), `next: text`, `waits: text`, and step marks `<N> <mark>`
  or `<N> <mark>: note` (`<N>` is a decimal step number from 1; `<mark>` is
  `done`, `working`, or `waits`). Field names and marks are lower case ASCII and
  exact.
- An unknown field (for example `why: ...`) is ignored and the line stays valid.
  Only `<slug>` and `<state>` are necessary.

Rules in `crates/horizon-conversation/src/lane.rs` (`CONV-71`):

- **Single parser (`parse_lane_line`).** One public function defines a valid
  lane line in one forward pass with no regex crate. Input above
  `LANE_LINE_MAX_BYTES` (4,096 bytes) gives `None`, and no heap allocation
  occurs before the prefix, slug, state, and separator checks pass.
- **Document position (`lane_line_in_block`).** `lane_line_in_block` calls
  `lane_row_at(nodes, last_index)` on `BlockBody::Agent` blocks and returns
  `None` for empty or non-agent blocks. The why strip and quiet lane rows
  therefore use one rule: only a standalone last `Node::Paragraph` whose first
  inline is plain text starting with `[lane ` and whose flattened text (with
  each `\n` replaced by one space) parses within `LANE_LINE_MAX_BYTES` counts.
  An ordinary last paragraph exits at the zero-allocation prefix gate with zero
  parses. A lane line after a sentence in the same paragraph, quoted between
  sentences, in a middle paragraph, or inside a list, quote, code block, table,
  heading, embed, person block, tool run, question, or divider never counts.
- **Session fold (`derive_lane_summary`).** The walk reads lane lines only
  through `lane_line_in_block`. It scans blocks newest to oldest up to
  `LANE_MAX_SCAN_BLOCKS` (4,096 blocks) or a `Conversation cleared` divider (a
  `Conversation compacted` divider does not stop it). It collects only the
  newest slug until a line has a `plan:` field. If no collected line has a
  title, the same walk continues inside those limits for the title only. It
  takes the first title of that slug. Steps, marks, `next`, `waits`, and
  `fresh` do not change during that title search. The fold runs oldest to
  newest: the newest `title` wins, `plan:` replaces the steps and clears marks,
  out-of-range marks are ignored, and `state`, `next`, and `waits` come from
  the newest line only. After the fold, if the newest line has state `done`,
  each step whose mark is not `LaneMark::Done` gets `LaneMark::Done` and its
  note is cleared while steps marked `done` keep their notes. A later line of
  the same lane that reports `working` shows the steps' own marks again, and a
  lane with no plan is unchanged. `fresh` is `true` when no non-command person
  message follows the newest lane block. In a local panel, the fold also reads
  the lane lines that left the reader input (`CONV-291`). A step mark finds its
  plan there, and a replan without a title takes only the title from the kept
  lane if `LANE_MAX_SCAN_BLOCKS` did not stop the walk. No mark, plan, or title
  comes from an older session.
- **Bounds and summary field.** Every stored string passes through
  `why::sanitize_and_bound` with character caps: slug 48, title 120, at most
  `LANE_MAX_STEPS` (10) steps of 120, note 200, `next` and `waits` 240, and at
  most `LANE_MAX_MARKS` (10) marks per line. Empty text after sanitisation
  becomes `None`. `derive_why_summary` fills `WhySummary::lane` when
  `WhySummary` is non-empty, and `WhySummary::text_bytes` includes lane bytes
  within `WHY_SUMMARY_MAX_TEXT_BYTES`.
- **Quiet row in the message list (`CONV-79`).** When
  `features.conversation_why_strip` is on, `conversation_view::lane_row` draws
  each trailing top-level lane paragraph of a `BlockBody::Agent` block as one
  quiet text row in place of the raw `[lane <slug>] ...` text, with no fill,
  border, pill, icon, link, or click action. One function
  (`lane_row_at(nodes, idx)`) decides eligibility for both drawing and find
  (`find::block_lines`, `count_matches`, and `FindRequest.lane_rows`): the
  node must be one of the last `LANE_ROW_MAX_TRAILING_PARAGRAPHS` (8) nodes of
  the agent block, and every node from `idx` to the end of the block must be a
  `Node::Paragraph` whose first inline is plain text starting with `[lane ` and
  whose full flattened text (each `\n` replaced by one space) parses through
  `parse_lane_line`. The limit of 8 keeps the work for one message constant
  when untrusted output ends with a long run of lane lines.
  `LaneLine::row_text` defines the exact text for both the
  single selectable `LayoutJob` and find: state word (`Working`, `Needs you`,
  `Waiting`, `Parked`, `Done`), one space, slug, and optional detail (`next:`
  for `working`, `waits:` for `needs_you` and `waits`, none for `parked` and
  `done`). Font sizes scale from `metrics.body_size` (`0.83` em Medium state
  word and Regular detail, `0.72` em monospace `muted_text` slug) with 0.5 em
  spacing on the single spaces, line height `metrics.body_line_height`, natural
  wrapping at column width with no ellipsis, and state word colours from the
  shared `theme::lane_state_word_color_for` table (`theme::attention_word_color_for`
  for `Working`, `Needs you`, and `Done`; `FG_SOFT` for `Waiting` and `Parked`;
  detail is `FG` for `Needs you` and `FG_SOFT` otherwise). Each frame
  gates on zero-allocation `is_lane_row_candidate`, runs `lane_row_at` only on
  a layout cache miss (`TAG_LANE_ROW`), and keys `ConversationViewOptions::lane_rows`
  into `block_layout_cache_key` (`STYLE_FLAG_LANE_ROWS`) so toggling the flag
  invalidates measured slots cleanly and preserves the scroll anchor.
- **Stated limits.** (1) Literal backticks and `**` inside a field lose their
  delimiter characters when the reader parses inline styles. (2) `[lane` split
  across two styled inlines gives no lane line. (3) The quiet row shows only the
  state, the slug, and one detail text; the title, plan, and step marks stay in
  the why strip. (4) The quiet row is not a link and has no action. (5) Only the
  last 8 paragraphs of an agent message can be quiet rows; an earlier lane
  paragraph of a longer trailing run shows as raw text. (6) An agent that writes
  its lane line directly after a sentence, with no empty line before it, gets no
  row and no strip update for that message; the lane line must be the last
  paragraph of the message.

### 5. An away device gets the same blocks

Device Sync gets a new capability, `conversation-v1`. A home workstation that
has the capability sends the blocks of a panel to an away device that asks for
them: a revision number, the new and changed blocks by ID, the removed IDs and
the status line.

- An away device draws the blocks with its own renderer. It has no reader.
- When a cut hides the start of a block, the home holds unproved leading
  rows out of replies (`CONV-126`). The next full document or delta removes
  a stale reply and any file references that belonged only to that reply.
  An older home can still send the fragment as a reply.
  With only a status and no blocks, an away device has no block line to
  request older history. **Terminal** still shows the retained rows.
  A new block provides a line for the next request (`SYNC-156`).
  Loading the earlier rows can restore a whole reply or a tool with up to
  64 preview lines, within the existing page and reader limits.
- The receiver restores each divider from the home before the shared view
  draws it (`CONV-117`, `SYNC-163`). The view centers its label between two
  rules. The row grows to fit a long label, so Find can highlight every
  match on a mirrored panel just as it can at home (`CONV-118`). **Turns** lists
  person messages. A `Conversation cleared` divider limits **Why** to the new
  session. Without the flag, even an italic answer with these words stays
  agent text. This preserves replies and lets older peers show the label.
- An away device without the capability, or a home workstation without it,
  uses the terminal mirror as before.
- On a mirrored desktop a question or a request for text has one field
  (`CONV-135`). With **Full access**, a conversation document uses the
  composer. **Terminal** keeps the prompt’s **Reply** field. With
  **View & approve**, only **Reply** can answer the active prompt
  (`SYNC-28`). The question card remains visible. The two drafts stay
  separate across view changes. During a fallback with **Full access**,
  a kept draft stays docked (`CONV-102`). The **Reply** field returns
  when the composer hides. With **View & approve**, the ordinary draft
  stays stored while **Reply** is available. The next prompt starts
  with an empty **Reply** field.
  During a network break, the body and its composer show the page that the
  device kept (`CONV-111`). With **Full access**, the bar below them uses the
  same page. It keeps its height and shows only the text of the question. The
  reason: the mirrored terminal can have no document while the kept page is on
  screen. When the bar used the terminal, it changed to the higher **Reply**
  layout, and the card moved. With the keyboard in the composer, the bar was
  empty. Without it, the bar showed **Reply** and the composer went away. The
  link can return while the bar reads its state. The bar then reads the live
  page again, so that no frame has the **Reply** layout. Limit: this rule gives
  the bar no control. The kept page does not become the live document, so code
  that sends input still finds none. The composer stays on screen. It keeps a
  draft and sends nothing during the break, and it sends nothing by itself
  after the return.
  When the zoomed-out title and prompt bars would crowd out the
  question, [CZR-8](canvas-zoom-readability.md) limits their height.
  The access label and the text and controls in **Reply** keep their
  usual size at that zoom. Full access, permissions and the terminal
  keep their existing controls.
- The limits of the terminal mirror apply: a bounded message size, a bounded
  rate and bounded text lengths. The sync contract gets a requirement for each
  new rule.
- A confirmed exit at home (`ConversationFallbackReason::AgentExited`)
  leaves the transcript in **Terminal** (`CONV-140`). With **Conversation**
  selected, both tab tooltips explain the change, **Terminal** shows
  `· Ended` and one quiet line below the transcript reads
  `This agent ended.` The draft rule in `CONV-102` still applies. The
  docked field accepts local text edits outside the agent key handler.
  The `Exited` row of the write table still applies. Ctrl+Escape releases
  focus and the terminal receives no key in that frame. Selecting
  **Terminal** hides the automatic notice. A missing document,
  `Unavailable` and elapsed time alone cannot establish an exit.
  The kept field remains local during `NotBuiltYet` as well. A home can
  send either state after paint, before the next terminal update. Check
  the latest conversation snapshot for both an immediate action and a
  pending Enter. Cancel stale writes and preserve the draft. A new live
  document restores normal input without replaying either write.
- The conversation stream cannot show a permission card. When the home
  reports an open prompt (`SYNC-165`), the panel shows the prompt in
  **Terminal**. A notice explains why the panel changed views (`CONV-131`).
  With **Full access**, it directs the person to answer in the terminal.
  With **View & approve**, it explains the limit on terminal input.
  If the full notice does not fit, use a shorter label when possible.
  Both tab tooltips keep the explanation at every width.

The notice does not change the chosen view. When the next document
arrives, a panel in **Conversation** returns to the conversation.
A person who chose **Terminal** stays in that view. For an unavailable
document without the approval flag, the panel says **Check Terminal**.
This includes a complete open question on an updated home. The desktop
keeps the draft local while it waits for a new document. An older home
can still flag the form as an approval. An older hub can drop the flag.

### 6. The composer

The conversation view has a text field below the conversation.

- `Enter` sends. `Shift+Enter` adds a line. One pure focus rule
  (`conversation_composer::focus_height::composer_focus_for_layout`) and one
  pure height rule (`composer_field_layout`) are evaluated once per frame via
  `ComposerWidgetState::plan_frame_layout` and passed to both the panel body
  height reservation and the composer widget, with no animation loop.
  One `FieldText` per frame (from `text_layout` in `conversation_view::style`
  and the frame's `pixels_per_point`, with `line_height` rounded to a whole
  pixel via `round(1.5 * size * pixels_per_point) / pixels_per_point`, falling
  back to `1.0` when `pixels_per_point` is not finite or not above `0`) sets the
  typed text, hint text, and line height of the field, while composer controls
  keep their size. The field is 1 line tall when unfocused and empty (including
  unfocused or non-interactive panels with a pending focus request). When the
  field has focus or holds a draft, it has a minimum height of 3 lines and grows
  line by line with the visual lines of the draft up to
  `min(8 lines, 30 % of panel body height)` (floored at 1 line on very short
  panels), then scrolls inside when the draft content exceeds that height.
  Because the 30 % share stays fixed, showing all 8 lines without scrolling
  requires a panel body at least 613 points tall at 15-point text (1 pixel per
  point) and 720 points tall at 18-point text; shorter panels clamp at 30 % and
  scroll inside. A draft keeps its height when focus leaves the field; clearing
  an unfocused draft returns the field to 1 line.

  In a field with focus, an edit can move the text cursor to a new line.
  A reduction in field height can also hide a line that was in view.
  Use the position of the cursor in the text that the field draws.
  If the line no longer fits, center it in the field within the scroll limits.
  The usual space above and below the cursor can cut a line in a short field.
  Use the new position on the next frame, even during a drag.

  Keep a selection or a manual scroll away from the cursor in place
  when the field becomes shorter. A wheel turn that does not move the
  draft has no effect on this rule. The composer caches
  the wrapped line count by text, wrap width, font size, and font atlas epoch so
  pointer-only frames do no text shaping and request no repaints, and one-frame
  dynamic card or in-frame edit or focus settle repaints are bounded to at most
  one extra repaint. When the field grows or shrinks, the transcript keeps its
  scroll anchor (bottom-anchored in follow mode, pinned offset when scrolled
  up). A press-to-release focus lock keeps **Stop** and **Send** fixed under the
  pointer across a click, a model-picker focus lock keeps the height steady
  while the picker is open, and clicking an open card button while focused keeps
  focus in the composer so the card does not move under the pointer. A press on
  **Send** or **Stop** has no time limit: the release acts after a short press
  and after a long press, if the pointer is still on the control. A release
  away from the control does nothing
  (`long_press_on_send_sends_the_draft_on_release`,
  `long_press_on_stop_interrupts_on_release`,
  `long_press_released_off_the_control_does_nothing`).
- The crate decides what a send writes to the terminal: one line and a
  carriage return, or a bracketed paste for more than one line, with the paths
  of attached files before the text. Each surface calls the same function.
- A person can attach files: a file picker, a drop on the panel, or an image
  from the clipboard. The limits are 10 files and 20 MB for each file. The
  files go through the panel file path that exists.
- `/` opens the command list of the agent from a static per-agent table of
  recorded commands (no network or config-file I/O). Choosing a command inserts
  it into the draft and `Enter` sends it by the normal write rule. Kinds
  without recorded commands show no popup and keep `/` as plain text.
- When a Claude Code, Codex, or Agy panel waits for input and its on-screen
  terminal input box holds a dim prompt suggestion (`CONV-148`), the worker
  extracts and sanitizes the text (`extract_agent_controls`,
  `MAX_PROMPT_SUGGESTION_BYTES` = 1024, stripping control and deceptive display
  characters, rejecting links and static placeholders) while keeping
  `AgentInputField::Empty` so sends are never blocked as foreign terminal text.
  On a synced home workstation, `ConversationPublisher` sends the sanitized
  suggestion to subscribed away devices over `conversation-v1` (`SYNC-171`).
  The composer on both local panels and live synced away mirrors displays the
  suggestion as its empty-field placeholder and shows `Tab or Space to use
  suggestion · Enter sends` in the action row. Plain `Tab` or `Space` while the
  text field is empty copies the suggestion into the local draft for editing
  and writes zero bytes to the PTY or sync link; `Enter` then sends by the
  normal submit path. `Shift+Tab` keeps forwarding to the agent, non-empty text
  types spaces normally, and working, card, pending-send, model-switch, exited,
  off-screen, fallback, and offline-cache states withhold the suggestion.
  The field draws the suggestion of the last completed read, also while a newer
  read or an older page is pending (`CONV-292`). An agent can write its rows
  again many times without a change, and a suggestion that waits for each read
  blinks. The keys that accept it still need the current screen, because the
  drawn text can be out of date. Until then they do nothing.
  Limit: an older home or hub that predates the additive wire fields omits the
  suggestion, and an older away device ignores it.
- A model control shows the current model (and effort level where the agent
  shows one) only when the evidence is current. One stateless forward pass
  (`horizon_conversation::reader::model_info`) walks the bounded trailing
  window in document order and takes the newest of the recorded startup banner,
  live status line, or recorded switch confirmation (`Set model to`, `Kept
  model as`, `Set effort level to` for `Claude`; `Model changed to` for
  `Codex`; `Model set to` for `Agy`). Effort follows the same rule separately
  from the model. Any unconfirmed `/model`, `/effort` (effort only), `/resume`,
  mid-session `/clear` without a redrawn banner, restart, or scrollback eviction
  out of `ReaderLimits::MAX_PARSED_LINES` drops the stale screen value to
  neutral. When the screen has no model (or matches the same catalog model
  without an effort level), the desktop composer uses the transcript-backed
  `AgentModelInUse` value (`horizon_core::agent_work`) as a fallback; a proved
  screen value always takes precedence over an older transcript entry.
  In a narrow terminal, the agy 1.6.2 status row shows the count of waiting
  agents (`⚑ 1 needs you · alt+[ agents`) and no model name. The count is
  never the model. The chip then stays neutral, unless there is other
  evidence. See `agy_count_of_waiting_agents_is_never_the_model`.
  Keep a final `persistent` in a live status label with a context
  indicator, even when the speed indicator disappears. A model name can
  end in that word. The longest catalog name therefore matches first.
  The menu can show the remaining word as a level only if that model offers it.
  `Grok` has no recorded confirmation line
  in the repository, so after a model command with no newer live footer below it
  the chip stays neutral. When a local panel has a home-driven model catalog
  (`AgentModelCache` in `horizon-core::sync::agent_models`: Claude Code's
  `cache/model-catalog/*-cc.json` with a CLI-version fallback, `codex debug
  models`, or `agy models`; read in Device Sync home mode through the home
  publisher's lock-isolated `AgentModelReader` outside `Mutex<SyncHomeService>`
  so home-service lock contention never looks like an absent catalog), clicking
  the chip opens an anchored model picker
  popup in `Order::Tooltip` above the focused panel, aligned to the chip,
  clearing the composer field and caret line when there is room above, and
  clamped inside the enclosing panel or viewport bounds, with main models, an
  **Effort** sub-page, an **Agent access** sub-page, a **More models**
  sub-page, keyboard navigation (`Up`,
  `Down`, `Enter`, `Right`, `Left`/`Backspace`, `Esc`), and a session-only
  note. Opening or navigating the picker keeps the composer field's focus-height
  state steady without jumping and schedules zero idle repaints while open;
  pressing `Esc` or clicking outside closes the popup, returns keyboard focus to
  the composer, keeps the draft, and writes zero PTY bytes.
  **Agent access** shows a [screen label](agent-auto-mode.md) when one
  is available. The program owns its access choices. **Open Terminal**
  only switches the view of the same panel and keeps the draft. Wait for
  the release of `Enter` so repeats cannot reach the terminal.
  The picker and the chip agree on the running model. When the chip names a model
  that the model list does not hold, the first row of the picker shows that
  name, is marked as the current model and has the text `Running now · not in
  the list`; its selection closes the picker and writes zero PTY bytes. Only
  when no model name is known does the picker show `Model not reported`, and
  then no row is marked as the current model
  (`running_model_outside_the_list_gets_the_first_row_marked_current`,
  `no_model_name_shows_model_not_reported_and_no_current_row`). One pure total
  function in
  `horizon-core` (`decide_model_switch`) validates every choice over
  `(AgentKind, PanelAgentState, card_open, draft_present, requested model and
  effort)`: only an idle panel (`WaitingForInput`) with no open card, no active
  switch and no Stop-restore clear produces a switch
  plan; an already-active model and effort return `Unchanged` (zero bytes); any
  blocked state returns `Refuse` with a visible reason (zero bytes) and keeps
  the draft. A text in the input line of the agent also refuses the change. The
  change reads that line in the live terminal directly before its first key
  (`CONV-313`,
  [decision 42](device-sync.md#42-the-live-input-line-decides-a-model-change-sync-195)
  of the Device Sync record), because the first key is Ctrl-U and removes the
  text. The line of the last read of the view does not decide: a person can type
  after that read. The read runs on a worker thread. The change waits for it for at
  most 1 second, and the chip shows the pending change in that time. When the
  terminal becomes quiet in that time, the change goes out. When the agent
  starts to work, or the terminal shows new output during all that time, the
  composer shows `Wait for the agent to finish before changing the model.` The
  agent then gets zero bytes, and the draft in the composer stays. Every
  PTY byte written by the model picker passes through the
  single guarded composer write path (`HorizonApp::write_composer_pty_bytes`)
  and `classify_interrupt_like_action`, checks live panel state before each
  delayed step (`model_switch_step_state_allowed`), cancels on Stop, and
  restores Claude Code (`settings.json` keys `model`, `modelSettings`,
  `effortLevel`) and Agy defaults off the UI thread so switches apply to that
  session only. Remote `SetAgentModel` actions from an away device use the same
  `decide_model_switch`, `model_switch_step_state_allowed`, and
  Remote `SetAgentModel` actions from an away device use the same
  `decide_model_switch`, `model_switch_step_state_allowed`, and
  `HorizonApp::write_composer_pty_bytes` path (`SYNC-70`). Away panels read the
  home's `BoardSummary.agent_models` catalog and `PanelSummary.agent_model` /
  `agent_effort`, and send `SetAgentModelAction` on selection. One pure total
  function (`model_chip_click_state`) decides every model-chip click: when the
  picker cannot open (no catalog yet, busy, open card or overlay, ended,
  alternate screen, read-only away role, or unsupported kind), the chip is
  drawn disabled with a plain hover reason and clicking it writes zero bytes
  (Horizon never types `/model` as a side effect of opening the picker). While
  a Horizon-started model switch is in flight, `ModelSwitchComposerGate::derive`
  keeps Conversation view in place (`view_state`) while blocking all
  user-originated composer writes (`block_composer_writes`, `CONV-83`) with one
  typed refusal (`ComposerError::ModelSwitchInFlight` /
  `ModelSwitchRefusal::SwitchInFlight`) and leaving the draft unchanged until
  the switch ends; when the switch ends, any real permission prompt on screen
  shows again in the same frame.
  The chip keeps the last known model name on the panel once any source knows
  it. Kinds without a supported picker show a read-only label when a model name
  is visible.
- An agent is in the working state from three sources: a position-verified live
  status row directly above the input box, a live `esc to interrupt` footer
  below the input box with no spinner row (in Claude Code or Codex when no
  `? for shortcuts` footer, completed turn marker, permission prompt, or
  question is open), or panel `AgentStatus::Working` through
  `derive_agent_state_with_status` when no higher-precedence state (`Exited`,
  `AlternateScreen`, `PermissionOpen`, `OverlayOpen`, or `QuestionOpen`) or
  completed turn summary is active. Wrapped drafts in the input box, idle
  answers that quote spinner glyphs or `esc to interrupt`, completed turn
  markers, and `AgentStatus::Idle` do not set the working state. While the
  agent works and the field is empty, the red **Stop** button (`Stop (Esc)`)
  replaces **Send**. While the agent works and a draft exists, the red **Stop**
  button and the **Send** button stay visible side by side.
  **A message during a turn (`CONV-354`, `SYNC-247`).** On a local panel,
  and on a mirrored panel connected to a home that advertises
  `home-message-queue-v1`, all five agent kinds (`Claude Code`, `Codex`,
  `Agy`, `Pi`, and `Grok`) accept an ordinary
  message while they work. The hint is **Agent is working · Enter sends**.
  Instead of writing bytes into a busy terminal during the turn, the home
  places the message in the panel's shared FIFO message queue
  (`PanelMessageQueueHandle`, capped at 16 entries), merges single-line
  previews into `doc.queued_previews`, and writes zero bytes to the PTY
  while the agent works. When the turn ends and the settled live screen
  reaches `WaitingForInput` with no open card, menu, model switch, context
  clear, Stop-restore clear, or non-empty terminal input line, the home
  sends all waiting messages as one text through the checked paste-and-Enter
  sequence. When a person types directly into a terminal queue, the Pi
  reader (`reader/pi/queue.rs`) also moves dim `Steering:` and
  `Follow-up:` rows above `↳ … to edit all queued messages` and a live Pi
  composer into `doc.queued_previews` so they do not appear in the reply.
  `AgentKind::accepts_message_while_working` still records which agent CLIs
  buffer raw input on an older home without `home-message-queue-v1`
  (`Claude Code`, `Codex`, and `Agy`, checked in
  [CRA-09](../testing/procedures/conversation-real-agents.md)).
  **Together, Send now and Stop (`CONV-355`).** The agents have different
  queues of their own. After a Stop, Claude Code, Codex and Grok start on the
  messages in their queue at once, and Agy and Pi put them back into the
  field. The home therefore keeps each message itself until the agent can
  read it, and the rule is the same for all five kinds. The agent asks for its
  messages between two steps of a turn and works on (`SYNC-255`). **Send now** is
  for a message that cannot wait for that: it stops the agent, and then the agent
  gets all waiting messages. A command that runs in that moment stops too, but Codex lets it
  run on in the background. The messages go out together because the person
  often corrects an earlier message with a later one. After a **Stop** the
  messages stay, because the person wanted the agent to stand still. They go
  out only with **Send now**, and a new message does not take them with it.
  Each agent except Grok stops at the first key, so the home sends one Escape.
  Grok can need a second Ctrl+C (`SYNC-252`). A Stop key that a person types in
  the Terminal view also keeps the messages, but the home adds no key to it.
  The queue is in memory only, so a restart of the home removes it.
  The home keeps a message only when it knows that the agent works. It reads
  that in the conversation of the panel. Grok and Pi draw their own full screen,
  and Horizon reads no conversation from it. For these two the hooks of the
  agent give the state (`SYNC-252`).
  Limit: without such a report, for example for Grok with a start command of its
  own, a message goes directly to the agent, which puts it in its own queue.
  **Messages that wait look unsent (`CONV-356`).** A closed line with
  **2 queued** told nobody that the agent did not have the messages, and it
  hid the way to change them. Conversation therefore shows each waiting
  message in full, above the field, with a dashed line and its own **Edit**
  and **Delete**. One line below the last of them says what they wait for,
  and one button sends all of them. The same code draws the messages of this
  computer and the messages of a home, from the same data
  (`conversation_body/waiting.rs`, `app/sync/message_queue.rs`). A mirrored
  panel asks its home for each change. **Edit** there is a delete first, and
  the text comes into the field only after the answer. Without this order,
  the home can send the old text while the person writes the new one. The
  text waits in memory for the answer, so it is lost when the window closes
  in that moment. The list has a limit of its height, because the person must
  see the conversation and the field at the same time. Terminal has no room
  for the messages without a change of the size of the terminal, so it shows
  only their count beside the view tabs.
  **The field stands below the terminal of a full-screen agent (`CONV-357`).**
  Horizon reads no conversation from the screen of Grok and Pi. Without a field
  of Horizon, each message went into the field of the agent, and the person
  could not see, edit or stop the messages that waited. The terminal is
  therefore the conversation of such an agent, and the field and the waiting
  messages stand below it. The rule needs the turn that the agent reports
  (`SYNC-252`): without it, the home cannot keep a message back, and an Enter
  from the field could answer a question of the agent. The state comes from
  that report on this computer and from `SYNC-253` on an away device
  (`turn_above_field` in `conversation_body/live_state.rs`).
  The person answers a question of the agent with the keys of its terminal.
  The field does not give up the keyboard by itself when a question comes,
  because the next letter of a message could then choose an option. Only a
  click into the terminal, or `Ctrl+Escape` in the field, moves the keys
  there (`settle_keys_below_terminal`). Limit: the
  terminal gets fewer rows while messages wait or the field grows, so the agent
  draws its screen again.
  A slash command is different: during a turn, `/status` opens a menu
  at once, and Codex discards `/compact`. Refuse a draft that starts
  with a slash command, keep it and show
  **Commands wait until the agent is ready. Draft kept.** A path such
  as `/srv/notes.txt` is text, not a command.
  A question, a permission prompt, an agent menu or an exit still
  blocks a message, because Enter there selects an option.
  **Text and Enter in one frame.** A slow frame can hold the last
  characters and Enter, or several lines with Shift+Enter between them.
  The composer handles Enter before the editor applies text. Earlier, the
  field kept such an Enter back and asked for a second one, and it put the
  line breaks before the text of the frame. Now one frame has edits or one
  Enter, and the later keys wait for the next frame
  (`conversation_composer/enter_order.rs`). The order of the keys decides
  what the message holds. This rule does not apply while the field gets the
  focus, while a paste is on its way, in a frame with text from an input
  method, or with an empty draft when the panel cannot take a message.
  There a plain Enter in the frame of an edit still sends nothing. Some
  platforms send an empty composition text when no composition is active.
  The editor does nothing with it, so the composer removes it first and it
  does not hold Enter back (`CONV-276`). If the
  field loses the keyboard first, the waiting text goes into the draft and
  the waiting Enter is dropped. The field that stays docked under the
  terminal has the same order. It also takes the keys that wait from the
  last frame of Conversation view, so a change to the terminal does not
  move or lose a letter. When the app puts a refused draft back, the
  caret goes to its end.

  An empty draft has shortcut keys: an option key of a card, Space or Tab for a
  suggestion, and the arrow keys. A person who types fast can put the first
  character and such a key into one frame. Earlier, that key then answered the
  card, or Space was lost. Now the first text of an empty draft takes the
  shortcuts away from the keys after it: these keys wait until the draft holds
  the text (`CONV-162`). An option key that comes first in the frame is an
  answer and does not wait.

  An agent that has no check of its queue (Pi and
  Grok) still refuses a message during a turn. In the ordinary editor, show
  **Not queued · Support unknown** below a draft, including a
  picture alone. Use the existing padding so an attachment count or
  a long model name cannot displace the hint or move the transcript.
  The disabled arrow explains that the draft stays out of the queue.
  Press the arrow or Enter to see the same explanation. Try again
  when **Send** is enabled. A press on the
  disabled arrow cannot arm a send on release. An interruption in the
  active button's press also cancels a held gesture. The user must send
  the draft explicitly once the panel accepts text. For an agent that
  takes messages during a turn, the turn can start or end between the
  paste and the final Enter. For each agent, the desktop cancels that
  Enter if a question, a permission prompt or a menu opens or the agent
  exits. For the other agents it also cancels when work starts.
  The refusal tells the person to check **Terminal**.
  The paste can already be in the terminal. A canceled final Enter
  returns the entire first draft to an empty field. If a new draft
  or a picture paste occupies the field, keep the first draft and
  its file references separately in this panel. Prompt history alone
  cannot recover pictures or distinguish identical messages.
  **Swap drafts** brings back the oldest draft and keeps the current
  one at the end of the list. **Restore draft** fills an empty field.
  While drafts remain, Up on the first row and Down on the last row
  move between whole drafts in place of text history. Resume ordinary
  history when the last saved draft returns to an empty field.
  **Up, Down and the prompt history.** Up opens the history only from the
  first row of the draft that the field shows, and Down goes to a newer
  prompt only from the last row. A long line that wraps has more than one
  row. Earlier, the composer counted line breaks, so Up in the middle of a
  long paragraph put an old prompt in place of the draft. Now the composer
  measures the rows with the layout of the field, and only in a frame with
  Up or Down (`conversation_composer/caret_rows.rs`). The first Up keeps the
  draft and its caret, and Down after the newest prompt puts both back. If
  the person changes or sends the recalled prompt, the draft that was kept
  becomes the newest prompt of the history, so Up finds it (`CONV-272`).
  An arrow key with a modifier never opens the history. On macOS, `Cmd+Up`
  and `Cmd+Down` go to the start and the end of the full text, also from the
  first and the last row, because the person knows these keys from other
  text fields
  (`command_up_and_down_on_macos_go_to_the_ends_of_the_draft_and_keep_the_history_closed`).
  Limits: the history holds text and no files, so the files stay with the
  field. The composer finds the row before it applies the text of the same
  frame.
  **Undo stays in one message.** A send and a change of draft clear the undo
  steps of the field. Earlier, Undo after a send put the sent text back, and
  Enter then sent it a second time. A step in the history keeps the undo
  steps (`CONV-273`).
  **The caret after the composer changes the text.** The `/` button and
  **Swap into draft** put the caret at the end of the new text. The next
  character then continues the command or the draft (`CONV-274`).
  **Keys and pointer in the lists.** In the command list, a pointer that does
  not move does not select a row. Without this rule, a list that opens below
  a pointer at rest takes the selection back after each arrow key. A row that
  an arrow key selects comes into view in the command list and in the model
  list, because Enter uses that row. Only the frame of the key moves the
  list, so the wheel can still move it (`CONV-275`).
  Pressing Enter with a history key or releasing Send after a draft
  switch cannot submit either message.
  Wait for pending pictures and file size checks before switching.
  Switching writes no terminal input. The usual upload checks apply
  when a file returns to a mirrored panel. Keep these drafts in memory
  until the user takes them back or closes the panel. At the prompt
  history limit, refuse a new paste before it can displace a saved draft.
  Clicking **Stop** keeps keyboard focus where it was (the composer
  stays focused if it held focus). **Stop** sends the interrupt key of the agent (`\x1b`, or `\x03`
  for Grok) and keeps any draft. One per-panel `StopGuard`, which
  `ConversationSource` in `horizon-core` owns, holds the record of the last
  Stop: the last interrupt-like key (the **Stop** control, `Esc`, or `Ctrl+C`)
  that the composer wrote while it showed the working state. For
  `STOP_POST_COOLDOWN` (600 ms) after a Stop, `decide_interrupt` gives zero
  bytes for each further **Stop**, `Esc`, and `Ctrl+C` in the composer and in
  the panel terminal keyboard handler (in Conversation view and in Terminal
  view). Other keys are not changed, and `Esc` to an open permission card,
  question card, or agent overlay is written at once. After the window, the
  next interrupt-like key is written again, also when the agent still works.
  The guard has no phases and no step that runs for each frame, so a view
  switch cannot leave it in an old state. If the document shows the same
  working status text and the panel is quiet (`AgentStatus::Idle`) 2 s after a
  Stop, `StopGuard::effective_agent_state` shows **Send** again. This rule
  changes the shown state only. Terminal output 2 s or later after the Stop
  ends the rule until the next Stop. The status text alone is not sufficient:
  the clock in it has the same value again in a later turn, and the composer
  then showed **Send** for up to 1 s and wrote a slash command to a working
  agent. Verify with
  `stop_guard::tests::decision::output_after_the_release_time_ends_the_stuck_state_until_the_next_stop`
  and
  `stop_guard::tests::later_turn::output_of_a_later_turn_shows_the_agent_as_working_when_its_status_repeats`.
  The second test also has the boundary case: a stuck screen with no new
  output shows **Send**.
- An option of a permission card or a question card shows its full text at
  each panel width. An approval option states the scope of the approval, so
  Horizon does not cut the label and does not replace a part of it with an
  ellipsis. The label of a permission option wraps inside the option, the
  option becomes higher, and the full area of the option answers a click. A
  permission option that does not fit in the remaining space of a row moves to
  the next row. Each row has the height of its own options, so a short option
  below a wrapped option has no empty space above it or below it. An option of a question card has three columns: the selection
  mark, the text, and the key badge. The label and the description wrap in the
  text column, which ends 8 points before the key badge. The selection mark
  and the key badge stay level with the first line of the label. Consequence:
  the height of a card depends on the panel width.
- A panel has no minimum height for Conversation view. When the panel body is
  too short for all parts, the parts give up height in one fixed order, the
  space order. The action row with **Send** never gives up height while the
  composer is shown, the choices of an open card stay in view, and Horizon
  draws no part outside the panel body. The order is:
  1. The message list, down to no height. Thus the composer area can use the
     full height of the body.
  2. The attachment tray. It becomes one line that states the number of
     attachments, for example `2 attachments`.
  3. The draft, down to one line. The draft scrolls in the field. A field
     that the space order makes smaller has a height of whole lines. If the
     body is still too short, the line of the tray goes away and the number
     of attachments moves into the action row.
  4. The body of an open card (the description and the command preview), down
     to one line. The body scrolls inside the card.
  5. The choices of an open card, down to one choice. They scroll as one list
     with a scrollbar that is always visible while the list scrolls.

  A refusal can arrive after the panel reserves the height of the field.
  In a field without a card or a recovery banner, Horizon measures the
  refusal at the current width in the same frame. The vertical gaps and
  margins can decrease to keep the action row in the body. If the message
  still does not fit, it scrolls above the buttons. The draft keeps its
  text size and at least one line.

  In the action row, Horizon reserves space for the paper clip and the
  actual number of attachments before it sets the width of the model
  button. If necessary, the gaps decrease and only the arrow of the model
  button stays visible. Its tooltip and the rules for model selection
  stay the same.

  The text of an open card grows with the text of the conversation. A card
  with 12-point choices below 20-point prose looks like a part of another
  window. `card_text.rs` holds the rule: at 15-point conversation text or less
  a card has its base sizes, and above that all its text, buttons, key badges
  and marks grow in the same proportion. A panel body below 720 points limits
  the factor to the body height divided by 360. A narrow composer limits it to
  the width inside the composer divided by 300. No limit makes the factor less
  than 1. Thus large text does not push the choices and the message field out
  of a short or narrow panel. Padding, gaps, the
  model button and the action row of the composer keep their size
  (`card_text_and_its_boxes_grow_with_the_conversation_text`,
  `card_scale_follows_the_body_text_and_gives_way_in_a_short_or_narrow_panel`,
  `narrow_panel_with_large_text_keeps_the_choices_and_the_message_field`).

  An open card has four parts. The title is the text that the person answers,
  thus a long title wraps. It has one line for each 150 points of the panel
  body height, at least one and at most four. A title that needs more lines
  ends with an ellipsis, and the pointer shows the full title. A title that
  shares its row with the tabs has one line
  (`long_question_title_wraps_and_is_cut_only_in_a_short_panel`).
  The body and the choices are the two parts that
  scroll. The buttons below the choices and the note of the card keep their
  height. The rules for the two parts that scroll are:

  - The scrollbar is drawn on top of the content and takes no width. Thus the
    text does not wrap again when the scrollbar appears, and the height of the
    card does not change because of the scrollbar.
  - When a card opens, when the selection moves, and when the selected choice
    gets a different size or place in the list (a different panel width wraps
    the labels again), the list scrolls to the selected choice. Between these
    events the person scrolls the list freely. The smallest list holds the
    selected choice, or the first choice when no choice is selected.
  - A card with other content starts at its first line: the scroll position
    belongs to the content of the card.
  - Permission cards and question cards follow the same rules.
  - Each frame, the card records the content height and the visible height of
    the two parts. The plan of the next frame reads these heights. In the
    frame in which a card opens, no height is recorded, thus the card shows
    its full content in that frame and the plan applies from the next frame.

  The smallest card has its title, one line of its body and one choice. The
  smallest composer has one draft line and the action row. A panel with the
  minimum height does not hold these two together. In such a body, the open
  card has the body alone:

  - Horizon does not show the draft field, the tray or the action row. The
    reason is that the card is the question that stops the agent, and each
    of its choices must be readable and selectable.
  - The card keeps its title. The card body and the choices get the height
    that the composer used. If the body is still too short, the last line of
    the card body gives up its height before the choices do.
  - A question card shows the line `Make the panel taller to write an
    answer`, because a written answer needs the field.
  - The keys of the card act as with the composer in view: the option keys,
    the arrow keys, `Enter` on an empty draft and `Escape`.
  - A draft that is not in view cannot go to the agent and cannot change. A
    key that sends the draft or changes it does nothing, and typed text is
    not added. This is a limit: Horizon does not keep text that the person
    types or a picture that the person pastes while the composer is not
    shown. With text in the draft, the option keys stay off, as they are
    with the composer in view, and the card says that a click on an option or
    a taller panel is necessary.
  - The draft and the staged files stay in the composer state, and the field
    keeps the keyboard focus. When the card closes, or when the body holds
    the two smallest forms again, the composer comes back with them.
  - `plan_space` makes this decision also (`card_owns_body` in its result).
    The minimum panel height does not change.
  - At 320 × 220 points the tabs, question and wrapped hint could leave
    only the top border of a choice. Keep the usual spacing while the
    first label line fits. If the editor is hidden or Reply is separate
    and that line would be clipped, use 4 points of vertical padding and
    2 points between sections. At 50% canvas zoom, the larger panel
    heading can take 38 more points. When a label would still be
    clipped, try 1 point for both padding and spacing. A passive tab
    summary may then share the title line. With Reply in a separate
    bar, use that shared line at the first reduction in spacing.
    Only the two labels set its height. Interactive tabs keep their
    own row.
    The panel heading and a separate Reply field still keep their
    reserved space. At 50% canvas zoom with larger controls, these rows
    can use 213 of 220 points. If the remaining strip cannot show a
    label, it cannot accept an option. Make the panel taller or zoom in
    to read the choices. Keep Reply and its draft intact in both cases.
    Keep the text, badges and targets at their ordinary size. Count
    the saved height when checking whether the usual spacing or the
    editor will fit again. This keeps the panel from alternating between
    layouts. A draft or staged file still disables option keys.

  In a permission or question card, an option key answers at once when
  the whole choice is in view. This includes every wrapped line of the
  label and its description. A click on a readable choice also answers
  immediately. The first nonblank label line must fit in the visible list.
  A border, key badge or description alone can belong to a different
  action than the person expects. Use the actual line from the text layout
  for both painting and this check. Check the current frame and the last
  measurement of the same card before sending a choice, including an
  empty-draft Enter or Space on the selected row. If the line is clipped,
  send nothing. Navigation and dismissal stay available.

  - If the choice is partly hidden, outside the list or still unmeasured,
    the first press sends no input. The list brings its start into view
    and marks it like a choice under the pointer. The note shows
    `Press 2 again to confirm` for option 2.
  - A second press of the same key or `Enter` answers after the marked
    choice appears. Holding a key or pressing twice before that paint
    sends nothing. `Escape` clears the mark and leaves the card open.
  - A different key, a click, loss of focus, a different card or a
    change to the choice or action clears the mark. A new option key
    starts the check again. A scroll that hides the choice clears the
    mark. A visible mark has no timeout.
  - When the choice is taller than the list, the note adds
    `Scroll to read the whole choice.` When the card has the body
    alone and the note would wrap, use `Scroll. Press 2 again to confirm.`
    for option 2. A second line can hide the choice after it has moved
    into view. The list includes enough blank space after the last choice to align its start at the top. That space
    does not increase the requested card height. Scrolling the first
    label line out of view clears the mark. Return to that line and
    check the choice again before confirming.
  - `plan_option_key` uses the last measured choice and list. The hint may
    shrink the list. Until the choice reaches its position, align its
    start on each paint. Drop the mark if the choice never arrives.

  Staged files always have a visible sign, because **Send** delivers them:

  - The number in the action row takes the place of the hint text. It shows
    an attachment icon and the words, for example `2 attachments`. When the
    action row is too narrow for the words, it shows the icon and the number
    only. The tooltip and the accessible name always have the words. **Send**
    and the other controls keep their position and size.
  - The number is read from the staged files in each frame, thus it is the
    number that **Send** delivers.
  - A click on the line or on the number opens the tiles. When the body holds
    the line, one row of tiles and one draft line, the tiles open in place
    below the line, and they scroll in the height that remains. If not, the
    tiles open as a popup in the top layer. The popup shows each tile with its
    remove control and the name of the file.
  - One pure function, `place_popup` in
    `crates/horizon-ui/src/conversation_composer/popup_place.rs`, gives the
    position of the popup: below the control when the full popup fits there,
    else above the control when it fits there, else on the side with more
    height, with that height and a scroll inside. The popup stays inside the
    window with a margin of 8 points.
  - The popup closes when the last attachment is removed, on `Escape`, on a
    click outside it, on a second click on the control, and when the message
    is sent. `Escape` does only that on that press: the agent receives
    nothing. The popup takes `Escape` only on the active panel, and only
    while the keyboard focus is in the composer or in no widget. Thus the
    command palette, a dialog and another panel keep their own `Escape`. The popup does not take the keyboard focus, thus typed keys go
    to the draft and **Send** operates while the popup is open.
  - When the tiles fit again, or when no attachment remains, the tray follows
    the space order again.

  One pure function, `plan_space` in
  `crates/horizon-ui/src/conversation_composer/space_order.rs`, makes this
  decision from the heights that the parts ask for. The painting code reads
  its result and makes no decision of its own. The tray, the draft, the card
  body and the card choices follow the plan. Consequence: the draft and the staged files stay
  in the composer state while the tray is one line, so no content is lost
  when the panel becomes short.
- In a live desktop conversation, clicking the transcript can remove the
  caret. A new edit in that panel still belongs to the message field.
  A preview of waiting questions also leaves that field available. An
  open form, permission card or menu keeps its own controls. The panel
  requests focus before the editor sees the original events. The
  terminal has a separate copy of the input, so it must also skip those
  events. `Ctrl+Escape` selects terminal input until the field takes focus
  again or the person changes views or panels. The ordinary focus loss
  from a click never selects terminal input.
- A Wayland clipboard can offer an image or a file list with plain
  text. The transfer can finish after the paste key event. Record
  whether the active field owns the paste when the request starts.
  Keep a valid file as an attachment. If the transfer returns text
  instead, apply it at the cursor in that field. A change between that
  field and the terminal cancels the request, even after a return.
  An open choice form keeps its ordinary input rules. Another terminal
  panel keeps its own destination.
- A file or its text alternative can arrive after the next keypress.
  Drain the replies and check for pending reads together. Hold Send and
  Enter on the affected field until every read finishes or is cancelled.
  Leave the text, attachments and prompt history alone. A completed
  read never triggers a send. A held key or pointer needs a fresh
  press. Expire each read after 15 seconds and discard a late reply.
  Use CV-30 to check both formats and the input at the receiver.
- Once the desktop field receives pixels, it owns the picture. The
  image writer and the file size check can both finish after a switch
  to Terminal. Reserve a place in the draft before starting the write.
  Match both replies to that reservation, even when pictures finish
  out of order. Never choose a new destination when the file is ready.
  Keep Send and Enter on hold for that draft through both steps. Report
  a failed save or a 15 second timeout and ignore a late reply. Check
  the draft and the terminal receiver separately with CV-30.
- A dropped or picked file has the same rule as a picture. The composer
  reserves the place in the draft before the size check starts, and Send
  and Enter stay on hold until the check has an answer. Earlier, only a
  picture and a draft with other waiting drafts had this place. Enter
  during a slow check then sent the text alone, and the file went into the
  next message (`CONV-278`). The size check answers after 10 seconds at the
  latest, so the hold has a limit. The reason of a refused file stays on
  the screen when another file of the same drop is accepted. The composer
  clears an old reason only when a new delivery starts and no file waits,
  because the checks can finish in any order (`CONV-277`). The hold has one
  text for a paste and a file.
- The editor handles Enter before it applies text, a paste or an input
  method commit. On the frame that takes focus for typing or applies an
  edit, a plain Enter could otherwise send the previous draft. Keep the
  draft and wait for another send. Check both receivers with CV-30.
- When the field is empty, `Esc`, `Shift+Tab` and `Ctrl+C` go to the agent.
  When the field holds text, `Shift+Tab` and `Ctrl+C` stay local. While the
  agent works with text in the field, plain `Esc` interrupts the agent
  (`ComposerAction::Interrupt`; a repeat in the 600 ms Stop window writes zero
  bytes) and keeps the draft. When a permission prompt, question card, or agent menu is open with
  text in the field, plain `Esc` cancels or closes it and keeps the draft.
  While the agent is idle with text in the field, plain `Esc` does nothing and
  writes zero bytes.
- In a reply, the label of a top-level heading or paragraph uses the full
  text column for selection. A drag can start or end in the space to the
  right of the text on that line. The cursor then goes to the end of that
  line. The label keeps the same text and line breaks.
  Only a click on a character of a link can open it.
- A selection in the transcript is two places in the document
  (`CONV-257`, `CONV-258`). A place is a block id, a text run in that block
  and an offset in characters. egui keeps a selection as two labels on the
  screen, and drops it when one of these labels is not painted. The transcript
  paints only the rows in view, so a scroll or new text removed the selection.
  The next `Ctrl+C` then went to the agent as an interrupt. The rules are:
  - `conversation_view::selection` keeps one selection for each window. It
    counts the labels of a block as the view paints them.
  - `horizon_core::block_text_runs` lists the text runs of a block in the same
    order. `horizon_core::copied_text` makes the copy from the document, so the
    text in the middle needs no paint and no layout.
  - The view registers labels only while the primary button is down or while
    it has a selection. A frame without a selection does no more work.
  - The copy is the text at the moment when the person released the button.
    Text that comes later does not change it.
  - A drag continues when the wheel moves the text at its start out of view.
  - A drag past the upper or lower edge scrolls the transcript and selects the
    text that comes into view (`CONV-261`). The speed is that of the Terminal
    view: one step in 16 ms, and a step is the number of lines from the edge to
    the pointer, from one line to five lines. The view calculates the distance
    from the frame time, so a slow frame does not change the speed. At the start
    and at the end of the conversation it asks for no more frames.
  - A second click selects a word and a third click selects a line. A click with
    `Shift` moves the end.
  - Only the primary button selects. A drag with another button changes nothing.
  - A plain click selects nothing, so `Ctrl+C` after it is an interrupt. Before,
    a copy after a click on text gave the full label.
  - A press outside the vertical scroll bar and `Esc` end the selection. After
    typed text, a paste or `Enter`, the selection stays only while it is in
    view. The person then does other work, and old text out of view must not
    hold the copy shortcut. The view reads these keys at the start of the pass,
    because the composer consumes the keys that it handles.
  - The selection stays with its messages when the document changes
    (`CONV-262`). A block id is a line number of the terminal log. The agent can
    clear the log, start again or print the same messages on other lines. The
    same id can then belong to other text. For each new document, the view finds
    the two end messages with the search that keeps the scroll position. When it
    finds both, the selection moves to their new ids.
  - When an end message is not in the new document, the selection stays only
    while the document has one or more messages of the document before it. When
    the id of an end message has other text, the selection stays only while its
    range still has the selected text. In all other cases the selection ends.
    Then no other text shows it, and `Ctrl+C` is an interrupt again.
  - The view does this search only when a new document comes and there is a
    selection. A frame with the same document does not start it. For streamed
    output, the search reads the two end messages and the message before each
    of them. When an end message is not at its id with its text, the search
    reads each loaded message one time for that document. The release of a page
    with an end message is such a case. The next document is then cheap again.
    With 16 older pages (2,901 messages), an optimized build needs less than
    1 microsecond for a streamed update and 0.3 milliseconds for such a release.

  Limits: new output that replaces all loaded messages at once ends the
  selection. A new document that has a message equal to an old one can keep the
  selection until the person types or presses a button. A drag on a touch
  screen scrolls and does not select. A drag past the left or right edge does
  not scroll a wide code block or table. The person cannot select labels that are
  not text of the reply: the tabs and the key hint of a question card, and the
  language name of a code block.
- A copy keeps the marks that give a list and a table their meaning
  (`CONV-259`). The view paints a list marker and a table line as shapes,
  so a copy of the labels alone loses them. A list item starts with its number,
  `- `, `- [x] ` or `- [ ] `, and two spaces for each outer list. A tab
  is between two cells and a line break is between two rows. An empty line is
  between two paragraphs. The copy has no marker for an item when the
  selection starts inside that item or stays in its text.
- Keep the pointer, text and visible area in the coordinates of the panel layer
  when a drag crosses labels. The canvas can move or change scale. The
  selection uses the label in view that is nearest to the pointer, and a label
  on the same line comes first. Keep the original panel limits for clicks and for
  drawing text and its selection. See `CONV-20` and `CV-26`.
- Selected text owns the copy shortcut. While text is selected in the
  transcript or in the field, the copy shortcut copies that text and Horizon
  writes zero bytes to the agent. This rule applies when the field has
  keyboard focus and is empty, and it is the same on a local panel and an
  away panel. It also applies when the selected text is out of view. On Linux
  the copy shortcut is `Ctrl+C`, so `Ctrl+C` interrupts the agent only when no
  text is selected. On macOS the copy shortcut is
  `Command+C`, and `Ctrl+C` stays an agent key. The checks are
  `copy_shortcut_copies_transcript_selection_and_writes_nothing_while_composer_has_focus`,
  the tests in `copy_selection::scrolled_away`, and steps CV-26 and CV-257 of
  the procedure.
- While the composer of a focused agent panel has focus and the Horizon window
  is focused, Horizon reports the panel terminal as focused once on focus
  entry and emits zero repeated `ESC[O` / `ESC[I` focus bytes across frames.
  Window or panel blur emits `ESC[O` once.
- A prompt that waits for permission shows as a card above the field, with the
  full command or diff (with control and bidi characters escaped), any execution
  environment label (`Environment:` in Codex) as a quiet field outside the
  command block, any agent description or reason (`Reason:` in Codex, or lines
  printed above dashed separator rules in Claude Code, with the dashed rules
  and right-aligned header key hints dropped) outside the command block in prose
  style, structured `key: value` fields (such as `url` and `prompt` on WebFetch)
  rendered as fields instead of a monospace box, plan approvals (`Ready to
  code?` / `Here is Claude's plan:`) rendered as wrapped Markdown prose under
  **Plan approval**, the option buttons and their keys (`1`, `2`, `3`), and an
  **Open terminal view** button when the content is cut or the prompt form is
  unknown. In edit approval diff boxes, only lines with a `+` or `-` marker in
  the diff marker column (column 0 in unified diffs, or one space after the line
  number in numbered diffs) get addition or removal color, so unchanged lines
  whose text starts with `-` or `+` stay neutral. Monospace text in the prompt
  card, code blocks, inline code, tool output, and embed labels uses one shared
  painter (`mono_text`) that keeps thin `-` and `_` glyphs visible below zoom
  1.0.

#### A Claude Code permission form of any length (CONV-182)

The reader looked for a permission prompt in the last 80 rows only. The form
of a long plan starts above these rows. The heading of the plan was then not
there, so the reader took the plan for a command, and **Allow** sent no key. A
long command lost its card. A long new file lost its name.

- A Claude Code form starts below a solid rule in the first column. It holds
  its plan, command or diff between two dashed rules in the first column. When
  the reader finds the solid rule and both dashed rules, the full form is the
  prompt. Claude Code indents each text row of the form, so the text cannot
  draw such a rule. The numbered list, the rules, the table or the menu of a
  plan are thus only text of the plan.
- The search stops at the first row that starts in the first column and is not
  a rule. It also stops after 2000 rows, which is the limit of the reader for
  one read. Without the full frame, the rule with 80 rows applies as before. A
  plan that is longer than the limit is not a plan approval, and **Allow**
  stays in the terminal.
- `permission_tail_lookback_start` includes the form from its solid rule, also
  before both dashed rules are there. An incremental read thus gives the same
  document as a full read.
- When auto mode cannot check an action, Claude Code 2.1.357 shows the options
  **No** and **Yes** without numbers, with **No** first. The reader accepts
  this form only with a question, two or more adjacent rows that start with
  yes or no, exactly one marked row, and the key row with `esc to cancel`. The
  card has the tool and its detail, but no options, because no single key
  selects an answer. The person answers in the terminal.
- One time in a session, Claude Code can first show the notice **Auto mode
  can't check actions in this session**. It asks for a key and not for a
  permission for a tool. It stays an unknown prompt with **Open terminal
  view**.

Limits: the form without numbers and the notice give no `PermissionRequest`
hook. The reader does not set **Needs you**, because the attention state comes
from hook events.

#### A note about a dangerous command is a part of the approval (CONV-338)

Claude Code 2.1.358 can draw a note between a command and its question, for
example `Dangerous rm operation on possibly-empty variable path`. The note has
the gutter ` │` before each row, the same as the command. The reader took this
gutter for the frame of a question box. It then gave a fallback card without
answers, and **Allow** on an away device sent no key. The reason on the device
was that the terminal does not show the prompt. The length of the command had
no effect on this.

- A row with the gutter is a note only below the lower dashed rule of a form
  that asks `Do you want to proceed?`. The form must have its opening rule, the
  heading of a command and both dashed rules. Reason: the text of an MCP server
  has the same gutter, and a form of a tool without its heading must stay
  without answers. A corner of a box there still gives the fallback card.
- The note is in the description of the prompt, without its gutter. The person
  thus sees the danger before the answer.
- The note quotes the command, so its text is not trusted. The gutter stands
  before each row. Thus the text cannot draw a rule, a heading, a question or an
  option of the form.

Limits: the reader does not mark the note as a warning. The notice below a
terminal does not show the description.

#### A tool of an MCP server is not a command (CONV-323)

Claude Code asks `Do you want to proceed?` below a command, below a tool of an
MCP server, below a web search and below a file that it wants to read. The
reader took each of these forms for a command. The card of a tool thus had the
name `Bash`. A tool with a description had no answer buttons, because its
description has the same `│` at the left as a question of Claude Code.

- The heading directly below the opening rule tells which form this is. The
  opening rule must be there. Without it, a row of a long command can look like
  a heading, and the card then shows only a part of the request. The rule is
  thus the same for a command: a form without its opening rule stays in the
  fallback card, without answer buttons. Each row below the opening rule must be
  empty, start with a space or be a dashed rule.
- The heading `Tool use` is above text of the server and text of the model. The
  reader accepts only the full recorded form: the name with the server, `—` and
  `(MCP)`, then no arguments or arguments between exactly two dashed rules, then
  no description or `About the <name>:` with a `│` before each row, then the
  question. A name in `About the` must be the start of the name row and hold the
  server and the `—`. A row `This tool: <name>` is accepted too. Each different
  row gives the fallback card.
- Claude Code indents each row of an argument and puts `│` before each row of a
  description. Thus the text of a server or of the model cannot draw a dashed
  rule in the first column, a heading or a question of the form.
- The card shows the name, the arguments, the description and all answers. Each
  answer sends its own number. The label of the description is
  `Tool description`, because it is not text of the agent. The name and the
  description are plain text: the card shows control characters as escapes and
  does not use Markdown or links.
- Claude Code cuts a long name and a long description. The `…` and the hint
  `(ctrl+o to expand description)` stay on the card. Claude Code did not cut an
  argument in the recordings.
- The notice below a terminal shows one value of the request. For a tool of an MCP
  server, it shows neither the name nor all the arguments. **Allow** in the
  notice thus sends no key for this form and for a web search, and the person
  chooses on the card or in the terminal. **Deny** stays Escape (`SYNC-28`).

The limits:

- The name and the description come from the server. A server can give a tool a
  name that does not agree with its function.
- A command with a description of two or more rows stays in the fallback card,
  and so does a form with more than 2000 rows.
- When the panel does not hold the start of a plan, the card has the answers of
  the plan but not its text.
- The reader does not use colors for these forms.

#### Codex questions that can wait (CONV-127)

In default mode Codex can ask several questions and keep its main input box
open. A blocking choice card would take keys that belong to a new message.

- Only the live Codex tail can give a waiting card. Start at the input box.
  The three rows directly above it must be `• Queued follow-up inputs`,
  `  ? 2 questions` (or another positive count with the correct singular or
  plural) and `    shift+← to answer`. Only a suffix of the form ` · 20s`
  supplies a countdown. Use the seconds on the screen. No clock runs in
  the view. Codex 0.178 puts one empty row between these rows and the
  box. Accept only one row without text and without a link there.
- Read the queue before the layout pass can mark its two indented,
  colored rows as code. Check the preceding turn and fence state in
  each pass before accepting the group.
- In the 80 rows before the box, require the same number of consecutive
  question previews below the last person or agent marker. Each preview
  starts with `? ` in the first column. Join its indented continuations.
  Skip its list of choices. Codex 0.179 leaves an empty row between the
  choices when a choice needs more than one row, and two or more empty
  rows between the message of the person and the first preview. Accept
  both. One activity row can separate the previews
  from the queue. The spinner alternates between `•` and `◦`.
  The label starts with a letter. It can change or end in spaces.
  Check the final duration and the exact interrupt hint. For a cut
  hint, its ellipsis must reach the end of the input rule. Count
  display columns. Keep the earlier reply.
  Codex 0.178 can add a note on its background terminals after the
  hint, for example ` · 1 background terminal running · /ps to view ·
  /stop to close`. Remove only this note before the checks. The count
  must be a positive decimal number with the correct singular or
  plural. A cut note must end in `…` and agree with the start of the
  full note. Other text after the hint keeps the row from the group.
  Only a complete group can offer **Answer**.
- A status can have dim detail rows. While Codex compacts its context,
  the activity is `• Compacting context (4s • esc to interrupt)` and the
  dim row `  └ Making room to continue.` Codex 0.178 also writes the
  running command, for example `  └ /bin/bash -lc '…'`. Accept at most
  three detail rows: one dim `  └ ` row with text and up to two dim rows
  indented by four spaces, without a link. Do not check the text. The
  bold `esc` of the status row proves the group. Remove the status and
  its detail rows with the group. The same rule removes a status with
  detail rows directly above the input field. Before, only the exact
  compaction row was accepted, so the command row and the status stayed
  in the reply on away devices.
- Codex 0.178 in a terminal with a color theme writes its bold keys
  (`esc`, `shift+←`) in the theme's text color, for example
  `224;230;241`, not in the default color. The neutral RGB band rule
  above already reads its input field. Accept a gray
  that is not chromatic (the reader's color threshold) in place of the
  default color. A colored key or a key without bold stays text.
  It can also leave the last tool result directly above the status.
  Accept the group after a tool result as after a closed tool row.
  With a theme or without one, the previews can be in the window and
  still give the card. The theme does not change the preview rule.
- Codex can ask its questions directly after a tool result. The reader
  added the unindented preview rows to that result. The card was not
  accepted there, the divider rule saw previews above the status, and
  the status and queue rows stayed in the reply. Codex indents tool
  output, so a row that starts in the first column and is only in a
  chromatic color is a preview. When the first row of each preview is
  drawn so, without a link, accept the card after a closed tool result.
  A preview without color, with a default-color part or with a link can
  be tool output. It gives no card, as before.
- A redraw can leave the counter without its previews. At the live box
  check for the same three controls below a full activity row. Require
  a colored count and bold `esc` and `shift+←` keys. Keep the earlier
  reply and any tool summary. Put the count and shortcut in a divider
  outside the reply. On a desktop the notice owns no input. The proved status row
  stays the status of the document, so the panel is working: Stop and
  Esc keep their usual path and Send waits. Codex 0.178 shows
  `? for shortcuts` below the field also while it works, and its status
  row has a running timer, so the footer cannot prove an idle agent.
  Before, the field accepted a message unless an interrupt footer was
  present. The hook status of a real session already gave the working
  state, so the document now agrees with it. The question card is not
  used: it needs question titles that the terminal does not show. The
  document holds the count as the typed value `BlockBody::QuestionsWaiting`.
  The words of the notice come from that count. Other dividers hold text
  of the terminal, so a reader of the document must not find the notice
  from its words. A remaining partial preview, a fence,
  tool output and a plain-text copy keep their text.
  A fully opened form is a question card, or a read-only card with the
  title **Question in Terminal** (`CONV-128`).
- A Device Sync client without a terminal keyboard cannot press the
  shortcut of the notice (SYNC-170). The home sends the count in
  `ConversationBlock.waiting_questions` (field `7`) on the divider block.
  A peer that does not know the field shows the divider. A client can
  show one action for this block. The action sends `OpenWaitingQuestions`
  (field `13` of `ClientInput`) with the count that the person saw. The
  client holds no proof that the queue is still open, so the home makes
  the check. The home reads the live terminal again. It writes only the
  `Shift+Left` bytes when the Codex panel ends with the notice for the
  same count, the request is at most 5 seconds old and the panel has no
  paste or delayed submit in progress. In each other case it writes
  nothing and returns the cause. The key opens the form and selects no
  answer. The person reads the questions in the open form before an
  answer. The two desktops draw the divider and send no such request,
  because they have the terminal.
- A waiting card can show while Codex still works. Before, the card
  removed the status, so the view had no Stop button, Esc with a draft
  stayed in the field and no Stop window started. Only Ctrl+C in the
  terminal stopped the agent. Now the reader keeps the activity row as
  the status of the document, but only when the bold `esc` of the
  program proves it, as for the count notice above. A status row in plain
  text or with a cut hint gives the card without a status, as before.
  The panel state stays the waiting question, so the card, **Answer**,
  the message field and Send do not change. While the document has
  this card and an active status:
  - The composer shows **Stop** to the left of Send.
  - Esc in the message field is an interrupt, with a draft or with an
    empty field. The draft stays.
  - Stop and Esc use the working path of the Stop guard (CONV-29).
    The first key is sent once and starts the 600 ms Stop window. A
    repeated Esc or Ctrl+C from the composer in that window is not sent.
    Without the status, these keys use the idle path, as before.
  - The status line of the view shows the status text above the
    composer.

  Limits: the state is not Working, so the recovery of a stopped
  prompt and the release of a state that stays Working after Stop do
  not apply. A key typed in **Terminal** uses the terminal rule of the
  Stop guard. Away devices get the same document, with the status.
- Replace only this group with one last question block. The block ID is the
  first preview row. Each unanswered tab holds one question. No tab is
  active and there are no options or review answers. The title gives the
  count and the optional prompt gives the countdown. This form fits the
  existing `conversation-v1` question fields, so both desktops can use
  the same card and input rules.
- Only **Answer** on this Codex card sends `Shift+Left` (`1b 5b 31 3b 32 44`
  in hexadecimal). It opens the form and keeps the draft. The composer
  accepts an ordinary message with the same input field and delayed
  `Enter` checks as a new prompt. Check the same group again before
  the delayed key. An interrupt, a different group, unread output or
  an open form cancels the key. The message has no option digit.
  Answer the questions in the card of the open form (`CONV-128`). When
  the form is not proven, use **Terminal**. On an away desktop, such a
  form can switch the panel to the terminal fallback.
- The question list scrolls in the same space as the body of other cards.
  The title and **Answer** stay outside the list. A countdown update
  keeps the scroll position. A different group cancels a held click.
  After a click, wait for the card to change before sending another key.
  The away desktop compares the stream epoch, block ID and questions
  in the latest received document. A gap in updates blocks the action.
  The desktop checks that it has Full access and the home is reachable.
  Under the subscriber lock it checks for earlier pending input on
  this panel and checks the same document again. The fixed key goes
  into the ordinary ordered outbox with a 500 ms lifetime. The worker
  checks the same group again before dispatch. Only the current connection
  can send it. If the connection drops, check the panel before trying again.
  The key never approves a request or submits a choice. The home can
  still change during delivery.

#### Clicking during a local redraw (CONV-137)

The working symbol can change while the person clicks **Answer**. Each
redraw invalidates the previous read. A click between starting and
finishing the next read used to get lost even when the questions stayed
the same.

For a focused local panel, let the pending snapshot skip the usual
streaming delay. Poll the worker. If the read is incomplete, keep just
the request to open the form and return focus to the draft. Ask for
another layout pass within the current frame when possible. A later
frame can finish the check for up to 250 ms after the click. No frame
waits for the worker.

Use the same card key as the press. Keep the terminal instance, its
content generation and the last frame number. Drop the check on a new
screen, missing frame, different card, loss of focus or new input. The
existing composer checks the latest document and pending writes before
sending anything. After a successful write, the one-second opening
guard in CONV-127 takes over. The away desktop keeps its own delivery
checks.

#### One click gives one answer (CONV-161)

A click on a choice, **Submit** or **Skip** answers the card. The next card of
the same form can come to the same place before the second click of a double
click. That click is for the card that the person answered. Therefore the
second and third click of a double or triple click do not answer. Two clicks
at different places are not a double click, so a fast change of two ticks
stays possible. The rule is only for choices. A click on **Answer** of a
waiting question or on **Open terminal view** selects no answer.

A permission needs a click of the primary pointer button. `Enter` or `Space` on
a permission option that has the keyboard focus does not answer, because the
person can press that key for another control.

A question card always has text. If the reader proves a question but cannot
read its rows, the card says `Open Terminal view to answer.` and has the
button **Open terminal view**. If the program has choices that its screen does
not show, the card says `More choices are in Terminal view.` and has the same
button below the choices that it can offer (`CONV-246`).

#### One painted card gets one answer (CONV-250)

The agent can show its next prompt some milliseconds after an answer. The card
of that prompt comes later. A second key or click in this time reached the next
prompt, so the person could approve a command that no card had shown. The card
also gave no sign that the answer went out.

**Rule.** After an answer, the card says **Sent** in its top right corner. No
key and no click answers until a different card was painted in the frame before.
`Enter` with an own answer waits in the same way, and the draft stays in the
field. `Escape`, `Ctrl+C` and **Stop** always work.

- An answer is a choice, `Enter` or `Space` on it, **Submit**, **Skip** or an
  own answer. A tick, an arrow and a change of tab do not close the form, so
  they do not start the wait (`completes_card`).
- The wait has a limit of one second. The agent can lose a key, and it can ask
  the same thing again with a card that has the same content. After the limit
  the person can answer the card again.
- On an away device the card says **Sending** until the home gives a result for
  the answer. The limit starts after that result, because a slow link can hold
  the answer for a longer time. An answer without a result expires after 30
  seconds.

**Limits.** The rule knows a card only by its content. An agent that needs more
than one second to show a different prompt can get the second answer for that
prompt. An away device has cards for questions only. It answers a permission in
the prompt bar, which names its prompt.

#### The card shows an answer that got lost (CONV-305)

An away device sends the answer of a question card over a link. The home can
refuse the answer, and the link can lose it or its result. The card said
**Sending** and then became open again without a sign. The person could think
that the agent had the answer. A second press could also send a second answer
while the first one was on its way.

**Decision.** The away device keeps the receipt of each answer that it sent from
a card, and the card shows its state.

| State | Badge | Sentence | The card takes an answer |
| --- | --- | --- | --- |
| No result after 5 seconds | **Still sending** | No answer from the other device yet. | No |
| The link or the home goes offline after the press | **Waiting for network** | The answer is sent if the link comes back soon. | No |
| This device did not send the answer | **Not sent** | Answer not sent. Try again. | At once |
| The home refused it, and the same question is still open here | **Not accepted** | Answer not accepted: and the reason of the home | At once |
| The home has a different question or none | **Not accepted** | The question changed. Read it before you answer. | At once |
| No result after 30 seconds | **No result** | The answer may be lost. Check the card, then answer again. | At once |

- The answer can still arrive in the first two states, so a second press sends
  nothing. The options are dimmed.
- An answer without a result is not a proof that the agent did not get it. The
  home compares an answer that names its question with the open question
  (`SYNC-190`). An old hub does not know this field, and **Submit** and **Skip**
  are keys without a name. In these cases the sentence is "The answer may be
  lost. Check the terminal before you answer again."
- The home gives one result for two cases: its question changed, or other input
  went to the terminal before the answer. The away device does not read the
  English reason to find the case. It compares the question of the answer with
  the newest question that it has.
- A late result replaces **No result**. A late "delivered" removes the sign.
- The reason of the home is untrusted text. The card shows it as one line of
  plain text without control characters, with a maximum of 200 characters.
- The sentence is below the composer field, so the card has the same height in
  each state. A panel without room for the field has the sentence as the hover
  text of the badge. **Waiting for network** has only the badge and its hover
  text, because the panel shows already that the home is offline and the card
  must stay at its place (`SYNC-198`).
- **Submit** of a card with more than one choice can be two keys: a key to the
  submit row, and then Enter when the screen shows that row. The first key alone
  answers nothing, so its "delivered" does not remove the sign. The result of
  Enter decides. If the submit row does not show in 3 seconds, the device does
  not send Enter, and the badge is **Not sent**.
- The sign stays until the next press or until a different card is painted.

**Limits.** A tick has no sign in the first 5 seconds, and it does not block the
card in this time. An own answer has no such sign. A permission has no card on
an away device, and the panel notice reports its refusal. The wire format does
not change.

`card_space/answered.rs` holds the state. `answers_card` and `completes_card`
in `question_plan.rs` tell which actions wait and which actions start the wait.

#### The open Codex form (CONV-128)

Before, the open form had only a read-only card with **Open terminal
view**. After **Answer**, the person had to go to **Terminal** to choose.
On an away device without a terminal there was no answer at all. Thus
the open form of Codex 0.179 is a question card with its choices when
the screen proves the form. The proof is all of these items:

- the queue marker, one empty row, and an optional dim position such as
  `1 of 2`;
- the question in the color of the queue, with an indent of two spaces;
- choices with consecutive numbers from 1, exactly one of them with the
  cursor in bold, and `Other` as the last choice;
- the complete submit, skip and navigation keys in bold, and nothing
  below them.

The keys were tried in Codex 0.179.0:

- The digit of a choice chooses it and submits it. One write holds one
  digit, thus a click cannot choose a different row.
- On the `Other` row a digit is text. The card then writes `Up`
  (`\x1b[A`) and the digit in one write.
- An own answer writes the digit of `Other` and the bracketed paste in
  one write. `Enter` chooses the row with the cursor. Thus the `\r` goes
  out only when the terminal shows the same question with the cursor on
  the `Other` row. The check runs for not more than 3 seconds. Without
  this proof, no `\r` goes out, the draft comes back, and the card shows
  why.
- When the `Other` row already holds text, the card takes no own answer,
  because a second paste would join the first one.
- The position is a label. It is not a button, because Codex uses
  different keys for the first and the last question.
- `Esc` closes the form and does not stop the agent, so the card shows
  no **Stop**.

A screen that is surely the open form but does not prove each choice
keeps the read-only card **Question in Terminal**. Copying the choices
into the preceding reply changes who appears to have said them. Thus
the reply always stops at the queue marker. The rules below apply to
the read-only card.

Read the original rows before menu cleanup removes a selected option.
Require an exact, uncut match to the trailing fallback text, a valid
position and count, an indented question, consecutive choices with one
selection and the complete submit, skip and navigation hints. Check the
turn and fence state in the normal forward pass. Omit the previews with
the queue only when the group is complete and the current question
matches its preview across line breaks. Keep earlier answers.

A group with one question has no position row. Codex leaves that row
empty and shows only the submit, skip and main prompt hints. Accept this
form with two empty rows below the queue marker. A question text that
contains ` of ` is not a position. A cut menu or different shortcuts
can still leave extra text in the reply. The terminal stays available
for answering. The question card uses the wire fields that exist.

#### One send at a time in each composer (CONV-23)

The agent can put two pastes in one message if both arrive before
the first Enter. While a composer has an Enter pending, keep the next
message in the field. Check before the field takes the draft and
before the panel writes a paste. This keeps the text and files together.
It also keeps the second message out of prompt history. The person
can edit the draft or send it again when the panel permits a send.

The field clears after the first paste. To keep the message visible
until the scheduled Enter, the desktop borrows that panel's original
draft from the pending write. Show **Sending** with one bounded line
and a file count above the composer where space permits. When the
transcript fills the view, use the empty field hint. If the person is
already typing, use the normal Send hint where it fits. A hold, a card
or a refusal keeps priority. The preview never changes the transcript
height. Only the live program supplies the list of queued messages.
A question reply has no outgoing message row.

A view change adds no send. Each panel keeps its own deadline.
The local preview ends on cancellation or dispatch of Enter. If a
last step passes validation but dispatch refuses the key, return the
original draft to the same recovery path as a cancelled Enter. This
preserves the next draft and its files. The paste may already have
reached the terminal. Check before sending again.

On a mirrored desktop, hold a bounded preview and two local receipts
for each tracked submission. Keep up to 64 per composer. A later send
shows the newest pending preview and a count. Only a delivered outcome
for every recorded part of the paste and the matching Enter permits
**Sent to terminal** for two seconds. This says nothing about whether
the program has read the message. An offline panel can show **Waiting
for network**. After 15 seconds online with no result, report uncertainty
and accept a late result. For a failed, missing or discarded outcome,
warn for 15 seconds. A result never sends a key.
The status is transient and scoped to the current terminal and role.

When the home refuses all parts of the text, the agent has no part of
the message (`CONV-163`). Put the text and the files back in the field
and show the reason of the home as one line of at most 200 characters.
If the person already started the next draft, keep that draft and offer
the refused message in the list of unsent messages. Before this decision
the panel showed only **Delivery unknown**, and a refusal that came after
the Enter lost the message. This applies only to a full refusal. If a
part of the text arrived, or a result is missing, the terminal can hold
the text. The panel then keeps the cautious warning and gives no draft
back, because a second send could double the message. Nothing is sent
again by itself.

The reason of a refusal stays while the agent stays in its state
(`CONV-324`). The panel reads this state from the conversation of the
home. While the home is offline, the panel can read it from the terminal
of the mirror. A prompt that is on that screen gives the state "a permission
is open", although the home told the state of an agent that waits. Before
this decision, the panel took the other source for a change of the agent,
and the reason was gone after the new connection. The draft was there
without an explanation. Thus a state that the panel reads while the home
is offline does not remove a reason and does not become the state of the
reason. The panel compares the first state of the new connection with the
last state of the connection before it. A break then has the same result as no
break. If the agent changed during the break, the reason goes or stays as it
does for the same change on a connection that did not end. Thus a reason
that came while the agent waited also stays when the agent starts to work,
before, during or after the break, and goes when that work ends. A reason
that names an open prompt goes earlier, as `CONV-327` below tells. A new
draft, an empty field and a sent message remove the reason also while the
home is offline. Enter during the break sends nothing. The line below the
field is then `Draft not queued. Send it when connected.`, also when the
terminal of the mirror shows a prompt. That line ends with the break, because
the state of the agent does not tell when the home is back. The lines for a
paste in progress and for a full list of unsent messages follow the same rule:
each line goes when its cause goes. Limit: if the agent changed and came back
to the same state during the break, the panel cannot see it, and the reason
stays until the draft changes or a message goes. A local panel has no such
break.

A reason that names an open prompt goes when no prompt is open (`CONV-327`).
Such a reason tells the person to choose an option above or to press Esc.
Before this decision it stayed after the answer, while the agent worked and
no option was on the screen. All other reasons keep the rules above: an
unknown delivery, other text in the input field, a file that timed out and too
many files are still true when the prompt closes.

The state "the agent waits" is not proof that the prompt closed. The home
withdraws the conversation while a prompt is open, and the away panel then
shows the terminal and has the state of an agent that waits. A conversation
alone is also not proof, because the refusal can arrive before the home
withdraws the conversation. Thus the panel uses two signals in this order:

1. The home withdrew the conversation while the reason shows. The fallback is
   `ApprovalOpen` or `Unavailable`.
2. The home sends a conversation again, and no question, permission or menu is
   open in it.

`Unavailable` can also come without a prompt, for example from a home that
sends no conversations. This has no effect on other reasons, because only a
reason with the text of an open prompt uses the signal. For such a reason, the
home itself found an open prompt, and the second signal is still necessary.

Then the reason goes, and the draft stays. It is not important if the agent
works or waits after the answer. A second prompt that opens before the home
sends a conversation keeps the reason. While the home is offline, no signal
counts, as in `CONV-324`. A break between the two signals does not remove the
first one. If the prompt closed during the break, the reason goes with the
first conversation after it. If the prompt is still open, the reason stays.

The home sends only the text of a reason. `ComposerError::is_open_prompt_text`
compares it with the texts that this version gives for an open prompt. The
connection has no new field. Limits: a text from a home with another version
can be different, and that reason then keeps the rules above. The same applies
if the prompt opened and closed and the panel saw neither signal in its order.
If the home reads a half-drawn prompt as a conversation, the reason can go too
early. The prompt then shows again and still prevents a send. A local panel
reads its own terminal, and its reason already goes with the prompt.

On an away desktop, the field checks the connection and the online
state of the home that owns the panel before it takes a draft. The
panel checks again before it starts a send. When either check fails,
the field keeps the text and ready files. **Offline · Not queued**
appears where space permits. Reconnect and send the draft explicitly.
A later loss of connection can still affect delivery. Terminal input
and input already accepted for delivery keep their
[replay rules](device-sync.md#4-terminal-grid-export).

#### Composer PTY write table

One total function (`plan_composer_action_with_prompt`, with
`plan_composer_action` as its no-prompt wrapper) decides every byte that the
composer writes to the panel PTY from `(AgentKind, PanelAgentState,
QuestionCardForm, Option<PermissionPrompt>, draft, attachments)`. Every match
over state, question form and permission form is exhaustive with no wildcard
fallthrough. If a state does not permit free text, a submit is refused with an
inline reason and the draft stays in the field. When a delayed `\r` timer fires
after a paste, `DelayedTerminalWrites::advance_due_guarded` checks the live terminal
state again and drops the `\r` with an inline reason (restoring the draft) if
the state changed (a question card or permission prompt opened, the card form
changed, the agent exited, or an alternate screen started). A turn that starts
drops the `\r` only for an agent that does not take a message during a turn.
The **Model control** column below mirrors `plan_composer_action_with_prompt`
for `SelectModel` refusals (`OpenModelPicker` always emits `NoWrite` so opening
the picker never writes `/model` to the PTY); catalog-backed choices from the
anchored model picker (local or away) and remote `SetAgentModel` actions route
through `decide_model_switch`, `model_switch_step_state_allowed`, and
`HorizonApp::write_composer_pty_bytes`.

#### Stop restored-prompt recovery and non-empty input-field guard

When a person presses Stop (`Esc` or the stop button) before an agent such as
Claude Code emits any reply, the agent puts the stopped prompt back into its
own terminal input field. The desktop composer calls the shared `horizon-core`
rule (`StopPromptRecovery` and `check_input_field_for_composer_send`), driven
by the reader's live `AgentInputField` observation
(`extract_agent_input_field`):

- After Stop, Horizon watches the agent's input field for up to
  `STOP_RESTORE_OBSERVE_WINDOW` (1 s).
- If the field holds the exact prompt that the composer last sent (normalized
  for word-wrap and mid-word soft-wrap):
  - When the desktop composer is empty, Horizon moves the stopped prompt back
    into the composer draft so the person can edit and resend it.
  - When the desktop composer already holds another draft, Horizon keeps that
    draft untouched, stores the stopped prompt in prompt history, and shows a
    quiet **Stopped prompt kept aside** banner with **Swap into draft** and
    **Dismiss** so neither text is lost or merged silently. After **Swap into
    draft**, the banner holds the person's unsent draft (**Draft kept aside**);
    later automatic recoveries keep that swapped draft intact (recording any
    new stopped prompt in prompt history if the editor is also non-empty), and
    **Dismiss** moves the swapped draft into prompt history instead of dropping
    it.
  - Horizon clears the agent's input field in bounded screen-confirmed `Ctrl-U`
    (`0x15`) rounds (`2` presses per visual row, capped at
    `MAX_CLEAR_PRESSES_PER_ROUND = 16` and `MAX_CLEAR_ROUNDS = 8`), stopping as
    soon as the reader confirms `AgentInputField::Empty`.
- In a one-line Claude Code input box, the cursor can invert the first
  letter of `Press up to edit queued messages`. Testing that letter for
  dim text alone would leave **Send** blocked after a Stop. The light
  themes mute the other letters and do not dim them. The shared
  input reader and the queue reader recognize the same styled hint.
  The input reader can see the hint while the queue itself redraws.
  It reports an empty field even then. The same words typed in Terminal
  stay a draft and prevent a send.
- A person can send more messages during the turn. After Stop, Agy puts all
  the messages of its queue back into its field, one per line. Recovery
  compares the field with the newest messages of the turn (at most 16) and
  puts them back as one draft with their pictures. If the joined draft is
  over a composer limit, Horizon does not clear the field.
- If the field holds foreign text (text that does not match what the composer
  last sent, such as text typed in Terminal view), Horizon never clears it.
  Desktop composer submits are refused with
  `ComposerError::TerminalInputNotEmpty`, and local or remote model switches
  are refused with `ModelSwitchRefusal::TerminalInputNotEmpty` and zero bytes,
  until the field is empty. Direct terminal input passes unchanged so the
  person can edit or clear the field in Terminal view.
- In Codex, the row `■ Conversation interrupted ...` (such as
  `■ Conversation interrupted - use /feedback if something went wrong`) with
  the rows that it wraps to ends the person bubble and becomes the quiet
  `Conversation interrupted` divider (`CONV-106`). Each other top-level `■ `
  notice outside a tinted person band (a stream error or a usage limit, for
  example) ends the person bubble and renders as an agent notice line.

| Panel state / card form | Submit text | Stop button | Digits `1`..`9` (empty) | `Esc` / `Ctrl+C` (empty) | `Shift+Tab` (empty) | `Tab` / `Left` / `Right` (empty) | `Enter` (empty) | `Space` (empty) | `Up` / `Down` (empty) | Slash popup | Model control |
|---|---|---|---|---|---|---|---|---|---|---|---|
| `WaitingForInput` | Paste + delayed `\r` | `\x03` | No write | `\x1b` / `\x03` | `\x1b[Z` | No write | No write | No write | History (local) | Open | Paste + delayed `\r` (if recorded) |
| `Queued` | Paste + delayed `\r` | `\x1b` (Grok: `\x03`) | No write | `\x1b` / `\x03` | `\x1b[Z` | No write | No write | No write | History (local) | Blocked | Refused (`QuestionRequiresChoice`) |
| `Working` | Paste + delayed `\r` (Claude Code, Codex, agy; no slash command), else refused (`AgentBusy`) | `\x1b` (Grok: `\x03`) | No write | `\x1b` / `\x03` | `\x1b[Z` | No write | No write | No write | History (local) | Blocked | Refused (`AgentBusy`) |
| `PermissionOpen(Parsed)` | Refused (`PermissionRequiresChoice`) | `\x1b` (Grok: `\x03`) | Option bytes (`send_bytes`) | `\x1b` / `\x03` | No write | No write | No write | No write | No write | Blocked | Refused (`PermissionRequiresChoice`) |
| `PermissionOpen(Unknown)` | Refused (`UnknownPromptRequiresTerminal`) | `\x1b` (Grok: `\x03`) | No write | `\x1b` / `\x03` | No write | No write | No write | No write | No write | Blocked | Refused (`UnknownPromptRequiresTerminal`) |
| `OverlayOpen` | Refused (`OverlayRequiresTerminal`) | `\x1b` (Grok: `\x03`) | No write | `\x1b` / `\x03` | No write | No write | No write | No write | No write | Blocked | Refused (`OverlayRequiresTerminal`) |
| `SingleSelect` (`free_text` `1`..`9`) | Digit + paste + delayed `\r` | `\x1b` (Grok: `\x03`) | Option digit (`1`..`n`) | `\x1b` / `\x03` | `\x1b[Z` | If `tabs > 1` | `\r` | No write | `\x1b[A` / `\x1b[B` | Blocked | Refused (`QuestionRequiresChoice`) |
| `SingleSelect` (no free text or `> 9`) | Refused (`QuestionRequiresChoice`) | `\x1b` (Grok: `\x03`) | Option digit (`1`..`n`) | `\x1b` / `\x03` | `\x1b[Z` | If `tabs > 1` | `\r` | No write | `\x1b[A` / `\x1b[B` | Blocked | Refused (`QuestionRequiresChoice`) |
| `MultiSelect` (`free_text` `1`..`9`) | Digit + paste + delayed `\r` | `\x1b` (Grok: `\x03`) | Option digit (`1`..`n`) | `\x1b` / `\x03` | `\x1b[Z` | If `tabs > 1` | `\r` | Space | `\x1b[A` / `\x1b[B` | Blocked | Refused (`QuestionRequiresChoice`) |
| `MultiSelect` (no free text or `> 9`) | Refused (`QuestionRequiresChoice`) | `\x1b` (Grok: `\x03`) | Option digit (`1`..`n`) | `\x1b` / `\x03` | `\x1b[Z` | If `tabs > 1` | `\r` | Space | `\x1b[A` / `\x1b[B` | Blocked | Refused (`QuestionRequiresChoice`) |
| `Review` | Refused (`QuestionRequiresChoice`) | `\x1b` (Grok: `\x03`) | Option digit (`1`..`n`) | `\x1b` / `\x03` | `\x1b[Z` | If `tabs > 1` | `\r` | No write | `\x1b[A` / `\x1b[B` | Blocked | Refused (`QuestionRequiresChoice`) |
| `Fallback` | Refused (`QuestionRequiresChoice`) | `\x1b` (Grok: `\x03`) | No write | `\x1b` / `\x03` | No write | No write | No write | No write | No write | Blocked | Refused (`QuestionRequiresChoice`) |
| `Starting` | Refused (`AgentStarting`) | No write | No write | No write | No write | No write | No write | No write | No write | Blocked | Refused (`AgentStarting`) |
| `Exited` | Refused (`AgentExited`) | No write | No write | No write | No write | No write | No write | No write | No write | Blocked | Refused (`AgentExited`) |
| `AlternateScreen` | Refused (`AlternateScreenActive`) | No write | No write | No write | No write | No write | No write | No write | No write | Blocked | Refused (`AlternateScreenActive`) |

For `MultiSelect` in Claude Code, `Enter` (empty) and the delayed `\r` of
**Submit text** first write `\t`. The `\r` goes out only on the checked row
that [the next section](#submit-of-a-multi-select-question) defines.

The option **Tell Claude what to change** of a Claude Code plan does not answer
the plan (`CONV-252`). Its digit moves the cursor to a text field of the form.
The Conversation has no field for this text, and its message field refuses text
while a choice is open. Therefore the option writes its digit and then shows
the Terminal view with the keyboard in it. The person writes the change there.
While the cursor is in that field, a digit is text. Therefore each option of
that card then shows the Terminal view and writes nothing. The rule needs the
exact label and a form of a plan: a plan that the reader proves from its frame
(`PermissionPromptKind::Plan`), or a first option that is a known answer to a
plan. A short terminal does not show the first rows of the frame, and then only
the options prove the form. Limit: if a short terminal hides the top of the
form and the reader does not know the first option, it cannot tell the plan
from another prompt. The option then writes its digit, as in another prompt.
Claude Code draws the text of the person in the place of that label. Therefore the reader gives the last option of a plan its
label back when the row `shift+tab to approve with this feedback` is directly
below it. The text and this row wrap in a narrow terminal, so the reader joins
the rows that start at the column of the label. An empty row, a row further to
the left and the text of the plan do not count. If the reader finds no such row
and does not know the label as an answer to a plan, it cannot tell the text
field from an answer. That option then shows the Terminal view and writes
nothing. If the cursor is on that option, each option of the card does this.
The card does not show the text that the reader replaced. The same words in the
options of another prompt do not change the view. The view stays Terminal until
the person changes it. A choice that shows the Terminal view is not an answer.
Therefore the card does not show **Sent** (`CONV-250`) when the person goes
back to the Conversation, and it takes the next choice at once. A field for the
change in the Conversation is a possible later step.

A panel without a conversation document shows Terminal view. A kept draft
can still occupy the field below it (`CONV-102`). The `Starting` state covers
the short window where a document exists before the process starts
(`AgentProcessLife::NotStarted`).

#### An older form above the open form

A full repaint can move an old Claude Code form into the history, directly
above the form that is open now. The digit `1` is `Red` in one form and
approves a command in the other. The card must thus never show the older form.

The reader looks for the open form only below the key row of the form before
it. A key row starts with `Esc to cancel`, `Enter to select` or
`↑/↓ to navigate`, contains `Esc to cancel`, and has a rule from the first
column as the next row with text. The rule is necessary, because a command can
print the text of a key row. Claude Code indents the text of a command, so that
text cannot hide the lines above it. The rule applies to questions and to
permission prompts.

Limits: when a narrow terminal breaks the key row inside `Esc to cancel`, the
reader does not find the end of the older form. The rule applies to Claude Code
only.

#### The rows of an open Claude Code question (CONV-245 to CONV-247)

The reader makes a card with choices only when it can explain each row of the
form. One unknown row gave a card with the title `Question` and no choices, and
rows of the reply could go away with it. This occurred in three cases: a list,
a table or a rule in the reply above the form, a form that Claude Code shortens
because its terminal has too few rows, and an own answer that is already typed.
One rule for the bounds of the form and one rule for its rows replace the
fallback. They are in `reader/claude/form_rows.rs` and
`reader/claude/question.rs`.

1. **The top of the form is its rule (`CONV-245`).** Claude Code draws a rule
   from the first column above the form, and it indents the reply and the text
   of a command. The reader finds the row with the cursor and uses the nearest
   such rule above it. Text above this rule is never part of the form. Thus
   the reply keeps its list, its table and its own rule. A rule directly above
   a numbered row, such as the rule above `Chat about this`, is in the form. If
   there is no rule above the form, the reader uses the bounds that it used
   before.
2. **The bottom of the form is its key row.** A narrow panel breaks the key row
   over two or three rows. The reader joins them, so no part of the key row is
   text of an option.
3. **A shortened form shows only its visible choices (`CONV-246`).** When the
   terminal has too few rows for the form, Claude Code replaces choices with
   `+4 more options` or `↑ 1 more line · +4 more options`, and it draws `↑` or
   `↓` in front of a number. With the default of **Keep a wide terminal in
   agent panels**, the terminal has a minimum of 30 rows, so only a longer form
   is shortened. When this setting is off, the terminal has the rows of the
   panel, and a short panel shortens most forms. This count is a row of the
   form only directly above the key row, in a form that has the `Ask` row at
   its top and the keys of a question at its end. The card offers the visible
   choices, says that more choices exist and opens the terminal. It takes no
   typed text, because the row for an own answer is not on the screen.
4. **A typed own answer is the last choice (`CONV-247`).** Claude Code shows the
   typed text in place of `Type something`. In a form with the `Ask` row and
   the keys of a question, the last row is thus a choice with that text. Its
   digit gives the same answer again. The card takes no other text for this
   question.

The digit of a choice is its place in the list of the card. A list that starts
below the first choice would thus send a wrong digit. The card of a scrolled
list has the question and the terminal button, and no choices. A shortened
multi-select question has the same card, because its key for **Submit** scrolls
the list first.

A shortened form does not show its first choice while the cursor is on a typed
own answer. The own answer is the last row, and Claude Code removes choices from
the top to keep the row with the cursor on the screen. Thus the list is a
scrolled list, and no digit of the card can become a letter of that answer.

The message field sends its Enter a short time after the text of an own answer.
This Enter goes out while the cursor is on the own answer, also when a long
answer shortens the form. If the cursor is on a choice, the reader now knows the
choices of the form, and Horizon does not send the Enter, because it would
select that choice. The text comes back to the field.

Limits: when the cursor is on a typed own answer of a question with one answer,
each key is a letter of that answer, so the card has no choices and opens the
terminal. In a terminal of 40 columns, Claude Code removes the keys that switch
between questions. A form with more than one question then has a card with the
choices of the open question, but the row with the titles of the questions
stays in the reply.
A form without the `Ask` row does not get rules 3 and 4, because no other row
proves that the text is a question.

#### Submit of a multi-select question

In Claude Code, `Enter` on an option row or on the own-answer row of a
multi-select question ticks that row. It does not submit. A digit is a letter
of the answer while the cursor is in the own-answer row. A card that writes
`\r` or a digit without knowledge of the cursor row can thus give a wrong
answer.

1. The reader gives each question a `focus`: `Choice`, `OwnAnswer` or
   `Submit`. `Submit` is the row `Submit` or `Next` below the options. The
   protocol carries the value as `ConversationQuestionFocus`. A home without
   this field gives `Choice`.
2. The **Submit** button and `Enter` write `\t` when the cursor is on a
   different row. Then they wait until the terminal shows the same question
   with the cursor on the `Submit` row, and only then write `\r`. The check
   runs each 50 ms for not more than 3 seconds. Without this proof, no `\r`
   goes out, and the card shows why. When the cursor is already on the
   `Submit` row, `\r` goes out immediately.
3. A digit from the card, and the digit before a typed answer, get the prefix
   `Up` (`\x1b[A`) when the cursor is in the own-answer row. The two keys go
   out in one write.
4. A typed own answer of a multi-select question is one more ticked option.
   Its digit removes the tick and sets it again.
5. A second answer to the same card does nothing while the first one waits
   for its row.
6. agy submits a multi-select question with `Enter` on an option row. For
   agy, the checked row is thus `Choice`, and a cursor on its `Write-in` row
   gets `Up` first. The digit of the `Write-in` row opens its text field, and
   one `Enter` in this field submits the ticks and the text.
7. `Question.cursor` is the option under the terminal cursor of each open
   question of Claude, Codex and agy, with one choice or with several. It is
   absent when the cursor is on the own-answer row (`focus` is then
   `OwnAnswer`) or on the `Submit` row. A review of the answers, a queued form
   and the fallback card never have it. A receiver can thus use the cursor as
   proof that the question takes the keys of an answer. A receiver without
   this rule ignores the field for a question with one choice, and an older
   sender sends it only for a multi-select question.
   The card uses the cursor only for a multi-select question
   (`Question::cursor_option`). It gives this row a light fill and keeps it in
   view, because `Space` ticks this row in the terminal. A ticked row gets the
   light fill on top of its accent color, because `Space` removes its tick.
   Without a cursor on an option, the card does not forward `Space`.
8. On an away device, `\t` goes out while the text of the own answer still
   waits for its `\r`. The composer keeps the draft until the home accepts
   the `\r`. If the home refused the text, no `\t` or `\r` goes out, and the
   card shows the reason of the home.
9. agy takes `Enter` without a tick as an empty answer. For agy, **Submit** is
   thus off until an option has a tick, and `Enter` writes nothing. An own
   answer from the field still goes out. Claude Code shows its review page
   first, which says that the question has no answer. **Submit** stays on
   there. The card shows this page with its two choices, also when only some
   of the questions have an answer. The reader accepts the page only when
   each question of its header has its answer row, because the header of an
   open question looks the same. Test:
   `the_last_page_has_its_choices_when_a_question_has_no_answer`.
10. **Skip** goes to the next page of a form with several questions. agy gets
    `Right`. Claude Code gets `\t`, and its last question goes to the review
    page. On the last question of agy, and on an only question, **Skip** is
    `Escape`, which closes the form without an answer. `Right` and `\t` keep
    the ticks as the answer. **Skip** is thus off when an option has a tick
    and the key goes to a next page.

`question_submit_refusal` and `question_skip_refusal` hold rules 9 and 10. The
card uses them for its buttons, and the plan of the bytes uses them again, at
home and on an away device. The plan reads the open question at the time of
the press, so a card that is behind the terminal sends nothing. Tests:
`a_submit_without_a_tick_is_refused_where_it_sends_an_empty_answer`,
`a_skip_that_would_keep_the_ticks_is_refused`,
`submit_and_skip_use_the_keys_of_the_open_question` and
`submit_and_skip_are_off_when_their_keys_would_give_a_wrong_answer`.

Limits: a device without this rule still writes a `\r` of its own. The home
checks the row for such a device after an own answer (`SYNC-172`).

#### Composer key consumption and draft-change rules

While a permission prompt or a choice-only question is open, a person can type
a draft (for example to prepare a later message or to keep text that was
already in the field). To prevent an accidental key from silently changing what
`1` or `2` does:

- Whitespace-only input (`Space`, `Tab`, `Shift+Enter`, or a whitespace-only
  paste) on an empty or whitespace-only draft is consumed and never makes the
  draft non-empty in any `PermissionOpen` or `QuestionOpen` state.
- Option keys answer the open prompt or question whenever the draft is empty or
  whitespace-only (with no attachments).
- When the draft holds non-whitespace text or an attachment, option keys are
  off so typing continues normally. The active card shows a single notice that
  option keys are off until the draft is cleared (while clicking an option
  button still answers), without repeating it in the composer action row; a
  refused `Enter` replaces that notice with the inline refusal reason until
  the panel state changes, the draft changes, or a send succeeds. One total
  function (`plan_composer_messages`) maps `(PanelAgentState,
  has_non_whitespace_draft, ComposerLastSendResult)` to visible guidance and
  inline refusal so an empty field with no send attempt shows no refusal text
  in any state, and a finished-turn summary (including one with a background
  shell count such as `1 shell still running`) stays idle with a quiet dim dot
  and accepts new messages on both local and away panels. Clearing the draft
  (for example with `Backspace`) turns option keys back on.

One total function (`plan_composer_key_rule`) states all three outcomes for
each `(PanelAgentState, ComposerKeyClass)` cell as `write / consume / draft`
(`W` = write PTY bytes, `R` = refuse with inline reason, `-` = no write;
`C` = consume event before text field, `P` = pass to text field;
`D` = may change draft, `N` = draft unchanged). Both `plan_forwarded_key` and
the composer widget derive their behavior from this table. While the slash
popup or anchored model picker popup is open, popup keys (`Up`, `Down`,
`Enter`, `Right`, `Left`/`Backspace`, `Esc`) are consumed by the popup and
write zero PTY bytes, including `Esc` while `Working`.

| Panel state / card form | `SubmitText` | `ShiftEnterEmpty` | `OptionKey` | `Esc` / `CtrlC` | `ShiftTab` | `Tab` / `Left` / `Right` | `EnterEmpty` | `SpaceEmpty` | `ArrowUpDown` | `WhitespaceOnlyInput` | `DraftEdit` |
|---|---|---|---|---|---|---|---|---|---|---|---|
| `WaitingForInput` | `W/C/D` | `-/C/D` | `-/P/D` | `W/C/N` | `W/C/N` | `-/P/D` (`Tab`), `-/P/N` (arrows) | `-/P/N` | `-/P/D` | `-/P/D` | `-/P/D` | `-/P/D` |
| `Queued` | `W/C/D` | `-/C/D` | `-/P/D` | `W/C/N` | `W/C/N` | `-/P/D` (`Tab`), `-/P/N` (arrows) | `-/P/N` | `-/P/D` | `-/P/D` | `-/P/D` | `-/P/D` |
| `Working` | `W/C/D` for agent panels, else `R/C/N` | `-/C/D` | `-/P/D` | `W/C/N` | `W/C/N` | `-/P/D` (`Tab`), `-/P/N` (arrows) | `-/P/N` | `-/P/D` | `-/P/D` | `-/P/D` | `-/P/D` |
| `PermissionOpen(Parsed)` | `R/C/N` | `-/C/N` | `W/C/N` | `W/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/P/D` |
| `PermissionOpen(Unknown)` | `R/C/N` | `-/C/N` | `-/P/D` | `W/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/P/D` |
| `OverlayOpen` | `R/C/N` | `-/C/N` | `-/P/D` | `W/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/P/D` |
| `SingleSelect` (`free_text` `1`..`9`) | `W/C/D` | `-/C/N` | `W/C/N` | `W/C/N` | `W/C/N` | `W/C/N` if `tabs > 1`, else `-/C/N` | `W/C/N` | `-/C/N` | `W/C/N` | `-/C/N` | `-/P/D` |
| `SingleSelect` (no free text or `> 9`) | `R/C/N` | `-/C/N` | `W/C/N` | `W/C/N` | `W/C/N` | `W/C/N` if `tabs > 1`, else `-/C/N` | `W/C/N` | `-/C/N` | `W/C/N` | `-/C/N` | `-/P/D` |
| `MultiSelect` (`free_text` `1`..`9`) | `W/C/D` | `-/C/N` | `W/C/N` | `W/C/N` | `W/C/N` | `W/C/N` if `tabs > 1`, else `-/C/N` | `W/C/N` | `W/C/N` | `W/C/N` | `-/C/N` | `-/P/D` |
| `MultiSelect` (no free text or `> 9`) | `R/C/N` | `-/C/N` | `W/C/N` | `W/C/N` | `W/C/N` | `W/C/N` if `tabs > 1`, else `-/C/N` | `W/C/N` | `W/C/N` | `W/C/N` | `-/C/N` | `-/P/D` |
| `Review` | `R/C/N` | `-/C/N` | `W/C/N` | `W/C/N` | `W/C/N` | `W/C/N` if `tabs > 1`, else `-/C/N` | `W/C/N` | `-/C/N` | `W/C/N` | `-/C/N` | `-/P/D` |
| `Fallback` | `R/C/N` | `-/C/N` | `-/P/D` | `W/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/P/D` |
| `Starting` | `R/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` |
| `Exited` | `R/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` | `-/C/N` |
| `AlternateScreen` | `R/C/N` | `-/C/D` | `-/P/D` | `-/C/N` | `-/C/N` | `-/P/D` (`Tab`), `-/P/N` (arrows) | `-/P/N` | `-/P/D` | `-/P/D` | `-/P/D` | `-/P/D` |

#### Clear the context of an agent (CONV-335)

A person who starts a new subject wants an agent that forgets the old one. Before
this decision, the person typed the command of the agent as a message, and a draft
in the composer had to go away first.

**Decision.** The composer has a button **Clear context** directly to the left of
**Send**. It types the command of the agent itself, after a confirm.

- **One table decides which agent has the button.**
  `horizon_conversation::clear_command_for_agent` gives the command. Claude Code and
  Codex have `/clear`. An agent without a command that a recording of the real program
  proves has no button.
- **The button is as quiet as the controls beside it.** When the row has no room for
  the label, the button is an icon with a tooltip. When it has no room for the icon, the
  button does not show. Only the widths decide this. **Send**, **Stop**, the model and
  the count of files keep their space.
- **A card asks first and tells what the person loses.** `clear_context_effect` beside
  the command table gives the text for each surface. The conversation of Claude Code
  stays readable. Codex erases its screen and its scrollback, so the card says that the
  messages also disappear. A Claude Code panel that Horizon knows to run without its
  hooks gets the text of Codex, because the hooks prove the clear to the conversation.
  An away device does not know the hooks of the home and shows the usual text of Claude
  Code.
- **The card keeps the keyboard.** It opens above the composer. The keyboard starts on
  **Cancel**, so `Enter` alone never clears the context. `Tab` goes between the two
  buttons, and `Escape` cancels. The focus then goes back to the message field. The
  card closes when the agent leaves its waiting state.
- **The rule of the model picker decides when the button is on.** The agent must wait
  for a message, with no prompt, question, card or menu open. In each other state the
  button is off, and its tooltip gives the reason. A text in the input line of the
  terminal, a model change, a message on its way and a clear that runs also refuse it.
  Horizon examines the state at the click, at the confirm and directly before each write.
- **The command never joins another text.** It is an action of its own
  (`ComposerAction::ClearContext`), not a message. It does not read or change the draft
  or its files, and Stop recovery does not know it. Horizon does not remove the text of
  a person from the input line of the terminal. It refuses the clear with a reason.
- **On this computer, one worker thread does the clear** (`ClearContextJob`). The input
  of away devices waits during this time and then goes to the new conversation. The
  worker types the command only into an empty input line that it reads at that moment.
  It writes the Enter only when the line shows the command alone, the agent still waits
  and the terminal got no other input. The input counter and the write are one step.
- **The menu of the agent must select the same command** (`CommandMenu`). The agent
  opens a menu when a command stands in its input field, and an Enter runs the selected
  row of that menu. Claude Code draws the menu below the field with the marker `❯`.
  Codex draws it above the field with the marker `›`. Exactly one row is between the menu
  and the field of Codex. It is empty when the field has a background. It is a line when
  the terminal answered the question of Codex for its colors late, because Codex then
  draws its field between two lines until it ends. Each other row there gives no proof of
  a menu. A person can have a command of their own with a similar name. So the Enter goes out only when exactly one row has the
  marker and that row has exactly the command as its name. A color or a fixed time does
  not prove the selected row. A screen without a menu gets no Enter, because the agent
  can still draw the menu. The home of an away device uses the same rule.
- **On an away device, the command is one input with its Enter** (`SYNC-183`,
  `SYNC-204`). The home examines its live input field. There is no way with two inputs,
  because a text of another person could come between them. An older home or a home that
  cannot prove its field refuses the clear, and the device shows a notice.
- **One confirm types the command one time.** Horizon never sends it again by itself.
  When no result comes, the notice asks the person to look at the terminal.
- **A command without its Enter goes out of the line again** (`TakeBack`). A command
  that stays joins the next message, or an Enter of a person runs it later. The writer
  sends `Ctrl+U` one time, and only when the line shows exactly the command that it
  typed and the terminal got no other input. `Escape` closes only the menu, so Horizon
  does not use it. Then the line must be empty. When nothing proves that, the notice
  says that the command can still stand there. A prompt, a question or an input of a
  person also ends the take back. The text of an ordinary message stays in the line, as
  before, because the person can read it there and send it.
- **A message waits for the end of a clear.** **Send** and a model change are refused
  during that time, and the draft stays. The answer to a prompt still goes out. A
  command that stands in the line for another reason also refuses the next message.
- **A stop does not reach an agent that clears its context** (`clear_holds_interrupt`).
  Claude Code can wait some seconds for its `SessionEnd` hook after the Enter. An
  `Escape` or a `Ctrl+C` in that time does not stop the clear, and it puts the command
  back into the input line. So **Stop** and its keys write nothing while a clear is on
  its way, for one second after its Enter, and while the status names that hook. A clear
  on this computer that has no Enter yet ends and takes its command back. In each other
  case, a notice says that a stop has no effect. The home applies the same rule to the
  keys of away devices. A key that answers a prompt, and a key in the Terminal view, go
  to the terminal as before.

**Limits.** A clear on this computer can take 9 seconds when the terminal does not show
the command. A prompt that opens after the last look and before the agent reads the
Enter is the remaining gap, as in `SYNC-183`. For one second after an input to its
terminal, a home refuses the command of an away device. In a narrow terminal, the agent
can cut the status that names its hook. Then only the first second holds a stop.

### 7. Embeds are the extension point

An embed is a block with a kind, an asset reference, a size and a fallback
text.

1. The crate finds an embed: an attached file, a file path in a tool call or
   an image in Markdown. A path in a tool call must name one file that the
   home can find (`CONV-144`): a glob pattern makes no embed, a variable gets
   the literal value that the same command gives it before a command word and
   outside single quotes, and a path with an unknown
   variable makes no embed, a relative path
   after `cd <folder>` in the command gets that folder until `popd` or the end
   of the subshell (`( ... )`) goes back, and a bare file name
   in a result line (for example from `ls`) makes an embed only after a known
   output prefix such as `Wrote `. A path in a tool call is a guess. Its card
   shows only when the file is found (`CONV-194`).
2. The block reserves its space from the size before the content is there.
3. A surface gets the content only when the block is in view, through the
   panel file path. `PanelConversationAssetSource::from_panel*` populates
   `agent_output_dirs` with each local agent kind's known non-credential
   artifact, image-cache, and scratch subdirectories (`default_agent_output_dirs`,
   honoring `CLAUDE_CONFIG_DIR` and `CODEX_HOME` when set to absolute paths,
   otherwise below the user's home folder), keeping root agent configuration
   folders and transient/mirror panels excluded, so both the desktop
   conversation view and the home picture server (`conversation-pictures-v1`)
   resolve inline agent screenshots under identical confined rules. A visible
   `Missing` image is re-checked off the UI thread
   when the document revision advances or after a bounded exponential backoff
   (2 s to 30 s) on active frames, without per-frame stats and without idle
   repaints. A `Refused` path is never re-checked unless panel roots change.
4. A surface has one small drawer for each kind. An unknown kind shows the
   fallback: the file name and an **Open** control.

**A click on a picture opens the preview window of Horizon (`CONV-93`).**
Context: on a local panel the click started an external viewer. On a mirrored
panel the click and **Open** did nothing, because the path names a file on the
home. A person could thus not see a large picture in full size.

Rule: a click on the picture or on its **Open** opens the preview window that a
click on a path already uses (`file_open/conversation.rs`).

- A local panel decodes the file with the roots of its picture card, so the
  window reads no file that the card cannot read. When the card failed with
  `TooLarge` or `DecodeError`, the program of the desktop opens the file.
- A mirrored panel first asks the home for the original with the panel file
  fetch. When the home does not send it, the window asks for the copy that the
  card uses (`conversation-pictures-v1`). The reason is that the home already
  gives that copy to the device, so the fallback opens no new file and needs no
  new permission. The longer side of the copy is at most 1600 pixels. The
  window says that it shows a smaller copy, and gives the cause.
- When the home sends neither, the window gives the cause of the missing
  original. An offline home gets no request.

Limit: a file row, for example a PDF, keeps its rule. The person downloads it
on a mirrored panel.

**Open** on a file row, **Show in folder** and a link start the handler of the operating
system through `horizon_core::open_url`. Horizon collects the exit status of
that handler on a thread of its own, so an ended handler does not stay in the
process table as a defunct process, and the caller does not wait for the
opened program (`ended_opener_leaves_the_process_table`).

The first kind is `image`. A later kind, for example a document page, adds a
drawer and no new message type.

#### Shared picture size rule for every client

Every client (desktop local view, desktop away view, and any other away client)
sizes a picture from its original pixel dimensions (`original_width` x
`original_height`), using one shared rule:

- **Inline conversation embed box:** preserve the exact aspect ratio inside the
  reading column, never upscale beyond `1` logical point per file
  pixel (at most `2` screen pixels per file pixel on a 2x display), and bound
  the box height to `[64, 420]` logical points (scaled by the text size of the
  panel). One helper (`embed::image_embed_total_height`
  with `IMAGE_CAPTION_HEIGHT = 26.0` pt and integer logical-point rounding) and
  the shared container width helpers in `blocks.rs` compute the exact height
  for the actual column width across `virtual_list/estimate.rs` (consulting
  `EmbedPainter::known_image_size`), `measure_image_embed_height`, placeholder
  paint, and decoded picture paint so layout shift is 0 px whenever dimensions
  are known. Unknown-size pictures use a fixed `188.0` pt standard box at 1x.
- **Width of the picture card on the desktop:** the card is as wide as its
  picture, at least 480 points (scaled by the text size of the panel) and at
  most the reading column. Thus the card fills the column of a panel 520 points
  wide or less. A picture is not made larger than its file, so a
  card with the width of a very wide column would be an almost empty box. The
  least width keeps the caption and **Open** on one line. The width comes from
  the box of the row, thus it is the same while the picture loads, after it
  failed and after it arrived. The standard box has the least width. The
  height does not change
  (`picture_card_is_as_wide_as_its_picture_in_each_state`).
- **One reserved box for each picture row (from the 2026-12 smoke round):**
  a picture row has the same box while it loads, after it failed, while it is
  retried and after the picture arrived. One function
  (`ImageEmbedPaintState::box_size`) gives the box of each state to the
  measure step and the paint step, and the failed state paints its reason in
  that box and not in a short row. A size that arrives late does not change a
  box that the reader sees: when the standard box was on the screen for the
  `120 ms` anti-flash delay or longer before the first size arrived, the row
  keeps the standard box, the picture is fitted into it with its aspect ratio,
  and the caption shows the size of the file
  (`image_cache/standard_box.rs`, on the monotonic clock of the cache). A size
  that arrives before that time gives the row the box of its size
  (`[-96, +260]` pt bounded shift). A row that keeps the standard box takes the
  box of its size only when no part of the row is on the screen, where the
  scroll anchor holds the visible lines in position (`CONV-61`), or when the
  panel opens again. Tests of the first size use the cache clock so the time
  spent encoding and decoding the picture cannot decide which box the reader
  sees. One total pure function (`visual_for` in
  `image_cache/entry.rs`, with no wildcard arm) decides the painted visual for
  every `(entry state, gate phase, dimensions, motion)` combination, and gate
  scheduling derives from it. `AntiFlashDelay` is returned only while the gate
  is `Pending` (at most `120 ms`) or for the single-frame upload handoff
  (`HandoffFrame`). Visible pictures queued for probe (`QueuedForProbe`,
  including unknown-size pictures when the probe budget is full), queued for
  decode (`QueuedForDecode`), actively `Probing` or `Decoding`, or awaiting
  upload (`HandoffFrame`, excluding `ReprobingMissing`) all run
  `PlaceholderLoadingGate` to show the rounded-8 skeleton (`BORDER_SUBTLE` 1 px
  border, `blend(PANEL_BG_ALT, FG, 0.03..=0.09)` over a `1.4 s` shimmer wave,
  and `FG_SOFT` captions meeting 4.5:1 contrast in both Dark and Light themes)
  after `120 ms` and hold it for at least `250 ms`. Shimmer repaints (`32 ms`)
  run only while loading or queued and painted on screen and stop under reduced
  motion (`style.animation_time <= 0.0`).
- **Pictures in another worktree (CONV-32).** An agent often leaves the launch
  folder of its panel. The embed scan joins the folder of a `cd` with the
  relative name, so the document names the full path. The picture then loads
  from the places that the panel file preview serves for that panel. The reason
  is one place rule: before, the preview served such a file and the
  conversation refused it. `panel_file_place` gives the rule to both. The
  conversation adds limits and no places: picture names only, no `..`, a
  confined open of the real path, and a file of the same user. The panel file
  route accepts a path that an agent block of the current document names,
  because the terminal has only the relative name. The home gives these
  pictures to an away device only while the file setting is on. A panel on
  another computer does not get the places.
- **Wrapped uploads in a person turn (CONV-32).** The terminal may
  split one or more uploaded picture and PDF paths across rows. The
  reader records the position of each separator it adds to the first
  paragraph. For a leading group of complete current upload names,
  remove only those separators that fall inside a path. This keeps the
  literal paragraph and the embedded assets in agreement. Keep spaces
  within a row and links intact. A break inside the fixed `/.cache` or
  `/Library/Caches` suffix is allowed. Other breaks in the root need
  a matching root already read in this group. The path alone
  never establishes permission to open a file.
  Limit: the first path of a group is complete again only when its first
  row holds the home folder and the first two cells after it. When the
  row is narrower than the home part of the path plus 5 cells, the
  picture stays closed. The 5 cells are the prompt mark, the space, the
  quote mark and these two cells.
  The Claude Code reader applies the same rule to its person turn.
  Claude Code breaks a long row itself and indents each further row
  by two cells, so without this rule the path keeps a space and names
  a file in the private upload tree that is not the upload. The tool
  call and the result rows of a tool can also break an upload path,
  for example in `Read(~/.cache/...)` or in the result rows below `⎿`.
  The embed scan of a tool joins the parts only when the result is
  one complete upload path, with or without a `~/` home. A break in
  the user-controlled part of the root is never joined, because a real
  space is possible there. A tool row therefore gives the upload, not
  a relative fragment of its name that names no file.
- <a id="pictures-of-sent-messages"></a>**Pictures of sent messages (CONV-32).**
  Claude Code and Codex show a sent picture as `[Image #n]` and not its path.
  Thus the terminal cannot name the file, and the message had no picture. The
  session log of the agent has the path. The attention worker already reads
  this log for each agent panel. It now also keeps the last 256 messages of the
  person, each with its picture paths. The panel adds a picture card after the
  text of the message. The text stays, because a device finds its sent message
  by it.
  - Claude Code writes the path in a small record after the message, with the
    same prompt ID. Codex writes it in the item of the message.
  - The two agents use a number again in one session. Thus a number does not
    prove which picture a message has. **A wrong picture is worse than no
    picture.** A message gets cards only when its text and its markers are the
    same as in one message of the log, and no other pair is possible. First,
    a pair must have the same number of messages below it in the log and on the
    screen, and up to four messages on each side must agree. Then the match
    looks at the pairs that remain, for a log that does not have the last
    message yet, that does not have each message, or that starts later than the
    screen. If more than one pair is still possible, the message keeps its text
    only.
  - A clear starts a new session log. The messages above it get no cards from
    the new log. Codex `/new` also starts a new log, but it keeps the earlier
    messages on the screen with no divider. Two equal messages, one on each side
    of `/new`, thus get no card until a later message shows where the log starts.
  - The log gives a name and no access. Each picture goes through the same
    access check as other pictures. A picture outside the permitted places
    shows as not available. An older page on an away device gives only a
    picture that the person attached to this panel, as before.
  - The log can name a picture when the terminal does not change. The document
    then gets a new revision, because one revision must not name two documents.

  Limits: a message is not in the log for up to one second after the terminal
  shows it. In this time, a message can show the picture of an older message
  with the same text. This occurs only when the first message on the screen is
  one of the last four before it, or when the messages around them are equal.
  Equal messages near the end can also lose their cards in this time.
  A message that the person sends to Claude Code while it works has no known
  record with the path, so it keeps its text only. If the screen shows at least
  two more messages below a message than the log has, that message keeps its text
  only. An agent on another computer (SSH) has no log here, so its messages keep
  their text only.
- **Standalone picture preview window.** The composer uses the same
  [picture preview](device-sync.md#picture-preview-on-the-away-desktop)
  as a file from a home. Its window has the proportions of the Horizon
  window. The picture keeps its own proportions. Staged composer
  picture attachment tiles (fixed `56 x 56` pt, both local and away panels)
  decode center-cropped thumbnails off the UI thread through the shared
  `ConversationImageWorker` and `ConversationImageCache` with one total visual
  function (`tile_visual_for`), zero layout shift, and zero repaints at rest;
  clicking a picture tile outside its remove button opens this same preview
  window (decoding the full picture through `ConversationImageWorker`), and
  closing it with `Escape` or an outside click returns focus to the composer
  field with the draft and attachments unchanged.

### 8. Tool calls stay closed

The desktop shows one row per tool block, usually `N tool calls`.
A program can summarize three files in one row. Counting that row
alone hides how many files the program reported. For a single
`Read` with a file count and no result, show the name and argument
together, for example `Read 3 files`. For `Reading 1 file…` the row
may include one preview line. A blinking marker can leave the entire
active heading and its key hint in the name. Shorten this heading
only with an empty argument and one nonblank preview. Keep the
original name, argument and preview in the open list.
Use only a positive decimal count with the matching English noun.
Other arguments, other languages and mixed groups keep their labels.
The count gives no information about separate calls.

A click opens the list. The first command and the first line of its result must fit below
the header when there is space. This rule also applies after you scroll.

On the first layout pass after the click, measure these lines with the
fonts and width of the open group. Use the list height after the input
field and **Jump to live** take their space. If the text fits, keep the
header in place. Otherwise, move it up only as far as necessary.
Stop at the top of the list. In a shorter panel, scroll to read more.
Use the normal scroll anchor for new output.
The view follows the latest reply again when the list fits or you return to live.
The status line tells what the agent does now. A setting shows each tool call as a row.

The desktop measures a tool name in the space inside the open row.
A long name wraps. Put the argument below the name if the name wraps
or if less than 4 em remain for the argument. This keeps both texts
in the reading column. A short row can keep the argument beside the
name. The summary can shorten the names with an ellipsis.

If the reader drops a command from a full block, its output can appear
under the previous command. Keep up to 256 calls in each block. Finish
the last result before the next command starts a new block at its own
terminal line. Each call keeps up to 64 lines of output. Within a series
of calls, only the first block supplies image paths. This keeps the
existing limit on image discovery.

A long command can continue past the 4,096 cells of the first part.
Keep the prefix for command and image detection. After these checks,
show the text from later parts of the same terminal line. Match the
line number and the end of the prefix first. Reserve the existing text
of all calls and results before adding text. The added text uses the
space left in one 256 KiB text limit for the group. Mark a cut with
`… [Text shortened. See Terminal.]`. This keeps room for later results
and limits the size of the block that Sync must send.

A program can print one argument on several lines. The reader can
join those lines with a space. A space in code does not show where
a new line starts. Match each consecutive prefix to the same argument
before the next block. Keep code parentheses if the outer parenthesis
has a separate line. A prefix can end with text like a key hint.
If the same line continues with visible text, keep the literal hint
and the rest of the line after the same prefix check.
These checks affect only the text in the document.

### 9. Conversation view is the default view of agent panels

- **Context.** Four real-agent rounds on 2026-12-08 and 2026-12-09 proved that
  the Conversation view works on real Claude Code 2.1.340 and real Codex
  0.174.0 (with the default `--no-alt-screen` preset), and drove fixes for the
  defects those rounds found. Keeping the feature off by default hides it from
  normal desktop use.
- **Decision.** Pull request `#2464` is merged (`4f18210d9`), and this pull
  request changes the default of `features.conversation_view` to `true` on
  2026-12-09 so Conversation view is the default view of agent panels. A
  one-time configuration migration (`v16 -> v17`) moves existing settings
  stores below version 17 to `features.conversation_view = true`, because
  earlier builds saved the old default `false` whenever the store was written.
  A person who had turned Conversation view off on purpose before this version
  must turn it off once more in **Settings > Agents**; after that, the explicit
  `false` saved at version 17 stays `false` across reloads and restarts.
  An older Horizon binary reading a version 17 store under schema version 1
  skips higher config-version migrations and reads the stored value as is.
- **Conditions required and state on 2026-12-09.**
  - Core views, reader limits, Markdown escaping, composer submit, Stop
    recovery, permission cards, question cards, picture embeds, scroll tail
    anchoring and away-device sync (`CONV-01` to `CONV-07`, `CONV-09` to
    `CONV-12`, `CONV-14`, `CONV-15`, `CONV-17` to `CONV-35`, `CONV-40` to
    `CONV-44` in [the conversation contract](conversation-contract.md)): **Pass**
    on `origin/main` (`ab0515002`).
  - Real-agent verification procedure
    ([the real-agent conversation procedure](../testing/procedures/conversation-real-agents.md))
    and report
    ([the 2026-12-09 real-agent report](../testing/reports/2026-12-09-conversation-real-agents.md)):
    recorded for Claude Code 2.1.340 and Codex 0.174.0.
  - Gate before the flag pull request: pull request `#2464` (working state by
    position and positive structure, paired with `#2463`) merged (`4f18210d9`)
    so false Working and false Idle cases stay closed.
- **What stays behind the Terminal tab.** The **Terminal** tab keeps the raw
  PTY grid, full scrollback across `/clear`, alternate-screen programs
  (`Full-screen app`), start screens before Turn 1 that ask for something or
  that the reader does not know (`No conversation yet`), startup
  (`Starting...`), interactive agent menus and unmodeled prompts (**Open
  terminal view**), and direct editing when the agent's own input box holds
  foreign text.
- **Fallback.** A person can return one panel or all agent panels to Terminal
  view at any time:
  - Clicking **Terminal** in the panel title bar, running
    **Toggle conversation view** from the command palette, or pressing a
    user-bound shortcut from **Settings > Shortcuts** switches that panel to
    Terminal view immediately and keeps that choice in runtime state across
    restarts.
  - That switch does not change the view of new panels. Until 2026-12-30 it
    did, for each new panel of the same agent kind.
  - Setting `features.conversation_view` to `false` in `settings.sqlite`
    disables Conversation view for every agent panel.
- **Consequences.** New agent panels open directly in Conversation view with
  one click to Terminal view, and every away device with `conversation-v1`
  receives structured blocks by default.
- **Known limits accepted at the time of the decision.**
  - Doubled agent or turn blocks during full-screen Ink redraws or resize seams
    on Claude Code (merged in `#2437`, `517a1b025`).
  - Narrow-panel chrome and box-drawing code block leaks at 40 to 62 columns
    (tracked in open PR `#2436`).
  - Stale badges after Stop on agents that emit no post-interrupt hook
    (Claude Code is fixed in `#2422`; Codex `request_user_input` cancel can
    still wait until the next turn).
  - Codex 0.174.0 enters the alternate screen by default. The default
    preset and an exact resume without saved options use
    `--no-alt-screen`. A custom launch that enters the alternate screen
    falls back to Terminal view.
  - Keyboard scroll keys (`Page_Up`, `Page_Down`, `Home`, `End`) are not wired
    yet; wheel scroll, thumb drag and **Jump to live** work (`#2458`).
  - `CONV-13` (release-build 5 ms reader budget) and `CONV-16` (visual
    sharpness at 50 % and 200 % zoom) remain `Not tested`; `CONV-08` and
    `CONV-36` to `CONV-39` remain `Not built`.
  - Agy (needs operator sign-in), Grok (not tested; browser sign-in and
    alternate screen default), and Pi (executable absent)
    were not checked with real programs.

### 10. Screen-reading rules need a check with the real program before merge

- **Lesson.** Across four rounds on 2026-12-08 and 2026-12-09, green code
  reviews and green unit or fixture tests did not catch what real Claude Code
  2.1.340 and real Codex 0.174.0 paint on a real terminal: hard newlines
  (`WRAPLINE = false`) at narrow widths, the ASCII `*` spinner frame when a
  multi-line draft sits in Claude's input box, mid-banner Ink repaints after
  `/model`, fast idle return that lets trailing `Esc` presses open Rewind, and
  quoted `✽ esc to interrupt` sticking Codex on **Stop**.
- **Rule.** Any pull request that adds or changes screen-reading, working-state
  or chrome-stripping rules must follow three invariants and pass a check with
  the real agent program before merge:
  1. **Position and positive structure, never text alone.** Classify live
     working state, prompts, overlays and chrome from terminal position,
     borders, indentation and SGR styling, not from matching phrases in free
     text.
  2. **Never hide real content without proof.** Drop banners, notices, local
     command echoes or redraw duplicates only when a proved structural signal
     holds; when in doubt, keep the content visible.
  3. **Never worse than `origin/main`, guarded by replay tests.** Run the
     candidate and `origin/main` against the same real recordings; a candidate
     that regresses on any recording does not merge. Commit sanitized failing
     recordings as permanent replay tests so the regression cannot return.
- **Where recordings live.** Sanitized terminal recordings and expected
  snapshots live in `crates/horizon-conversation/tests/fixtures/terminal/`,
  `crates/horizon-conversation/tests/fixtures/expected/` and
  `crates/horizon-conversation/tests/fixtures/documents/`. Raw screenshots and
  full run logs stay outside the public repository.

### 11. Comparing overlapping turns during a redraw

A terminal can redraw several earlier turns at once. The reader tests
overlapping runs of two to eight turns. It used to rebuild each turn's
normalized block list on every comparison. In a 2,000-line release workload
this took most of the time in the final reader pass.

For one search, keep at most one normalized list per input turn. Build it on
the first comparison with a matching prompt. Compare the normalized content and
order of the blocks and require the same redraw evidence as before. Discard
the lists when the search returns, before any turn can be removed or changed.
A later search starts with the new indices. Nothing persists across updates.

Verify with `CV-54` and the overlapping redraw tests in
`incremental_differential` (`CONV-07`, `CONV-09`, `CONV-13`).

### 12. Folded activity and pending messages

Some terminals put the last tool label, the status and the pending input
in the same buffer as the reply. For a folded group, keep the count and
the visible last action together in one divider. “Earlier calls hidden”
means the terminal supplied only that action. “Details unavailable” means
it supplied a count alone or the label could not fit on a single line. The shared reader marks a clipped action with
an ellipsis and leaves the original row in Terminal. Two groups with the
same count keep their own positions. A single visible command still uses
a normal, expandable tool block.

Check the last 32 body rows before a recognized input field. A pending
section needs its heading, dim marker and indented dim previews. A status
needs the timer, the interrupt hint and the dim detail row. Keep the
status separate from the reply. Keep incomplete evidence visible. Do not
remove an example inside a code fence.

A narrow terminal can shorten the interrupt hint before a tip. Check
that the timer and the ellipsis fill the same display columns as both
horizontal lines around the input field. Count wide characters by their
cell width. Show the visible timer once, without guessing missing words.
Keep the tip in Terminal. If the width or label does not match, leave
the example in the conversation.

The program can draw a timer before the input field. Require a blank
row and a complete timer in the first column. For `Working`, the next
row must be a single dim, indented tip. For `Compacting context`, the
next row must be the dim detail `  └ Making room to continue.` A dim
tip can follow the detail directly or after one blank row. No other
text can follow. Check the original rows so that a hidden prompt
cannot meet this rule. Keep a plain or wrapped tip visible without
the field. An exact copy of the same text and style at that position
can look like a live timer. Terminal keeps the original rows.

During a partial redraw, the program can carry the counter color
across a line break in its tip. Accept this alternative to dim
continuation rows only with the known empty prompt and both counters.
Require a blank row before the complete timer and another before the
prompt. After `└ Tip: `, each row of text must use one continuous run
of the counter color. Ignore the four spaces before each continuation.
Keep the same limit of three continuations. A link, a background band
or a change of color leaves the example visible.

A space with a background color can keep empty rows at the bottom of
a tall terminal. Keep the 32-row limit for the search near the end of
the reply. Accept extra rows below the counters and optional shortcut
only if the original rows contain spaces or no text and have no links.
This keeps the timer out of the reply without looking for controls in
earlier messages.

The `Queued follow-up inputs` widget already stays out of the reply.
Read the message previews only after the reader accepts a live timer.
Require a blank row, the full heading, one or more `  ↳ ` entries and
the edit hint. The hint starts with four spaces, then `shift+←` or
`⇧←`, then ` edit last queued message`. Require a bold run in a neutral
color for the exact shortcut and another for `esc` in the timer.
The input box must start on the next row. An entry can have plain or dim text.
Only dim text can continue an entry. Keep the edit control in Terminal.
The question count and `shift+← to answer` follow the separate question
rules.

For a program with a background band on each person prompt, read the
queue before the history pass can remove repeated rows. Require work
of the current turn above the queue: a submitted prompt with the usual
text color, or the marker of a reply or a tool call in the paint of the
program. The marker of a tool call is muted while the tool runs, and it
is blank in each second frame. A long turn moves the prompt out of the
live tail, thus the nearest marker is sufficient. If one reply fills the
full tail, no marker is necessary. This also applies to a reply that
continues from above the reader window. A row with a prompt symbol but
no band is a quotation and stops the search. Each pending prompt and its
text must have the same muted color as the next **Queued** control.
Require a blank row between messages.

Match the background band, the prompt and message colors and both
borders to one known palette. `reader/claude/palette.rs` lists the
palettes of the six themes of Claude Code 2.1.355 and the earlier colors
that a restored terminal can show. Two palettes can have the same band,
thus try each of them. When the program changes its colors, add a palette
there. Check the mode label in the same
palette when it confirms the queue. The two dark themes share a
band and use different colors for the automatic and plan labels.
Use one color for the whole label. The manual label uses the muted
color. The muted text can include plain spaces. Only the dark
indexed palette dims the queue control, field marker, mode hints
and effort shortcut. The label itself has no dim style. The spinner can
change color as it moves. Its symbol and first word must have a color.

The control has a hook and the key hint `ctrl+enter` or `ctrl+x ctrl+s`
with `to send now`. Require a complete input box. Check the cursor
on the edit hint. All letters after the cursor must be dim or, in a light
theme, muted. Spaces between words can be plain. The color of the field
marker does not identify the hint: a hint that is read as a draft stops
the next message. The same rule applies to a prompt suggestion in an
empty field. Typed text always has the default color.
The live status can have a tip below it. Check the interrupt hint below the box.
With a spinner, an ellipsis can follow the last letter of the interrupt
hint on a verified mode row. An incomplete word does not qualify.
The muted effort control can share the row with the interrupt and
navigation hints or appear on the next row. Require the exact pair
**○ low**, **◐ medium**, **● high**, **◉ xhigh** or **◈ max**
followed by **· /effort**. A mismatched symbol and name keep the
usual reading. Check the colored mode label, the hints and the control's
alignment two columns from the right edge. On one row, require
at least one space between the hints and the control.
No other row can follow.
The **⏸** symbol occurs in manual mode and plan mode. Check
the full label and its color before using the same navigation and
effort checks as in automatic mode. A spinner alone cannot identify
the mode. The **manual mode on** label has no mode shortcut.
With an interrupt hint, **plan mode on** adds **(shift+tab to cycle)**
when there is room for the shortcut, the full interrupt hint and
an ellipsis. That takes 59 columns with the right margin.
Above a separate effort row, the program can cut the navigation hint to fit.
Accept a prefix only if the full line would overflow, the entire
`esc to interrupt` label remains and the ellipsis ends at the same
two-column margin. The ellipsis can touch the end of the label.
Without a spinner, require visible reply text. The clipped label
can confirm the queue without changing the working state.
A quoted example stays in the reply.

A separate draft can replace the edit hint. In that case, require
its cursor and the mode control. Without the spinner, require reply
text as well. If the interrupt hint disappears while typing, check
the full mode label. For manual mode, require the label alone.
For automatic mode and plan mode, also check the muted mode shortcut.
The label can appear alone when the control needs one more column
for its right margin. This occurs at 39 columns in automatic mode
and 38 in plan mode. Still require a draft with its cursor and
either a spinner or visible reply text.
Leave the independent working state unchanged.
Keep the usual interpretation if the evidence is incomplete.

The reader takes the pending rows in screen order, including repeated
messages. In the prompt band, a break can divide a word. Show only the
first row with an ellipsis if the item continues. In the other formats,
join the wrapped rows of one item with spaces. Limit each
preview to 1,024 UTF-8 bytes and mark a clipped preview with an ellipsis.
When only the list changes, publish a new revision with the same blocks
and status. An empty list clears the previous one. Only the live tail can
supply previews. The program can display part of a message or drop a row.
The list cannot confirm delivery.

In Conversation, reserve a row above the composer for the count and
the first preview. Click the row to read the numbered list. The list
scrolls separately and leaves space for the reply. Its text is inert.
Opening the list does not change the draft or send anything. On a
mirror, show the list only when the current stream still holds the
same tail and needs no resync. Keep the list out of paged history.
An empty queue releases the row and closes the list.

A colored result sentence can end with two action labels. Use paragraph
layout when the sentence starts with a capital letter, the labels have link
or color evidence and a middle dot separates them. A literal command or
a fenced example keeps its existing layout.

## Trust boundary

The text of an agent is untrusted input. The rules are in
[the conversation boundary](../review/trust-boundaries/conversation.md). In
short:

- The reader has fixed limits for lines, blocks, text length, table size and
  nesting depth. Input above a limit is cut, not refused.
- Horizon never gets an image or other content from the network because a
  conversation names it. An embed can only name a file that the panel file
  path permits.
- Agy writes a link to a file, with its path as the label. Claude Code and Codex
  write the path as inline code. The target cannot travel, so the path of Agy was
  usual text, and a path with spaces was not in one piece. The reader gives the
  label the style of inline code when it is the path (`CONV-345`,
  `file_links.rs`). Another label stays as it is, because the document must not
  name a file that the terminal does not show.
- Keep document link targets HTTPS-only. A named terminal link to a local
  page in a reply would otherwise lose its destination. Show that local
  address as text after the title, once per label, when the text fits.
  A click on a complete visible local address in reply prose can open
  that exact address. Require a single host name and an explicit port.
  A complete visible HTTPS address without a terminal link becomes a link of
  the document, because not each program writes such links. The reader decides
  this and not each view, so the desktop and the away devices agree. Only the
  reader knows where the program wrapped a row, and an address there can be cut.
  Do not infer the destination from the title or a partial word. Keep
  submitted prompts under `CONV-133`.
  A cell of a table in a reply uses the same rule (`CONV-284`), because
  programs often print a list of pages as a table.
- In a wrapped reply, the program can print the same OSC 8 link on two
  rows. A space between those rows can change the visible address.
  Omit the space only if the two parts together match the same permitted
  HTTPS target byte for byte. Keep the usual separator for plain words,
  different targets and code. Do not infer a new destination.
- On the desktop one plain reply paragraph can show
  `[Map](http://demo-hub:8846/#plan)` or `[Guide](https://example.invalid/kart)`.
  Keep the label, brackets, parentheses and address in the document.
  Check the complete paragraph before the display wraps the text.
  Only the visible address can receive the click. A heading, a quote, a
  list item or a part of a longer paragraph cannot use this rule. A
  terminal color can give an address the style of code. The display
  cannot distinguish this case from inline code, so this rule skips both.
- Text from a conversation is never a command. Only the composer writes to the
  terminal.

## Performance targets

Each target has a workload that can be repeated and a requirement in the
contract.

| Workload | Target |
|---|---|
| 12 conversation panels in view, no change | less than 0.5 ms more for each frame, in total |
| One panel that streams an answer | less than 1 ms for each frame |
| One reader pass of 2,000 lines | less than 5 ms |
| A scroll through 10,000 blocks | no frame above the frame budget |
| A change between the two views | one frame |
| A pointer move outside a conversation | no work in the conversation |

## Verification

For `CONV-135`, run `cargo nextest run -p horizon-ui -- single_reply`
and [CV-140](../testing/procedures/conversation-view.md). At 50% canvas
zoom, a short mirror with **View & approve** still shows the question
and one **Reply** field. A click on its draft focuses that field. Resizing
with the plan open and closing the plan sends no input and preserves both
drafts. **Full access** keeps the ordinary composer instead.
For the bar during a network break, run
`cargo nextest run -p horizon-ui -- sync_offline_question_bar_`. In each frame of
the break and of the return, the bar has the same height and text. The card,
the area of the conversation and its scroll place are also the same. The tests
refuse the link, let the link give no answer, and take only the home offline.
As the boundary case, no input leaves the device during the break. The live
document also stays empty while the link is broken, because queued answers use
that document. One test starts without the keyboard in the composer and with
the conversation scrolled up.
The composer stays, keeps the text of a person and sends nothing after the
return. `CV-296` is the check in a real window.

For `CONV-299`, run `cargo nextest run -p horizon-ui -- send_while_scrolled_up`
and [CV-299](../testing/procedures/conversation-view.md). The tests scroll up
and send to an idle agent, to an agent that works, beside a waiting question,
with a long draft, while an older page loads and from a mirror. The message
must come into view, and the offset must not go back in any frame. A refused
send, a stop, a model change and an answer in a card, with a key or with text,
must not move the view. The wheel or the scroll bar during the move must stop it
in the same frame, and the reply must not start it again. Boundary case:
with the pointer down, the view goes to the end, the reply does not move the
text, and the release shows it. For a mirrored message as one input, each result
is tested: `Delivered` and the change to two inputs move the view, and the other
results do not. A wheel step or a jump to the top before the result keeps its place.

For `CONV-170`, run `cargo nextest run -p horizon-ui -- conversation_jump_tests`
and [CV-150](../testing/procedures/conversation-view.md#66-performance). The
tests connect a synthetic agent to a real terminal and a real panel body. They
compare the screen position of each message in consecutive frames, at panel
widths of 380, 800, 1600 and 3000 points and text sizes of 100 % and 150 %. Each
test uses the four widths, each with one text size. `matrix` and
`crossed_matrix` give the opposite text sizes. When a scenario has a test for a
reader higher up and a test for the end, the two tests use different functions,
so together they cover the eight setups. A
movement of more than one physical pixel without input is a failure. A change of
the follow state without input and an animation that reverses are also failures.
At the end of the conversation, only a movement down is a failure. The module
`width` also counts the changes of the column width: one when the first message
of the person opens the outline, and none when an agent prints a long turn
again. It drags the panel edge in small steps across the limits of the outline
and of the text size. The **Why** strip opens with that first message, and the text
must keep its place. `cargo nextest run -p horizon-ui -- anchor_tests::reading_row`
checks the row above the list, the return to the remembered place, and that a
person who scrolled in between does not go back. Boundary cases: `cargo nextest run -p horizon-ui -- anchor_tests::changed_ids` checks
repeated messages, a changed anchor and removed text, and
`cargo nextest run -p horizon-ui -- anchor_tests::end_space` checks the free
space: it goes away in one move and in one direction, without new output, and
the move waits for the pointer. It also checks that the end follows a composer
that shrinks in the same frame, and that a reader higher up does not move.
`a_selection_keeps_its_place_below_the_pointer` makes the composer smaller during
a selection. The
jump tests count the frames of the move separately (`closing_moves`), and each
scene that stops at the end must have no free space at rest.
`conversation_jump_tests::free_space` clears a draft, leaves the panel, closes a
question and removes a status line, all without new text after it. It also
closes a question while a person selects text above it: the text stays below the
pointer, and the copy shortcut gives the same words before and after the move.
`only_a_cut_reply_loses_the_text_at_the_end` and
`a_changed_block_keeps_the_error_of_its_last_estimate` check the height of a
changed block: one more word below a script of 140 lines shows at once, and a
cut script starts the hold. `conversation_jump_tests::long_reply` does the same
with each agent, and `conversation_jump_tests::list_number` checks the first
digit of the next list number.
For a check in the window, `scripts/conversation-smoke/replay_fixture.py --live`
plays the same sequences. `tall-question` stops after a high card goes away, which
is the largest hold. `long-group` ends with one long tool group and a
short reply, which is the boundary case for a high panel.

The jump tests have no fixed waiting time, because the macOS runner of CI has
three cores and also runs tests with time limits. The test rig gives its own clock to
`Panel::update_conversation_at`. The pause between two reads of the terminal is
then a number of frames, and the view shows the old text for some frames after
each change, as on a screen. After each frame, the rig waits until the reader
thread and the picture thread are idle. Do not add a sleep to the rig. Limit:
the tests do not measure the pause in real time. To measure a change of the
rig, bind the test program to three cores and use `--test-threads=3`. The
complete `horizon-ui` test program must use at most 20 seconds more with the
jump tests than without them. The boundary case is a rig that stops too early:
with three frames without a change as the condition for rest in place of four,
`an_open_tool_group_stays_open_and_in_place_when_the_agent_prints_again` fails.

The synthetic agents write the sequences that a developer knows. A recording of
a real program finds the other ones. `conversation_jump_tests/replay.rs` shows
recorded terminal bytes to the same panel body with their own timing. It keeps
the terminal size of the recording and shows a synchronized update as one change,
as the terminal does. The test is ignored in the ordinary run, because a recording can hold a
private conversation: the recordings stay out of the repository and the report
has no text of them. Write each new kind of movement as a synthetic
scenario. `cargo nextest run -p horizon-ui -- conversation_jump_tests::replay`
checks how the replay divides the bytes. The boundary cases are a sequence that
is cut between two reads and an update without an end.

For the pictures of sent messages (`CONV-32`), run
`cargo nextest run --workspace -- sent_pictures`. In the normal case, a message
with `[Image #1]` gets its card when the log names the file, without new
terminal output, and the revision increases. An older page has the card too, and
the home serves the picture. Two equal messages with different pictures each get
their own picture. At the boundary, equal messages that the log cannot place get
no card, and a message above a Codex `/new` does not get the picture of a message
below it. A message that the log does not have gets no older picture. A picture
outside the permitted places has a card, and the home does not serve it.
`CONVO-PIC-11` does the check with the real programs.

For the other pictures of `CONV-32`, run
`cargo nextest run -p horizon-conversation --test wrapped_uploads` and
`cargo nextest run -p horizon-core -- sync_own_uploads`. A Claude Code
person turn that breaks one to three upload paths at each row width from
38 to 330 cells gives the same text and the same paths as one unbroken
row. A `Read(...)` call and the result rows below `⎿` that break a `~/`
upload path at each width give that path and no fragment of it. On the
home, the picture of the own upload is `Ok` from the person turn, from
the tool call and from the result rows. The upload of another panel and
a file in another state folder of Horizon stay `NotAllowed`. The test
derives each row width from the length of the home, so the temporary
folder of the computer does not change the result. It puts the first
row break in each part of the upload path below the home, for a short
and a long home. The boundary is a row of the home part plus 5 cells:
there the person turn shows the upload, and with one cell less only the
tool rows show it. The path in the other state folder is not an upload.
Thus its row break stays, and the picture is not `Ok`. A break in the user-controlled part
of the root, a panel folder name that is one digit short, and two complete
paths are not joined.

For pictures in another worktree, run
`cargo nextest run -p horizon-core -- conversation_assets::tests::places in_another_worktree sync_the_document_names`.
A command `cd ~/repo-b-wt/task; scripts/make.sh .work/out.png` in a panel of
`~/repo-a` gives a picture with the result `Ok`, and the original opens. A name
without a file is `NotFound`. A credential folder, the upload folder of another
panel, a link to a refused place and a `..` path are refused. With the file
setting off, or for a mirror or a panel on another computer, the picture is
`NotAllowed`. The file route refuses a path that only the person or nobody
named.

For `CONV-37`, run `cargo nextest run -p horizon-ui -- redrawn_reply`
and [CV-51](../testing/procedures/conversation-view.md#66-performance).
Moving a 64-line reply to a new line ID and appending one line shapes
one new chunk. Changing an earlier number replaces that chunk. Reducing
the wrap width reshapes all five. Even with equal keys a different text
job must be shaped and the link must come from the current reply.

For `CONV-280` and `CONV-281`, run
`cargo nextest run -p horizon-ui -- frame_cost` and
[CV-280](../testing/procedures/conversation-view.md#66-performance). One new
line in a code block of 600 lines shapes one part, and the next frame shapes
nothing. A new table row shapes its own cells and the wide heading cells. Text
below a table shapes no cell. One key in a draft of 500 lines shapes a maximum
of 32 lines. The joined galley is equal to the galley of the full text for
blank lines at the edge of a part, a comment over more than one part, an empty
text and four pairs of zoom and pixel scale. Boundary cases: another pixel
scale shapes each part again, and another theme shapes each cell again.

For `CONV-282`, run
`cargo nextest run -p horizon-ui -- rows_out_of_view_get_no_bars`. At 80 %
zoom the rows in view have the same bars, in place and color, as without a
clip area. The rows out of view get no bars.

For `CONV-283`, run
`cargo nextest run -p horizon-ui -- only_a_table_wider_than_the_panel` and
[CV-283](../testing/procedures/conversation-view.md). A table of six columns in
a narrow panel has a bar and a fade, as a code block with a long line has. The
text below keeps its place from the first frame. For the table and the code
block, the fade covers the full height of the text, and the handle of the bar
has a clear contrast to the panel. Boundary case: a table of two columns that
fits has no bar and no fade.

For `CONV-284`, run
`cargo nextest run -p horizon-ui -- local_address_in_a_table_cell` and
[CV-284](../testing/procedures/conversation-view.md). A click on the address in
the cell opens that address. Boundary case: the same table in a prompt gives no
click action.

For `CONV-285`, run
`cargo nextest run -p horizon-ui -- copy_button_shows_copied` and
[CV-285](../testing/procedures/conversation-view.md). After a click only that
block shows **Copied**, and the button stays in place. The view asks for its
next frame at the end of the time, and for none after it.

For `CONV-286`, run
`cargo nextest run -p horizon-ui -- one_more_call_in_an_open_tool_group` and
[CV-286](../testing/procedures/conversation-view.md#66-performance). One more
call in a group of 20 calls shapes its own name, argument and 20 rows of
output, and the two labels of the group. The next frame shapes nothing.
Boundary case: other names of the calls shape the names and the arguments
again, but no row of output.

For `CONV-287`, run
`cargo nextest run -p horizon-ui -- a_long_result_of_a_notice_row` and
[CV-287](../testing/procedures/conversation-view.md). In a narrow panel a long
result has an ellipsis and ends inside the row. Boundary cases: a result that
fits has no ellipsis, and a short label gives the rest of its place to the
result.

For `CONV-143`, run
`cargo nextest run -p horizon-conversation --test agy_running_task`. The
test reads Agy 1.6 screens while a command or a subagent group runs and after
it ends. The running command is one tool call, a subagent strip with
`↓ 1 more` and a `└` task list keeps Conversation open with `permission_prompt`
empty and `doc.status` set, and the reply has no clock, command or subagent
strip text. Combined task and subagent strips (in one strip or across two
rules) also cut cleanly. A clock with a missing or short part, a lone
`↓ 1 more` row, six leading spaces, or five subagent rows fails closed. A `○`
row without a tool is not a tool call. The incremental builder gives the same
document as a full build.

For `CONV-147`, run
`cargo nextest run -p horizon-conversation --test agy_live_tail --test agy_working_rows`.
The tests check that an Agy 1.6 working screen with a paired composer and
`esc to cancel` stays in Conversation with no permission prompt, skips footer
subagent and task counts when extracting the model name, accepts both `⎿` and
`└` hooks on the task list and `Sending to agent...`, moves wrapped queued
entries (including `-`/`/` path breaks and split shimmer text) into
`queued_previews`, moves the braille status row into `doc.status` with or
without a preceding blank line, strips `└ Tip:` only directly below a live
status row, keeps unboxed `esc to cancel` prompts, numbered options inside
rules, prompt-navigation footers, and standalone prose examples guarded or
visible, and matches the incremental builder across transitions.

For `CONV-160`, run
`cargo nextest run -p horizon-conversation --test agy_forms` and
`cargo nextest run -p horizon-core -- agy_forms`. The tests read recorded
Agy 1.6.2 screens at 60 and 100 to 120 columns. Each form gives one complete
card, and no row of the form is in the conversation. Each answer writes the
digit of the option that the card shows. A message never goes into a
permission prompt, a menu or an open text field, also when the form opens
between the paste and its `Enter`. Rows of a command that look like answers
stay in the command. A list with a gap, with two cursors or with an unknown
last answer has no buttons.

For `CONV-191`, run `cargo nextest run -p horizon-conversation -- queue`. The
hint without a cursor cell and the cut hint keep the waiting messages in the
queue, in the dark, light and ANSI themes, and the field is empty. Boundary
cases: the same words in the normal style, a cut text with other words, and a
cut text without a letter after `edit ` stay a draft.
`blank_rows_above_the_status_keep_the_queue` proves the queue with 1 to 40 blank
rows and with the effort shortcut. Its boundary cases are a different shortcut,
a bright shortcut, a shortcut at the left, and text above the status: these give
no queue.

For `CONV-192`, run
`cargo nextest run -p horizon-conversation --test codex_wrapped_status`. Three
recorded windows of Codex 0.180.0 with 80, 60 and 45 columns give exactly the
text that was in the input box, and no row of the box or of the status line is in
the chat. Boundary cases: a hint row below the two rows, a draft whose last rows
look like a status line, a name with wide characters, a break that the window
does not force, a third row, an empty row between the box and the status line,
and two rows of plain text. The last four give no proof in a box with a dim `›`,
so the reader does not say that the box is empty. In the live box, the place of
the rows is the proof (`CONV-339`). Also run
`cargo nextest run -p horizon-core -- wrapped_codex_status_line`. In each of the
three windows, Horizon refuses a message while the box holds text.

For `CONV-303`, run
`cargo nextest run -p horizon-conversation --test codex_ruled_box_status`.
Status lines of one to four rows, with and without a hint row, with
`Persistent` and with warnings, at 40, 50, 80 and 100 columns, while Codex is
idle and while it works, give the same chat as the box without rows below it.
The text of the box is readable. Boundary cases: a reply whose last row looks
like a status row, above the box and without a box, and a reply with two rules
keep all of their text. A question, a model list and a `[y/N]` row directly
below the box stay an open question.

For `CONV-339`, run
`cargo nextest run -p horizon-conversation --test codex_shaded_box_status`.
Fifteen forms of the hint row, with no status row and with one to three, and
status lines of one to four rows, at 40, 44, 48, 60, 80 and 120 columns, while
Codex is idle and while it works, give the same chat, the same working row and
the same draft as the box without rows below it. The drafts have no row, one, two
and many rows, `å`, and wide characters. The recorded `/clear` list and a list of
names above the box read the same with each hint row. Boundary cases: a question,
a model list and a `[y/N]` row below the box stay open, also with a hint row below
them. Rows below a sent message, rows after an empty row and a row with a
background color stay in the reply. A row that leaves the place below the box is
in the reply again. An open search is the text of the field, and a status row that
starts with a path is no search. Also run
`cargo nextest run -p horizon-core -- codex_rows`. The state of the panel is the
same with each hint row: an idle agent waits, a working agent works, and an open
permission or list stays open. The tests of the message and its `Enter` are in
`SYNC-214` of [the sync contract](sync-contract.md).

For `CONV-190`, run `cargo nextest run -p horizon-conversation -- agy_covered`
and `cargo nextest run -p horizon-ui -- conversation_jump_tests::covered`. A
tall form opens and closes, also while a reply is long and while a person reads
higher up. The covered rows stay in the conversation in their order, and no text
moves. Boundary cases: rows that went into the scrollback occur one time, and a
new width or other text removes the remembered rows. A form of a new tool that
opens before Horizon reads the tool row keeps the text below an older tool.
`cargo nextest run -p horizon-core -- covered_rows` does this with a real
terminal grid: `/clear`, a new width and a closed panel end the memory, the
alternate screen keeps it, and a form can open in the first screen after a
resume. The open question or permission stays the last part with the same
options. If the form was open before the first read, the covered rows are not
known.

For `CONV-171` to `CONV-181`, run
`cargo nextest run -p horizon-conversation --test agy_reply --test agy_lists --test agy_working_rows --test agy_forms`.
The tests use short invented Agy 1.6.2 screens. Code, a nested item, a table
cell and a heading keep their form, and the working rows are not in the
reply. The boundary cases must also pass: text below a thought stays, short
records stay apart, a sentence below a short item is a paragraph, and a reply
that starts with the name of a tool is text. The command of a tool row has no
parentheses, and the title of `/compact` is a divider. The `···` row of a diff stays a
row of its own. For the real program, do `CRA-11`.

For `CONV-172` and `CONV-176`, run
`cargo nextest run -p horizon-conversation --test agy_progress`.
The long run has four visible calls, a description with a time, a count
with one failure and a line for the current task. The line changes with
the task and goes away at the end. Queued messages stay in the queue.
A result and its next rows stay with the first tool, above the count.
A result mark without a tool gives no count. A full read, a read in
steps and a read in pages agree. Use
`cargo nextest run -p horizon-core -- all_conversation_fixtures_match_through_real_60x50_terminal`
to check that the terminal joins a wrapped description before the read.
A code example, an incomplete count and a label with a link give no progress line. The same
input gives no such line for Claude Code, Codex, Pi or Grok.

For the rows of an approval prompt in `CONV-30`, run
`cargo nextest run -p horizon-conversation --test prompt_rows`. A Claude Code
command with a gutter gives a typed prompt with the exact command, also when a
command row starts with `│` or is empty, and no question card. A gutter that
is missing on one row stays in the command. A frame outside the dashed rules
gives no approval prompt. A wrapped option label is complete, also in a
60-column recording of Claude Code 2.1.355 with a five-row label
(`a_long_answer_is_complete_in_a_narrow_panel`), and a key hint
below an option stays out of the label.

For the background terminal rows of `CONV-107`, run
`cargo nextest run -p horizon-conversation --test codex_tool_rows`. A
`• Started` row with a wrapped `  │ ` row is one tool call with two argument
lines, and two `Started` rows, an `Interacted with` row and a `Ran` row are
four calls in one tool row group. A reply that starts with `Started` or
`Interacted with`, with a dim bullet, without backticks or with a backtick
in the default color, stays a reply.
`a_command_of_the_person_is_not_a_reply` checks a `You ran` row that passes
and one that fails. `a_reply_that_begins_with_you_ran_stays_a_reply` checks
the same words with a dim bullet and without styles.
`a_command_without_syntax_colors_is_a_tool_call` checks a large command that
runs. `a_subagent_row_is_a_tool_call` checks the three rows of a subagent. The
boundary cases are `a_reply_that_begins_with_a_bold_command_verb_stays_a_reply`
and `a_reply_that_begins_like_a_subagent_row_stays_a_reply`.

For the checked row of `CONV-31`, run
`cargo nextest run -p horizon-conversation --test claude_question_rows`,
`cargo nextest run -p horizon-core -- question_plan` and
`cargo nextest run -p horizon-ui -- question_submit`. Real screens of Claude
Code 2.1.355 give the correct `focus` on an option, on the empty and the typed
own-answer row and on the `Submit` or `Next` row. **Submit** writes `\t`, and
no `\r` goes out while the screen shows the cursor on an option. The `\r` goes
out after the screen shows the `Submit` row. A different question in that time
gives no `\r`. A digit from the own-answer row has `Up` before it.
`multi_select_enter_sends_and_space_toggles_the_choice_at_the_cursor` checks
that `Space` goes out only with the cursor on an option. Do `CV-39i` with a
real agent.

For the cursor of a question with one choice, run
`cargo nextest run -p horizon-conversation -E 'binary(claude_question_rows) |
binary(codex_queue_form) | binary(agy_forms) | binary(permission_prompts)'`.
Real screens of the three programs give the marked row as `cursor`. Boundary
cases: the own-answer row gives no cursor and the focus `OwnAnswer`, and a
review, also one with unknown answer rows, a queued form and a fallback card
give no cursor.

For `CONV-184`, run
`cargo nextest run -p horizon-conversation --test claude_tool_pictures`. The
rows are synthetic and have the form of the program row.
`file_of_the_moment_below_a_working_group_makes_no_picture` checks a path in
the line below the working row, also in a shell command and after `Wrote `.
`working_group_keeps_the_picture_of_the_call_before_it` and
`picture_keeps_its_block_while_the_tool_run_grows` check that a picture of an
earlier call keeps its block id and its position while more calls come, also
when a later call adds a second picture.
`blinking_marker_below_a_tool_result_keeps_the_picture_away` checks that five
paints of the working row, with the marker glyph and in the blank frame, give
the same blocks and no picture. Boundary cases:
`result_text_with_the_words_of_a_group_stays_in_the_result` checks that a
result row with a deeper indent, and a row without a muted key hint, add no
call.
`completed_read_call_keeps_its_picture` checks that an expanded `Read` call
still shows its picture. Each check compares the full, the incremental and the
paged build.

For `CONV-146`, run
`cargo nextest run -p horizon-conversation --test claude_collapsed_rows`. The
rows are synthetic and have the form of the program row.
`working_row_after_a_reply_is_a_tool_call_in_each_frame` checks that
`Calling Tide Docs… (ctrl+o to expand)` after a reply is a tool call with the
same block id with the marker glyph, in the blank frame of the glyph and in the
completed form. `working_row_after_a_tool_call_joins_that_tool_run_in_each_frame`
checks that the row is the second call of the tool row group before it.
`each_working_verb_is_a_tool_call_with_and_without_the_glyph` checks each
working verb. Boundary case: `reply_text_with_the_same_words_stays_reply_text`
keeps a row in the reply color, a row without cell styles, a row that does not
start with a tool verb and a row with text after the key hint as reply text.

For `CONV-159`, run
`cargo nextest run --locked -p horizon-conversation --test claude_activity_row`.
A row without the key hint gives the same document as the row with it. The same
words with the paint of a reply or a thinking preview stay text.

For `CONV-185`, run
`cargo nextest run -p horizon-conversation --test program_notices`.
`a_long_background_notice_is_one_tool_event` reads two recorded screens of
Claude Code 2.1.357 with a synthetic command. The outcome wraps at a different
place in each screen, and the notice is one tool event with the full command
and the full outcome. `an_outcome_word_inside_the_command_does_not_end_the_notice`
checks a notice of 40 rows.
`a_notice_with_its_quote_on_the_next_row_is_one_tool_event` reads a synthetic
screen with the cell styles of Claude Code, where the command starts on
the second row. `each_notice_name_can_stand_alone_on_the_first_row` checks the
same wrap for each kind of notice. Boundary cases:
`a_notice_name_without_the_program_marker_or_quote_stays_a_reply` checks the
marker color of a reply, a row without styles and a second row without a quote.
`a_long_reply_with_the_words_of_a_notice_stays_a_reply` checks the same rows
with the marker color of a reply.
`paged_and_incremental_parity_on_all_program_notice_fixtures` compares the full,
the incremental and the paged build.

For the wait for background work (`CONV-108`), run
`cargo nextest run -p horizon-conversation --test claude_notice_spans`.
`wait_for_background_work_is_not_part_of_the_reply` checks one agent, other
background work and a wrapped row. Boundary case:
`words_about_background_work_in_a_reply_stay` checks the same words without
styles and in a code block.

For `CONV-183`, run
`cargo nextest run -p horizon-conversation --test claude_answered_plan`. The
tests read recorded histories of Claude Code 2.1.357.
`the_rest_of_a_rejected_plan_form_is_not_part_of_the_conversation` compares
each history with the same history without the rest of the form.
`a_rejected_plan_does_not_join_the_request_above_it` is the case with the form
directly below the message. The boundary cases are
`a_form_without_an_answer_stays` and
`a_reply_that_quotes_the_form_stays_complete`.
`a_later_answer_gives_the_same_document_as_a_full_read` compares the
incremental read and the paged read after each row.

For a click on a picture (`CONV-93`), run
`cargo nextest run -p horizon-ui -- file_open::conversation away_open_control agent_panel_shows_picture`
and step 3 of [CV-97](../testing/procedures/conversation-view.md). Normal case:
`sync_conversation_picture_shows_the_smaller_copy_and_then_the_original_of_a_live_home`
gets a reduced copy with its note, and then the original with its full size.
`a_local_conversation_picture_opens_with_the_folders_of_its_panel_only` shows a
picture of the panel folder. Failure cases: a picture that is not in the document
and an offline home give their cause, and a local path outside the roots shows no
picture. `a_smaller_copy_names_its_cause_only_when_the_home_reduced_it` examines
the boundary, a copy that is as large as the original.

For `CONV-342`, run
`cargo nextest run -p horizon-conversation --test claude_answered_form`. The
tests read recorded histories of Claude Code 2.1.358 after a refused command, an
approved command, a command of an agent, a new file and an edit.
`the_rest_of_an_answered_form_is_not_part_of_the_conversation`,
`the_call_shows_one_time_with_its_answer` and
`text_that_stands_above_and_below_the_form_shows_one_time` are the normal cases.
The boundary cases are `a_form_without_an_answer_stays`,
`a_reply_that_quotes_the_form_stays_complete`,
`text_below_the_form_stays_when_it_looks_like_a_row_of_the_form` and
`a_message_of_the_person_directly_below_the_form_stays`.
`a_later_answer_gives_the_same_document_as_a_full_read` and
`a_long_conversation_below_the_form_reads_the_same` compare the incremental read
and the paged read with a full read.
`an_answered_form_in_the_scrollback_is_not_conversation_text` in `horizon-core`
gives the recordings to a real terminal of 120 columns and 30 rows.

For `CONV-193`, run
`cargo nextest run -p horizon-conversation --test claude_plan_file_line`. The
tests read recorded screens of Claude Code 2.1.358 at 150, 100, 60 and 40
columns, with the form open and after the answer.
`the_plan_path_is_in_no_block` compares each screen with the same screen
without the rows of the path.
`the_message_above_the_form_has_only_its_own_text` compares the message with
the same message without a form. The boundary cases are
`a_message_that_starts_with_the_label_stays_complete`,
`a_row_with_the_paint_of_a_message_below_a_rule_stays`,
`a_reply_that_quotes_the_rows_stays_complete` and
`only_the_rows_of_the_path_are_removed`.
`incremental_and_paged_reads_agree_after_each_row` compares the incremental
read and the paged read with the full read.

For `CONV-350` to `CONV-353`, run
`cargo nextest run -p horizon-conversation -E 'binary(codex_tool_rows) + test(broken_path) + test(file_url)'`.
The rows are synthetic and have the cell styles of Codex 0.180.
`a_call_below_its_header_has_its_name_and_argument` has a `)` at the end of a row
in the arguments. The boundary case `a_called_header_above_other_text_keeps_its_rows`
has rows that are not a call. `a_viewed_image_is_a_tool_call_with_its_picture`
finds the same picture in a broken path and in the link and expects one card.
`a_reply_that_begins_with_viewed_image_stays_a_reply` has the same words without
the styles of the program. `a_viewed_image_without_a_path_on_this_computer_has_no_picture`
has a link to another computer and a row without a link.
`a_result_with_an_empty_first_row_stays_in_its_call` has an empty row between the
call and its result. `rows_without_an_open_quoted_path_stay_apart` keeps
two complete paths and a list of folders apart.
`codex_tool_call_rows_in_tail_match_full_build` compares the incremental read
after each row with the full read.

For `CONV-240` to `CONV-243`, run
`cargo nextest run -p horizon-conversation --test agy_reply --test codex_tool_rows --test agy_forms --test permission_prompts`.
The screens are synthetic and have the cell styles of Codex and Agy.
`a_prompt_that_is_a_numbered_list_is_a_person_turn` and
`a_numbered_prompt_without_a_reply_is_a_person_turn` keep a prompt of Agy. The
boundary cases `an_answered_menu_is_not_a_person_turn` and
`an_answered_menu_with_a_key_hint_is_not_text` still remove a menu.
`a_numbered_list_above_a_key_hint_stays_in_the_reply` keeps the list for each of
the two agents. Its boundary cases are
`an_answered_menu_above_later_text_is_not_a_reply` for a real menu and
`an_unstyled_list_above_a_key_hint_is_a_menu` for a view without styles.
`a_warning_row_below_a_tool_call_is_not_its_result` separates the warning, and
`an_answer_row_below_a_tool_call_is_not_its_result` does the same for a refusal
and an approval.
`a_plain_warning_row_stays_in_the_result` keeps a plain row and an indented row
in the result. `a_reply_that_begins_with_calling_or_called_stays_a_reply` has a
real tool header as its boundary case. `agy_forms` and `permission_prompts` prove
that an open menu still gives a card.

For `CONV-330`, run
`cargo nextest run -p horizon-conversation -p horizon-ui -E 'binary(codex_menu_below_old_answer) + test(buttons_below_an_earlier_answer)'`.
In the normal case, a menu directly below an earlier answer keeps its heading,
reason, command and choices, and the panel shows **Deny** and **Allow**. The
boundary cases have an answer as the first row of a cut history, a mark in the
command, in the reason and in an option, a menu that arrives row by row, and an
answer without an open menu. The last one gives no request. Then do `CV-330` in
the test procedure.

For `CONV-250`, run
`cargo nextest run -p horizon-core -p horizon-ui -- answer_once completes`. The
tests press and click two times on a permission and on a form with two
questions. They expect one answer until the next card is painted, and then
expect an answer to that card without a wait. They also cover the time limit,
ticks without a wait, `Escape`, and an away device with a slow link. Then do
`CV-250` in the test procedure.

For `CONV-305`, run
`cargo nextest run -p horizon-core -p horizon-ui -- answer_sign two_key_answer lost_action sync_answer mirrored_question sync_offline_card`.
There is one test for each row of the table. In the normal case, a delivered
answer leaves no sign. The failure cases are a link that carries nothing, a
refusal of the home, a refusal of this device, and an answer that expires while
the link is down. They expect the sign and count the inputs that leave the
device: a second press sends nothing while the first answer can arrive. The
boundary cases are a late result, a changed question, the same question with
other ticks, a reason with control characters, and a short panel. The layout
tests expect the same card height in each state and the badge above the first
option. The tests in `two_key_answer` press **Submit** on a card with more than
one choice. In the normal case the home gets both keys and there is no sign. In
the failure cases the submit row does not show, or this device refuses Enter.
They expect **Not sent**. Then do `CV-305` in the test procedure.

For `CONV-252`, run `cargo nextest run -p horizon-ui -- plan`. The tests choose
the option with a key and with a click and expect the text of the person in the
terminal. The boundary cases are a cursor that is in the field already, another
option of the plan, and the same words in the options of a command. One test
goes back to the Conversation without a change and expects a card without
**Sent** that takes another choice at once. Run
`cargo nextest run -p horizon-conversation --test prompt_rows` for the field
with text, also when the text and the row below it wrap, for a terminal that
does not show the top of the form, and for a plan without a field. The boundary
case is a last option that the reader cannot name, also when the plan has the
words of that row in another place. Then do `CV-252` in the test procedure.

For `CONV-194`, run
`cargo nextest run -p horizon-conversation -p horizon-core -p horizon-ui -- guess`.
`picture_path_in_a_command_for_another_computer_is_only_a_guess` checks the
mark, and the tests of `guessed_asset` check that the mark is not a part of the
identity or of the serialized form. The tests of
`publisher/pictures/tests/stamps/guesses.rs` step a real publisher and picture
worker: a guess without a file is not in the published document, and it is
there after the file appears. The boundary case is a sent picture without a
file, which stays in the document. The tests of
`picture_placeholder_tests/guessed_picture.rs` compare the position of the text
below the picture in the desktop view with and without the guess.
`a_guess_takes_no_space_and_paints_nothing_when_pictures_cannot_load` makes the
same comparison for each painter without a picture cache, and checks that the
view asks for no frame at rest. Its boundary case is a sent picture, which keeps
its card.

For `CONV-195`, run
`cargo nextest run -p horizon-conversation --test agent_reports --test program_notices`
and `cargo nextest run -p horizon-sync-protocol --test conversation_agent_report`.
`a_client_gets_the_name_and_the_text_of_each_finished_agent` reads a synthetic
screen with the colors of Claude Code 2.1.358 and checks four reports: wrapped
text, one row, a wrapped name and no text.
`a_document_holds_a_report_as_the_same_agent_text_as_a_reply` compares the
blocks and the summary of one report and of more reports in a row with the
blocks of a reply that has the same words.
`a_report_is_an_event_on_the_wire_and_comes_back_as_the_same_text` checks the wire and
the away desktop. The boundary cases are
`failed_and_interrupted_agents_are_not_reports`,
`a_reply_with_the_same_words_stays_a_reply` (plain text, a quote, a list and a
code block), `a_row_with_one_wrong_part_stays_a_reply` and
`calls_of_another_form_stay_a_tool_run`.
`a_report_directly_after_a_tool_call_is_a_report` checks that the call keeps its
argument and that the report keeps its mark, also when the argument has more
rows or the call has no result.
`a_report_that_arrives_in_parts_ends_the_same` and
`paged_and_incremental_parity_on_all_program_notice_fixtures` compare the
incremental read and the paged read with the full read.
Add `--test agent_report_styled_space` for the renderer that writes the space in
the name. `a_client_gets_the_name_without_the_space` reads both forms, also in
pages. `a_row_with_another_wrong_part_stays_text` has the boundary cases, for
example a space in the name.
`the_desktop_shows_the_same_runs_as_before` checks the desktop text, and
`the_rows_of_an_ended_agent_are_never_a_code_block` checks `CONV-310` in this
form. The unit tests `the_reader_accepts_the_space_after_the_name_in_the_style_of_the_name`
and `the_document_accepts_the_space_after_the_name_in_the_style_of_the_name`
examine the two places separately, because each one can refuse the row alone.
`a_thinking_row_beside_a_report_changes_nothing` puts a row of `CONV-326` above
and below a report. In `horizon-core`, `a_report_in_the_history_is_an_event_for_both_renderers`
sends both forms through the terminal grid and reads them from the history.

For `CONV-196`, run
`cargo nextest run -p horizon-conversation --test wrapped_continuation`.
`a_row_below_a_lane_line_is_not_joined_to_it_when_the_width_is_unknown` checks a
short lane line, a wrapped lane line, a row that starts with `|`, and other
text, which keeps the rule of before. It compares the paged read and the
incremental read with the full read.

For `CONV-149`, run
`cargo nextest run -p horizon-conversation --test claude_marker_paint`. The
rows are synthetic and have the cell styles of Claude Code 2.1.355.
`a_marker_without_its_first_word_adds_no_text` compares the frame with a lone
marker with the frame before it.
`a_bold_label_with_a_tool_marker_is_a_tool_in_both_frames` and
`a_tool_call_keeps_its_place_in_the_blank_frame` compare the two frames of a
marker. `the_row_before_a_dialog_is_status_and_not_reply_text` checks the live
status. `a_long_path_below_the_compaction_divider_is_not_a_reply` compares a
note on one row with a note on two rows. Boundary cases: a bold reply, a
continuation row of a reply, a result row with the words of a collapsed tool
and a reply that ends with the waiting words keep their kind.
`one_shot_incremental_and_paged_builds_agree` checks that the three builds give
the same blocks for each prefix.

For `CONV-245` to `CONV-247`, run
`cargo nextest run -p horizon-conversation -E 'binary(/claude_question/)'` and
`cargo nextest run -p horizon-ui -- shortened`. The screens are synthetic and
have the rows that Claude Code 2.1.358 draws.
`a_question_below_a_numbered_list_has_its_choices`,
`a_question_below_a_table_has_its_choices` and
`a_question_below_a_rule_in_the_reply_has_its_choices` check the card and the
rows of the reply. Boundary cases: `a_reply_that_shows_a_form_is_not_a_question`
and `a_permission_prompt_below_a_list_stays_a_permission_prompt`. For a shortened
form, the normal case is a card with only the visible digits. A scrolled list
and a shortened multi-select question give no choices, and a count without the
`Ask` row or without the keys of a question gives no card with choices. For a
typed own answer, `the_own_answer_is_the_last_choice_and_the_card_takes_no_other_text`
is the normal case, and
`a_permission_prompt_with_an_ask_row_in_its_command_stays_a_permission_prompt`
is the boundary case.
`a_shortened_question_sends_only_visible_digits_and_opens_the_terminal` checks
that a digit without a visible choice writes nothing.
`a_form_without_usable_choices_has_its_question_and_names_the_terminal` and
`an_old_copy_of_the_form_gives_no_digit_for_a_typed_own_answer` have the screens
of a typed own answer in a short terminal. For the Enter after an own answer, run
`cargo nextest run -p horizon-core -- composer_replay_own_answer`.
`claude_own_answer_that_shortens_the_form_gets_its_enter` is the normal case, and
`claude_own_answer_gets_no_enter_while_the_cursor_is_on_a_choice` is the boundary
case.

For `CONV-230` to `CONV-232`, run
`cargo nextest run -p horizon-conversation -E 'binary(claude_marker_paint) + test(wrapped_tools)'`.
`a_reply_that_starts_with_a_call_is_a_reply`,
`a_one_call_example_in_a_reply_is_not_a_tool` and
`a_command_keeps_the_rows_after_a_row_that_ends_with_a_bracket` check the
normal cases. Boundary cases: `a_painted_tool_call_is_a_tool_with_each_name`
checks a known, an unknown and an `mcp__` name in each paint of the marker,
with and without a result. `a_call_without_paint_is_a_tool_unless_reply_text_follows`
checks text without cell styles.
`a_painted_example_with_the_name_of_a_tool_is_reply_text` checks an example
with the name of a known tool. `only_argument_rows_open_a_closed_call_again`
checks a smaller indent, an empty line in a command and a bracket alone on its
row.
`calls_and_replies_are_equal_in_each_build` compares the full, the incremental
and the paged build with and without paint. The pages start at each row of a
turn, also in the middle of an argument.

For `CONV-318`, run
`cargo nextest run -p horizon-conversation --test claude_marker_paint`.
`recorded_arguments_are_complete_and_a_bold_call_in_a_reply_is_text` reads a
screen of Claude Code at 60 and at 100 columns. It checks a command with empty
lines, a script, an MCP call, a search and a fetch, and three replies that start
with a call. `a_wrapped_argument_is_complete_in_each_frame_of_the_marker` checks
a call that has no result yet, and the blank frame of its marker. Boundary cases:
`only_argument_rows_open_a_closed_call_again` checks that a row with a small
indent below an empty row or below a call without paint, and a row with an indent
of five columns, are not a part of the argument.
`the_color_of_the_marker_decides_before_the_bold_name` checks the reply colors of
the themes, and the same words with each marker of a tool.

For `CONV-317`, run
`cargo nextest run -p horizon-conversation --test claude_marker_paint`.
`recorded_mcp_calls_are_tools_and_their_text_in_a_reply_is_not` reads a screen of
Claude Code at 60 and at 100 columns. It checks a completed call, a failed call, a
call with a long argument, two calls and a call without an argument. In the same
screens, it checks four replies with the same words: a bold label, a sentence, a
list and a code example. Boundary case:
`only_the_marker_of_a_tool_makes_an_mcp_label_a_tool` checks each marker of a tool
and its blank frame, with and without a result. It also checks that the label
stays reply text with the marker of a reply, without paint and without a marker.

For `CONV-319`, run
`cargo nextest run -p horizon-conversation --test claude_time_row`.
`recorded_time_rows_are_not_in_the_conversation` reads a screen of Claude Code at
60 and at 100 columns. No time row is in a message of the person or in a tool
result, and a reply and a command with the same words keep them. Boundary case:
`each_part_of_the_proof_is_necessary` removes one sign at a time, and the row
stays. `time_rows_are_out_of_each_build` compares the full, the incremental and
the paged build after each row and for page sizes from 1 to 64 rows.

For `CONV-321`, run
`cargo nextest run -p horizon-conversation --test claude_thinking`.
`recorded_thinking_is_not_in_the_conversation` reads a screen of Claude Code at
60 and at 120 columns, with a thinking below a prompt, a reply and a tool result.
Only the messages and the calls stay, and the messages and the command that
contain the marker themselves keep it. Boundary cases:
`each_part_of_the_proof_of_a_thinking_is_necessary` and
`the_footer_of_the_detailed_transcript_is_not_in_the_conversation` remove one
sign at a time, and the rows stay.
`a_thinking_ends_at_the_next_row_of_something_else` has a reply, a call, a running
call and a refused call below a thinking. `a_thinking_is_out_of_each_build`
compares the full, the incremental and the paged build after each row and for
each page size. Then run `cargo nextest run -p horizon-core long_turn_pages`. The
two `show_no_thinking` tests put a page seam on each row of a thinking below a
prompt, a reply and a result.

For `CONV-325`, run
`cargo nextest run --locked -p horizon-conversation --test claude_joined_thinking`.
The tests use screens of Claude Code 2.1.358 with colors. The normal cases are the
two frames of the blinking marker, a finished row, a row with failed calls, a row
with a call that did not run, each form of the duration, a wrap in the key hint,
the **WHY** row, a page of older history and a stop below the row. The boundary
cases are a reply and a message of the person with the same words, a screen
without cell styles, a text that is not a duration and `did not run` without a
number. Then run
`cargo nextest run --locked -p horizon-ui an_open_tool_row_shows_and_copies_its_failed_calls`.
It checks that the open row and the copied text have the failed calls and the
calls that did not run. Then do `CV-325`.

For `CONV-326`, run the same test file. The normal cases are the two frames of the
blinking marker, a finished row in an ANSI theme, each form of the duration and a
wrap in the key hint. `the_rows_around_a_thinking_without_a_call_keep_their_place`
has a call with a result and a reply above the row, and a tool row, a result and a
reply below it. The boundary cases in
`the_same_words_without_the_paint_of_the_program_stay_text` are a reply, a message
of the person, a screen without cell styles, a text that is not a duration and a
row without the key hint.
`a_reply_with_the_same_words_stays_text_in_each_style_of_the_program` has the
paint that Claude Code gives a paragraph, a quotation, a list and a code block of a
reply. Then do `CV-326`.

For `CONV-323`, run
`cargo nextest run -p horizon-conversation --test claude_mcp_prompt`.
`a_described_mcp_tool_shows_its_name_its_arguments_and_the_text_of_the_server`
reads a screen of Claude Code at 60 and at 110 columns and checks the name, the
argument, the description, and the number of each answer. Boundary cases:
`text_of_the_server_or_of_the_model_stays_text` reads recorded forms in which an
argument, a description and a name have the rows of a form.
`a_form_without_its_first_rows_has_no_answer_button` removes the start of 13
recorded forms, row by row. `a_form_with_an_unknown_row_has_no_answer_button`
changes one row at a time.
`the_text_of_a_server_is_plain_text_on_the_card` in `horizon-ui` checks a name
with Markdown, a link and control characters.
`permission_allow_takes_the_option_for_one_request` and
`sync_allow_of_a_tool_of_a_server_leaves_the_choice_to_the_terminal` in
`horizon-core` and
`local_allow_of_a_tool_of_a_server_leaves_the_choice_to_the_terminal` in
`horizon-ui` check the notice.

For `CONV-145`, run `cargo nextest run -p horizon-conversation -- why`.
`attached_file_paths_leave_the_ask_and_a_picture_only_message_is_no_ask`
checks that `'<upload>.png' can you fix the pictures?` gives the ask
`can you fix the pictures?`, that a message with only the quoted upload gives no
ask, and that a quoted path in the middle of a message goes.
`attached_paths_do_not_use_the_ask_limit` checks that two long uploads before a
question longer than the limit give the first `599` characters of the question
and `…`. Boundary cases: `prose_quotes_and_bare_paths_in_a_sentence_stay`
keeps `Check /home/demo/tide-pool/config.toml`, `'/model'`, a quoted URL, an
unclosed quote and a quoted path inside a word unchanged.

For `CONV-144`, run
`cargo nextest run -p horizon-conversation -- tool_call_pictures finds_only_image_embeds`.
`tool_call_pictures_follow_cd_in_the_command` checks that `cd /work/app && open bar.png`
gives `/work/app/bar.png` and that two `cd` steps join. Failure and boundary cases:
`tool_call_pictures_skip_patterns_and_bare_result_names` gives no card for
`themepreview-*-inbox.png` or for the bare names of an `ls` result, and a `cd` to
`"$OUT"`, `-`, `..` or `~other` gives no card for a relative path.
`tool_call_pictures_return_after_popd_and_subshells` checks that
`pushd build && render && popd && open out.png` gives `out.png` and that
`( cd sub && make ) && open a.png` gives `a.png`; a `popd` without a `pushd`
and a bare `pushd` give no card for a relative path. The reviewed
goldens (`all_fixtures_match_expected_json`) keep their cards, because their
commands have no `cd` and their paths have no pattern.

For `CONV-44`, run
`cargo test -p horizon-conversation --test hook_failure` and the hook
check in [CV-113](../testing/procedures/conversation-view.md).
Two failures around one reply give two notices and one reply in the
same order. Open each notice to read the exit code. A partial pair
and the same words with a dim bullet stay in the answer.

For `CONV-142`, run
`cargo nextest run -p horizon-conversation --test program_notices`.
`muted_task_notice_after_compact_has_no_inline_code` reads a Claude Code
screen after `/compact` with the gray task notice. The notice text stays
complete, no span has the code style and the title stays bold. Gray words
in other Claude Code fixtures (the plan mode hint, rule dashes in overlays,
the `⎿` result mark and footnote marks) are plain text in the reviewed
goldens, which `all_fixtures_match_expected_json` and
`differential_all_manifest_fixtures_match_main_except_reviewed_list` check.
Failure case: `a_submitted_title_cannot_change_style_within_the_words` keeps
a Codex title in dim accent color as inline code.

For the first reply after a quiet interval, run
`cargo nextest run -p horizon-ui -- first_event_after_a_quiet_frame`
and [CV-50a](../testing/procedures/conversation-view.md#66-performance).
A burst in the visible local conversation asks for one frame. A panel
outside the viewport and a panel switched to Terminal make no such request.

For a growing answer, run
`cargo test -p horizon-conversation --test growing_reply` and
`cargo test -p horizon-core --lib cleared_viewport_retains_one_growing_answer`.
After a full repaint, check that the latest question and reply have their
new line IDs, with one copy of each original number. An equal reply, a
changed number, an incomplete field and a repeated command must leave
both turns. Compare with [CV-10](../testing/procedures/conversation-view.md#62-reader-with-real-agents).

For `CONV-139`, run `cargo nextest run -p horizon-ui -- first_document`
and CV-144. Check the quiet interval, the loading notice, the long wait and
the first frame with the document. Check a tab change and a lost connection.
With reduced motion the text must change at the same times without a moving
marker. A narrow tab row must fit a complete label or leave the space empty.

For `CONV-19`, run `cargo nextest run -p horizon-ui -- short_viewport_tests::jump`
and [CV-25e](../testing/procedures/conversation-view.md#63-drawing).
At 52 points of message height, the entire label fits inside its clickable
button even at 200 % text size. At 51 points the message gets all the space.
The wheel can still return to the last reply.

For `CONV-65`, run `cargo nextest run -p horizon-ui -- conversation_find_tests::caret`
and [CV-67](../testing/procedures/conversation-view.md#63-drawing).
With Find focused, `Ctrl+End` returns to live and `Ctrl+Home` reaches the
first loaded message. Neither jump changes the caret or selection. Plain
`Home` and `End` move the caret while the messages stay still. Navigation
sends no input to the terminal.

For `CONV-21` and `CONV-345`, run
`cargo nextest run -p horizon-conversation --test wrapped_reply_links --test file_links`,
`cargo nextest run -p horizon-ui -- visible_local_address raw_reply_address`
and [CV-27b](../testing/procedures/conversation-view.md#63-drawing).
Check the full address in the reply and the target of each click.
Different links and code must keep their original separation.
A label that is the path of its file must be inline code. Another label, and a
file on another computer, must stay plain text.

For `CONV-17`, run `cargo test -p horizon-core --lib wrapped_command`
and [CV-23](../testing/procedures/conversation-view.md#63-drawing).
Check the last word of the argument and result after a soft wrap.
The live view and older pages must agree. Text beyond the prefix cannot
supply a picture. At the limit, Sync must keep all calls and the notice.
Check the code on each line of a command. An internal key hint stays
visible. A final key hint on a short line stays out of the result.
Run `cargo test -p horizon-conversation --lib joined_argument`.
A gap, a different name or the next block must stop the match.

For `CONV-18`, run `cargo test -p horizon-ui conversation_view::contract_tests::status_line`
and [CV-24](../testing/procedures/conversation-view.md#63-drawing).
At 200 % text size, examine the top and bottom of the letters in a
short panel. A larger panel restores the usual size. A change in the
status text alone keeps the line in the same position. If the panel
has no space for a line, no part of it covers the message field.

For `CONV-19`, run `cargo test -p horizon-ui swipe` and
[CV-25i](../testing/procedures/conversation-view.md#63-drawing).
A short swipe must move the conversation away from its last reply
without moving the board. Two swipes of 19 and 12 points in one frame
must move the panel 31 points in total. If the second contact is
cancelled, only the first 19 points apply. An idle frame adds no motion.

For `CONV-17`, run `cargo test -p horizon-conversation --test tool_run_limits`.
Two series of 513 commands must give 1,026 calls across the page boundary.
The two equal commands at the boundary must keep their own results.
Run `cargo test -p horizon-ui file_read_summary`. A single read keeps
its file count as the program updates it. Open the list to see the
current path. A mixed group keeps the count of calls.
Repeat [CV-23](../testing/procedures/conversation-view.md#63-drawing).

For `CONV-19`, run
`cargo test -p horizon-ui code_reserves_scrollbar_height_only_for_wide_lines_from_the_first_frame`
and [CV-25h](../testing/procedures/conversation-view.md#63-drawing).
At a fixed width the gap between the lines above and below a code block
must stay steady from the first frame. Only a wide line adds room for
a scrollbar. The reader can still scroll it sideways.

For `CONV-19`, run
`cargo test -p horizon-ui scroll_down_to_live_keeps_the_last_lines_moving_in_one_direction`
and [CV-25g](../testing/procedures/conversation-view.md#63-drawing).
When the strip goes away, the same line must stop at its initial position
without a step back. A small step up must show the strip again.
Run `cargo test -p horizon-ui scrolling_down_after_a_height_increase_resumes_live_output`.
A downward step at the limit of a taller panel must hide the strip and
return to the same position as a view that followed output at that height.

For `CONV-19`, run
`cargo test -p horizon-ui fullscreen_conversation_ignores_the_previous_panels_wheel_motion`
and [CV-25b](../testing/procedures/conversation-view.md). The second
panel must follow new output until it receives its own scroll input.

Run `cargo test -p horizon-ui clipped_selection_tests` and
[CV-26](../testing/procedures/conversation-view.md#63-drawing).
At 200 % text size, copy a heading and one line in both directions.
The next line must stay outside the selection at both panel heights.
Only a click on a link character can send the target to the application.

Run `cargo nextest run -p horizon-ui -p horizon-core -- selection copy_text end_space`
and [CV-257 to CV-262](../testing/procedures/conversation-view.md).
`conversation_view::selection::tests::each_painted_word_copies_as_itself` has a
block of each kind. `each_painted_label_is_a_run_of_its_block` compares all
labels with the walk of the document, with open and with closed tool calls. It
fails when the view paints a label that the walk does not know, or the
opposite. An open run with one background notice is one of its blocks.
`streamed_text_does_not_search_the_document_for_the_selection` has 3,000 loaded
messages and gives the limits of the search. Boundary case: a selection
whose two ends are out of view still copies its full text, and the agent gets no
byte. Failure case: with no selection, the same shortcut in an empty field gives
the agent one interrupt. The same result applies when a clear or a new start of
the agent replaced the document with the selected text (`CONV-262`).
For `CONV-260`, a line below a pressed pointer keeps its pixel while ten updates
add text. Boundary cases: a view with a held end asks for no frame, and the hold
also works in a moved panel at 50 % zoom. Failure case: a press outside the
message area does not hold the text.
For `CONV-261`, a drag past an edge scrolls, and the copy has all the text
that went past. Boundary case: the scroll stops at the start of the conversation.

Run `cargo test -p horizon-conversation --test first_paragraph`.
A prompt keeps a 65th column and its reply stops at column 64.
Both keep their source lines. Repeated code marks before an opening
fence preserve the first code line and its indentation.

Run [CV-20b](../testing/procedures/conversation-view.md#63-drawing)
for `CONV-14`. At 200 % text size in a 320-point panel, keep
`warehouse` and `inventory.` whole. Copy the sentence after it wraps.

Run `cargo test -p horizon-conversation --test tool_run_limits`
and [CV-23](../testing/procedures/conversation-view.md). The first 256
calls fit in one block. Calls 257 and 513 start separate blocks.
Each call keeps its own output in live updates and in history.
A command without output stays empty. An image path in a continuation
stays text.

For `CONV-313`, run `cargo nextest run -p horizon-ui -- model_picker::live_line` and
[CV-313](../testing/procedures/conversation-view.md). Normal case: the last read of the
view shows a text, the live line is empty, and the change goes out. Failure cases: a
text comes into the live line after the last read, or while the home saves the settings
of Claude Code. The agent then gets zero bytes, and the composer shows the reason and
keeps its draft. Boundary cases: the agent starts to work, or the terminal shows new
output during the full second. The composer shows the reason in the same way. When the
output stops within that second, the change goes out.

For `CONV-27` and `CONV-58`, run `cargo test -p horizon-ui model_picker::access` and
follow CV-35a in the [test procedure](../testing/procedures/conversation-view.md).
**Open Terminal** must keep the draft, and the picker must write no input
even if an approval arrives as the person presses `Enter`.

Run [CV-36](../testing/procedures/conversation-view.md) with an agent
at work and a draft in the field. Try Enter and the disabled arrow.
Both explain why the draft stays local. Release the arrow after the agent
finishes. Only a fresh send may reach the receiver.

Run `canceled_enter_keeps_both_pictures_through_a_view_change` with
the same text on two pictures and with a picture alone. Cancel the
first Enter while the second draft is present. Change views and swap
twice. Both pictures return with their own text, with one original
paste and zero Enter keys.

Run `the_queue_edit_hint_is_empty_but_the_same_words_typed_in_terminal_are_a_draft`
and `send_after_stop_distinguishes_the_queue_edit_hint_from_a_typed_draft`.
After a Stop and two quiet seconds, **Send** pastes the new message once
and sends one Enter over the hint. With the same words typed in Terminal,
it sends nothing and keeps the new draft.

Run [CV-31](../testing/procedures/conversation-view.md) with a test
receiver. The first paste gets one Enter. Until that key, a second
attempt leaves the new draft and its picture in the field. A different
panel can still send. A later explicit send can repeat the first text.
While the test clock holds Enter, the row shows the first message and
its file count. Cancellation or local Enter clears the row. On an
away desktop, verify that a delivered paste alone leaves the message
pending. A second draft must survive the first result and a refusal of
the delayed key during a model switch. Run
`sync_mirrored_prompt_needs_both_receipts_and_never_replaces_the_later_draft`,
`sync_refused_delayed_enter_keeps_the_unsent_message_and_the_next_draft`
and `sending_preview_is_one_bounded_line_without_attachment_details`
for controls, long Unicode input and attachment-only drafts.

Run `only_ansi_accents_have_color` and
`any_two_channels_twenty_apart_are_enough` in `horizon-conversation`.
Default colors and shades of gray are neutral. A difference of 19 between
the highest and lowest RGB channels is neutral. A difference of 20 counts
as an accent. Run `wrapped_local_commands_at_every_width_and_break_position`
to check that a wrapped result stays out of the conversation and the
surrounding turns remain intact.

Run [CV-78a](../testing/procedures/conversation-view.md) for `CONV-12`.
The long line must keep its full text and its place in the message.
A marker in a later part must stay text. The check above the text limit
must show the cut and keep the next message.

Run [CV-27b](../testing/procedures/conversation-view.md) with a synthetic
reply. `visible_local_address_keeps_the_title_and_shows_the_destination_once`
checks two readers. `visible_local_address_clicks_keep_the_port_and_fragment_after_wrapping`
checks both ends of a wrapped address. `visible_local_address_is_inert_in_prompts_and_invalid_replies`
checks that a prompt, an invalid suffix and an explicit rejected link stay inert.

Run [CV-27c](../testing/procedures/conversation-view.md) and
`cargo nextest run -p horizon-ui -- raw_reply_address`.
Check each character of the address in a wide and a narrow panel.
The label, parentheses and code must give no new click action.

Run [CV-32](../testing/procedures/conversation-view.md) and
`cargo nextest run -p horizon-ui -- attachment_thumbnails sync_file_preview`.
A click on a picture tile opens the shared preview. Resize it, pan the
picture and close it. The draft and tiles must stay in the composer.

Run [CV-39c, step 5](../testing/procedures/conversation-view.md) and
`cargo test -p horizon-core model_display` with the synthetic catalog.
The status and confirmation keep the reported level over a prior request.
A longer registered name keeps its final word. A level missing from the
catalog stays unselected.

Run [CV-146](../testing/procedures/conversation-view.md) and
`cargo test -p horizon-conversation --test terminal_activity`.
Check that the tool count and action links remain. A pending preview
without the input field must stay visible. See `CONV-141`.
Use `pending_previews_follow_edits_above_the_input_field` to compare
both queue formats. Check for the same draft and the same reply after
the queue changes.

Run `cargo test -p horizon-conversation --test pending_messages modes::`.
In manual mode with 40 columns, **interrupt…** can keep the list.
At 39 columns, **interrup…** must keep the original message text.
In plan mode, keep the same reply and list when the mode shortcut
appears. Change the color of one label word. Expect no list.

Run `cargo test -p horizon-conversation --test pending_messages_tools`.
In each theme of Claude Code 2.1.355 the list must stay below a running
tool, a long turn and a reply that is longer than the reader window. The
same rows without the paint of the program must stay text. A hint or a
suggestion in an empty field must not become a draft.

During a live redraw, the reader can separate an indented `└ Tip:` and
up to three dim continuation rows from the reply. Each continuation must
start with a word, a digit or a slash after four spaces. A timed working row
can precede the tip directly. A timed compaction can instead have its
dim detail and up to one blank row before the tip. Keep the timer and
give a tool result precedence. The tip normally ends at the live input
box or its pending section. For a redraw before the input box appears,
`a_redraw_before_the_input_box_keeps_two_answers_and_one_timer`
checks for two answers and one status with and without the box.
`a_redraw_before_the_input_box_keeps_compaction_out_of_replies`
checks the detail with and without a dim tip.
`incomplete_activity_evidence_keeps_the_tip_and_examples` checks
that a plain tip, a quote and code stay visible without the box.
For a partial box, require a blank row, a known unused
prompt and two counters of the same color. The indented remainder and the
used percentage must total 100. If both labels are missing, also require
the live tip. Two single digits in those positions can total 10 when a
redraw changes only the last digits. A number or a prompt alone cannot
hide text. Terminal retains all of these rows.
Run `cargo test -p horizon-conversation --test terminal_activity wrapped_tip`.
Check that a line break in the colored tip keeps both answers and one
timer in the full and incremental readers. Change only the color of
the continuation or the counter sum. Check that the tip stays visible.

Run `cargo test -p horizon-conversation --test terminal_activity counter`.
Repeat [CV-146](../testing/procedures/conversation-view.md#62-reader-with-real-agents),
step 7. A space with a background color on row 42 must leave the reply
and timer unchanged. A link on a later blank row must keep the example
visible.

Run [toolbar menu section 6.4](../testing/procedures/toolbar-menu.md)
on an isolated desktop. A held Escape closes the menu and the panel
receives no input. A fresh tap reaches the panel once.
`older_key_up_cannot_unmask_the_menu_dismissal` and
`second_escape_in_the_same_frame_still_reaches_the_terminal` check
the two boundaries of that gesture.

Run [AAM-3](../testing/procedures/agent-auto-mode-start.md) for a saved
session. `exact_resume_without_saved_options_uses_the_inline_screen_once`
checks both a restored binding and an explicit selection. The panel test
checks the option and exact ID at the program boundary on launch and restart.

For `CONV-130`, `CONV-331`, `CONV-332` and `CONV-333`, run
[CV-135](../testing/procedures/conversation-view.md).
Check the absence of approval bytes during questions and the return of
the controls for a genuine permission prompt on a headless home.
For a long command (`CONV-341`), run
`cargo nextest run -p horizon-conversation -p horizon-core -p horizon-ui -E 'test(option_rows) + test(cut_options) + test(command_longer_than_a_row)'`
and [CV-341](../testing/procedures/conversation-view.md). In the normal case,
a menu with a cut choice has its full label at 60, 72, 80, 120 and 200 columns,
and **Allow** sends `1`. Two of these menus are recordings of Codex 0.180.0. The
boundary cases have no buttons: 44 and 40 columns, a menu that the top of the
screen cuts, a cut that can stand for two commands, a row that looks like a
choice or the footer, rows that Codex does not draw, a new size, and a command
that the screen shows in part. An answer to a menu that changed only in the second row of a choice sends
nothing.
For the first ID of a request, run
`cargo nextest run -p horizon-ui -E 'test(sync_title_permission_first_id)'`.
In the normal case, the row takes three rows from the terminal, the program
draws the same rows again 300 ms later, and the request has one ID. The boundary
cases have a menu that the terminal cuts, a drawing with other text, no window,
a size that stays, a late change of the size, a change that does not come in 1 s,
a window that stops, an answer during the wait, a request that closes during the
wait, a second request and a later change of the size.
The tests hold the start of the wait at the current time, because slow frames
can pass the real limit of 1 s. Only the test of the limit lets it end. For a
check with slow frames, set `TICK` in `first_id_tests.rs` to 100 ms for this
check only: all tests pass. When `limit_is_ahead` is also `false`, the two tests
of a late change of the size fail.

The feature has three levels of checks. Each requirement in
[the conversation contract](conversation-contract.md) names its check.
For `CONV-117`, run `cargo nextest run -p horizon-ui -- sync_conversation_divider`
and [CV-122](../testing/procedures/conversation-view.md). The same words first
appear as an answer and then as one centered divider before the new turn.
A label at the byte limit wraps without truncation. The receiver tests
in [Device Sync](device-sync.md#divider-on-a-mirrored-panel) check that the
old request stays out of **Why** even if it is in the document.

For `CONV-334`, run
`cargo nextest run -p horizon-conversation --test claude_clear_line`,
`cargo nextest run -p horizon-ui -- clear` and
[CV-334](../testing/procedures/conversation-view.md#63-drawing).

- Normal case: `the_older_turns_stay_above_the_clear_line` and
  `two_clears_give_two_lines` keep each turn in its place.
  `the_blocks_above_the_newest_clear_line_are_dimmed` and
  `a_loaded_older_page_is_dimmed_at_the_same_revision` examine the painted
  opacity. `loaded_pages_and_their_blocks_stay_at_a_new_clear` keeps the pages
  that the person reads.
- Reading place: `a_new_clear_dims_the_message_in_view_and_does_not_move_it`
  compares the position of one message before and after the line arrives.
  `sync_a_clear_on_the_home_does_not_move_a_reader_higher_up` does the same on
  a mirrored panel with a real terminal.
- Boundary cases: `nothing_collapses_across_a_clear`,
  `equal_sessions_keep_their_own_clear_lines`,
  `clear_at_every_distance_from_tail_matches_one_shot_and_loads_the_older_turns`,
  `clear_that_moves_from_the_tail_to_a_page_keeps_one_line_and_the_turns_above`
  and `the_line_stays_when_a_resize_brings_the_mark_back_on_the_screen`.
- The copied screen: `cargo nextest run -p horizon-conversation -E 'binary(claude_clear_copy) + test(clear_mark)'`
  examines the command, the queue, the status, the field and the footer at each
  start of the window.
- No false line: `text_gives_no_clear_line`,
  `a_queued_or_quoted_command_gives_no_line_beside_a_true_one`,
  `a_mark_in_a_codex_terminal_gives_no_line`,
  `a_compact_line_is_thin_and_dims_nothing` and
  `an_agent_that_writes_the_words_dims_nothing`.
- Cost: `an_idle_frame_does_not_look_for_the_line_again` counts the searches.
- Contrast: `dimmed_body_text_keeps_its_contrast_in_both_themes` calculates the
  ratio for the two themes.

For `CONV-125`, run
`cargo test -p horizon-conversation --test indented_reply` and
[CV-130](../testing/procedures/conversation-view.md#63-drawing).
Check the line breaks and relative indentation in a one-color example.
A link or a list must keep its usual behavior.

For `CONV-61`, run
`cargo test -p horizon-ui scrolling_up_keeps_the_measured_message` and
[CV-25f](../testing/procedures/conversation-view.md). The same line must
stay in view after an upward step that crosses a message boundary.
Run `cargo test -p horizon-ui scroll_animation_from_deep_reserve` to check
that the first loaded line keeps its position while an older page loads.

For `CONV-61` and `CONV-138`, run
`cargo nextest run -p horizon-ui -- conversation_paging_matrix_tests::compact fitted_history_tests scroll_anchor_idle`
and [CV-143](../testing/procedures/conversation-view.md). The first message
must stay visible after the page arrives. Check the return to live with
**Ctrl+End**, a scroll and new output. Open a group near the bottom with
four lines in the input field. Check the first command and the first
line of its result. Repeat after a small scroll. The header must stay
in place when these lines fit.
The tests in `compact::tall` have more than one older page above a short
tail. After a scroll back to the end, the older text stays and the view
asks for no page. A longer tail releases the page. See
[CV-297](../testing/procedures/conversation-view.md) for the same check in
a real window.

For `CONV-311`, run
`cargo nextest run -p horizon-ui -- conversation_paging_matrix_tests::compact`
and [CV-311](../testing/procedures/conversation-view.md). With three loaded
pages above a short tail, each jump must keep the pages and ask for no page.
The older text must fill a usual panel and a panel 5,040 points wide. A page
that is open at the jump must come in while the last reply stays within half
a point. No second request follows. A new reply moves the view by its own
height. The boundary cases are a tail that fills the view, which releases the
pages, and more than 16 loaded pages, which leave the tail alone until one
scroll up. Off the screen, the panel must have no subscription for longer than
a round trip of a slow link. After the return, the open request is gone.

After a home restart at the live end, a short tail must show alone and ask for
no page. One scroll up must load a page.

For `CONV-316`, run
`cargo nextest run -p horizon-ui -- live_end send_during_return short_jump send_while_scrolled_up`
and [CV-316](../testing/procedures/conversation-view.md). The table in
`live_end.rs` does each navigation during a return, with and without animation,
when the message is in the live tail and when it is in an older page. The view
must end where the navigation put it. As the control case, a return without an
input must complete. This case fails if a scroll of the return itself makes a
record. As the boundary cases, an old jump must not end a later return, a jump
on a lost link must keep the live end, and a message that does not go out must
leave no record. If the link goes while the animation of a jump still runs, the
view must also be at the live end when the home is back. The test does this with
**Ctrl+End**, the jump button and the scroll bar. A second restart after
**Page Up** must return to the new place. `send_during_return.rs` sends a
message at the live end during a return.
The view must stay at the live end if the delivery comes before the page and if
it comes after it. It must stay with the person after a scroll. If the message
does not go out, the return must complete.

For `CONV-301`, run
`cargo nextest run -p horizon-ui -- compact::tall first_page_joins parked_at_top_with_reserve`
and [CV-301](../testing/procedures/conversation-view.md). A short and a long
wheel movement must keep their distance to the last reply when the first page
arrives. As the boundary case, a click and a drag on the scroll bar must keep
their offset.

For `CONV-307`, run
`cargo nextest run -p horizon-ui -- return_place seen_place`
and [CV-307](../testing/procedures/conversation-view.md). After a home restart,
the text must return to the same height from places in a gap and in a message.
As the boundary case, the restore must end at the same height when an older page
puts a message into the space above. A distance that is too large must stop at
the free space at the top of the view.

For `CONV-124`, run
`cargo test -p horizon-conversation --test hidden_prompt_lines` and
[CV-129](../testing/procedures/conversation-view.md#62-reader-with-real-agents).
The person must see the count between the excerpts in both live and
older messages. An ordinary horizontal rule must stay out of the text.

For `CONV-235`, run
`cargo nextest run -p horizon-conversation --test section_rules --test code_groups --test codex_tool_rows`
and [CV-235](../testing/procedures/conversation-view.md#62-reader-with-real-agents).
Code, results and sent messages must keep their section rules and a row with
only `>`, also when the section rule is the first row, after the marker of the
message. The control tests must still remove the empty prompt, the
separators and the borders of the input box, at 30 and at 120 columns.

For `CONV-123`, run
`cargo test -p horizon-conversation --test list_depth` and
[CV-128](../testing/procedures/conversation-view.md). Check the same reply
on the home and on the away device. The tests cover mixed marker types,
links, wrapped text, a first marker farther to the right than the next,
and the limits on depth and item count. Check consecutive numbers, a
gap, a repeat, zero and markers that must stay text. Check the last
item in a list of 1,025 items before the next message. Include a child
list with the same number of items.

For `CONV-11`, run
`cargo test -p horizon-conversation --test wrapped_table_cells` and
[CV-12](../testing/procedures/conversation-view.md#62-reader-with-real-agents).
The table must have one heading. A continuation with a link must
keep its target. Unequal column boundaries do not justify merging
text, and two tables must remain separate.

For `CONV-236` and `CONV-237`, run
`cargo nextest run -p horizon-conversation --test message_indentation --test code_groups --test codex_table_records`
and [CV-236 and CV-237](../testing/procedures/conversation-view.md#62-reader-with-real-agents).
An indented row must keep its spaces for each of the three agents, and a
wrapped message must get no spaces at the join. A code word and a bold word
in a cell must keep their style, and a table in one color must show no code.

For `CONV-115`, run
`cargo test -p horizon-conversation --test claude_notice_spans` and
[CV-120](../testing/procedures/conversation-view.md). The same notice
must stay out of the reply on the home and on the away device. Check
the prompt and the text after the notice as well.

For CONV-127, replay the Codex frames in
[CV-132](../testing/procedures/conversation-view.md). Both desktops show
one card. The last seconds can go away before the card goes away. A click
opens the form and keeps the draft. Run
`cargo nextest run -p horizon-conversation -p horizon-core -p horizon-ui -- codex_queue`
for the recorded bytes, a wrapped question and an incomplete group.
The incomplete group must keep its text and give no action.
`a_question_directly_after_the_message_gives_the_notice` and
`choices_of_several_rows_give_the_notice` read two Codex 0.179.0 screens:
a question that is the first output of a turn, and long choices at 60
columns. Each screen gives the card and no row of the question in the reply.
The `codex_queue_background_note_*` tests read two Codex 0.178 screens
with a note on a background terminal. The card and the divider must
be the same as without the note. A note with a wrong count, a wrong
plural or more text must give no card and no divider.
`codex_queue_allows_one_empty_row_above_the_input_box` gives the same
blocks with and without the empty row above the box. Two rows, text or
a link in that row give no card and no divider.
`codex_themed_live_tail` reads synthetic Codex 0.178 screens with a color
theme: a banded or ruled input field, a status with and without a
command row, and a count-only queue. Each reply is the same as without
the live rows, the status stays the live status, and the queue gives
the divider for any count. A colored or plain key, or a detail row that
is not dim, keeps the text. `codex_compaction_detail_must_be_one_dim_detail_row`
rejects a plain, linked, repeated or wrongly indented detail row.
`codex_queue_without_previews_keeps_the_live_status_escape_and_stop`
checks Working, Enter and Esc with both footers.
`codex_queue_keeps_a_proved_live_status_with_the_card` gives the same
card with an active status for a status row with the bold `esc`, and no
status for a cut hint or for no status row.
`codex_queue_card_offers_stop_and_escape_while_the_agent_works` uses the
recorded frame. The state is the waiting question, **Stop** and Esc
each write one `1b` (hexadecimal) with a draft and with an empty field,
a repeated Esc after 100 ms writes nothing, the draft stays, and
**Answer** and Enter write the same bytes as before.
`codex_queue_card_without_a_proved_status_keeps_send_and_the_plain_escape`
is the boundary: a status row in plain text gives no **Stop**, an empty
field passes each Esc to the program and a draft keeps it.
`stop_shows_behind_the_waiting_card_only_while_the_agent_works`,
`escape_stops_behind_the_waiting_card_and_enter_still_sends` and
`a_stop_behind_the_waiting_card_swallows_the_repeated_key` check the
composer and the Stop guard alone. Step 20 of CV-132 is the procedure.

For CONV-137, follow [CV-142](../testing/procedures/conversation-view.md).
Try the button while the status symbol moves. The two local redraw tests
limit the number of layout passes to one to exercise the case where
the reader finishes in a later frame. They check the exact bytes and
the draft, including a digit typed during the check.

For `CONV-162`, run `cargo nextest run -p horizon-ui -- enter_order`. The tests
put a fast text into one frame with an open question, a permission prompt and
a suggestion. The draft holds the full text and nothing goes to the terminal.
The boundary case is an option key alone: it answers in its own frame.
For the docked field, run `cargo nextest run -p horizon-ui -- open_prompt`. An
approval opens between the two frames of a fast text: the draft holds the text
in its order, and nothing goes to the prompt.

For `CONV-163`, run `cargo nextest run -p horizon-ui -- refused_delivery`.
The tests use a real home and a real away session. They open a permission
at home before the message arrives. The normal case is a refusal before the
Enter. The second case has a slow connection, so the refusal comes after the
Enter, with and without a next draft. The boundary cases are a partly
refused text and a missing result: the draft does not come back.

For `CONV-324`, run `cargo nextest run -p horizon-ui -- reason_after_cut`.
The tests use a real home and a real away session with a slow connection.
The home shows a prompt, and the test ends the connection. In one normal case
the refusal comes with the new connection. In the other normal case it comes
before the break. The reason and the draft stay in both cases. In one boundary
case the turn of the agent ends during the break, and the reason goes. In the
other one, a person presses Enter during the break, with an agent that waits
and with an open prompt. The line about the draft that is not queued shows,
and it goes with the new connection. The draft stays. The
procedure is [CV-324](../testing/procedures/conversation-view.md).

For `CONV-327`, run `cargo nextest run -p horizon-ui -- prompt_reason`. The
tests use a real home and a real away session. A prompt opens at home, and the
home refuses a message. In the normal cases the prompt closes, and the agent
works or waits. The reason goes, and the draft stays. In the boundary cases a
second prompt opens directly after the first, or the refusal arrives before
the home withdraws the conversation. The reason then stays until no prompt is
open. During a break the reason stays, also when the prompt closed at home. It
also stays after a break if the prompt is still open, or opened during the
break. An unknown delivery, other text in the input field, a picture that timed
out, too many files and an unknown text stay when the agent works. Run
`cargo nextest run -p horizon-conversation -- only_an_error_of_an_open_prompt`
for the texts. The procedure is
[CV-327](../testing/procedures/conversation-view.md).

For `CONV-164`, run `cargo nextest run -p horizon-conversation --test codex_screens`.
The tests read recorded Codex 0.179.0 screens of 120 and 60 columns. The lock
and the command center each give an agent overlay, and none of their rows is
in the reply. The boundary cases are a command center without its heading and
the same words above a live composer, which stays ready for a message.

For `CONV-182`, run
`cargo nextest run -p horizon-conversation --test claude_long_forms`. The tests
read recorded screens of Claude Code 2.1.357.
`a_plan_of_any_practical_length_is_a_plan` reads plans of 3 to 1900 steps.
`a_plan_can_hold_its_own_list_rules_and_menu` is the case with text that looks
like a form. `incremental_and_paged_reads_match_a_full_read` compares the reads
after each row. The boundary cases are
`a_plan_beyond_the_search_limit_is_not_a_plan_approval`,
`a_long_command_with_the_text_of_a_plan_stays_a_command`,
`a_command_cannot_forge_the_frame_or_the_options_of_a_plan` and
`rows_that_only_look_like_options_without_numbers_are_not_a_permission`. The
keys are in `permission_allow_takes_the_option_for_one_request`, and the check
with the real program is step 6 of
[`SYNC-UI-12`](../testing/procedures/sync-ui-v2.md).

For `CONV-338`, run
`cargo nextest run -p horizon-conversation --test claude_command_note`. The
tests read a short and a long command of Claude Code 2.1.358 with a note about
its danger. Each gives a command with its answers and the note in the
description. The boundary cases are `a_box_or_an_incomplete_form_gives_no_answers`
and `the_text_of_a_note_cannot_draw_a_part_of_the_form`. The key is in
`permission_allow_takes_the_option_for_one_request`.

For a reply with a list and a table, run
`cargo nextest run -p horizon-conversation --test claude_question_rows`.
`a_reply_with_a_list_and_a_table_is_not_a_question` reads a recorded reply of
Claude Code 2.1.355 to each row below the start of its table. No read gives a
question, and the list stays in the reply. The other tests of the file are the
boundary: the real forms stay questions.
`an_older_form_in_the_history_is_not_the_open_question` and
`an_older_form_in_the_history_is_not_the_open_permission` put an older form
above each open form: the card is equal to the card without the older form.
`a_command_that_prints_a_key_row_stays_complete` is the boundary case.
`a_numbered_draft_in_an_input_box_is_not_a_prompt` reads a numbered draft with
and without the lower border of the input box. The draft gives no card.
`an_unfinished_diagram_in_a_reply_is_not_a_question` reads the first rows of a
diagram. The boundary is `a_form_below_a_rule_stays_a_prompt`: the same rows
with an ordinary space and a key footer stay a prompt.

For the question card of CONV-128, run
`cargo nextest run -p horizon-conversation -p horizon-core -- codex_queue_form`.
The tests read recorded Codex 0.179.0 screens. Each choice writes its own
digit. An own answer gets its `Enter` only on the `Other` row. The boundary
cases are a cursor on a choice, a different question, the waiting group and a
closed form: no `Enter` goes out and the draft stays. A form with a changed row
gives no choices.

For CONV-128, follow [CV-133](../testing/procedures/conversation-view.md).
Compare the reply before and after the form opens. Check the fallback
card, a changed selection, a mismatched preview and the next reply.
Compare incremental reads with a full read after each change.

1. **Fixture tests.** The crate has recorded terminal text for each agent kind
   and the expected blocks for each file. The tests run in CI on Linux and
   macOS.
   In `CV-138`, the submitted Codex prompt shows one link before and after
   the reply. `explicit_rgb_prompt_keeps_the_link_only_after_submit` checks
   the neutral RGB band and excludes the draft. Run
   `cargo test -p horizon-conversation --test live_rgb_prompt` and CV-36
   with truecolor enabled. Keep the submitted turn, live draft, status and
   repeated queued entries separate. A colored selection, linked row or
   ordinary quote must never identify the live RGB field.
   `codex_sent_pictures` has the messages with pictures.
   `a_sent_message_with_pictures_is_one_message_of_the_person` reads two
   recorded screens of Codex 0.180.0: pictures alone, before words and between
   words. `the_color_of_a_picture_comes_from_the_theme` changes the band and the
   accent color. `a_picture_text_without_the_style_of_a_sent_message_is_not_of_the_person`
   checks the limits, for example a reply with the same characters.
   `a_picture_that_the_row_cuts_needs_its_rest_in_the_next_row` checks the
   row that ends with `[Image`.
   `a_sent_message_with_pictures_is_never_the_input_field` keeps a sent
   message and the live field apart.
   `a_sent_message_between_two_rules_is_not_the_input_box` does the same for
   an input box with a drawn rule above and below it.
   Codex changes the marker of the live field. It shows `»` for the ultra
   effort and `!` for a shell command. Accept these two markers only on
   the neutral RGB band, in bold, with a plain space after them. The shell
   field keeps the `!` in the draft, because the program runs the text and
   does not send it to the model. The `Shell mode` label belongs to the
   footer. `special_live_markers_are_the_input_box` checks the draft, the
   status and the reply for both markers.
   `special_markers_need_the_band_and_a_plain_space` keeps a quoted marker
   in the reply. At the max effort, the `›` is bold in a color of its own,
   and the space after it has the neutral text color. The space is thus the
   evidence. `a_colored_live_marker_is_the_input_box` checks the draft and
   the status, and `a_colored_marker_needs_the_band_and_a_plain_neutral_space`
   checks the limits.
   A different label, a local address and a target that
   fails the HTTPS check stay plain text
   (`submitted_prompt_keeps_one_matching_https_link`,
   `prompt_links_require_an_exact_visible_https_target`). The test
   `the_inline_limit_leaves_the_rest_of_the_prompt_visible` checks the last
   words of a prompt that has too many links.
   For `CONV-91`, run
   `cargo test -p horizon-conversation --test code_evidence` and
   [CV-95](../testing/procedures/conversation-view.md#68-find-bar).
   A minus sign and a decimal number stay in the code with the same
   line breaks. A list and plain numbers must stay outside the code.

   A code run keeps a first line that has one colored keyword before a blank
   line, in one pass and at each streamed update, and prose before a blank
   line stays outside the code block
   (`single_keyword_first_line_before_a_blank_line_stays_in_the_code_card`,
   `single_keyword_first_line_joins_the_card_at_each_streamed_step`,
   `prose_row_with_an_inline_span_before_a_blank_line_stays_a_paragraph`).
   A paragraph with colored words stays prose and real code stays code
   (`sentences_with_one_colored_word_stay_prose`,
   `sentences_with_links_stay_prose_and_keep_the_links`,
   `code_does_not_take_the_sentences_after_a_blank_line`,
   `sentence_directly_below_code_is_not_code`,
   `sentence_rows_that_end_with_a_colon_stay_prose`,
   `sentences_with_two_colors_and_a_plain_start_stay_prose`,
   `wrapped_paragraph_with_a_colored_word_on_each_row_stays_prose`,
   `comment_that_is_a_full_sentence_stays_in_the_code`,
   `shell_commands_with_plain_words_stay_code`, `diff_rows_stay_code`,
   `log_lines_stay_code`, `code_with_color_on_keywords_only_stays_code`,
   `block_rows_that_end_with_a_colon_stay_code`,
   `command_row_that_ends_with_a_full_stop_stays_in_its_code`).
   A Codex model change notice before the first turn gives no conversation
   and no reply block, and a notice after a turn stays in the transcript
   (`model_change_notice_alone_does_not_start_a_conversation`,
   `model_change_notice_before_the_first_turn_is_not_a_reply`,
   `model_change_notice_after_a_turn_stays_in_the_transcript`).
   In `tests/claude_notice_spans.rs`, `welcome_divider_stays_in_terminal_on_the_first_turn`
   keeps the first request, tool and reply in the same positions as a normal
   start. Mismatched version labels and incomplete logos leave the periods
   visible. Periods in a message stay in that message. Compare the full,
   incremental and paged views in `CV-17` (`CONV-44`).
   In `tests/claude_local_actions.rs`, local controls give no turn or tool.
   The shell call owns its output. The replies on each side keep their
   text. A custom slash prompt stays a person message, and an exclamation
   mark in prose gives no shell call. See `CV-119` for the panel check.
   A Codex startup tip, interruption row, compaction row and review row give
   no reply block, at each streamed update also, and the same words in a
   reply or a code block stay as text (`tests/codex_program_rows.rs`,
   `codex_wrapped_program_rows_in_tail_match_full_build`,
   `reader::line_format::codex_rows::tests`).
   A proved Codex question form shows in the fallback card and not in the
   reply, at a wide width, at a narrow width with wrapped key hints and with
   the notes field open, and a prompt without the proof keeps its lines in
   the reply
   (`codex_question_shows_in_the_fallback_card_and_not_in_the_reply`,
   `narrow_form_with_a_wrapped_footer_shows_once`,
   `form_with_the_notes_field_open_shows_once`,
   `guessed_prompt_keeps_its_lines_in_the_reply`,
   `header_in_a_reply_without_the_submit_hint_is_no_proof`,
   `older_header_and_hint_are_no_proof_for_a_later_guessed_prompt`,
   `header_and_hint_above_a_guessed_prompt_in_one_reply_are_no_proof`,
   `blank_lines_below_the_form_keep_the_proof`).
   An open Codex question form is one question card with its options, also
   with wrapped columns and with several questions. A form with an open notes
   field, hidden options or no style gives no question card
   (`tests/codex_question_form.rs`).
2. **Property and limit tests.** Random text keeps its content through the
   Markdown step. Input above each limit is cut and does not stop the reader.
   A reply of 200, 400 and 1,997 lines after one marker stays a conversation
   for each reader family, and text with no marker does not become one
   (`reply_at_the_former_200_line_boundary_stays_a_conversation`,
   `reply_of_400_and_of_the_full_reader_input_stays_a_conversation`,
   `start_screen_without_a_marker_has_no_conversation_form`). A reply that
   streams through a real terminal grid stays a conversation at each update
   (`streamed_400_line_reply_after_one_marker_never_falls_back_to_terminal`,
   `streamed_reply_of_1900_lines_after_one_marker_never_falls_back_to_terminal`).
   A reply of 2,600 lines stays a conversation after its marker leaves the
   input, keeps the block id of its marker, and holds older history until it
   leaves the input
   (`reply_longer_than_the_reader_input_stays_a_conversation_with_its_marker_id`,
   `older_history_loads_again_after_the_cut_reply_leaves_the_reader_input`,
   `cut_inside_a_code_fence_keeps_the_rest_as_code`). A clear command, the
   alternate screen, a new terminal stream and lines that do not continue the
   last input end the continued reply
   (`clear_keeps_the_continued_reply_above_the_line`,
   `alternate_screen_ends_the_continued_reply`,
   `new_stream_epoch_ends_the_continuation`,
   `lines_that_do_not_continue_the_last_window_end_the_continuation`).
   An input that starts a small number of lines above the last input
   continues the reply, also in a fenced code block, and a larger step back
   ends it (`window_that_moves_back_keeps_the_continuation`,
   `window_that_moves_back_inside_a_code_fence_keeps_the_rest_as_code`,
   `window_that_moves_back_more_than_the_limit_ends_the_continuation`).
   The two passes of 2,000 lines, with one marker and with no marker, stay in
   the time budget
   (`full_input_single_marker_and_no_marker_passes_meet_timing_budget`).
3. **Smoke procedures with real agents.**
   [The conversation view procedure](../testing/procedures/conversation-view.md)
   and
   [the real-agent conversation procedure](../testing/procedures/conversation-real-agents.md)
   run real agents in an isolated desktop, in the dark theme and the light
   theme, and compare the window with the design. The 2026-12-08 and 2026-12-09
   real-agent rounds are recorded in
   [the 2026-12-09 real-agent report](../testing/reports/2026-12-09-conversation-real-agents.md).
   A cross-machine run proves the `conversation-v1` capability between Linux
   and macOS
   ([the 2026-12-08 cross-machine report](../testing/reports/2026-12-08-sync-conversation-cross-machine.md)).

The **WHY** strip and sheet in a short panel (`CONV-66`, `CONV-103`)

- Set the text size to 200 % in a 320 by 220 point panel. Stage an image
  and press Enter while the agent works. The quote fits before the refusal,
  on its first frame and on later frames. The field keeps focus and the
  draft stays in place. See
  `short_working_panel_keeps_the_closed_summary_legible_through_a_refusal`.
- Open a permission card at 150 % text size in a panel 520 points wide. Make
  the panel higher from 220 points in small steps. The row shows the whole
  quote or it stays empty. It never shows a cut line. See
  `the_summary_above_an_open_card_is_whole_or_not_shown`.
- At a height of 640 points, the sheet opens below the strip. A long list
  scrolls inside the sheet. The strip and the transcript stay in place.
  See `why_sheet_scrolls_inside_the_body_and_returns_focus_on_close`.
- At the minimum height of 220 points, the sheet covers the field.
  A click over **Send** or on its lower edge leaves the draft in the composer.
  See `why_sheet_covers_the_composer_at_minimum_height` and
  `a_click_in_the_why_sheet_cannot_send_the_draft`.
- With a long draft at 200 % text size, the wheel scrolls the sheet and
  the up arrow stays in view. Opening **Find** hands focus to the search field.
  See `a_scrolling_draft_cannot_take_the_wheel_or_hide_the_close_control`
  and `opening_find_from_the_why_sheet_keeps_focus_in_find`.
- [Step CV-108](../testing/procedures/conversation-view.md) checks both
  heights in a real window.

The **Text size** menu (`CONV-80`, `CONV-97` and `CONV-104`)

- `text_size_changes_on_the_frame_that_selects_the_menu_row` checks the
  message and the draft on the frame that selects **150 %** or **Auto**.
- `text_size_reuses_slot_content_only_for_the_same_document` checks that
  a size change alone reads no bytes for the block hashes. A new
  revision or history generation must replace the hash of changed text.
- `text_size_lays_out_only_nearby_turns_and_keeps_the_last_turn_visible`
  checks a list of 2,048 turns with short and long rows. The last row
  stays in view and the next idle frame needs no text layout.
- `scrolling_up_keeps_the_wheel_distance_when_new_turns_wrap` checks that
  a newly measured row adds no movement to a wheel step. The visible
  row keeps its position when the panel leaves the screen and returns.
- [CV-84](../testing/procedures/conversation-view.md#63-drawing) checks
  the menu in a narrow panel and a wide panel.

- `text_size_menu_fits_below_then_above_with_window_margins` checks that
  the full menu opens below the tool and moves above it near the bottom.
- `text_size_menu_counts_wrapped_help_at_the_exact_fit_boundary` checks
  that one point less than the full height changes the side.
- `short_text_size_menu_scrolls_on_the_larger_side` checks that a short
  menu shows the current choice and lets the person scroll to other choices.
- `text_size_menu_gets_the_click_over_the_draft` checks that a click
  selects a size and does not reach the field below it.
- `wheel_in_the_text_size_menu_above_the_panel_does_not_pan_the_board`
  checks that the list moves and the tool stays in place.
- `CV-109` in [the conversation view procedure](../testing/procedures/conversation-view.md)
  checks all three positions in the candidate window.

Option text of the cards (`CONV-98`):

- Normal case: at a panel width of 380 points and of 520 points, each label
  and each description is complete, is inside the card, and does not touch a
  key badge. Check:
  `conversation_composer::tests::option_wrap::long_permission_option_wraps_whole_inside_narrow_card_in_dark_and_light`
  and
  `conversation_composer::tests::option_wrap::question_option_text_wraps_beside_badge_inside_card_in_dark_and_light`.
- Boundary case: a click on the second line of a wrapped permission option
  sends that option. Check:
  `conversation_composer::tests::option_wrap::wrapped_permission_option_answers_on_click_in_second_line`.
- Boundary case: at 320, 380 and 520 points, a short option is 6 points below
  a wrapped option, and the card ends below the last option without an empty
  row. Check:
  `conversation_composer::tests::option_wrap::a_short_option_follows_a_wrapped_option_without_an_empty_gap`.
- Boundary case: a card with wrapped options that needs most of the body
  gets its full height, and stays inside the body. Check:
  `app::panels::conversation_body::composer::tests::composer_area_uses_message_list_space_before_it_is_cut`.
- Real window: `CV-39j` in
  [the conversation view procedure](../testing/procedures/conversation-view.md).

The text cursor in a short field (`CONV-51`)

- Run the tests in `conversation_composer_tests::composer_column::draft_caret`.
  They compare the full line with the visible part of the field.
  A shorter field keeps the line in view after an edit or a refused send.
  Check the first paste and `Shift+Enter` with room for one line.
- Scroll to the first line with and without a text selection.
  Check that a reduction in height keeps that line in view.
  The next edit must show the line with the cursor.
  The receiver must get no input.
- For a real window, use `CV-30` in
  [the conversation view procedure](../testing/procedures/conversation-view.md).

Space order of a short panel (`CONV-99`):

- Normal case: the table of `plan_space` gives the height of each part for a
  body that becomes shorter in steps, and each part gives up height only
  after the part before it in the order. Check:
  `conversation_composer::tests::space_order::parts_give_up_height_in_the_space_order`.
- Normal case: with a draft of four lines and one staged picture at text size
  200 %, the action row and **Send** are inside the body at each height from
  240 to 120 points. The tray shows the tiles, then one line, then the number
  in the action row, and the tiles come back in a tall body. Check:
  `conversation_composer::tests::space_order::short_panel_keeps_the_action_row_inside_and_always_shows_the_attachments`.
- Hold **Send** over each change between working and idle. With two
  pictures, the hint follows the status, the draft and reading position
  stay put and the terminal receives no input. Run
  `picture_draft_stays_unsent_and_keeps_the_reading_position_across_a_held_press`.
- While the agent works in a panel of 320 by 220 points, check the
  queue hint between the draft and the controls. Press Enter. The
  refusal replaces the hint above **Stop** and **Send**.
  The buttons do not cover the number of attachments. A click on the
  number opens the tiles without a write to the terminal. Check
  `app::panels::conversation_composer_tests::composer_column::short_working_panel_keeps_the_controls_inside_on_the_refusal_frame_and_afterwards`.
- Normal case: when the agent is idle, the small model button opens
  the list next to the number of attachments. Check
  `app::panels::conversation_composer_tests::composer_column::short_idle_panel_keeps_the_model_picker_available_next_to_ten_attachments`.
- Normal case: a click on the number in the action row opens the popup
  inside the window, a typed key goes to the draft, one removal leaves one
  tile and the number, and the last removal closes the popup. Check:
  `conversation_composer::tests::space_order::click_on_the_count_opens_the_tiles_as_a_popup_and_a_removal_updates_the_count`.
- Boundary case: for each body height from 120 to 520 points, the planned
  parts use the body height exactly. Check:
  `conversation_composer::tests::space_order::planned_parts_stay_inside_the_body_while_the_smallest_sizes_fit`.
- Boundary case: a click on the tray line opens the tray in place when one
  row of tiles fits, the full tile and the action row stay inside the body,
  and an empty tray closes again. One point below that body height, the tray
  takes no height, and a click on the line opens the popup. Check:
  `conversation_composer::tests::space_order::click_on_the_tray_line_opens_the_tray_in_place_when_one_tile_row_fits`,
  `conversation_composer::tests::space_order::tray_that_the_person_opened_stays_in_place_while_one_tile_row_fits`
  and
  `conversation_composer::tests::space_order::click_on_the_tray_line_opens_a_popup_when_one_tile_row_does_not_fit`.
- Boundary case: the popup opens below, above or on the side with more
  height, and stays inside the window at each edge. Check:
  `conversation_composer::tests::space_order::popup_opens_below_then_above_then_on_the_larger_side`.
- Boundary case: when the words do not fit, the number shows alone and the
  accessible name keeps the words. Without attachments, no number shows.
  Check:
  `conversation_composer::tests::space_order::count_shows_the_number_alone_when_the_words_do_not_fit`.
- Failure case: `Escape`, a click outside the popup and a second click on the
  number close the popup. They send nothing to the agent and they do not
  change the draft or the staged files. Check:
  `conversation_composer::tests::space_order::escape_and_a_click_outside_close_the_popup_and_do_nothing_else`.
- Failure case: with the keyboard focus in another widget, and on a panel
  that is not the active panel, `Escape` does not close the popup and stays
  for its owner. Check:
  `conversation_composer::tests::space_order::escape_is_not_for_the_popup_of_an_inactive_panel_or_with_focus_elsewhere`.
- Failure case: a body height of zero, or a height that is not a number, gives
  a plan with one draft line and no negative height. Check: the last rows of
  the table in `parts_give_up_height_in_the_space_order`.
- Real window: `CV-32b` in
  [the conversation view procedure](../testing/procedures/conversation-view.md).

Cards in a short panel (`CONV-110`):

- Normal case: with a permission card that has a command of twelve lines and
  two long choices, in a body of 420 points at the widths 380, 440 and 520
  points and at text size 100 % and 200 %, the card, the action row and
  **Send** are inside the body. Check:
  `conversation_composer::tests::card_space::permission_card_and_action_row_stay_inside_a_short_body`.
- Normal case: the same is true for a question card with a long question
  text and six choices. Check:
  `conversation_composer::tests::card_space::question_card_and_action_row_stay_inside_a_short_body`.
- Normal case: in a body of 138 points, which is the body of a panel with
  the minimum height, the card has the body alone: no draft field, no action
  row and no **Send**, the choices show inside the body, and the reserved
  height and the painted height agree. Checks:
  `conversation_composer::tests::card_space::permission_card_has_the_smallest_body_alone`,
  `conversation_composer::tests::card_space::question_card_has_the_smallest_body_alone`.
- Normal case: the planner gives the body to the card one point below the
  sum of the two smallest forms, and the card parts give up height in order.
  Check:
  `conversation_composer::tests::space_order::card_has_the_body_alone_below_the_smallest_card_and_composer`.
- Normal case: an option key answers a card that has the body alone. Check:
  `conversation_composer::tests::card_space::option_key_answers_a_card_that_has_the_body_alone`.
- Normal case: after the body becomes tall again, the composer is in the
  body with the same draft and with keyboard focus. Check:
  `conversation_composer::tests::card_space::composer_returns_with_its_draft_when_the_body_is_tall_again`.
- Edge: the card closes in a body of the minimum height. The first frame
  without the card shows the composer, and `Enter` in that frame sends the
  draft. Check:
  `conversation_composer::tests::card_space::composer_returns_in_the_frame_in_which_the_card_closes`.
- Normal case: the card body scrolls, one full choice stays visible, and the
  choices scroll only after the body is one line. Check:
  `conversation_composer::tests::card_space::card_body_gives_up_height_before_the_choices_and_both_scroll_inside`.
- Boundary case: with the third choice selected, that choice is in the visible
  part of the list. Check:
  `conversation_composer::tests::card_space::selected_choice_is_in_view_when_the_choices_scroll`.
- Boundary case: after the panel width changes, the selected choice is in
  the visible part of the list again. Check:
  `conversation_composer::tests::card_space::selected_choice_stays_in_view_when_the_card_width_changes`.
- Boundary case: at each body height from 120 to 460 points in steps of 10,
  the card is inside the body, with or without the composer. Check:
  `conversation_composer::tests::card_space::card_never_leaves_the_body_at_any_height`.
- Boundary case: without an open card, the planner never hides the composer.
  Check:
  `conversation_composer::tests::space_order::surface_without_a_card_never_hides_the_composer`.
- Failure case: with a draft that is not in view, typed text, `Enter`,
  `ArrowUp` and `Backspace` give no action and do not change the draft.
  Check:
  `conversation_composer::tests::card_space::hidden_draft_is_not_sent_and_does_not_change`.
- Boundary case: in a body of 900 points, the two parts show their full
  content and do not scroll. Check:
  `conversation_composer::tests::card_space::card_shows_its_full_content_in_a_tall_body`.
- Failure case: the height that the plan reserves and the height that the
  card paints agree after the card settles, and the form of the surface is
  the same in the next frame, thus the card does not change its height from
  frame to frame. Check:
  `conversation_composer::tests::card_space::card_height_is_stable_after_it_settles`.
- Real window: `CV-115` in
  [the conversation view procedure](../testing/procedures/conversation-view.md).

The option key checks for `CONV-112` live in
`conversation_composer::tests::choice_confirm`.

- `option_key_rule_table`, `missing_geometry_does_not_authorize_an_answer`
  and `key_for_a_choice_in_full_view_answers_at_once` check the visibility rule.
- `first_key_for_a_choice_out_of_view_sends_nothing_and_marks_it` and
  `first_key_for_a_permission_choice_out_of_view_sends_nothing` check both cards.
  `a_marked_choice_shows_before_its_second_press` checks all positions,
  both widths and both text sizes.
- `held_digit_never_confirms_its_own_mark`,
  `auto_repeat_of_enter_is_not_a_second_press` and
  `a_second_press_before_the_first_paint_cannot_confirm_a_hidden_choice`
  require a fresh press after the choice appears.
- `enter_answers_with_the_marked_choice`, `escape_only_clears_the_mark`,
  `a_different_key_clears_the_mark_and_starts_over`, `a_click_clears_the_mark`,
  `a_pointer_press_in_the_confirmation_frame_cancels_the_mark`,
  `a_scroll_that_moves_the_marked_choice_out_of_view_clears_the_mark` and
  `loss_of_keyboard_focus_clears_the_mark` check the other actions.
- `different_card_content_clears_the_mark`,
  `a_changed_description_invalidates_the_mark_even_before_the_new_card_is_painted`,
  `a_changed_action_invalidates_a_permission_mark_with_the_same_labels`,
  `a_new_block_needs_its_own_first_press_even_with_identical_text` and
  `new_keys_or_bytes_for_the_same_permission_need_a_new_mark` check replacements.
- `choice_higher_than_the_list_shows_its_start_and_a_longer_hint` and
  `choice_that_the_list_holds_has_the_short_hint` check both hints.
- `conversation_composer::tests::choice_confirm::short` checks a narrow
  tabbed question, a permission, an obscured label and a repeated
  question after a quiet close. The test
  `boosted_head_keeps_the_first_choice_after_a_key_or_over_a_draft`
  reserves 38 extra points for the heading and checks both text widths.
  `choice_area_stays_still_at_each_spacing_boundary` covers a wrapped
  tab summary. `short_permission_can_show_and_confirm_a_single_line_refusal_at_half_zoom`
  and `short_permission_can_show_and_confirm_a_long_refusal_at_half_zoom`
  check the first key and confirmation for both lengths of refusal.
  The test `short_mirror_shows_the_question_choice_and_keeps_quiet_during_resize`
  checks the label against the paint clip and counts input on a mirror.
- Run `CV-117` in [the Conversation view procedure](../testing/procedures/conversation-view.md)
  to measure terminal input in a real window.

The reading position has this invariant: after a restart that kept the agent
program, the message that was at the top of the view is at the top again with
the same part of its height above it, and in each other case the view opens at
the live tail (`CONV-101`). The tests
`panel::conversation::tests::reading_position::position_names_the_same_message_when_the_block_ids_are_new`,
`panel::conversation::tests::reading_position::saved_position_is_given_one_time_when_the_program_ran_on`
and
`conversation_view::anchor_tests::reading_position::restored_reading_position_opens_at_the_message_and_offset_not_at_the_tail`
prove the normal case. The tests
`panel::conversation::tests::reading_position::saved_position_is_dropped_for_a_new_program`,
`panel::conversation::tests::reading_position::saved_position_is_dropped_when_the_message_is_gone`
and
`runtime_state::tests::panels::reading_position_round_trips_and_is_omitted_at_the_live_tail`
prove the boundary cases, and `CV-106` proves the rule in the real window.

Focus reports at a change of view (`CONV-03`):

- Normal case: a click on **Terminal** and then on **Conversation** in the
  focused panel of an agent that enabled focus reports sends no byte, and the
  composer has the keyboard again. Check:
  `tab_click_in_the_focused_panel_sends_no_focus_report`.
- Real window: `CV-02` in
  [the conversation view procedure](../testing/procedures/conversation-view.md).

For `CONV-302`, run `cargo nextest run -p horizon-core -p horizon-ui -- sync_silent_link_ sync_offline_reader_`
and [CV-302](../testing/procedures/conversation-view.md). The test link accepts a
retry and does not answer. The place must hold, and the older page must load
after the return. As the boundary case, a refusal must end the kept document.

For `CONV-322`, run `cargo nextest run -p horizon-core -p horizon-ui -- sync_away_a_stopped_home_ sync_offline_`
and [CV-322](../testing/procedures/conversation-view.md). The home reports itself
as offline, and then the link goes. In each frame the same lines must stay at the
same place, at the live end, above it and in an older page. The draft and the
keyboard focus must stay. After the home starts again, the same message must show
at the same height. A card must send nothing, also when the hub answers again
without the home. As the boundary cases, a board without the node or without the
panel must end the kept document, and a refusal must end it after an offline board.

For `CONV-111`, run `sync_offline_reader_keeps_the_painted_older_page_until_unsubscribed`.
The same earlier reply lines stay on screen during the interruption and leave
when the subscriber drops the panel. [CV-60a](../testing/procedures/conversation-view.md)
also checks the visible lines, the draft and the single deliberate send.
The test pastes an image, removes its tile and presses Enter while
offline. The text stays in the field and the agent gets no input.
Run `sync_composer_tile_on_a_mirror_with_an_offline_home_is_removed_with_the_cause`
to check the separate upload failure.

Run `sync_away_short_break_keeps_the_live_tail_in_the_conversation` and
`sync_away_short_break_keeps_a_place_above_the_live_tail` for a view that
loaded no older page. In two breaks one after the other, each frame has the
same lines at the same place and the offline sign. The sign goes when the
link returns. `sync_offline_reader_rejects_a_live_tail_that_the_view_did_not_paint`
is the failure case: a document with the same text that is not the retained
document cannot stay. For a card, run
`sync_offline_card_stays_and_takes_an_answer_only_after_the_return`: keys, a
click and a late answer send nothing during the break or after it, and the
card works again after the return. The test does this with the full
link cut and with only the home offline. It also stops the home before
the link cut. The conversation of an away device
has no permission card, so the test sends a late permission answer instead.
`sync_offline_card_keeps_the_own_answer_until_the_return` does it for the text
field, and `sync_offline_model_choice_from_an_older_paint_is_refused_with_a_reason`
for the model picker. `sync_offline_card_keeps_its_place_and_the_focus_in_each_frame`
examines each frame for a jump of the card. `sync_offline_card_goes_when_its_question_closed_during_the_break`
is the failure case: the question is gone at the return.
`sync_offline_card_shows_sending_until_its_answer_arrives_after_the_return`
drops the link between an answer and its result: the home gets the answer one
time. In `sync_offline_card_takes_a_new_answer_when_the_home_did_not_get_the_first`
the lifetime of the answer ends first, and the card takes a new answer after
the return. `CV-296` is the
check in a real window.

For `CONV-111`, the tests use a home service and a mirrored panel. The
restart tests reconnect to the same address. The same part of the
recorded message must return to the top without input in these cases.

- `sync_away_view_loads_older_history_again_after_a_home_restart` starts
  with a short transcript. The test waits for the terminal to turn off
  echo before it sends input. The agent prints up to 560 rows between
  confirmed updates. This keeps the line numbers stable for an additional
  check of the restored line number. A larger burst can change the line
  numbers even when the message and its position remain the same.
- `sync_history_reconnect_keeps_the_warm_tail_after_a_new_reply` checks
  the first delta after a network interruption. The document
  holds every block, with no gap or page loss. The other
  `sync_history_reconnect_` tests include a clear and a closed panel.
- `sync_history_end_for_an_earlier_tail_does_not_hide_newly_available_lines`
  delivers an empty reply after the tail advances. The next page contains
  the missing message. A reply at the current start ends paging.
- `sync_away_view_uses_a_prefetched_predecessor_after_two_restarts` starts
  an older page at the saved message. The next page brings its predecessor.
  On the second restart a later message has the same text. The view picks
  the original by its predecessor.
- `sync_away_view_keeps_the_older_of_two_equal_exchanges_through_two_restarts`
  places identical questions and replies on different pages. The view
  must stay halfway through the older reply after new output and both
  restarts. `sync_away_view_records_neighbours_loaded_without_a_new_tail_revision`
  checks that the next page supplies both missing neighbours without
  resetting the offset.
- `the_streaming_reply_after_a_saved_question_does_not_delay_restoration`
  restores a question immediately at the same offset when its reply has
  grown and older pages are available. Once the reply has a successor,
  its fingerprint can distinguish repeated exchanges.
- `the_first_loaded_block_restores_before_the_predecessor_page_arrives`
  restores a reply while history is still available, ignoring a missing
  predecessor but checking the known next block. At the start of history
  a saved first message still prefers the first block.
- `older_saved_positions_and_truncated_neighbours_still_resolve` exercises
  old saved data and the fallback once the home has no more pages.
- `sync_away_view_restores_the_fraction_when_the_message_is_already_at_the_top`
  puts the start of the saved message at the top during an interruption.
  The next two frames must return to the middle of that message.
- `sync_away_view_finishes_the_restore_when_the_whole_transcript_fits`
  increases the height of the panel during an interruption.
  The view must follow the live tail and request no repaint at rest.
- `sync_away_view_reloads_a_match_that_leaves_the_live_tail` puts the
  recorded message in the live tail. More output moves the message
  into a gap above the new tail. The view loads the message again.
- `sync_away_view_restores_older_message_after_more_than_one_page_of_new_output`
  adds more than 512 lines before the away device connects again.
- `sync_away_view_pages_past_the_history_limit_after_a_home_restart` adds
  more than 16 pages.
- `sync_away_view_restores_a_deep_message_while_the_home_streams` puts the
  message more than three pages above the new live tail. After each older
  page, the agent prints new turns until the live tail moves, so the live
  tail moves between pages.

The tests in `conversation_paging_matrix_tests::restart::late` start
with a new transcript that fills more than one screen. The latest
reply must show while the view waits. Two later questions have the
same text. The view must return to the one with the same predecessor
at the same offset. A wheel movement or the 90-second limit must
stop this return. The first frame after a search without a match must
also accept a wheel movement.

In `sync_away_view_stops_at_the_history_start_and_keeps_the_deadline`,
the home has no earlier page. The view waits for new output without a
request. An interruption in the same epoch does not extend the 90 seconds.
In `sync_away_view_shows_the_same_message_after_frames_without_the_mirrored_document`,
the same message must return after frames that did not show the mirror.
In `sync_away_view_restores_a_page_after_a_prompt_between_frames`,
the fallback and the next full document arrive before the next frame.
The same message and fraction must return. Repeat with one and ten
frames during the fallback. A scroll on return must take precedence.
In `sync_away_view_records_a_completed_restore_before_the_next_epoch`,
the cached document finishes the restore. The same frame must leave a
reading position for the next epoch.
In `sync_away_page_up_after_an_update_during_paint_loads_older_history`,
a new revision arrives before the view finishes a frame. The next `PageUp`
must continue toward older history without a restore. Use `CV-96` and
`CV-116` for the checks in a real window.

For `CONV-69`, run `conversation_paging_tests::reflow` and `CV-73`.
Compare the first visible part of a reply before and after the
panel changes width. Repeat with a page that must load again.
Use the wheel during a restore and check that the new position stays.

In `history_start_fits_the_top_padding_without_moving_the_reply`,
compare the first reply with and without a history label. All three
labels must fit above the same reply at 320 points and 200 % text
size. Above each label, there must be the same space as above a block, and
the test fails if the label is nearer to the top of the list. Check the full text again after widening the panel. Use
`CV-96` to check a local panel and an away panel.

For `CONV-140`, run [CV-145](../testing/procedures/conversation-view.md#67-away-devices)
on an isolated desktop. Check a confirmed exit beside a live panel,
an editable draft and an explicit choice of **Terminal**.

For `CONV-131`, run [CV-136](../testing/procedures/conversation-view.md#67-away-devices)
on an isolated desktop. An open prompt selects **Terminal** until the
answer. A fallback without the flag gives no approval notice
(`mirrored_panel_names_an_open_approval_instead_of_a_start`).
A narrow panel keeps the tools clear and both tooltips explain the
prompt (`approval_notice_fits_the_space_between_tabs_and_tools`).

A change to the crate, the renderer or the capability must keep each
requirement that has the status Pass.

Once the picture box is reserved, no line below the visible row moves
when the state of the row changes (loading, failed, arrived, retried). The
test
`conversation_view::picture_placeholder_tests::reserved_box::line_below_visible_picture_does_not_move_through_loading_failed_retried_and_arrived`
proves it for a picture that failed and then arrived after a retry, and
`CV-40` proves it in the real window.

Run `cargo nextest run -p horizon-ui -- unstamped_embed` with missing and
out-of-range dimensions. At 119 ms the first size changes the box once. At
120 ms the box stays the same until the picture leaves the screen. Both
cases use the known size on return and send only one picture request.

For Find in a short panel, run
`cargo nextest run -p horizon-ui -- conversation_find_tests::short_panel`
and follow `CV-92` and `CV-93` in
[the conversation procedure](../testing/procedures/conversation-view.md#68-find-bar).
At 320 by 220 points all five filters are clickable. Closing Find restores
the draft and pictures. Resizing across both bar widths with an empty query
preserves the message and offset. One point below the required height,
no search field takes focus. When a question or approval takes that space,
a final search keystroke must produce zero terminal bytes.

Run `cargo nextest run -p horizon-ui -- conversation_find_tests::resize`
and follow `CV-92`. A smaller panel keeps the selected match in view
without a key press, a recount or any terminal input. After scrolling
away, shrinking the panel leaves the reader away from the match.
Pressing `Enter` in Find returns to the only hit. A jump to the last
reply completes even if it starts while Find is locating the match.

Find in a wide table has this invariant: the whole current match is in the
visible part of the table after Find goes to it, and a match that is in view
does not move the table. The tests
`app::panels::conversation_find_tests::table_pan::find_pans_wide_table_until_whole_match_is_in_view_with_margin`
and
`app::panels::conversation_find_tests::table_pan::find_does_not_pan_table_when_match_is_already_in_view`
prove it for a pan to the right, a pan back to the left and no pan, and
`CV-92` proves it in the real window.

For Find on a mirror panel, `CV-92` and
`sync_find_includes_loaded_older_pages_and_hides_the_notice_at_the_start`
check that the first turn enters the count when its page arrives.
`sync_find_reports_a_gap_even_after_the_oldest_page_arrives` checks that
the notice stays when the page limit leaves a gap.
`sync_find_uses_the_extent_of_the_prepared_live_tail` covers a new tail
that arrives between panel head preparation and body paint.
`sync_history_divider_from_home_with_the_gap_label_is_not_a_gap` checks
that a divider with the same label leaves contiguous history intact.

For divider labels, `divider_label_is_searchable_text_of_the_agent` and
`app::panels::conversation_find_tests::divider` check the count and highlights.
`CV-123` checks both directions of navigation in a real window. **All** and
**Agent** include the two labels. The other scopes show no matches.
The part of the notice that the reader removed gives no match.
In a narrow panel, the last match in a long review label stays above the
next reply. The same word keeps its highlight after a width change.

`second_click_of_a_double_click_does_not_answer_the_next_card` answers a
question with one click, puts a second question at the same place, and checks
that the second click sends nothing and that a later click answers.
`a_question_without_readable_rows_says_what_to_do` checks the text of a card
without readable rows. The review documents in
`crates/horizon-conversation/tests/fixtures/documents/` have the answers only
in the review rows. `a_space_in_the_code_colour_stays_outside_the_code_of_a_plan`
checks a space that Claude Code paints in the code colour.
`a_key_on_a_focused_permission_option_does_not_answer` gives one option the
keyboard focus, presses `Space` and `Enter`, and checks that only the pointer
click answers.

For `CONV-335`, run
`cargo nextest run -p horizon-conversation -p horizon-core -p horizon-ui -- clear_context clear_command command_menu sync_stop only_an_agent_with_a_proved_command`
and [CV-335](../testing/procedures/conversation-view.md). Normal case:
`clear_context_types_the_command_one_time_and_the_draft_stays` clicks the button and
the card. The program in the terminal gets the command one time, and its Enter only after
it shows the command. The text and the picture of the draft stay.
`sync_clear_context_goes_as_one_input_with_its_enter_and_the_draft_stays` does the same
from an away device with one input. Failure cases: a text in the input line, a prompt, a
question, a turn that runs, another clear, a model change and a message on its way each
give a reason, and the program gets nothing. After a prompt that opens behind the
command, the input of another person or **Stop**, the program gets no Enter.
`clear_context_takes_its_command_back_when_it_gets_no_enter` and
`sync_clear_command_without_its_enter_leaves_the_field_again` examine the one `Ctrl+U`, and
`clear_context_leaves_the_line_of_a_person_who_typed_behind_the_command` examines a line
that Horizon does not touch. `clear_context_lets_no_stop_out_until_the_agent_ended_its_session`,
`sync_clear_context_on_its_way_lets_no_stop_out` and
`sync_stop_does_not_reach_an_agent_that_clears_its_context` press **Stop** and its keys
during a clear, with the recorded screen of the hook.
`clear_command_that_stands_in_the_terminal_joins_no_message` and
`sync_message_never_joins_a_clear_command_that_stands_in_the_field` use the recorded
screen of a command that stayed in the line.
`clear_context_enter_stays_out_when_the_line_shows_more_than_the_command_or_the_agent_works`
and `sync_clear_command_keeps_its_enter_back_when_the_state_changed` also select another
command in the menu. Boundary cases:
`clear_context_submits_the_command_that_the_menu_of_the_agent_selects` uses the recorded
menu of a narrow terminal and a menu with own commands.
`clear_context_of_codex_submits_the_command_that_the_menu_above_the_line_selects` does the
same with the recorded menus of Codex, for a field with a background and for a field
between two lines. `clear_context_of_codex_types_nothing_behind_a_draft_between_two_lines`
and `sync_clear_command_reads_the_field_of_codex_between_two_lines` examine a draft, the
empty field and the take back in the form with lines.
`clear_context_card_and_button_say_what_happens_to_the_messages` compares the two texts.
`clear_context_enter_alone_cancels_and_a_held_enter_does_not_send_the_draft`
holds the key on **Cancel**, and
`clear_context_button_never_takes_the_space_of_the_other_controls` examines each width
of the row.

The empty page of a new agent (`CONV-343`) has its proof in
`crates/horizon-conversation/tests/start_screen.rs`. The normal cases are recorded and
written start screens of Claude Code, Codex and Agy. The recordings are from Claude Code
2.1.358 and Codex 0.180.0, also with text and with an open command menu. The boundary
cases are a sign-in, an error, an option list, a trust question, an open menu, typed text,
a banner alone, a cut input and a field above the screen.
`a_ready_agent_shows_an_empty_document_until_its_first_message` follows the source from the
start to the first turn. `a_new_agent_opens_in_conversation_and_takes_its_first_message`
examines the tab, the text and the bytes of the first message, and
`the_page_stays_inside_a_small_panel` examines small panels.
`sync_away_a_new_agent_shows_the_empty_page_until_a_sign_in_or_the_first_turn` examines an
away desktop with a real hub: the page, a sign-in, the page again and the first turn.
`CV-343` is the procedure.

## Rollout

1. The crate, the model and the flag (off).
2. The readers, the Markdown step, the renderer and the composer.
3. The panel integration, the capability, images.
4. Complete (2026-12-09): `#2464` is merged (`4f18210d9`), and this pull
   request changes `features.conversation_view` to default to `true` under
   Decision 9 above.

## Not in this record

- A transcript file as the source.
- Embed kinds other than `image`.
