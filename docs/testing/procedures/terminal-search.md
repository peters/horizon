---
procedure: terminal-search
feature: Terminal find mode on top of board search
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Terminal find mode test procedure

## 1. Purpose

This procedure tests find mode in a terminal panel after a person picks a
result from the toolbar board search. It proves match highlights, keyboard
navigation, count labels, live output updates, alternate screen behavior,
scroll restore on `Esc`, and readability in dark and light themes. It also
proves that the keys of the search field do not go to the program in the panel,
and that find mode ends when its panel closes.

## 2. Applicability

- Candidate: a Horizon build that contains this change.
- Platforms: Linux, on an isolated desktop with private application state.
- This procedure does not test conversation view find or matches that cross a
  soft wrap.

## 3. Safety

> **CAUTION:** USE ONLY THE ISOLATED DESKTOP. Input on the developer desktop can affect real terminals.

## 4. Equipment and preconditions

- A frozen candidate and its SHA-256.
- An isolated desktop with private application state. Use the
  [local isolated desktop fixture](../../../scripts/device-smoke/README.md#isolated-desktop-fixture)
  with `--native-view`. On a machine where the fixture cannot run, use a
  task-owned X display and a task-owned home directory.
- A viewer for that desktop, or screenshots of it.
- One open terminal panel with a shell prompt. The panel shows 30 rows or fewer.

## 5. Setup

1. Build the candidate and copy it to a task-owned directory.

   Result: The copy has a SHA-256 and does not change during the run.

2. Start the frozen candidate on the isolated desktop.

   Result: The isolated desktop shows Horizon in the dark theme.

3. Make sure that one terminal panel with a shell prompt is open.

   Result: The panel has keyboard focus and shows 30 rows or fewer.

## 6. Tasks

### 6.1 BASE - Baseline text and pick a result

1. In the terminal panel, run:

   ```sh
   seq 1 40 | awk '{printf "row-%02d needle alpha\n", $1}'
   ```

   Result: The terminal shows rows `row-01` through `row-40`, with older rows in scrollback.

2. Press `Ctrl+Shift+F` and type `needle`.

   Result: The toolbar search field has focus. The result dropdown shows `41 matches in 1 panel`: 40 rows and the command line, which also contains `needle`.

3. Press `Enter` to pick the first result.

   Result: The dropdown closes. The panel scrolls to the first match. All visible matches have a yellow translucent highlight, and the current match has a stronger fill and outline. The search field shows `1 of 41` on the right and keeps keyboard focus.

### 6.2 STEP - Next, previous, wrap-around, and scrollback

1. Press `Enter` twice, then press `ArrowDown` once.

   Result: The count advances to `4 of 41`. The stronger highlight moves to each match. The shell prompt does not change.

2. Press `Shift+Enter`, then press `ArrowUp`.

   Result: The count moves back to `2 of 41`.

3. Press `ArrowUp` twice.

   Result: The count wraps from `1 of 41` to `41 of 41`, and the terminal scrolls to the last match at the bottom.

4. Press `Enter` once.

   Result: The count wraps from `41 of 41` to `1 of 41`, and the terminal scrolls back into scrollback to show the command line and `row-01`.

### 6.3 ESC - Escape restores scroll and focus

1. Press `Esc` while the search field has focus in find mode.

   Result: The query clears, all match highlights disappear, the terminal returns to the bottom scroll position from before the first jump, and the terminal cursor shows focus.

2. Type `echo ok` and press `Enter`.

   Result: The shell prints `ok`.

### 6.4 KEYS - Keys of the search field do not go to the program in the panel

1. In the terminal panel, run `clear`. Then run `cat -v`.

   Result: The screen and the scrollback are empty. `cat` waits for input and shows each key that it receives. An `Esc` key shows as `^[` and an arrow key shows as `^[[A` or `^[[B`.

2. Type `needle` and press `Enter`.

   Result: `cat` prints `needle` two times: one echo of the keys and one line of output.

3. Press `Ctrl+Shift+F`, type `needle`, and press `Enter`.

   Result: Find mode starts. The count label shows `1 of 2`.

4. Press `Enter`, `ArrowDown`, `ArrowUp`, and `Shift+Enter`.

   Result: The count changes with each key. The text of `cat` does not change: no empty line, no `^[[A` and no `^[[B`.

5. Press `Esc`.

   Result: The query clears and the highlights go away. `cat` shows no `^[` and no new line.

6. Type `x` and press `Enter`.

   Result: `cat` prints `x` two times. The panel has keyboard focus again.

7. Press `Ctrl+Shift+F`, type `zz_no_such_text_zz`, and press `Enter`.

   Result: The dropdown shows `No matches found` and then closes. The query stays in the search field. `cat` shows no new line.

8. Press `Ctrl+Shift+F`, then press `Esc`.

   Result: The search field clears. `cat` shows no `^[`.

9. Press `Esc` again.

   Result: `cat` shows `^[`, because the panel has the keyboard now.

10. Press `Ctrl+C`.

    Result: `cat` stops and the shell prompt shows.

### 6.5 CLICK - Type in the panel during find mode

1. Press `Ctrl+Shift+F`, type `needle`, and press `Enter`. Then click in the terminal panel.

   Result: The highlights and the count label stay. The panel has keyboard focus.

2. Type `echo typed` and press `Enter`.

   Result: The shell prints `typed`. The keys go to the shell, not to the search field.

3. Click in the search field and press `Esc`.

   Result: The query clears and the highlights go away.

### 6.6 WRAP - Soft-wrapped line limit

1. In the terminal panel, run `clear`. Then print one synthetic line that is wider than the panel:

   ```sh
   python3 -c 'import shutil; c = shutil.get_terminal_size().columns; print("A" * (c - 5) + "wrap_" "token" + " tail_" "token")'
   ```

   Result: The line soft-wraps. The first row of the output ends with `wrap_` and the second row starts with `token tail_token`. The command line does not contain `wrap_token` or `tail_token` as one word.

2. Press `Ctrl+Shift+F`, type `tail_token`, and press `Enter`.

   Result: Find mode shows `1 of 1`. The highlight covers `tail_token` on the second row at the exact columns.

3. Change the query to `wrap_token`.

   Result: Find mode ends when you change the query: the highlight and the count label go away. The dropdown opens and shows `No matches found`, because `wrap_token` crosses the soft wrap.

4. Press `Esc`.

   Result: The search field clears and the panel has keyboard focus.

### 6.7 LIVE - Output while find mode is active

1. In the terminal panel, run `clear`. Then run:

   ```sh
   i=0; while [ $i -lt 9 ]; do i=$((i+1)); echo "live_hit_$i"; sleep 1; done
   ```

   Result: The terminal prints one `live_hit_` line each second.

2. Immediately press `Ctrl+Shift+F`, type `live_hit`, and press `Enter`.

   Result: Find mode starts. The total in the count label increases as new lines arrive, to `10` at the end: 9 lines and the command line. Each highlight stays on a `live_hit` text.

3. Press `Enter` two times while the loop runs.

   Result: The first number of the count label increases by 2. The total continues to increase.

4. Wait for the loop to finish. Then click in the terminal panel, type `clear`, and press `Enter`.

   Result: The command erases the screen and the scrollback. In less than one second, the highlights and the count label go away, because the panel has no match. The query stays in the search field.

5. Click in the search field.

   Result: The dropdown shows `No matches found`.

6. Press `Esc`.

   Result: The search field clears.

### 6.8 ALT - Alternate screen

1. In the terminal panel, run the commands that follow. They print one line on the primary screen, create a temporary synthetic file and open it in `less`:

   ```sh
   echo primary_only_text
   printf 'alt_marker_one\nalt_marker_two\n' > /tmp/term_search_alt.txt
   less /tmp/term_search_alt.txt
   ```

   Result: `less` opens on the alternate screen and shows the two `alt_marker` lines.

2. Press `Ctrl+Shift+F`, type `alt_marker`, and press `Enter`.

   Result: Find mode highlights `alt_marker` on the two lines, with count `1 of 2`. The command line with `alt_marker` on the primary screen is not a match.

3. Press `Enter`.

   Result: The count shows `2 of 2` and the stronger highlight moves to the second line.

4. Change the query to `primary_only`.

   Result: The dropdown shows `No matches found`, because the search reads only the alternate screen while it is active.

5. Press `Esc`, then press `q`.

   Result: The search field clears. `less` exits and the primary screen returns with `primary_only_text`.

### 6.9 NOMATCH - No match

1. In the terminal panel, type `echo not_run` and do not press `Enter`.

   Result: The shell prompt shows `echo not_run`.

2. Press `Ctrl+Shift+F` and type `zz_no_such_text_zz`.

   Result: The dropdown shows `No matches found`.

3. Press `Enter`.

   Result: Find mode does not start and no count label shows in the search field. The dropdown closes and the query stays. The shell does not run `echo not_run`.

4. Press `Ctrl+Shift+F`, then press `Esc`.

   Result: The search field clears. The shell prompt still shows `echo not_run`.

5. Press `Ctrl+C`.

   Result: The shell shows an empty prompt.

### 6.10 THEME - Light theme readability

1. In the terminal panel, run:

   ```sh
   seq 1 12 | awk '{printf "row-%02d needle alpha\n", $1}'
   ```

   Result: The terminal prints 12 rows that contain `needle`.

2. Click **Menu**, then **Settings**. In **General**, set **Theme** to **Light**. Click **Save** and close Settings.

   Result: Horizon uses the light theme.

3. Click in the terminal panel. Press `Ctrl+Shift+F`, type `needle`, and press `Enter`.

   Result: The count label shows `1 of 13`. The highlight fill, the current match outline, the terminal text under the highlight, and the right-aligned count label are all readable in the light theme.

4. Press `Enter` two times, then press `Esc`.

   Result: The count label shows `3 of 13` and the stronger highlight moves to the second `row-` line. After `Esc`, the highlights go away and the search field clears.

### 6.11 CLOSE - Close the panel during find mode

Do this task last, because it closes the terminal panel.

1. In the terminal panel, run `echo close_marker`.

   Result: The terminal prints `close_marker`.

2. Press `Ctrl+Shift+F`, type `close_marker`, and press `Enter`.

   Result: Find mode starts. The count label shows `1 of 2`: the command line and its output.

3. Click the close button of the terminal panel.

   Result: The panel closes. In less than one second, the count label goes away. The query `close_marker` stays in the search field.

4. Click in the search field.

   Result: The dropdown shows `No matches found`, because no panel has the text.

5. Press `Enter`.

   Result: Find mode does not start and no count label shows. The dropdown closes and the query stays.

6. Press `Ctrl+Shift+F`, then press `Esc`.

   Result: The search field clears.

## 7. Pass criteria

- Every step in tasks 6.1 through 6.11 produces its stated result.
- No key that the search field uses goes to the program in the panel (tasks 6.4 and 6.9).
- Both dark and light themes keep text under match highlights legible.

## 8. Cleanup

1. Remove `/tmp/term_search_alt.txt`.

   Result: The temporary file is gone.

2. Close the candidate on the isolated desktop and stop only the processes of that desktop.

   Result: The developer desktop is unchanged.

## 9. Record of results

Put the results in the pull request. Keep private evidence out of the repository.
