---
procedure: panel-title-bar
feature: Panel title bar (horizon line)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: horizon
---

# Panel title bar test procedure

## 1. Purpose

This procedure proves that the panel head renders and behaves as specified in both themes, for one-row and two-row heads, for every attention and SSH state, across narrow and wide panels, across zoom levels, on mirrored panels, with the Linux Cast button, with the context readout of an agent panel, local and mirrored, with the warning of an agent that compacts often, and with the session token total in the Details drawer.

## 2. Applicability

- Candidate: desktop builds of Horizon on Linux and macOS.
- Platforms: Linux (includes Cast control) and macOS (omits Cast control).
- This procedure does not test: project labels or local Fit button.

## 3. Equipment and preconditions

- Built `horizon` binary.
- Clean private home directory for ephemeral runs so user settings stay untouched.
- On Linux headless hosts: `Xvfb`, `openbox`, `xdotool`, and `import`.

## 4. Setup

1. Start Horizon with a private home directory and `--ephemeral`.

   Result: Horizon opens with a clean board and default settings.

2. Open Settings and turn on **Conversation view**, then save.

   Result: Agent panels show a two-row head (height 76). Shell, SSH, browser, and device panels keep a one-row head (height 40).

## 5. Tasks

### 5.1 `PTB-01` - Two-row head, hairline, and view tabs

1. Open an agent panel and focus it in dark theme at 100 percent zoom.

   Result: The panel has radius 10, a flat `PANEL_BG_ALT` head with rounded top corners and square bottom corners, a flat `PANEL_BG` body, and a 1.5 px accent-blended border with no outer glow or focus bar. A single 1 px hairline separates row 1 and row 2 inside the 16 px padding.

2. Click **Terminal** in row 2, then click **Conversation** in row 2.

   Result: Only the active word has a 2 px accent segment in the hairline above it and a soft glow below the segment. The segment matches the exact width of the active word. Clicking either tab switches the view and focuses the panel without changing the PTY size.

3. Hover over the inactive tab and over the close button.

   Result: The inactive tab text changes to primary foreground with no background fill. The close button shows a 28 x 28 hover fill (radius 6) with red cross lines and tooltip `Close panel`.

### 5.2 `PTB-02` - Unfocused and light theme

1. Click a different panel to unfocus the agent panel.

   Result: The unfocused panel border changes to 1 px `BORDER_SUBTLE` and the title changes to `FG_SOFT`.

2. Switch the appearance theme to **Light**.

   Result: Both rows, the hairline, the active tab segment, the `Needs you` chip, and the tools cluster stay crisp and readable in light theme.

### 5.3 `PTB-03` - One-row head (shell, SSH, and conversation setting off)

1. Open a shell panel and an SSH panel.

   Result: Each panel shows a 40 px one-row head with no hairline and no view tabs. The history readout, (on Linux) the Cast control, and the Details tool sit in row 1 left of the status and close button. The SSH panel shows a 6 px status dot and frameless status text left of close.

2. Turn off **Conversation view** in Settings.

   Result: Agent panels drop row 2, become 40 px tall in the head, and move the tools cluster into row 1.

### 5.4 `PTB-04` - Attention states

1. Trigger `Working`, `Done`, `Background`, `Needs you`, and `Idle` states on agent panels.

   Result: `Working` shows a 9 px turning quarter-arc ring and `Working`. `Done` shows a 6 px green dot and `Done`. `Background` shows a 6 px hollow dot and `Background`. `Needs you` shows a filled yellow pill (height 22, radius 11) with a 5 px diamond and `Needs you` in high-contrast ink; clicking it focuses the panel and hovering shows `The agent waits for you`. `Idle` shows no status mark.

### 5.5 `PTB-05` - Narrow panels (320 wide) and Linux Cast

1. Resize a two-row agent panel and a one-row shell panel to 320 wide.

   Result: Row padding drops to 12 px. Below 420 wide, the Linux Cast control and the Details tool show their 14 px glyphs only. No element in row 1 or row 2 overlaps. The `Needs you` chip keeps its word while the title truncates with an ellipsis.

2. Resize the panels back above 420 wide.

   Result: The Linux Cast control and the Details tool show both their 14 px glyphs and their words.

### 5.6 `PTB-06` - Zoom levels and head interactions

1. Set canvas zoom to 75 percent, 100 percent, and 150 percent.

   Result: At each zoom level, dragging row 1 moves the panel, double-clicking row 1 opens inline rename, right-clicking row 1 opens the context menu, clicking close closes the panel, and the resize grip stays below the head.

### 5.7 `PTB-07` - Mirrored panel

1. Connect to a synced home and view a mirrored agent panel in `Needs you` and `Working` states.

   Result: The mirrored panel shows one unified status element in row 1 (never two). The origin device glyph and name, the Fit tool, the upload indicator, and the linked tool sit in row 1 left of the status as plain frameless tools separated by the tools gap and never overlap the status, tools, title, or close button. When space runs out, words drop before glyphs in the order: upload word, Fit word, origin name, then linked word. An active upload paints its 2 px progress line along the bottom edge of the head.

