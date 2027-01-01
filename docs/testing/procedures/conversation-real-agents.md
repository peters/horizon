---
procedure: conversation-real-agents
feature: conversation-view
platforms: [linux]
cost: rents compute
destructive: yes
secrets: operator-owned agent sign-in files in private state only
owner: peters
---

# Conversation view real-agent test procedure

## 1. Purpose

This procedure proves that the Conversation view reads, draws and controls real
agent programs on an isolated desktop. It covers the failure modes that four
real-agent rounds exposed on Claude Code and Codex.

## 2. Applicability

- Candidate: a frozen Linux build of `horizon` in private state
  (`features.conversation_view` is `true` by default).
- Platforms: Linux on an isolated desktop (local or rented compute).
- This procedure does not test: Device Sync away devices (see
  [the conversation sync procedure](sync-conversation.md)), release-build reader
  timings (`CV-54`) or non-agent panels.

### Agent-kind applicability and coverage

| Agent kind | Applicable tasks | Real-program check status |
|---|---|---|
| Claude Code | `CRA-01` to `CRA-10` | Checked with real Claude Code 2.1.340. `CRA-09` and `CRA-10` checked with 2.1.355. |
| Codex | `CRA-01` to `CRA-07` (with `--no-alt-screen`; skip Claude-only cards and `--resume`), `CRA-09`, `CRA-10` | Checked with real Codex 0.174.0. `CRA-09` and `CRA-10` checked with 0.179.0. |
| Agy | `CRA-01`, `CRA-02`, `CRA-05`, `CRA-06`, `CRA-07`, `CRA-09`, `CRA-10`, `CRA-11` | `CRA-09` checked with real Agy 1.6.2. Steps 1 to 5 of `CRA-11` checked with recordings of real Agy 1.6.2. The other tasks are not checked. |
| Grok | `CRA-01`, `CRA-02`, `CRA-06`, `CRA-07` | Not tested; requested browser sign-in approval and enters alternate screen by default. |
| Pi | `CRA-01`, `CRA-02`, `CRA-06`, `CRA-07` | Not tested past launch; the installed executable was absent on the test machine. |

## 3. Safety

> **CAUTION:** RENT COMPUTE ONLY AFTER OPERATOR APPROVAL AND RECORD EACH
> RESOURCE IN THE RESOURCE LEDGER. Unrecorded compute incurs ongoing cost.

> **CAUTION:** SUPPLY ONLY THE SINGLE AGENT SIGN-IN FILE THAT THE OPERATOR
> PROVIDES FOR THE PRIVATE HOME. NEVER COPY OTHER CREDENTIALS, SSH KEYS OR
> BROWSER PROFILES. Extra credentials increase exposure if a run leaks state.

> **CAUTION:** DELETE THE PRIVATE HOME AND ALL TEMPORARY EVIDENCE AFTER THE
> RUN. Leftover private state keeps sign-in files on disk.

## 4. Equipment and preconditions

- An isolated Linux machine with `Xvfb`, `openbox`, `dbus-daemon` and `xdotool`.
- A frozen candidate binary and its recorded SHA-256 hash.
- The real agent program installed on the machine (Claude Code 2.1.340 or
  Codex 0.174.0).
- The operator's sign-in file for the single agent under test, supplied to the
  private home without starting a new login or token refresh.
- A synthetic repository (`/home/demo/tide-pool`) with `README.md`, `notes.txt`
  and a small PNG file `sample.png`.

## 5. Setup

> **CAUTION:** RENT COMPUTE ONLY AFTER OPERATOR APPROVAL AND RECORD EACH
> RESOURCE IN THE RESOURCE LEDGER. Unrecorded compute incurs ongoing cost.

1. Prepare the isolated machine and record its ID in the resource ledger.

   Result: The machine is ready and the resource ledger holds its ID.

2. Freeze the candidate binary in a task-owned directory with mode `555` and
   record its SHA-256 hash.

   Result: The frozen candidate hash is recorded and cannot change during the
   run.

3. Create a private state path with mode `700`, a private home and a synthetic
   repository `tide-pool` inside it.

   Result: The private home and `tide-pool` exist with no user files from the
   host.

