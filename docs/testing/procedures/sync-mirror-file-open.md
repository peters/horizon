---
procedure: sync-mirror-file-open
feature: Device Sync open of a home file from a path in a mirrored panel
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync mirrored panel file open test procedure

## 1. Purpose

This procedure proves that an away desktop shows a file of the home when the
person clicks its path in a mirrored terminal panel (`SYNC-94`). The away
desktop opens a preview window, gets the file with the panel file fetch and
keeps it in a private folder. From the window the person saves a copy to the
Downloads folder, opens the file with the program of the desktop for its type
or copies the home path. The procedure also proves that the window shows the
cause when the home sends no file.

## 2. Applicability

- Candidate: a Horizon build that has `SYNC-94` on the away desktop. The home
  and the hub must have the panel file fetch (`SYNC-60`). `horizon home run`
  has the hub in the same process.
- Platforms: Linux and macOS. On macOS, use Cmd where a step says Ctrl.
- This procedure does not test: the rules of the home for a fetch
  ([the panel file procedure](sync-panel-file-fetch.md) tests them) and the
  file drop on a mirrored panel
  ([the file drop procedure](sync-mirror-file-drop.md) tests it).

## 3. Safety

The test home and the away desktop use private `HORIZON_HOME` and `HOME`
folders and a loopback port. They do not touch the Horizon home of the person.
Do the tasks on an isolated desktop, for example
[the isolated desktop fixture](../../../scripts/device-smoke/README.md) or a
Linux machine with Xvfb. Use synthetic files only.

> **CAUTION:** DO NOT TURN ON PANEL FILES ON A HOME THAT IS NOT A TEST HOME.
> The setting lets each away device with Full access save files on the home
> and read eligible files of a panel.

## 4. Equipment and preconditions

- A candidate `horizon` binary at `$CANDIDATE`.
- An X11 display for the away window, a window manager and `xdotool`.
- `sqlite3`, `sha256sum` and `python3`.
- No other process on port `18799`.
- A stand-in for the desktop opener, so that the test starts no viewer. Step 1
  of the setup makes it.

## 5. Setup

