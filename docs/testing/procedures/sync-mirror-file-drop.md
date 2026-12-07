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
its own disk into a mirrored panel, and that it shows the cause when a file
cannot go to the home.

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
   { printf '\211PNG\r\n\032\n'; head -c 21000000 /dev/zero; } > "$T/files/large.png"
   { printf '\211PNG\r\n\032\n'; head -c 3000000 /dev/urandom; } > "$T/files/photo.png"
   ```

   Result: The folder `$T/files` holds six files.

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

   Result: The panel shows the drop highlight.

2. Release the file.

   Result: The panel shows one absolute path that starts with
   `$T/home-user/.horizon-panel-files/` and ends with `.png`, and a space
   after it. The panel does not show `$T/files`.

3. Compare the files:

   ```sh
   sha256sum "$T/files/shot.png" "$T"/home-user/.horizon-panel-files/*/*.png
   ```

   Result: The two digests are the same. `ls -l` shows the mode `-rw-------`
   for the saved file.

4. Drop `photo.png`.

   Result: A notice shows `Sending photo.png to the home:` with a percentage
   that increases. Then the notice goes away and the panel shows a second
   path on the home.

### 6.2 FDROP-02 — Drop some files

1. Select `shot.png`, `second shot.png` and `report.pdf`, and drop them on
   the mirrored panel together.

   Result: The notice counts the files, for example
   `Sending file 2 of 3 to the home`. Then the panel shows three paths on the
   home with one space between them and one space at the end. One path ends
   with `.pdf`.

2. Select nine files and drop them on the mirrored panel together. You can
   use copies of `shot.png`.

   Result: The notice shows `Drop at most 8 files on a home panel at one
   time.` The panel shows no new text.

### 6.3 FDROP-03 — Files that cannot go to the home

1. Drop `notes.txt` and `shot.png` together.

   Result: The notice says that `notes.txt` is not an image or a PDF. The
   panel shows no new text, and the panel folder on the home holds no new
   file.

2. Drop `large.png`.

   Result: The notice says that `large.png` is larger than 20 MiB. The panel
   shows no new text.

3. Stop the home, set `allow_panel_file_fetch` to `false` with the command
   of Section 5 and `json('false')`, and start the home again. When the away
   window shows the home panel again, drop `shot.png`.

   Result: The notice says that panel files are off on the home and gives
   the name `sync.allow_panel_file_fetch`. The panel shows no new text.

4. Stop the home and drop `shot.png` while the away window shows the
   offline home.

   Result: The notice says that the home is offline. The panel shows no new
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

   Result: The notice says that this device has View & approve access. The
   panel shows no new text, and the home saves no file.

### 6.5 FDROP-05 — Mirrored browser panel

1. This task needs Chromium or Firefox on the home. Open a browser panel on
   the home and wait until the away window shows its mirror. Drag `shot.png` above the mirrored page.

   Result: The page shows no drop highlight.

2. Release the file.

   Result: The browser panel says that the browser runs on the home and that
   Horizon cannot give it files from this device. The home page gets no
   file.

## 7. Pass criteria

- FDROP-01 to FDROP-05 give the results above.
- `cargo nextest run -p horizon-core -p horizon-ui -- sync_upload_client sync_subscriber_uploads sync_file_drop`
  passes.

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