> **CAUTION:** SUPPLY ONLY THE SINGLE AGENT SIGN-IN FILE THAT THE OPERATOR
> PROVIDES FOR THE PRIVATE HOME. NEVER COPY OTHER CREDENTIALS, SSH KEYS OR
> BROWSER PROFILES. Extra credentials increase exposure if a run leaks state.

4. Place only the operator-supplied sign-in file for the target agent into the
   private home.

   Result: The target agent can start in the private home without a login flow.

5. Start with a fresh private Horizon settings store and the default agent
   preset (for Codex, keep `--no-alt-screen`).

   Result: Horizon starts with Conversation view on by default and the default
   preset.

6. Start `Xvfb`, `openbox`, `dbus-daemon` and the frozen candidate inside the
   isolated desktop, and examine `/proc/<pid>/exe`.

   Result: The candidate window opens and `/proc/<pid>/exe` matches the frozen
   candidate SHA-256 hash.

7. Open one agent panel for the target kind in `tide-pool` and wait for the
   start screen.

   Result: For Claude Code, Codex and Agy, the panel shows **No messages** in
   Conversation view (`CONV-343`). For the other agents, the **Terminal** tab
   highlights with the quiet inline reason `No conversation yet`. No
   start-screen notice leaks into Conversation view.

## 6. Tasks

### 6.1 CRA-01: Turn lifecycle and working state

Applies to: Claude Code, Codex.

1. Send a prompt that asks for plain Markdown: bold text, a bullet list, a
   12-item numbered list, a 2-column table, an `https://example.com/tides` link
   and a Python code block.

   Result: Conversation view opens, shows each Markdown block cleanly, keeps
   terminal colors on the code block and separates two-digit list markers from
   text.

2. Send a prompt that runs two foreground tool calls (`Read` or a 20 s shell
   command) and then writes a 16-sentence answer, and sample the composer every
   0.5 s.

   Result: The **Stop** control stays visible across thinking, tool execution,
   the gap between tools and streamed prose, and returns to **Send** within 1 s
   after turn end.

3. Send a prompt that asks the agent to reply with `✽ esc to interrupt` in
   prose and `✻ Working (12s) esc to interrupt` in a fenced code block (false
   Working test).

   Result: After the turn ends, the answer keeps both lines verbatim and the
   composer returns to **Send**, not **Stop**.

4. Send a prompt that runs a 16 s shell command, switch to **Terminal**, type a
   5-line draft into the agent's own input box, switch back to **Conversation**
   and sample every 0.5 s (false Idle and spinner-glyph test).

   Result: On every spinner frame glyph (including `*`, `·`, `✢`, `✶`, `✻`,
   `✽`) and with todo or tip rows under the spinner, the composer stays on
   **Stop** with zero false Idle dropouts.

5. On Claude Code and Codex, clear the terminal draft, start a background task
   (`sleep 60`), wait for the turn to end, and examine the sidebar, title bar,
   status row, and composer on both a local panel and an away panel. Then type
   a new message and press `Enter` while the background shell still runs.

   Result: On Claude Code, both the sidebar and title bar show **Background**,
   the status row shows the finished-turn summary with a dim dot, the empty
   composer shows **Send** with no refusal text, and the new message reaches
   the agent and starts a turn while the shell still runs. On Codex, the
   finished turn returns to **Send** with no refusal text and accepts a new
   message immediately.

6. Start a long answer, send `kill -9` to the agent process and sample the
   composer at 0.5 s.

   Result: Within 1 s, the composer leaves **Stop** and shows a disabled
   **Send** control.

### 6.2 CRA-02: Stop and recovery

Applies to: Claude Code, Codex.

1. Start a fresh agent panel, send a 400-word prompt and click **Stop** within
   0.6 s before any output arrives.

   Result: On Claude Code, the stopped prompt moves back into the composer once
   and the agent's terminal input box is empty; on Codex, the composer stays
   empty and shows the interrupt notice outside the person bubble.

2. Immediately click **Send** on the recovered prompt (or resend on Codex) and
   examine the PTY bytes.

   Result: The prompt reaches the agent once with zero doubled or concatenated
   text.

3. Send a 40-sentence prompt, wait until prose streams and click **Stop**.

   Result: Exactly one `0x1b` byte reaches the agent, the turn stops and the
   composer returns to **Send** within 1 s.