1. Make the private folders, the synthetic files and the stand-in opener. Do
   not make `$T` in the temporary folder: the home has a different rule for
   files there.

   ```sh
   export T="$HOME/horizon-file-open-test"
   mkdir -p -m 700 "$T" "$T/home" "$T/home-user/pictures" "$T/home-user/.ssh" \
     "$T/away" "$T/away-user" "$T/bin"
   picture() { python3 - "$@" <<'PY'
   import os, struct, sys, zlib
   path, width, height, noise = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4] == "noise"
   row = lambda y: os.urandom(3 * width) if noise else bytes((40, 60 + y % 160, 200)) * width
   if sys.argv[4] == "grid":
       row = lambda y: bytes(v for x in range(width) for v in (50 + x % 160, 60 + y % 160, 200))
   rows = b"".join(b"\0" + row(y) for y in range(height))
   chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
   head = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
   data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(rows, 1)) + chunk(b"IEND", b"")
   open(path, "wb").write(data)
   PY
   }
   picture "$T/home-user/pictures/chart.png" 320 200 plain
   picture "$T/home-user/pictures/tall.png" 742 1210 grid
   picture "$T/home-user/pictures/photo.png" 3000 2000 noise
   printf '\211PNG\r\n\032\nnot a picture' > "$T/home-user/pictures/broken.png"
   mkdir "$T/home-user/pictures/a-long-folder-name-for-a-path-that-does-not-fit-on-one-row-of-the-panel"
   printf '\211PNG\r\n\032\nsynthetic diagram' > "$T/home-user/pictures/a-long-folder-name-for-a-path-that-does-not-fit-on-one-row-of-the-panel/diagram.png"
   printf '%%PDF-1.7\nsynthetic report' > "$T/home-user/pictures/report.pdf"
   python3 - "$T/home-user/pictures/guide.pdf" <<'PY'
   import sys
   from pathlib import Path
   pdf = bytearray(b"%PDF-1.6\n")
   offsets = []
   def obj(data):
       offsets.append(len(pdf))
       pdf.extend(f"{len(offsets)} 0 obj\n".encode() + data + b"\nendobj\n")
   obj(b"<< /Type /Catalog /Pages 2 0 R >>")
   obj(b"<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>")
   for width, height in [(300, 450), (450, 300)]:
       obj(f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Resources << >> /Contents 5 0 R >>".encode())
   content = b"0.1 0.3 0.5 rg 40 40 210 210 re f 0.9 0.5 0 rg 60 60 60 60 re f\n"
   obj(f"<< /Length {len(content)} >>\nstream\n".encode() + content + b"endstream")
   xref = len(pdf)
   pdf.extend(b"xref\n0 6\n0000000000 65535 f \n")
   for pos in offsets:
       pdf.extend(f"{pos:010} 00000 n \n".encode())
   pdf.extend(f"trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode())
   Path(sys.argv[1]).write_bytes(pdf)
   PY
   printf 'plain text' > "$T/home-user/pictures/notes.txt"
   printf '\211PNG\r\n\032\nhidden image' > "$T/home-user/.ssh/hidden.png"
   printf '#!/bin/sh\nprintf "%%s\\n" "$1" >> "%s/opened.log"\n' "$T" > "$T/bin/xdg-open"
   cp "$T/bin/xdg-open" "$T/bin/open"
   chmod +x "$T/bin/xdg-open" "$T/bin/open"
   ```

   Result: The folder `$T/home-user/pictures` holds seven files and one
   folder with a long name. `chart.png` is a picture of 320 × 200 pixels,
   `tall.png` measures 742 × 1210 pixels,
   `photo.png` is a picture of 3000 × 2000 pixels and approximately 18 MB,
   and `broken.png` has the first bytes of a PNG file but no picture.
   `guide.pdf` has two pages. `report.pdf` has a PDF header but no pages.
   The stand-in opener writes each path that it gets to `$T/opened.log`.

2. Start a headless home one time, so that it makes its settings store.
   Stop it and turn on panel files in the store:

   ```sh
   home() { HOME="$T/home-user" HORIZON_HOME="$T/home" SHELL=/bin/bash "$CANDIDATE" "$@"; }
   (cd "$T/home-user" && home home run --port 18799 > "$T/home.log" 2>&1 &)
   sleep 6; home home stop
   sqlite3 "$T/home/settings.sqlite" \
     "UPDATE settings SET data = json_set(data, '$.allow_panel_file_fetch', json('true')) WHERE section = 'sync';"
   sqlite3 "$T/home/settings.sqlite" "SELECT data FROM settings WHERE section = 'sync';"
   ```

   Result: The last command prints a row that holds
   `"allow_panel_file_fetch":true`. If it prints an error, delete
   `$T/home/settings.sqlite` and do this step again. Do not set
   `HORIZON_SYNC_NODE_ID` for the home: with it, the home writes no `sync`
   row.

3. Start the test home as a window on the isolated display and make one
   shell panel. Then start the home without a window:

   ```sh
   (cd "$T/home-user" && home > "$T/home-window.log" 2>&1 &)
   ```

   Push Ctrl+Shift+N in the window and select **Skip (use default)**. Close
   the window with the close button of the window manager and select
   **End them and quit**. Then:

   ```sh
   (cd "$T/home-user" && home home run --port 18799 > "$T/home.log" 2>&1 &)
   ```

   Result: The window shows one workspace with a shell panel before you
   close it. After the last command, `home.log` shows
   `started panel 'Shell'`.

4. Pair the away folder and start the away window on the isolated display
   with the stand-in opener first in `PATH`. The two processes run on one
   machine, so give the away window its own node name.

   ```sh
   away() { HOME="$T/away-user" XDG_CONFIG_HOME="$T/away-user/.config" HORIZON_HOME="$T/away" HORIZON_SYNC_NODE_ID=away-desk PATH="$T/bin:$PATH" "$CANDIDATE" "$@"; }
   home home code
   away home join --home 127.0.0.1:18799 --code <code> --name away-test
   away > "$T/away.log" 2>&1 &
   ```

   Result: The join command prints `Paired away-test with <home> (Full access).`
   The away window shows the home board with the shell panel. The private
   `HOME` and `XDG_CONFIG_HOME` make `$T/away-user/Downloads` the Downloads
   folder of this test.

