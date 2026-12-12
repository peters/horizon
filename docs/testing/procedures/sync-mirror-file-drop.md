---
procedure: sync-mirror-file-drop
feature: Device Sync file drop and image paste on a mirrored panel
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync mirrored panel file drop test procedure

## 1. Purpose

This procedure proves that an away desktop sends a dropped or pasted file to
the home of a mirrored terminal panel and types the path of the saved file on
the home (`SYNC-93`). It also proves that the away desktop types no path of
its own disk into a mirrored panel, that a card in the panel shows the
progress and the result of the drop, and that the card shows the cause when a
file cannot go to the home.

## 2. Applicability

- Candidate: a Horizon build that has `SYNC-93` on the away desktop. The home
  and the hub must have `SYNC-59`. `horizon home run` has the hub in the same
  process.
- Platforms: Linux and macOS.
- This procedure does not test: the rules of the home for a saved file
  ([the panel file procedure](sync-panel-file-fetch.md) tests them), a drop on
  a local panel or on an SSH panel, and a drop into a local browser panel
  ([the browser file procedure](browser-file-upload.md) tests it).

## 3. Safety

The test home and the away desktop use private `HORIZON_HOME` and `HOME`
folders and a loopback port. They do not touch
the Horizon home of the person. Do the tasks on an isolated desktop, for
example [the isolated desktop fixture](../../../scripts/device-smoke/README.md)
or a rented Linux machine with Xvfb. Use synthetic files only.

> **CAUTION:** DO NOT TURN ON PANEL FILES ON A HOME THAT IS NOT A TEST HOME.
> The setting lets each away device with Full access save files on the home
> and read eligible files of a panel.

## 4. Equipment and preconditions

- A candidate `horizon` binary at `$CANDIDATE`.
- An X11 display for the away window, a window manager, `xdotool` and
  `xclip`.
- A file manager, or a different program that can start a file drag, on the
  same display.
- `sqlite3` and `sha256sum`.
- No other process on port `18798`.

## 5. Setup

1. Make the private folders and the synthetic files:

   ```sh
   export T="$(mktemp -d)"
   mkdir -p -m 700 "$T/home" "$T/home-user" "$T/away" "$T/away-user" "$T/files"
   printf '\211PNG\r\n\032\nsynthetic image one' > "$T/files/shot.png"
   printf '\211PNG\r\n\032\nsynthetic image two' > "$T/files/second shot.png"
   printf '%%PDF-1.7\nsynthetic document' > "$T/files/report.pdf"
   printf 'plain text' > "$T/files/notes.txt"
   : > "$T/files/empty.txt"
   ffmpeg -y -f lavfi -i testsrc=duration=2:size=320x240 -pix_fmt yuv420p "$T/files/clip.mp4"
   printf 'PK\003\004synthetic zip payload' > "$T/files/report.ZIP"
   printf 'binary data without extension' > "$T/files/noext"
   fallocate -l 1536M "$T/files/big.bin"
   truncate -s 2147483649 "$T/files/over2g.bin"
   { printf '\211PNG\r\n\032\n'; head -c 3000000 /dev/urandom; } > "$T/files/photo.png"
   ```

   Result: The folder `$T/files` holds the synthetic test files.

2. Start a headless home one time, so that it makes its settings store.
   Stop it and turn on panel files in the store:

   ```sh
   home() { HOME="$T/home-user" HORIZON_HOME="$T/home" SHELL=/bin/bash "$CANDIDATE" "$@"; }
   (cd "$T/home-user" && home home run --port 18798 > "$T/home.log" 2>&1 &)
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
   (cd "$T/home-user" && home home run --port 18798 > "$T/home.log" 2>&1 &)
   ```

   Result: The window shows one workspace with a shell panel before you
   close it. After the last command, `home.log` shows
   `started panel 'Shell'`.

4. Pair the away folder and start the away window on the isolated display.
   The two processes run on one machine, so give the away window its own
   node name. Without it, the away window reads the home as its own node and
   shows no home board.

   ```sh
   away() { HOME="$T/away-user" HORIZON_HOME="$T/away" HORIZON_SYNC_NODE_ID=away-desk "$CANDIDATE" "$@"; }
   home home code
   away home join --home 127.0.0.1:18798 --code <code> --name away-test
   away > "$T/away.log" 2>&1 &
   ```

   Result: The join command prints `Paired away-test with <home> (Full access).`
   The away window shows the home board with the shell panel.

5. Click in the home panel in the away window.

   Result: The panel has the focus and shows a shell prompt. Do not push
   Enter after a drop. Push Ctrl+U after each task to remove the text that
   the task typed.

## 6. Tasks

### 6.1 FDROP-01 — Drop one image