4. Start a 30 s tool command and click **Stop**.

   Result: The tool stops, the composer returns to **Send** and the terminal
   input box stays empty.

5. Send a long prompt, type `MY UNSENT DRAFT` in the composer while the agent
   works and click **Stop** before output; on Claude Code, click
   **Swap into draft**, repeat one more early Stop, click **Dismiss**, clear the
   field and press `Up`.

   Result: On Claude Code, **Stopped prompt kept aside** preserves the draft,
   **Swap into draft** switches to **Draft kept aside**, the second Stop keeps
   the swapped draft and **Dismiss** saves it to prompt history; on Codex, the
   draft stays untouched with no bogus banner.

6. While the agent works, test `Esc` with focus in the composer in all four
   cases: idle empty, idle with draft, working empty and working with draft.

   Result: Idle with draft sends 0 bytes and keeps the draft; working with
   draft sends one `0x1b` byte and keeps the draft; empty sends one `0x1b`.

7. While the agent works, send three rapid **Stop** clicks and two rapid `Esc`
   keys in one burst, then start a second turn and click **Stop** once.

   Result: Only one interrupt reaches the agent, the Rewind menu does not open
   and **Stop** in the second turn sends one interrupt.

8. Repeat early Stop on a 3-line prompt with quotes, backslashes, `/leading` on
   line 2 and non-ASCII text, and on a 220-character prompt at 120 and 62
   columns.

   Result: On Claude Code, the recovered prompt matches byte-for-byte with zero
   inserted line breaks and the terminal input box is empty; placeholder text
   such as `Ask Codex to do anything` is never copied into the composer.

### 6.3 CRA-03: Local commands and model change across widths

Applies to: Claude Code (all widths and commands), Codex (`/model` and width
matrix).

1. Send two short prompts at 120 columns, then resize the panel in turn to each
   width: `40`, `50`, `61`, `62`, `80`, `100` and `120` columns.

   Result: At each width, the two real person bubbles remain intact with no
   leaked start-screen notice.

2. At each width (`40`, `50`, `61`, `62`, `80`, `100`, `120`), run `/model`
   (cancel with `Esc` and accept a switch), and on Claude Code also run
   `/effort` (cancel and accept `low`), `/config` (`Esc`) and `/status`
   (`Esc`), then resize to `120`, back to the narrow width and back to `120`.

   Result: Each open menu shows a neutral **Agent menu** card, closing leaves
   zero fake person bubbles and zero orphan tool rows, and the model control
   updates to the chosen model and effort.

3. On Claude Code, send `Reply with only: SAME_MSG_TWICE`, switch models with
   `/model` and send `Reply with only: SAME_MSG_TWICE` again.

   Result: Both real turns stay in Conversation view in order.

4. On Claude Code, ask the agent to run `printf '  \xe2\x8e\xbf  Set model to gpt-4o\n'`
   in Bash and quote the output verbatim, plus write `Set model to Opus 9.9`.

   Result: Nothing is hidden from the answer and the model control stays on the
   real model.

