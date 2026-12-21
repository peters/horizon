---
procedure: terminal-picture-preview
feature: Local terminal picture preview
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Local terminal picture preview test procedure

## 1. Purpose

This procedure proves that Ctrl+click (Cmd+click on macOS) on a picture path in
a local terminal panel opens the in-app preview window. The path can be
absolute or relative to the current folder of the shell. It also proves that
missing files, oversized files, non-picture paths and mirrored panels keep the
required behavior.

## 2. Applicability

- Candidate: a Horizon build that includes local terminal picture preview.
- Platforms: Linux and macOS. On macOS, use Cmd where a step says Ctrl.
- This procedure does not test: mirrored panel file fetch
  ([the mirrored panel file open procedure](sync-mirror-file-open.md) tests
  that), inline terminal graphics protocols or PDF preview in a local panel.

## 3. Equipment and preconditions

- A candidate `horizon` executable at `$CANDIDATE`.
- An isolated desktop or local desktop display.
- `python3` to create synthetic test files.
- A stand-in desktop opener so the test starts no external viewer.

## 4. Setup

1. Create a temporary folder, a stand-in desktop opener and synthetic test
   files.

   ```sh
   export T="$(mktemp -d)"
   mkdir -p "$T/bin"
   python3 - "$T/sample.png" <<'PY'
   import struct, sys, zlib
   w, h = 64, 32
   rows = b"".join(b"\0" + bytes((40, 120, 200)) * w for _ in range(h))
   chunk = lambda k, d: struct.pack(">I", len(d)) + k + d + struct.pack(">I", zlib.crc32(k + d))
   ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
   data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(rows, 1)) + chunk(b"IEND", b"")
   open(sys.argv[1], "wb").write(data)
   PY
   printf 'plain text\n' > "$T/notes.txt"
   truncate -s 25M "$T/huge.png"
   printf '#!/bin/sh\nprintf "%%s\\n" "$1" >> "%s/opened.log"\n' "$T" > "$T/bin/xdg-open"
   cp "$T/bin/xdg-open" "$T/bin/open"
   chmod +x "$T/bin/xdg-open" "$T/bin/open"
   ```

   Result: `$T` holds `sample.png`, `notes.txt`, `huge.png` and the stand-in
   opener in `$T/bin`.

2. Start the candidate with `$T/bin` first in `PATH` and open one local Shell
   panel.

   ```sh
   PATH="$T/bin:$PATH" "$CANDIDATE" --ephemeral &
   ```

   Result: The candidate window opens with a local Shell panel.

3. Print the test paths in the Shell panel.

   ```sh
   printf '%s\n' "$T/sample.png" "$T/missing.png" "$T/huge.png" "$T/notes.txt"
   ```

   Result: The Shell panel shows four absolute paths on separate lines.

## 5. Tasks

### 5.1 TPP-01 Baseline and picture preview

1. Move the pointer over `$T/sample.png` without Ctrl and click once.

   Result: No preview window opens. `$T/opened.log` does not exist.

2. Hold Ctrl and move the pointer over `$T/sample.png`.

   Result: The pointer changes to a hand cursor.

3. Hold Ctrl and click `$T/sample.png`.

   Result: The preview window opens and shows the blue picture. The header
   shows `PNG`, `sample.png` and `PNG picture · 64 × 32`. The buttons are
   **Open in the image viewer** and **Copy path**. No home wording or
   **Save to Downloads** button appears. `$T/opened.log` does not exist.

### 5.2 TPP-02 Close with Esc

1. Push Esc while the preview window is open.

   Result: The preview window closes and the board accepts input again.

### 5.3 TPP-03 Missing file

1. Hold Ctrl and click `$T/missing.png`.

   Result: The preview window opens with the heading
   `Horizon could not show this picture` and a message that Horizon could not
   find `missing.png`. No home wording appears. `$T/opened.log` does not exist.

2. Push Esc to close the preview window.

   Result: The preview window closes.

### 5.4 TPP-04 Oversized file

1. Hold Ctrl and click `$T/huge.png`.

   Result: The preview window opens with the heading
   `Horizon could not show this picture` and a message that `huge.png` is
   larger than the preview limit. `$T/opened.log` does not exist.

2. Push Esc to close the preview window.

   Result: The preview window closes.

### 5.5 TPP-05 Non-picture path

1. Hold Ctrl and click `$T/notes.txt`.

   Result: No preview window opens. `$T/opened.log` contains `$T/notes.txt`.

### 5.6 TPP-07 Relative picture path

1. In the Shell panel, make a subfolder, go into it and print three relative
   paths.

   ```sh
   mkdir -p "$T/sub" && cd "$T/sub" && cp ../sample.png shot.png && printf '%s\n' shot.png ./shot.png ../sample.png
   ```

   Result: The Shell panel shows `shot.png`, `./shot.png` and `../sample.png`
   on separate lines.

2. Hold Ctrl and click `shot.png`.

   Result: The preview window opens and shows the blue picture. The header
   shows `shot.png` and the absolute path `$T/sub/shot.png`.
   `$T/opened.log` does not exist.

3. Push Esc. Hold Ctrl and click `./shot.png`.

   Result: The preview window opens with the same picture and the same
   absolute path `$T/sub/shot.png`.

4. Push Esc. Hold Ctrl and click `../sample.png`.

   Result: The preview window opens with the blue picture. The header shows
   `sample.png` and the absolute path `$T/sample.png`, without `..`.
   `$T/opened.log` does not exist.

5. Push Esc. Run `cd "$T"` and then `printf 'sub/shot.png\n'`. Hold Ctrl and
   click `sub/shot.png`.

   Result: The preview window opens with the absolute path `$T/sub/shot.png`.
   This proves that Horizon uses the current folder of the shell, not the
   folder where the panel started.

6. Push Esc to close the preview window.

   Result: The preview window closes.

### 5.7 TPP-06 Mirrored panel unchanged

1. Follow task `FOPEN-01` in
   [the mirrored panel file open procedure](sync-mirror-file-open.md).

   Result: Clicking a picture path in a mirrored panel still fetches the file
   from the home and shows **Save to Downloads** and **Copy the home path**.

## 6. Pass criteria

- Tasks `TPP-01` to `TPP-07` give the expected results.
- `cargo nextest run -p horizon-ui -- local_picture_click local_picture_target local_terminal_picture_click`
  passes.

## 7. Cleanup

1. Close the candidate window.

   Result: The candidate exits.

2. Remove the temporary folder.

   ```sh
   rm -rf "$T"
   ```

   Result: `$T` no longer exists.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