1. Drag `shot.png` from the file manager and hold it above the mirrored
   panel.

   Result: The body of the panel shows a dashed frame with the text
   `Drop to send to the home` and
   `Any file, up to 8 files, 2 GB each` (or
   `Images and PDF, up to 8 files, 20 MB each` on an older home without
   `panel-file-upload-any-v1`).

2. Release the file.

   Result: The panel shows one absolute path that starts with
   `$T/home-user/.cache/horizon/panel-files/` (on macOS
   `$T/home-user/Library/Caches/horizon/panel-files/`) and ends with `.png`, and a space
   after it. The panel does not show `$T/files`.

3. Compare the files:

   ```sh
   sha256sum "$T/files/shot.png" "$T"/home-user/.cache/horizon/panel-files/*/*/*.png
   ```

   Result: The two digests are the same. `ls -l` shows the mode `-rw-------`
   for the saved file.

4. Drop `photo.png`.

   Result: A card in the lower right corner of the panel shows
   `Sending to the home` and a row for `photo.png` with a percentage that
   increases and a bar. The title bar of the panel shows a plain upload glyph
   with `Sending 1 of 1` and a percentage, and a 2 px progress line below the
   head grows.
   Then the card shows `1 file is on the home` and the size, the panel shows
   a second path on the home, and the card closes in approximately 4
   seconds.

### 6.2 FDROP-02 — Drop some files

1. Select `shot.png`, `second shot.png` and `report.pdf`, and drop them on
   the mirrored panel together.

   Result: The card shows one row for each file: `Waiting`, then a
   percentage, then the size and a green mark. The card counts the files that
   are on the home, for example `1 of 3`, and the upload indicator in the title
   bar shows, for example, `Sending 2 of 3`. Then the card shows
   `3 files are on the home` and the panel shows three paths on the
   home with one space between them and one space at the end. One path ends
   with `.pdf`.

2. Select nine files and drop them on the mirrored panel together. You can
   use copies of `shot.png`.

   Result: The card shows `Nothing was sent` and `Drop at most 8 files on a
   home panel at one time.` The panel shows no new text. Click the card.

   Result: The card closes.

### 6.3 FDROP-03 - Any regular file, large files, and files that cannot go to the home

1. Drop `clip.mp4`, `report.ZIP`, and `noext` together on a home with
   `panel-file-upload-any-v1`.

   Result: The card shows rows with tags `MP4`, `ZIP`, and `FILE`. All three
   files upload and the panel receives three generated paths under the panel
   upload folder: one ends with `.mp4`, one ends with `.zip`, and one has no
   extension. Each saved file has mode `-rw-------` and matches the source
   bytes.

2. Drop `big.bin` (1.5 GiB).

   Result: The card and panel title bar show streaming progress while chunks
   transfer without holding the whole file in memory. When complete, the saved
   file exists in the panel folder with mode `-rw-------` and size 1536 MiB,
   and the panel receives its path.

3. Drop `empty.txt` and `shot.png` together.

   Result: The card moves from side to side one time. It shows
   `Nothing was sent` and says that one file cannot be sent. The row of
   `empty.txt` is red and shows `Empty file`. The row of `shot.png`
   shows `Not sent`. The panel shows no new text, and the panel folder on the
   home holds no new file.

4. Drop `over2g.bin` (2 GiB + 1 byte).

   Result: The card shows `over2g.bin is larger than 2 GB.`, and its row
   shows `Larger than 2 GB`. The panel shows no new text.

5. Pair the away desktop with an older home that does not declare
   `panel-file-upload-any-v1`, and drop `clip.mp4`.

   Result: The drop hint shows `Images and PDF, up to 8 files, 20 MB each`.
   The card shows `The home runs an older Horizon that accepts only images and
   PDF files of up to 20 MB. Update Horizon on the home.` The panel shows no
   new text.

6. Stop the home, set `allow_panel_file_fetch` to `false` with the command
   of Section 5 and `json('false')`, and start the home again. When the away
   window shows the home panel again, drop `shot.png`.

   Result: The card says that panel files are off on the home and gives
   the name `sync.allow_panel_file_fetch`. The panel shows no new text.

7. Stop the home and drop `shot.png` while the away window shows the
   offline home.

   Result: The card says that the home is offline. The panel shows no new
   text. Start the home again with panel files on for the next tasks.

### 6.4 FDROP-04 — Image paste and View & approve

1. Put an image on the clipboard, give the mirrored panel the focus and
   paste:

   ```sh
   xclip -selection clipboard -t image/png -i "$T/files/shot.png"
   ```

   Result: The panel shows a path on the home that ends with `.png`. It does
   not show a path of the away desktop.

2. Close the away window. Get a code with `home home code --view-and-approve`,
   pair the away folder again with `away home join` and `--replace`, start
   the away window and drop `shot.png` on the mirrored panel.

   Result: The panel shows the usual drop highlight, not the dashed frame.
   The card says that this device has View & approve access. The panel shows
   no new text, and the home saves no file.