5. Click in the home panel in the away window and type this command, then
   push Enter:

   ```sh
   clear; printf '~/pictures/%s\n' chart.png photo.png report.pdf broken.png notes.txt tall.png; echo '~/.ssh/hidden.png' /tmp/absent.png file:///tmp/chart.png
   ```

   Result: The panel shows six paths that start with `~/pictures/`, one
   path on each line. The last line shows the path of `hidden.png`, the path
   `/tmp/absent.png`, which names no file, and one `file://` link. No path
   continues on a second line.

## 6. Tasks

### 6.1 FOPEN-01 — Preview, save and open a picture and a PDF

1. Hold Ctrl and move the pointer above the path of `chart.png`.

   Result: The pointer becomes a hand.

2. Hold Ctrl and click the path of `chart.png`.

   Result: A window opens above the board. Its header shows the tag `PNG`,
   the name `chart.png` and a line that starts with
   `PNG picture · 320 × 200 ·` and ends with `~/pictures/chart.png`. The
   body shows the picture and the text `Fit · 200 %`: a small picture shows
   at two screen pixels for each pixel of the file. On a display with two
   pixels for each point, the text is `Fit · 100 %`. The buttons are
   **Save to Downloads**, **Open in the image viewer** and
   **Copy the home path**. The last line says that the copy is temporary.
   `$T/opened.log` does not exist: Horizon started no program.

3. Zoom in with the wheel until the picture exceeds the body. Drag it. Then
   double-click the picture.

   Result: The picture becomes larger and the text shows a percentage
   without `Fit`. The drag moves the picture in the body. The double click
   shows the `Fit` text of step 2 again. The board under the window does not
   move.

4. Click **Open in the image viewer**. Then compare the file that the
   opener got with the file on the home:

   ```sh
   opened="$(tail -n 1 "$T/opened.log")"; echo "$opened"; ls -ld "$opened" "$(dirname "$opened")"
   sha256sum "$opened" "$T/home-user/pictures/chart.png"
   ```

   Result: The opened path is in a folder whose name starts with
   `horizon-home-files-` in the temporary folder. The file name starts with
   `chart-` and ends with `.png`. The file has the mode `-rw-------` and the
   folder has the mode `drwx------`. The two digests are the same.

5. Click **Save to Downloads**.

   Result: The button shows `Saved`. The button **Show in folder** shows.
   The last line shows `Saved as ~/Downloads/chart.png`. The command
   `sha256sum "$T/away-user/Downloads/chart.png" "$T/home-user/pictures/chart.png"`
   prints two digests that are the same.

6. Click **Show in folder**.

   Result: The last line of `$T/opened.log` is `$T/away-user/Downloads`.

7. Click **Copy the home path**. Push Esc. Click in the home panel and push
   Ctrl+Shift+V.

   Result: The button shows `Copied`. Esc closes the window. The panel
   shows `~/pictures/chart.png` after the prompt. Push Ctrl+C to remove the
   text.

8. Hold Ctrl and click the path of `chart.png` again. Click
   **Save to Downloads**. Then click the close button of the window.

   Result: The last line shows `Saved as ~/Downloads/chart (1).png`: the
   save replaces no file. The close button closes the window.

9. Hold Ctrl and click the path of `photo.png`.

   Result: The window opens with the line `Getting the file from the home…`.
   The body can show a progress bar and a percentage of the file. Then the
   header line shows `PNG picture · 3000 × 2000 ·` and the body shows the
   picture with a percentage below 100 on a 1360 × 920 screen.
   The preview stays at the centre. It has the same size as in step 2.
   The whole picture fits in the body with a small space at the edges.

