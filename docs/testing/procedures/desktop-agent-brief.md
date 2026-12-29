---
procedure: desktop-agent-brief
feature: Desktop agent brief and prompt bar
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Desktop agent brief and prompt bar test procedure

## 1. Purpose

This procedure proves that Horizon shows the agent brief `Goal` line under the
panel titlebar, shows `Needs you`, `Now`, and `Result` as sidebar panel-row
state text, and shows the bottom prompt bar with `Deny` and `Allow` (or the
reply field for questions) on waiting agent panels.

## 2. Applicability

- Candidate: desktop builds of `horizon-ui`.
- Platforms: Linux and macOS.
- This procedure does not test: sync protocol wire changes, workspace header
  summaries, or sidebar workspace grouping.

## 3. Equipment and preconditions

- A built `horizon` binary (`target/debug/horizon`).
- An isolated desktop environment (`Xvfb` and `openbox` on Linux) with a
  private `HOME` directory.
- Synthetic agent transcripts and hook events for one waiting permission panel,
  one working panel with a `Now` line, and one done panel with a `Result` line.

## 4. Setup

1. Create a temporary `HOME` directory and a synthetic workspace config named
   `demo` with three agent panels:
   - `Fix sync reconnect`: waiting on a permission prompt with a `Goal` and
     prompt detail.
   - `Drain restart`: working with a `Goal` and `Now` text.
   - `Hyperlink export`: done with a `Goal` and `Result` text.

   Result: The config file and synthetic transcripts exist in the private
   `HOME` directory.

2. Start Horizon on the isolated desktop with `--config <synthetic.yaml> --ephemeral`.

   Result: The Horizon window opens and shows the `demo` workspace with all
   three agent panels and the sidebar.

## 5. Tasks

### 5.1 BRIEF-01 — Panel Goal line and tooltip

1. Inspect the three agent panels on the canvas (in Terminal view, with
   `features.conversation_why_strip` off, or before a Conversation why summary
   arrives).

   Result: Each panel with a non-empty brief `Goal` shows a single-line `Goal`
   strip directly under its titlebar. Long text truncates with an ellipsis. A
   panel without a brief shows no `Goal` strip and keeps its full terminal
   height. In Conversation view with `features.conversation_why_strip` on and a
   non-empty why summary, the why strip replaces the `Goal` strip and shows the
   goal inside the open sheet under `STARTED WITH` (`CV-90`).

2. Hover the pointer over a truncated `Goal` strip.

   Result: A plain-text tooltip shows the full `Goal` text.

### 5.2 BRIEF-02 — Sidebar panel row state text

1. Expand the `demo` workspace in the sidebar and inspect the three panel rows.

   Result:
   - The waiting panel row shows `Needs you` in yellow.
   - The working panel row shows its brief `Now` text in secondary text color.
   - The done panel row shows its brief `Result` text in accent blue.
   - An idle panel row shows no state text.

### 5.3 BRIEF-03 — Waiting panel prompt bar and Allow action

1. Inspect the waiting permission panel on the canvas.

   Result: The panel has a yellow outline and a tinted bottom prompt bar that
   shows the sanitized command or question text at the left and `Deny` and
   `Allow` buttons at the right. The terminal grid resizes cleanly above the
   bar without overlap with the bottom-right resize grip.

2. Click `Allow` on the waiting panel.

   Result: Horizon writes the digit of the option that permits only this
   request to the panel PTY. The agent continues its turn. The yellow outline
   and the prompt bar clear, and the terminal gets the height of the bar back.

3. Let the agent ask again. Answer in the terminal, and click `Deny` or `Allow`
   immediately, before the prompt bar clears.

   Result: Horizon writes no key. The notice `No key was sent: the permission
   prompt is no longer open.` shows. If the bar clears before the click, do the
   step again.

   Let the agent ask again, and push `Ctrl+O` in the terminal. The full
   transcript covers the menu. Click `Allow`.

   Result: Horizon writes no key. The notice `No key was sent: the terminal does
   not show the permission prompt now; choose in the terminal.` shows. The
   prompt bar stays.

4. Do step 1 with an agent other than Claude Code, Codex and agy.

   Result: The panel has the yellow outline. The prompt bar has no `Deny` and
   no `Allow`.

### 5.4 BRIEF-04 — Question prompt reply field and away mirror parity

1. Put a local or away mirror agent panel into `Needs you` with a question
   cause (`BlockedCause::Question`).

   Result: The bottom prompt bar shows the question text, the `Reply…` input,
   and `Send`. It does not show `Allow` or `Deny`.

2. Type a reply and press `Enter`.

   Result: Horizon sends the reply text once through the shared prompt-action
   path and does not leak a duplicate raw `Enter` into the terminal.

3. Let a local Claude Code agent ask a question, and press `Ctrl+O` in the
   terminal. The full transcript covers the question. Type a reply in the prompt
   bar and press `Enter`.

   Result: Horizon writes no text. The notice `No key was sent: the terminal does
   not show the prompt now; answer in the terminal.` shows. The text stays in the
   reply field, and the prompt bar stays.

### 5.5 BRIEF-05 — Resize a panel with a Goal line and a prompt bar

1. Drag the bottom-right resize grip on a local agent panel that shows a
   `Goal` line, then release the pointer.

   Result: The terminal resizes one time to the inset body height and does not
   reflow a second time on the next frame.

2. Drag the bottom-right resize grip on an agent panel that shows both a
   `Goal` line and a prompt bar, then release the pointer.

   Result: The terminal resizes one time to the height between the `Goal` line
   and the prompt bar. The resize grip stays clear of the prompt bar controls.

### 5.6 BRIEF-06 — Fit to this device on a mirror panel with a Goal line

1. On an away device with `Full access`, open the titlebar menu on a mirror
   panel that shows a `Goal` line.

   Result: The menu shows `Fit to this device`.

2. Click `Fit to this device`.

   Result: The home terminal resizes to the row count of the inset body. The
   mirror renders at full font size without scaled-down text.

3. Open a prompt bar on the fitted mirror panel, then close it.

   Result: The fit lease updates the home terminal rows one time when the
   prompt bar opens and restores the rows when the prompt bar closes.

### 5.7 BRIEF-07 — Goal line from a pasted first message

1. Add an agent panel whose synthetic Claude Code transcript has a first user
   entry with string content: a `<pasted_content id="e73b">` tag, three lines
   of synthetic text and the closing tag `</pasted_content id="e73b">`. Add a
   second user entry with one typed sentence. Start Horizon again and inspect
   the panel in Terminal view.

   Result: The `Goal` strip shows the three pasted lines as one line. The
   strip does not show the tag text and does not show the typed sentence of
   the second entry.

2. Do the unit tests of the goal:
   `cargo nextest run -p horizon-core -E 'test(agent_work::person_text::) | test(agent_work::brief::)'`.

   Result: All tests pass, including `claude_pasted_first_message_is_the_goal`
   and `claude_pasted_message_starts_a_new_turn`.

## 6. Pass criteria

- All tasks `BRIEF-01` through `BRIEF-07` produce the stated results.
- Unit and headless UI tests pass, including `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- sync`.

## 7. Cleanup

1. Close the isolated Horizon window and remove the temporary `HOME` directory.

   Result: No test Horizon processes or temporary fixture directories remain.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