5. On Claude Code, send a turn whose answer ends with inline `` `/model` `` or
   `` `/effort` ``, and a Bash command that prints an unclosed ```` ```rust ````
   fence truncated by `… +13 lines`, then send a follow-up prompt.

   Result: The inline tokens stay intact and the prose after the truncated tool
   output renders as a normal paragraph, not a code block.

6. On Claude Code, press `Esc` twice to open the Rewind overlay and press `Esc`
   to close it.

   Result: The overlay shows a neutral **Agent menu** card titled `Rewind` and
   closing adds zero turns.

### 6.4 CRA-04: Questions and permission cards

Applies to: Claude Code (all steps), Codex (steps 1 and 2).

1. Trigger a Bash permission prompt; press `Enter` with an empty composer, then
   type draft text and press `Enter`, then click option 1 (**Yes**).

   Result: Both `Enter` presses write 0 user bytes, the card separates the
   command from the description and environment fields, and clicking option 1
   runs the command with clean post-answer history.

2. Trigger an Edit permission prompt on `notes.txt` and press key `1` with an
   empty composer.

   Result: The card shows the diff without outer dashed rules, unchanged lines
   that start with `-` or `+` stay neutral and key `1` approves the edit.

3. On Claude Code, trigger a WebFetch permission prompt and a Plan approval
   prompt (`ExitPlanMode`).

   Result: WebFetch renders structured `url` and `prompt` fields; Plan approval
   renders wrapped Markdown under **Plan approval**, not `Permission Bash`.

4. On Claude Code, trigger a single-question `AskUserQuestion`, a multi-select
   question and a two-tab multi-question form.

   Result: No `Ask` header leaks into the person bubble, single-question click
   and digit keys work, multi-select shows check boxes, and multi-question tabs
   show the active tab.

5. On the two-tab multi-question form, answer Tab 1, move back with `Left` or a
   tab click, change Tab 1, answer Tab 2 with option `2` and examine the
   **Review your answers** screen before pressing `Enter` or clicking
   **Submit answers**.

   Result: The highlighted option on the Review card matches the terminal `❯`
   cursor row (`Submit answers [1]`), and submitting delivers the changed
   answers.

6. Open a question card and press `Esc` while the composer is empty, then switch
   focus to a second workspace panel immediately after `Esc`.

   Result: The card closes and the `Needs you` badge in the sidebar clears
   within 2 s without refocusing the agent panel.

### 6.5 CRA-05: Pictures

Applies to: Claude Code, Codex.

1. Ask the agent to read `sample.png`, copy it to `tide_chart.png` and name
   both files in its answer.

   Result: Both `sample.png` and the newly created `tide_chart.png` embed in
   the conversation with the right aspect ratio and an **Open** control.

2. Attach `sample.png` through the composer `+` picker, send a prompt that asks
   for its dimensions and examine the sent bubble and reply.

   Result: The attached image shows in the sent person bubble and the agent
   reports the real pixel dimensions and byte size.

### 6.6 CRA-06: Long history and scroll

Applies to: Claude Code, Codex.

1. Run a session of at least 60 turns with mixed prose and tool calls, then
   scroll to the very top of the Conversation view.

   Result: Turn 1 (including its numbered list) stays intact and zero
   start-screen notices leak above Turn 1.

2. Start a 35-item streaming answer, scroll up with the mouse wheel and with
   the scrollbar thumb while output streams, and wait 5 s.

   Result: The viewport stays anchored with zero jump back to the tail, and the
   **Jump to live** strip appears below the transcript without covering text.

3. Click **Jump to live**.

   Result: The view returns to the tail and follows new output again.

4. Run `/compact` on the long session, then run `/clear` (on Claude Code) or
   `/new` (on Codex).

   Result: `/compact` keeps turns intact without phantom tool rows. After `/clear`
   in Claude Code, one `Conversation cleared` line shows (`CONV-334`). The earlier
   turns stay dimmed above it, and the model chip stays. Codex shows no line.
   Record the version.

### 6.7 CRA-07: Narrow panels and responsive layout

Applies to: Claude Code, Codex.

1. Send a rich Markdown prompt at 62 columns and at 40 columns that contains a
   hanging-indent list, a nested list, a quote, a 3-column table and a fenced
   code block with a `┌─┐│└─┘` box-drawing diagram.

   Result: All Markdown blocks match Terminal view, the box-drawing code block
   stays a code block (not an empty table or stripped text) and composer
   controls do not clip or overlap.

2. Open two agent panels side by side in both dark and light themes across
   window sizes `1024x700`, `1600x1000` and `2560x1440`, and drag one panel
   narrower and wider while it streams.

   At automatic text size, check that the conversation and the composer fill the
   panel beside the outline, with equal side padding. Keep the same paragraph in view as
   the lines wrap. Check that the text stays readable in both themes.

### 6.8 CRA-08: Restart and restore

Applies to: Claude Code.

1. In a session with a known marker (`BARNACLE_42`), switch one panel to
   **Terminal**, leave another in **Conversation**, restart Horizon and reopen
   the session with `--resume <session-id>`.

   Result: Each panel keeps its saved view across the restart, the resumed
   panel opens cleanly in Conversation view with zero leaked start notices, the
   model chip shows the active model and a follow-up recalls `BARNACLE_42`.

### 6.9 CRA-09: Messages during a turn

Applies to: Claude Code, Codex, Agy.

Give each message its own number, for example `[k-01]`. After each step,
compare the messages in the session file of the agent with the messages that
you sent. Each message must occur one time and complete. Agy joins the messages
of its queue into one request, one message per line. That is correct.

1. Send a message to an idle agent. Then send one with three lines and one
   with 5,000 characters.

   Result: The agent receives each message one time with all its lines.

2. Start a long answer. Send a message while the text streams. Start a turn
   that runs `sleep 20`. Send three messages while the command runs.

   Result: **Send** is active and the hint is **Agent is working · Enter
   sends**. The field becomes empty after each send. The agent receives each
   message one time. Codex adds the messages to the turn that runs.

3. Send a message near the end of a turn, and one immediately after you start
   a turn. Repeat ten times.

   Result: No message is lost. No message stays in the input field of the
   agent.

4. Type `/compact` during a turn and press `Enter`.

   Result: The field keeps the text. The line shows **Commands wait until the
   agent is ready. Draft kept.** The agent receives nothing.

   Stop the turn about 3 s after its start. Start a turn that runs for 10 s or
   longer.

   Result: The button shows **Stop** without a change to **Send** until the
   turn ends. This includes the second in which the clock of the agent has the
   same value as at the Stop.

5. Let the agent ask for a permission. Type a message and press `Enter`.

   Result: The prompt stays open. The field keeps the text and tells you the
   reason. The agent does not run the command.

### 6.10 CRA-10: The answer is the option that the card shows

Applies to: Claude Code, Codex, Agy.

Codex shows a waiting card first. Click **Answer** on that card to open the
form. Codex has no multi-select form: it gives one option for each question,
so in step 1 a click on the option sends the answer. Codex removes a waiting
question after a countdown. Answer before the countdown ends.

For each question, compare the answer in the session file of the agent with
the options that had a tick or a highlight on the card. They must be equal. An
answer that the card did not show is a defect of the highest priority.

1. Ask for one multi-select question with three fruits. Click the second
   option and then **Submit**.

   Result: The agent receives only the second fruit.

2. Do step 1 again with an answer of your own in the field.

   Result: The agent receives the second fruit and your text. The text has no
   digit in front of it.

3. Ask for two multi-select questions in one form. Answer them with the cards
   and push **Submit** on the last card.

   Result: Each card shows the options of its own question. The agent receives
   the options that you clicked.

   Ask again. Do not click an option on the first card. In Agy, **Submit** is
   off, and `Enter` in the empty field sends nothing and tells you the reason.
   Click an option. **Submit** goes on and **Skip** goes off. Click the same
   option again. **Skip** goes on. Click **Skip**.

   Result: The next question opens. The first question has no answer.

4. Ask again. In Terminal view, move the cursor to the row for your own
   answer. Go back to Conversation view and click an option.

   Result: The option gets a tick. No digit goes into the answer row.
   Change the height of the panel two times while a form is open. The card
   shows the form that is at the end of the terminal.

5. Ask for one harmless command and one file edit in a mode that asks for
   permission. Read the card. Click the answer that refuses.

   Result: The card has the full command or the diff, and all answers of the
   terminal. The agent reports that you refused. The file did not change.

6. Open a menu of the agent in Terminal view, for example `/model`. Go to
   Conversation view.

   Result: One menu card opens the terminal. The list of the menu is not a
   message.

7. For Codex, open one conversation in a terminal outside Horizon with
   `codex -c mcp_servers.x.command='"true"' resume <id>`. Keep it open. Start a
   Codex panel with `resume <id>` as its arguments. Send a message in
   Conversation view.

   Result: The card shows **This conversation is open in another app** and
   **Open terminal view**. The field keeps the message and shows the reason.
   The lock is not a part of the reply.

8. For Claude Code, ask for a reply with a numbered list and a table, and then
   one question with four choices. Click the third choice. Turn off **Keep a
   wide terminal in agent panels**. Ask again in a panel that is too short for
   all choices, and click the last choice on the card. Turn on the setting again.

   Result: Each card has the question and its choices, and the reply keeps its
   list and its table. The card in the short panel says that more choices are in
   Terminal view. The agent receives the choice that you clicked each time.

9. Do steps 1 to 8 with a terminal width of 60 columns and of 200 columns.

   Result: The results are the same.

### 6.11 CRA-11: The reply has the form that the agent wrote

Applies to: Agy.

Do this task at 60, 100 and 200 columns. Compare the conversation with the
text in the history of the agent, and not only with the terminal.

1. Ask for a reply with two heading levels, a nested list with long items, a
   list item that is one long path, a list item with a code block, a task list,
   a code block and a paragraph below the code block.

   Result: Each part has its own form. The nested items keep their level. No
   word has a space in it, and no two words are joined.

2. Ask for a table with one column of long sentences.

   Result: The table has the number of records that the agent wrote. A long
   cell is in one record.

3. Ask for a file edit and a shell command that takes 20 seconds. Read the
   conversation while the agent thinks and while the command runs.

   Result: The status shows the work. If a timed description is directly
   above a tool, a quiet line shows the description and time. The reply
   contains no status, task list, tip or count.

4. Send a message while the agent works.

   Result: The message is in the queue one time. When the agent starts it, the
   message is a prompt one time.

5. Type `/` in Terminal view and move through the list of commands. Remove the
   `/`. Open `/model` and close it.

   Result: No command is a message of the person.

6. Stop a turn while the agent thinks. Start Horizon again and open the same
   session.

   Result: The conversation is the same before and after the restart. The stop
   notice is not reply text.

7. Ask for an edit that changes one line in the middle of a file and one line
   that is longer than the terminal. Read the card.

   Result: The unchanged rows and the changed rows have the same left edge.
   The long line is one row.

8. Ask for a reply that has a long shell command with `--` options as inline
   code, the full path of a file, and a table with a long command in a cell. Do
   this at 60 columns.

   Result: Each command is one inline code without a space that the agent did
   not write. The path has the look of inline code.

9. Ask for one command that ends with an error. Then type `/compact`.

   Result: The tool call shows the command without parentheses, with the result
   `failed`. A quiet line `Conversation compacted` stands where the agent
   compacted the conversation.

10. Ask for a plan with five steps and enough file reads to fold the tool
    list. Close the tool groups. Compare Conversation with Terminal view.

    Result: The count between two tools includes the details that the
    terminal shows, including any failure. Open each group. Each group
    has only its visible calls. The count stays between the groups,
    also when the first tool shows a result on one or more rows.

11. Queue a message during a step. Change the panel width. Wait for the
    next step and then for the reply. Scroll up and return to the end.

    Result: The `Now` line shows only the tasks with a solid dot. It
    changes with the tasks and goes away after the last step. The status
    keeps the step count. The queued message occurs once. The count of
    hidden actions stays in place while the terminal keeps the row.

12. Run `cargo nextest run -p horizon-conversation --test agy_progress`
    to repeat the example with 56 hidden actions and one failed command.

    Result: The test finds four calls, one count and the current step.
    Code examples keep their text. Each page size gives the same result.

## 7. Pass criteria

- Every applicable task (`CRA-01` to `CRA-10`) passes for Claude Code and
  (`CRA-01` to `CRA-07`, `CRA-09` and `CRA-10`) for Codex, or any failure is recorded as a defect or
  accepted known limit in the report.
- No candidate build produces worse output than `origin/main` on any recorded
  screen.
- No private host name, user name, path, token or sign-in file appears in any
  saved screenshot, recording or report.

## 8. Cleanup

> **CAUTION:** DELETE THE PRIVATE HOME AND ALL TEMPORARY EVIDENCE AFTER THE
> RUN. Leftover private state keeps sign-in files on disk.

1. Stop only the processes started by this run (`horizon`, agent child,
   `openbox`, `dbus-daemon`, `Xvfb`) by exact PID.

   Result: None of the run's PIDs remains active.

2. Delete the private state path, private home, synthetic repository, frozen
   candidate copy and temporary build directory on the test machine.

   Result: No sign-in file or temporary run directory remains on disk.

3. If the run rented compute, stop or delete only the compute recorded in the
   resource ledger.

   Result: No test compute remains running.

## 9. Record of results

Write the report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). Keep private screenshots and raw
recordings outside the repository.