10. Make the Horizon window smaller with the window manager, then make it
    larger again.

    Result: The preview window becomes smaller and larger with the Horizon
    window. All of the preview window stays in the Horizon window, at the
    centre. The picture keeps its shape. Push Esc.

11. Hold Ctrl and click the path of `report.pdf`.

    Result: The header shows the tag `PDF`. The body shows `PDF document`
    and says that Horizon cannot show this page. The buttons are
    **Save to Downloads**, **Open in the PDF viewer** and
    **Copy the home path**.

12. Click **Open in the PDF viewer**. Then click the board outside the
    window.

    Result: The last line of `$T/opened.log` ends with `.pdf`. The click
    outside the window closes it.

13. Hold Ctrl and click the path of `broken.png`.

    Result: The body shows `Picture without a preview`. The buttons
    **Save to Downloads** and **Open in the image viewer** show. Push Esc.

14. Run `ls -d ~/pictures/a-long*/diagram.png` in the home panel.

    Result: The panel shows one absolute path that continues on a second row.

15. Hold Ctrl and click the part of the path on the second row.

    Result: The window opens with the name `diagram.png` and the buttons
    **Save to Downloads** and **Open in the image viewer**. Push Esc.

16. Run this command in the home panel. The shell must be `bash` or `zsh`.
    The command prints the path as a program that wraps its own text prints
    it: the first row stops 2 columns before the right edge, and the second
    row starts after 2 blank columns.

    ```sh
    clear; p=$(ls -d ~/pictures/a-long*/diagram.png); c=$(($(tput cols) - 2)); printf '%s\n  %s\n' "${p:0:c}" "${p:c} is the picture"
    ```

    Result: The panel shows the path on two rows. The second row starts
    with 2 blank columns and ends with ` is the picture`.

17. Hold Ctrl and click the part of the path on the second row. Then push
    Esc, hold Ctrl and click the part of the path on the first row.

    Result: Each click opens the window with the name `diagram.png` and the
    buttons **Save to Downloads** and **Open in the image viewer**. Push Esc.

### 6.2 FOPEN-02 — Files that the home does not send

1. Hold Ctrl and click the path of `notes.txt`.

   Result: The window shows `The home did not send this file` and three
   rules of the home: the full path in the panel, a picture or a PDF of
   20 MB or smaller, and a folder that the home can send from. The only
   button is **Copy the home path**. The last line says that nothing was
   saved on this computer. `$T/opened.log` has no new line. Push Esc.

2. Hold Ctrl and click the path of `hidden.png`.

   Result: The window shows the same text for `hidden.png`. Push Esc.

3. Hold Ctrl and click the path `/tmp/absent.png`.

   Result: The window shows the same text for `absent.png`.

4. Release Ctrl and move the pointer continuously for two seconds.
5. Push Esc while you move the pointer.

   Result: The window closes before you stop the pointer.

6. Click in the same terminal panel.
7. Type `input after a missing file` while you move the pointer for three seconds.

   Result: The panel shows each character once, in order, as you type.

8. Push Ctrl+C to clear the line.
9. Hold Ctrl and click the `file://` link.

   Result: No window opens. A notice says that the link names a file on the
   home and that Horizon opens a home file only from a path that the panel
   shows as text. `$T/opened.log` has no new line.

### 6.3 FOPEN-03 — Home with panel files off, and offline home

1. Stop the home, set `allow_panel_file_fetch` to `false` with the command
   of Section 5 and `json('false')`, and start the home again. When the away
   window shows the home panel again, hold Ctrl and click the path of
   `chart.png`.

   Result: The window says that panel files are off on the home and gives
   the name `sync.allow_panel_file_fetch`. It has no button to save or open.
   Push Esc.

2. Stop the home. Hold Ctrl and click the path of `chart.png` while the away
   window shows the offline home.

   Result: The window says that the home is offline. Push Esc. Start the
   home again with panel files on for the next task.

### 6.4 FOPEN-04 — Exit, View & approve, and a local panel

