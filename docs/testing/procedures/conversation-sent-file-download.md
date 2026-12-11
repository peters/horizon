---
procedure: conversation-sent-file-download
feature: conversation sent-file download row
platforms: [linux, macos]
cost: none
destructive: yes
secrets: none
owner: peters
---

# Conversation sent-file download test procedure

## 1. Purpose

This procedure proves that an away device can download agent-sent files from a
mirrored Conversation panel on a click, save newly arrived small files
automatically while the view is open, cancel active transfers, report manual
failures, fail automatic saves quietly, handle name collisions and size limits,
elide long names, and keep a stable row height in both themes.

## 2. Applicability

- Candidate: any Horizon build with `features.conversation_view` enabled.
- Platforms: Linux and macOS.
- This procedure does not test: picture embeds (`EmbedKind::Image`).
- Run tasks `CSFD-02` through `CSFD-10` with **Save sent files automatically**
  turned off in **Settings > Agents** (or on older rows after a reconnect) so
  the manual **Download** path is exercised before automatic save. Turn the
  setting back on before `CSFD-11`.

## 3. Safety

> **CAUTION:** DELETE ONLY SYNTHETIC TEST FILES INSIDE `/home/demo/tide-pool`
> AND THE TEST `Downloads/Horizon` FOLDER. If you delete other files, you lose
> data.

## 4. Equipment and preconditions

- One home candidate and one away candidate paired over a private network.
- A test account on the home workstation with the home directory
  `/home/demo`. The home candidate runs as this account.
- A synthetic directory `/home/demo/tide-pool` on the home workstation:
  `mkdir -p /home/demo/tide-pool`.
- An isolated desktop or a dedicated test home directory on the away device.

## 5. Setup

1. Start the home candidate with `features.conversation_view` enabled.

   Result: The home board opens and publishes its panels.

2. Start the away candidate with **Full access** paired to the home.

   Result: The away device mirrors the home board.

3. Open an agent panel in Conversation view on the away device.

   Result: The Conversation view renders the panel transcript.

## 6. Tasks

### 6.1 CSFD-01: Baseline on an older home or without Full access

1. Connect the away candidate to a home without `conversation-files-v1`, or
   connect with a role that is not **Full access**.

   Result: The panel shows the sent-file row with a disabled **Open** button
   and the hover text `"This file is on the home device"`.

2. Open a local agent panel with a sent-file row.

   Result: The row shows **Open** and no **Download** button.

### 6.2 CSFD-02: Click download, progress, open, and show in folder

1. On the home workstation, create a synthetic 12.4 MB file:

   ```sh
   head -c 13002342 /dev/urandom > /home/demo/tide-pool/tide-pool-report.pdf
   ```

   Result: `/home/demo/tide-pool/tide-pool-report.pdf` exists with 13,002,342
   bytes.

2. In the home agent panel, have the agent print this exact sent-file marker
   line:

   ```text
   [file] /home/demo/tide-pool/tide-pool-report.pdf (12.4 MB)
   ```

   Result: On the away device, the row shows
   `tide-pool-report.pdf · 12.4 MB` with a **Download** button. No file is
   saved before a click.

3. Click **Download** on the `tide-pool-report.pdf` row.

   Result: The row shows `Waiting` with **Cancel**, then transfer progress
   (for example `3.1 of 12.4 MB`) with a thin progress line at the bottom edge
   and **Cancel**, and then `Saved` with **Open** and **Show in folder**.

4. Examine `~/Downloads/Horizon/tide-pool-report.pdf` on the away device.

   Result: `tide-pool-report.pdf` exists with mode `0600` (no execute bit) and
   the exact bytes of the home file. Horizon did not open or run it.

5. Click **Open** on the saved row.

   Result: The system default program opens `tide-pool-report.pdf`.

6. Click **Show in folder** on the saved row.

   Result: The system file manager opens `~/Downloads/Horizon`.

### 6.3 CSFD-03: Missing saved file notice

> **CAUTION:** DELETE ONLY THE SYNTHETIC FILE `tide-pool-report.pdf` INSIDE THE
> TEST `Downloads/Horizon` FOLDER. If you delete other files, you lose data.