### 5.8 `PTB-08` - Details drawer and session copy

1. Click **Details** in the head of an agent panel with a session id at about 600 wide, in dark and light themes.

   Result: The `Details` glyph and word change to the accent color, the panel receives focus, and a strip opens directly below the head over the panel body without resizing the body or changing the PTY dimensions. The strip shows `Panel`, `Kind`, `Folder` (with home shown as `~`), `Machine`, `Session` (in monospace), and `Terminal history`, each only when Horizon knows the value. Clicking inside the strip does not start a terminal selection.

2. Click the session id value in the drawer.

   Result: Horizon copies the full session id to the clipboard and the label changes to `Copied` for about 1.5 seconds.

3. Resize the panel to about 330 wide with the drawer open, then open **Details** on a shell panel, then press `Escape`.

   Result: At 330 wide, the pairs wrap cleanly onto more lines inside the 12 px padding and the `Details` tool drops its word to the three-dot glyph only. Opening **Details** on the shell panel closes the first drawer and shows only the pairs that apply to the shell panel. Pressing `Escape` while the panel has focus closes the drawer without sending Escape to the terminal.

### 5.9 `PTB-09` - Context readout of an agent panel

The readout shows the context size of the last request of the agent and the state of its prompt cache. Horizon reads the two values from the transcript of the Claude Code session. A stand-in for Claude Code is sufficient: the stand-in must send the work hooks of Horizon with an absolute `transcript_path`, and append `assistant` records to that transcript file.

1. Open a Claude Code panel at about 600 wide. Let the session write an `assistant` record with `message.usage` (`input_tokens` 3, `cache_creation_input_tokens` 1000, `cache_read_input_tokens` 230000), `promptCacheRequested` `5m` and a `timestamp` of the current time.

   Result: In less than 2 seconds, row 1 shows `231k` after the session id, in the same small monospace type and dim color as the session id.

2. Wait until 5 minutes after the `timestamp` of the record. Do not touch Horizon.

   Result: The readout changes to `231k cold` in yellow without input. The text stays readable in dark and light themes.

3. Click **Details**.

   Result: The drawer shows a `Context` pair after `Session` with the value `231k tokens, prompt cache ended <time> ago`. The tooltip of the pair says that the next message writes the whole context to the cache again.

4. Append a second `assistant` record with `cache_read_input_tokens` 64000, `promptCacheRequested` `1h` and a `timestamp` of the current time.

   Result: The readout changes to `65k` in the dim color, and the `Context` pair says `65k tokens, prompt cache warm for 59 min`.

5. Append an `assistant` record with `"isSidechain": true` and `cache_read_input_tokens` 900000.

   Result: The readout does not change: a subagent request is not the context of the panel.

6. Append a `system` record with `subtype` `compact_boundary` and `compactMetadata.postTokens` 46965.

   Result: The readout changes to `47k` in the dim color, and the `Context` pair says `47k tokens`.

7. Make the panel narrower until the session id and the readout do not fit together.

   Result: The readout drops first and the session id stays. At a smaller width the session id drops too. No element overlaps.

8. Open a shell panel and a Claude Code panel whose session wrote no `assistant` record.

   Result: The two panels show no readout and no `Context` pair.

9. Open a Codex panel. Let its session file get an `event_msg` record with a `payload` of `type` `token_count` and `info.last_token_usage.input_tokens` 214000.

   Result: Row 1 shows `214k` in the dim color. It never shows `cold`, because Codex does not give the cache lifetime. The `Context` pair says `214k tokens`.

### 5.10 `PTB-10` - Context readout of a mirrored panel

This task needs a home and an away desktop that is connected to it, as in [the away screens procedure](sync-away-screens.md). The home has the Claude Code panel of `PTB-09`.

1. On the home, do `PTB-09` step 1. Look at the mirror of the panel on the away desktop.

   Result: In less than 5 seconds, row 1 of the mirrored panel shows `231k` after the title, in the dim color. A mirrored panel shows no session id.

2. Wait until 5 minutes after the `timestamp` of the record. Do not touch the two computers.

   Result: The readout of the mirrored panel changes to `231k cold` in yellow with no input.

3. Click **Details** on the mirrored panel.

   Result: The drawer shows a `Context` pair with the value `231k tokens, prompt cache ended <time> ago`.

4. On the home, do `PTB-09` step 6 (the compaction record).

   Result: The readout of the mirrored panel changes to `47k` in the dim color.

5. Read the panel row of the hub of the home:

   ```sh
   sqlite3 "$HORIZON_HOME/sync-home.sqlite" "SELECT panel_id, length(proto) FROM panels"
   ```

   Result: The row of the panel is there. A shell panel of the home shows no readout on the away desktop.

### 5.11 `PTB-11` - Warning of an agent that compacts often