### 6.5 FDROP-05 — Mirrored browser panel

1. This task needs Chromium or Firefox on the home. Open a browser panel on
   the home and wait until the away window shows its mirror. Drag `shot.png` above the mirrored page.

   Result: The page shows no drop highlight.

2. Release the file.

   Result: The browser panel says that the browser runs on the home and that
   Horizon cannot give it files from this device. The home page gets no
   file.

### 6.6 FDROP-06 - Paste a local file path as text

1. Put the path of `second shot.png` on the clipboard as plain text and paste
   it into the mirrored terminal panel:

   ```sh
   printf '%s' "$T/files/second shot.png" | xclip -selection clipboard
   ```

   Result: Horizon starts the file upload to the home instead of typing
   `$T/files/second shot.png`. The card shows the **Type the original path**
   button while the file sends. After the upload completes, the card hides the
   button and the panel shows the saved path on the home.

2. Put the path of `photo.png` on the clipboard as plain text, paste it into
   the mirrored panel, and click **Type the original path** while the card
   shows **Sending to the home**.

   Result: Horizon cancels the upload, closes the card, and types
   `$T/files/photo.png` into the panel.

3. Put the path of `notes.txt` on the clipboard as plain text and paste it
   into the mirrored panel. Do the same with the path of an empty file.

   Result: Horizon starts no upload and shows no card, because the home
   accepts only images and PDF files that are not empty and not larger than
   20 MiB. The panel gets the pasted path as text.

4. Paste a missing path (`$T/files/missing.png`), a folder path (`$T/files`),
   and ordinary text (`echo /tmp/ok`) into the mirrored panel, one at a time.

   Result: Horizon starts no upload and types each string into the panel
   unchanged.

5. Put the path of `shot.png` on the clipboard as plain text and paste it into
   a mirrored panel on a **View & approve** device.

   Result: The panel shows the **View & approve** notice, starts no upload,
   and types nothing.

6. Put the path of `shot.png` on the clipboard as plain text and paste it into
   a local terminal panel, and into an SSH panel if one is open.

   Result: Horizon types the path into the panel unchanged. No card and no
   upload window opens.

### 6.7 FDROP-07 - Attach a file in the composer of a mirrored agent panel

1. On the away desktop, open a mirrored agent panel in the Conversation view.
   Click **Attach** in the composer and select `shot.png`.

   Result: The tray shows the tile of `shot.png` with the progress of the
   upload. **Send** does not send while the tile shows the progress. The card
   then says that the file is ready, and the tile shows the thumbnail.

2. Type `What is in this file?` and click **Send**. Then select the Terminal
   view of the panel.

   Result: The agent on the home reads the file. The input line of the agent
   shows a path below the panel folder of the home. It shows no path that
   starts with `$T/files`.

3. Attach `shot.png` again and remove its tile. Attach it one more time and
   send a message.

   Result: Each new tile shows the progress of a new upload, and the agent
   reads the file.

4. Set `sync.allow_panel_file_fetch` to off on the home and restart the home.
   Attach `shot.png` on the away desktop.

   Result: The tile leaves the tray, and the card says that the home has
   panel files off. The agent gets no text.

5. Attach `shot.png` in the composer of a local agent panel.

   Result: The tile shows no progress and no card opens. The agent gets the
   path `$T/files/shot.png`.

6. Set `sync.allow_panel_file_fetch` to on again on the home and restart the
   home. On the away desktop, open the mirrored agent panel in the
   Conversation view. Drop `shot.png` on the panel. Then copy an image to the
   clipboard and paste it into the panel.

   Result: Each file becomes a tile in the tray with the progress of its
   upload. The input line of the agent on the home gets no text before
   **Send**.

7. Select the Terminal view of the same panel and drop `shot.png` on it.

   Result: No tile appears. The card shows the upload, and the panel then
   shows the saved path on the home, as in FDROP-01.

## 7. Pass criteria

- FDROP-01 to FDROP-07 give the results above.
- `cargo nextest run -p horizon-core -p horizon-ui -- sync_upload_client sync_subscriber_uploads sync_file_drop sync_composer sync_drop_on_a_mirror sync_pasted_path pasted_paths pasted_path_check`
  passes.
  `sync_file_drop_on_a_mirror_never_types_the_local_path` also proves that
  the notice at the top of the window gives the cause when no window shows
  the panel of the drop, and
  `sync_file_drop_card_names_the_real_cause_and_leaves_a_narrow_panel_to_the_notice`
  proves it for
  a panel that is too narrow for the card.

## 8. Cleanup

1. Stop each away window with its close button.

   Result: The away processes exit.

2. Stop the home and delete the private folders:

   ```sh
   home home stop
   rm -rf "$T"
   ```

   Result: No process uses port `18798`.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