1. Close the away window with the close button of the window manager and
   select **End them and quit**. Then look at the folder of the temporary
   copies and at the saved files:

   ```sh
   ls -d "$(dirname "$(head -n 1 "$T/opened.log")")"
   ls "$T/away-user/Downloads"
   ```

   Result: The first command prints an error: Horizon removed the folder
   when it exited. The second command prints `chart.png` and
   `chart (1).png`: the saved files stay.

2. Get a code with `home home code --view-and-approve`, pair the away folder
   again with `away home join` and `--replace`, and start the away window.
   Hold Ctrl and click the path of `chart.png`.

   Result: The window says that this device has View & approve access and
   that only a device with Full access can open a file of the home. It has
   no button to save or open. Push Esc.

3. Close the away window as in step 1 and stop the home with
   `home home stop`. Start the test home as a window with the stand-in
   opener:

   ```sh
   (cd "$T/home-user" && PATH="$T/bin:$PATH" home > "$T/home-window.log" 2>&1 &)
   ```

   Click in the shell panel of the window, run `echo /etc/hostname`, then
   hold Ctrl and click the path that the command printed.

   Result: No preview window opens. The last line of `$T/opened.log` is
   `/etc/hostname`: a local panel gives the path itself to the opener of
   the desktop, as before. Close the window and select **End them and quit**.

### 6.5 FOPEN-05 Long scrollback and off-session scan (`SYNC-148`)

1. Start the test home and away desktop with `allow_panel_file_fetch` on.
   Fill a panel with 24,000 lines of scrollback, then print an existing path
   (`$T/home-user/pictures/chart.png`) and a missing path
   (`$T/home-user/pictures/missing.png`).

2. Hold Ctrl and click the existing path in the mirrored panel.

   Result: The home finds the path in the newest slice on its bounded
   `horizon-panel-file` worker off the publisher session thread and opens the
   preview window with `chart.png`.

3. Hold Ctrl and click the missing path, close the preview window with Esc,
   and type in the panel.

   Result: The home scans the scrollback on the `horizon-panel-file` worker in
   256-row slices, releasing the terminal lock between slices, and gives the
   same answer as the unsliced scan (`false` at the caps). The away preview
   shows the refusal, closing it clears the local busy state at once, and
   typing in the panel stays responsive.

<a id="fopen-06"></a>
### 6.6 FOPEN-06 — Resize and move a picture

1. Use a mirror with **Full access** and panel files on. Set the Horizon
   window to 1360 × 920 points. Run `echo '~/pictures/tall.png'` in the
   terminal. Hold Ctrl and click that path in the mirror. Check **Fit**.

   Result: The preview measures 1224 × 828 points, with a tolerance of
   two points for rounding. The whole picture has the proportions
   742 to 1210. It has space on the left and right.

2. Zoom in until both dimensions of the picture exceed the body.
   Drag to each corner. Try a pinch and a two-finger scroll on a
   trackpad if the system supplies these events.

   Result: The picture follows the drag and scroll. A zoom keeps the
   point under the pointer in place until an edge limits movement.
   A drag stops at each edge. The board keeps its position and scale.

3. Resize the window to a portrait shape and back. Double-click the
   picture. Resize again, then leave the pointer still.

   Result: The preview stays at the centre, with a margin of 5 % on
   each side of the window. A manual zoom keeps the same scale while
   the picture still exceeds the body. **Fit** shows the whole picture.
   The preview stops moving. Esc closes it.

<a id="fopen-07"></a>
### 6.7 FOPEN-07 — Read and move a PDF page

1. Use the same mirror with **Full access** and panel files on.
   Set the window to 1360 × 920 points. In the home panel, run
   `echo '~/pictures/guide.pdf'`. Hold Ctrl (Cmd on macOS) and click
   the path. Do not select **Open in the PDF viewer**.

   The header shows `PDF`, `1 / 2` and an inactive **Previous** button.
   The first page is taller than it is wide. It has a blue square with
   an orange square inside. The complete page fits in the preview.
   The file `$T/opened.log` has no new entry.

2. Zoom at the orange square. Drag the page in both directions. Change
   the size of the window. Double-click to fit the page again.

   The page keeps its shape. The zoom stays at the pointer until the
   page reaches an edge. A drag moves the page and leaves the board in
   place. The preview follows the window. The movement stops at rest.