1. Delete `~/Downloads/Horizon/tide-pool-report.pdf` on the away device.

   Result: The saved file is no longer on disk.

2. Click **Open** on the `tide-pool-report.pdf` row.

   Result: The row shows `The saved file is not there`.

3. Wait 4 seconds or click the row.

   Result: The row returns to the Ready state with **Download**.

### 6.4 CSFD-04: Cancel in Waiting and Saving

1. On the home workstation, create a synthetic 30 MiB file:

   ```sh
   head -c 31457280 /dev/urandom > /home/demo/tide-pool/archive.bin
   ```

   Result: `/home/demo/tide-pool/archive.bin` exists with 31,457,280 bytes.

2. In the home agent panel, have the agent print this exact sent-file marker
   line:

   ```text
   [file] /home/demo/tide-pool/archive.bin (30 MB)
   ```

   Result: On the away device, the row shows `archive.bin · 30 MB` with
   **Download**.

3. Click **Download** on `archive.bin` and click **Cancel** while the row shows
   `Waiting` or progress.

   Result: The row returns to Ready with **Download**, and no `.part` file
   remains in `~/Downloads/Horizon`.

### 6.5 CSFD-05: Failure texts and Try again

> **CAUTION:** DELETE ONLY THE SYNTHETIC FILE `/home/demo/tide-pool/gone.md`.
> If you delete other files, you lose data.

1. Create `/home/demo/tide-pool/gone.md` with
   `printf 'gone\n' > /home/demo/tide-pool/gone.md`, have the agent print
   `[file] /home/demo/tide-pool/gone.md (5 bytes)`, wait for the row to appear
   on the away device, delete the file on the home with
   `rm /home/demo/tide-pool/gone.md`, and click **Download**.

   Result: The row shows `The file is no longer there` with **Try again**, and
   no path or home error string appears. A home candidate that does not have
   the `NotFound` answer for a missing file shows `The home refused the file`.

2. On the home workstation, create a folder with the name of a file:

   ```sh
   mkdir -p /home/demo/tide-pool/refused.txt
   ```

   Have the agent print `[file] /home/demo/tide-pool/refused.txt (5 bytes)`
   and click **Download** on the away device.

   Result: The home refuses a path that is not a regular file. The row shows
   `The home refused the file` with **Try again**, and no path or home error
   string appears.

3. Click **Download** on the 30 MiB `archive.bin` row from CSFD-04, and stop
   the home candidate while the transfer is in progress.

   Result: The row shows `Connection lost` with **Try again**. Start the home
   candidate again before the next step.

4. On the away device, make `~/Downloads/Horizon` read-only with
   `chmod 500 ~/Downloads/Horizon`, have the agent print
   `[file] /home/demo/tide-pool/notes.md (5 bytes)`, and click **Download**.

   Result: The row shows `Could not save` with **Try again**.

5. On the away device, restore folder permissions with
   `chmod 700 ~/Downloads/Horizon` and click **Try again** on the `notes.md`
   row.

   Result: A new download starts and finishes in `Saved`.

### 6.6 CSFD-06: Name collision

1. On the home workstation, create `notes.md` if it does not exist:

   ```sh
   printf 'from-home\n' > /home/demo/tide-pool/notes.md
   ```

   On the away device, put an existing file at `~/Downloads/Horizon/notes.md`:

   ```sh
   mkdir -p ~/Downloads/Horizon
   printf 'existing\n' > ~/Downloads/Horizon/notes.md
   ```

   Result: `~/Downloads/Horizon/notes.md` exists on the away device.

2. In the home agent panel, have the agent print this exact sent-file marker
   line:

   ```text
   [file] /home/demo/tide-pool/notes.md (10 bytes)
   ```

   Click **Download** on the `notes.md` row on the away device.

   Result: The engine saves the new file as `~/Downloads/Horizon/notes (2).md`
   and keeps `~/Downloads/Horizon/notes.md` unchanged.

### 6.7 CSFD-07: Hard size limit