Use the stand-in and the transcript file of `PTB-09`. One cycle is 10 `assistant` records with a different `requestId` each and a context from 128000 to 167000 tokens, then a `system` record with `subtype` `compact_boundary` and `compactMetadata.trigger` `auto`.

1. Append three cycles.

   Result: Row 1 shows no warning. The first cycle does not count, so only two cycles are known.

2. Append one more cycle, and then one `assistant` record with a context of 142000 tokens.

   Result: In less than 2 seconds, row 1 shows `142k` in the dim color and then `compacts often` in yellow. The text is readable in dark and light themes.

3. Click **Details**.

   Result: The drawer shows `Compacts` with the value `every 10 requests` in yellow after `Context`. The last row has the title `This session compacts often` in yellow and the text `It starts at 128k tokens after a compaction and compacts again at 167k.`

4. Make the panel narrower in small steps, to 320 wide.

   Result: The readout drops first, then the session id, and the warning last. While the session id shows, the title has 140 px or more. In the drawer, the text of the note wraps inside the padding. No element overlaps.

5. Append three cycles with 30 records each.

   Result: The warning goes away. `Compacts` shows `every 30 requests` in the normal color, and the note is not there.

6. Do steps 1 and 2 in a Codex panel. Use `token_count` events with a different `total_token_usage.total_tokens` each, and a `compacted` record of more than 64 KiB for each compaction.

   Result: The Codex panel shows the same warning and the same rows.

### 5.12 `PTB-12` - Warning of a Codex agent that did not read all its rules

Use the Codex stand-in of `PTB-11`. The folder of the panel is the root of a Git repository with an `AGENTS.md` of about 97 KB that has a `##` heading every few KB. Make the file before you start Horizon. The stand-in writes one `response_item` record with the role `user`. The text of its first content item is `# AGENTS.md instructions for <folder>`, an empty line, `<INSTRUCTIONS>`, the first 32768 bytes of the file, and `</INSTRUCTIONS>`.

1. Append the record.

   Result: In less than 2 seconds, row 1 shows `rules cut` in yellow.

2. Click **Details**.

   Result: The drawer shows `Instructions` with the value `reads 32 of 97 KB` in yellow. A row after all pairs has the title `Codex did not read all of AGENTS.md` and names the first three sections after the cut and the count of the others.

3. Do steps 1 and 2 of `PTB-11` in the same panel.

   Result: Row 1 continues to show `rules cut`. The drawer shows both notes, one below the other, and no text overlaps.

4. Start a new session with a record that holds the whole text of a file of 24 KB.

   Result: Row 1 shows no warning. The drawer shows `reads all 24 KB` in the normal color.

5. Start a new session. Add a section at the end of `AGENTS.md`, and then append a record with the old text and a time before that change.

   Result: Row 1 shows no warning, and the drawer has no `Instructions` pair.

### 5.13 `PTB-13` - Session tokens in the Details drawer

Use synthetic transcripts in the private home of the run. Do not use personal session files.

1. Open a Claude Code panel bound to a synthetic transcript with 41,200,000 total tokens and 1,900,000 new tokens.

   Result: The panel opens and reads the synthetic transcript.

2. Click **Details** in dark theme and then in light theme.

   Result: The drawer shows a **Tokens** pair with `41.2M (1.9M new)` in both themes.

3. Add synthetic helper files under `<session>/subagents/` with 12,000,000 tokens.

   Result: In less than 15 seconds, **Tokens** updates to `41.2M (1.9M new) and helpers 12.0M`.

4. Resize the panel to 330 wide while **Details** stays open.

   Result: The **Tokens** pair stays inside the drawer padding and does not overlap other pairs.

5. Open a Codex panel with a synthetic rollout file that starts with copied token counts of a parent and whose running total goes down one time.

   Result: The panel opens and reads the synthetic rollout file.

6. Click **Details** on the Codex panel.

   Result: **Tokens** shows the sum of the requests of this session, without the copied counts.

7. Open an Antigravity (`Agy`) panel and click **Details**.

   Result: **Tokens** shows `not known`.

8. Open a Pi panel and click **Details**.

   Result: **Tokens** shows `not known`.

9. Open a Shell panel and click **Details**.

   Result: The drawer shows no **Tokens** pair.

10. Run the automated session token tests:

    ```bash
    cargo nextest run --locked -p horizon-core -- session_tokens
    cargo nextest run --locked -p horizon-ui -- session_tokens
    ```

    Result: All tests pass. They prove multi-pass `counting`, copied parent records, oversized lines, shrunk files, and saturating sums.

## 6. Pass criteria

- All tasks `PTB-01` through `PTB-13` produce the stated results in dark and light themes.
- No text, status mark, chip, or button overlaps at any width from 320 to 2000.

## 7. Cleanup

1. Close Horizon and delete the temporary private home directory.

   Result: No test process or temporary directory remains.

## 8. Record of results

Put the results in the pull request or in a report under `docs/testing/reports/` using [the report template](../reports/TEMPLATE.md). Keep private evidence out of the repository.