3. Select **Next**. Push Page Up and then Page Down. Select **Previous**.
   Wait for each page before the next action.

   The wide page shows `2 / 2` and an inactive **Next** button.
   Each page starts in **Fit**. Page Up and **Previous** show the
   first page again. The desktop viewer stays closed.

4. Select **Next**. On the second page, select **Save to Downloads**.
   Compare the saved copy with the original. Select **Open in the PDF viewer**.

   The two files have the same bytes. The last line of `$T/opened.log`
   ends in `.pdf`. It names the complete private copy.

5. Select **Previous** and push Esc at once. Open `chart.png`.
   Push Esc and open `report.pdf` as in FOPEN-01, step 11.
   Push Esc and open `guide.pdf` again.

   A late page cannot replace the picture. The invalid file shows a
   message and all file actions. Esc closes the window. A new preview
   starts on page one. The steps add no user setting.

6. Keep the preview open.

   > **CAUTION:** PAIR ONLY WITH THE TEST HOME. Use a second isolated
   > display and private folders. Close only the test panel.

   Make two new folders, `$T/second-user` and `$T/second`. Repeat setup
   step 4 on the second display with these folders. Use a new code,
   node ID and device name. On that display, open the context menu of the
   mirrored panel and select **Close on home**. Wait until the panel
   disappears. In the first preview, push Page Down. Select
   **Save to Downloads**.

   The preview stays open and shows the wide page. The new download
   has the same bytes as the complete file on the home.

### 6.8 FOPEN-08 — Click a picture in Conversation view

1. On the test home, start an agent panel that shows a reply with
   `photo.png` (3000 x 2000) as a sent picture. Panel files are on. On the
   away desktop, show that panel in Conversation view and wait for the
   picture card.

   Result: **Open** on the card is active.

2. Click the picture. Then push Escape and click **Open** on the card.

   Result: Each click opens the preview window. The window shows the progress
   and then the picture, and gives the size `3000 × 2000`. No other program
   starts: `$T/opened.log` has no new line. Escape closes the window.

3. Set `allow_panel_file_fetch` to `false` on the home as in FOPEN-03. Wait
   for the picture card and click the picture.

   Result: The window shows the picture with the size `1600 × 1067`. A line
   below it says `Smaller copy of a 3000 × 2000 picture.` and names
   `sync.allow_panel_file_fetch`.

4. Zoom and move the picture. Select **Save to Downloads**.

   Result: The controls work as in FOPEN-06. The saved file is the smaller
   copy.

5. Push Escape. Stop the home and wait until the panel shows
   `Offline` beside the name of the home. Click the card.

   Result: The card says `Picture not loaded: stream not ready` and has no
   **Open**. The click opens no window and no other program.

## 7. Pass criteria

- FOPEN-01 to FOPEN-08 give the results above.
- `cargo nextest run -p horizon-terminal -p horizon-core -p horizon-ui -- sync_fetch_handle sync_file_open file_open::conversation sync_file_preview sync_pdf_page picture_preview sync_mirror_click full_rows_join wrapped_path sync_output_search submit_open_runs_off_session_thread sync_dropped_fetch_handle sync_panel_file_scans_long_scrollback_off_session_thread`
  passes, including the sliced-scan equivalence and boundary tests
  `sync_output_search_refuses_suffix_at_long_soft_wrap_slice_cut`,
  `sync_output_search_matches_needle_straddling_long_soft_wrap_cut`,
  `sync_output_search_handles_multibyte_and_wide_chars_at_slice_cut`,
  `sync_output_search_returns_false_at_total_row_cap`, and
  `sync_output_search_matches_main_oracle_property`.

## 8. Cleanup

1. Close each Horizon window of the test with its close button and select
   **End them and quit**.

   Result: The test processes with a window exit.

2. Stop a home that still runs and delete the private folders:

   ```sh
   home home stop
   rm -rf "$T"
   ```

   Result: No process uses port `18799`.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