1. On the home workstation, create a synthetic file above the 256 MiB limit:

   ```sh
   truncate -s 310M /home/demo/tide-pool/oversize.bin
   ```

   In the home agent panel, have the agent print this exact sent-file marker
   line:

   ```text
   [file] /home/demo/tide-pool/oversize.bin (310 MB)
   ```

   Result: The row shows `Too large to download (310.0 MB)` with no button.

2. In the home agent panel, have the agent print a marker with a small size
   text that points to the same file:

   ```text
   [file] /home/demo/tide-pool/oversize.bin (1 MB)
   ```

   Click **Download** on the away device.

   Result: The home answers `TOO_LARGE` and the row switches to
   `Too large to download (...)` with no button.

### 6.8 CSFD-08: Restart limit

1. Download `notes.md` until the row shows `Saved`.

   Result: The row shows `Saved`.

2. Restart the away candidate and open the same mirrored panel.

   Result: The row shows Ready with **Download** again. This is a stated limit
   of this version.

### 6.9 CSFD-09: Visual stability in both themes

1. Switch between dark theme and light theme while stepping through Ready,
   Waiting, Saving, Saved, Failed, and TooLarge states.

   Result: The row keeps its exact position and height in every state with no
   layout shift, and text and progress line remain legible in both themes.

### 6.10 CSFD-10: Long file name

1. On the home workstation, create a synthetic file whose name is 120
   characters long:

   ```sh
   LONG_NAME="$(printf 'a%.0s' $(seq 1 116)).pdf"
   printf 'report\n' > "/home/demo/tide-pool/$LONG_NAME"
   ```

   In the home agent panel, have the agent print:

   ```text
   [file] /home/demo/tide-pool/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.pdf (7 bytes)
   ```

   Result: On a narrow mirrored panel (for example 320 pt wide), the file name
   is elided with `…`, the state text stays readable, and the **Download**
   button (and **Open** and **Show in folder** after download) stay in view
   without overlap or row height change.

### 6.11 CSFD-11: Automatic save of a new small file while the view is open

1. Confirm that **Save sent files automatically** is on in **Settings > Agents**
   on the away device, and keep the mirrored agent panel open in Conversation
   view.

   Result: The mirrored panel shows its current transcript in Conversation view.

2. On the home workstation, create a synthetic 4 kB file and have the agent
   print its sent-file marker:

   ```sh
   head -c 4096 /dev/urandom > /home/demo/tide-pool/auto-small.pdf
   ```

   ```text
   [file] /home/demo/tide-pool/auto-small.pdf (4 kB)
   ```

   Result: Without a click, the row goes through `Waiting` and `Saving` (with
   **Cancel**) and reaches `Saved` with **Open** and **Show in folder**.

3. Examine `~/Downloads/Horizon/auto-small.pdf` on the away device.

   Result: `auto-small.pdf` exists with mode `0600` (no execute bit) and the
   exact bytes of the home file. Horizon did not open or run it.

### 6.12 CSFD-12: Older rows after a restart keep Download

1. Restart the away candidate while the home panel still shows the
   `auto-small.pdf` row from `CSFD-11`, and open the same mirrored panel in
   Conversation view.

   Result: The existing `auto-small.pdf` row stays Ready with **Download**, and
   no second copy is saved automatically in `~/Downloads/Horizon`.

### 6.13 CSFD-13: New file above 25 MiB keeps Download

1. On the home workstation, create a synthetic 30 MiB file and have the agent
   print its sent-file marker while the Conversation view is open on the away
   device:

   ```sh
   head -c 31457280 /dev/urandom > /home/demo/tide-pool/auto-large.bin
   ```

   ```text
   [file] /home/demo/tide-pool/auto-large.bin (30 MB)
   ```

   Result: The row stays Ready with **Download**, and no file is written to
   `~/Downloads/Horizon` without a click.

### 6.14 CSFD-14: File arriving while the panel shows Terminal view keeps Download

1. Switch the mirrored panel on the away device to Terminal view.

   Result: The panel displays the mirrored terminal instead of Conversation
   view.

2. On the home workstation, create a synthetic 4 kB file and have the agent
   print its sent-file marker:

   ```sh
   head -c 4096 /dev/urandom > /home/demo/tide-pool/hidden-arrival.txt
   ```

   ```text
   [file] /home/demo/tide-pool/hidden-arrival.txt (4 kB)
   ```

   Wait more than 3 seconds, then switch the mirrored panel back to Conversation
   view.

   Result: The `hidden-arrival.txt` row stays Ready with **Download**, and no
   file is saved automatically in `~/Downloads/Horizon`.

3. With the panel in Conversation view, pan the canvas on the away device
   until the mirrored panel is fully outside the window.

   Result: The panel is not visible.

4. On the home workstation, create a synthetic 4 kB file and have the agent
   print its sent-file marker:

   ```sh
   head -c 4096 /dev/urandom > /home/demo/tide-pool/offscreen-arrival.txt
   ```

   ```text
   [file] /home/demo/tide-pool/offscreen-arrival.txt (4 kB)
   ```

   Wait more than 3 seconds, then pan the canvas back until the panel is
   visible.

   Result: The `offscreen-arrival.txt` row stays Ready with **Download**, and
   no file is saved automatically in `~/Downloads/Horizon`.

### 6.15 CSFD-15: Setting off gives Download for a new file

1. Open **Settings > Agents** on the away device and turn **Save sent files
   automatically** off.

   Result: The switch moves to off and persists across a settings reload.

2. With the mirrored panel open in Conversation view, create a synthetic 4 kB
   file on the home workstation and have the agent print its sent-file marker:

   ```sh
   head -c 4096 /dev/urandom > /home/demo/tide-pool/setting-off.txt
   ```

   ```text
   [file] /home/demo/tide-pool/setting-off.txt (4 kB)
   ```

   Result: The `setting-off.txt` row stays Ready with **Download**, and no file
   is saved automatically.

3. Turn **Save sent files automatically** back on.

   Result: Existing rows stay Ready with **Download** (re-enabling baselines
   the current document).

### 6.16 CSFD-16: Failed automatic save leaves Download with no error text

1. With **Save sent files automatically** on and the mirrored panel open in
   Conversation view, create a synthetic 15 MiB file on the home workstation:

   ```sh
   head -c 15728640 /dev/urandom > /home/demo/tide-pool/auto-cut.bin
   ```

   Start a slow simulated link (for example `weak-cell` in **Settings >
   Developer > Simulate network** or via `sync_simulated_link`) so the transfer
   takes several seconds, and have the agent print:

   ```text
   [file] /home/demo/tide-pool/auto-cut.bin (15 MB)
   ```

   Result: The row starts saving automatically (`Waiting` / progress with
   **Cancel**).

2. While the automatic save is in progress, switch the simulated link to
   `blackout` (or stop the link so the transfer fails).

   Result: The row returns quietly to Ready with **Download**. No error text,
   no **Try again** button, and no notice appear, and no `.part` file remains
   in `~/Downloads/Horizon`.

3. Stop the simulated link so direct connectivity resumes.

   Result: The away device reconnects directly to the home.

## 7. Pass criteria

- Every task from `CSFD-01` through `CSFD-16` produces its stated result.
- With **Save sent files automatically** off, on older rows, on files above
  25 MiB, or when the Conversation view is not painted, no file is written
  before a click on **Download**.
- No file is opened or run without a click on **Open**.
- Every failed automatic save returns quietly to Ready with **Download** and no
  error text.
- No layout shift occurs across row states, long file names, or themes.

## 8. Cleanup

> **CAUTION:** DELETE ONLY THE SYNTHETIC TEST DIRECTORY `/home/demo/tide-pool`
> AND THE TEST `Downloads/Horizon` FILES CREATED BY THIS RUN. If you delete
> other files, you lose data.

1. Stop the home candidate and the away candidate.

   Result: Both processes exit cleanly.

2. Remove the synthetic test files from `/home/demo/tide-pool` and the test
   `Downloads/Horizon` folder.

   Result: No test files remain.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
