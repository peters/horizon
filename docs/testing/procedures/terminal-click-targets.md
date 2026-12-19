---
procedure: terminal-click-targets
feature: Terminal click targets (open gate, relative paths, hover underline)
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Terminal click targets test procedure

## 1. Purpose

This procedure checks that Horizon underlines hovered terminal click targets, opens safe web URLs and plain local files, reveals executable files without running them, and refuses unsupported URI schemes and missing paths.

## 2. Applicability

- Candidate: builds that change `crates/horizon-terminal/src/links.rs`, `crates/horizon-ui/src/terminal_widget/open_gate.rs`, `crates/horizon-ui/src/terminal_widget/open_target.rs` or `crates/horizon-ui/src/terminal_widget/link_hover.rs`.
- Platforms: Linux desktop builds.
- This procedure does not test: the macOS `open -R` command, or the download of a home file from a synced mirror.

## 3. Equipment and preconditions

- One candidate executable built from the commit under test.
- One isolated desktop fixture with a private home. Do not use the desktop of the developer.

## 4. Setup

1. Make the fixture folder, a fake `xdg-open` that records its arguments, the test files and the board file:

   ```bash
   FIXTURE=$(mktemp -d)
   mkdir -p "$FIXTURE/bin" "$FIXTURE/work" "$FIXTURE/home"
   cat > "$FIXTURE/bin/xdg-open" <<'EOF'
   #!/bin/sh
   printf '%s\n' "$*" >> "$FIXTURE_LOG"
   EOF
   chmod +x "$FIXTURE/bin/xdg-open"
   printf 'plain\n' > "$FIXTURE/work/plain.txt"
   printf '#!/bin/sh\necho SHOULD_NOT_RUN > "$(dirname "$0")/ran"\n' > "$FIXTURE/work/run.sh"
   chmod +x "$FIXTURE/work/run.sh"
   cat > "$FIXTURE/targets.sh" <<'EOF'
   printf 'https://example.com/demo\n'
   printf '\033]8;;https://example.com/osc8\007OSC8_HTTPS\033]8;;\007\n'
   printf '%s/plain.txt:1\n' "$PWD"
   printf 'plain.txt:1: a note\n'
   printf 'missing.txt\n'
   printf '\033]8;;mailto:test@example.com\007OSC8_MAILTO\033]8;;\007\n'
   printf './run.sh\n'
   EOF
   cat > "$FIXTURE/board.yaml" <<YAML
   version: 19
   workspaces:
     - name: Demo
       cwd: $FIXTURE/work
       terminals:
         - name: Shell
           command: /bin/bash
           args: ['--noprofile', '--norc']
           size: [900, 560]
   YAML
   ```

   Result: `$FIXTURE/bin/xdg-open`, `$FIXTURE/work/plain.txt`, the executable file `$FIXTURE/work/run.sh`, `$FIXTURE/targets.sh` and `$FIXTURE/board.yaml` exist.

2. Start the candidate on the isolated desktop, with the private home and with the fake `xdg-open` first on `PATH`:

   ```bash
   PATH="$FIXTURE/bin:$PATH" FIXTURE_LOG="$FIXTURE/open.log" HOME="$FIXTURE/home" \
     horizon --config "$FIXTURE/board.yaml" --ephemeral
   ```

   Result: The candidate window shows one shell panel. The command `pwd` in the panel prints `$FIXTURE/work`.

   NOTE: Horizon imports the board file into a settings store beside it and keeps the file as `board.yaml.imported-<time>`.

3. In the shell panel, print the test targets:

   ```bash
   clear; sh ../targets.sh
   ```

   Result: The panel shows seven target lines: a web address, the text `OSC8_HTTPS`, the absolute path of `plain.txt` with `:1`, `plain.txt:1: a note`, `missing.txt`, the text `OSC8_MAILTO` and `./run.sh`.

## 5. Tasks

### 5.1 TCT-HOVER: Hover underline with and without Ctrl

1. Move the pointer over `OSC8_HTTPS` without a modifier key.

   Result: The pointer changes to a hand cursor and a 1 px underline appears under `OSC8_HTTPS`.

2. Move the pointer over `https://example.com/demo` without a modifier key.

   Result: The pointer stays normal and no hover underline appears.

3. Hold `Ctrl` and move the pointer over `https://example.com/demo`, then over `plain.txt` in the line `plain.txt:1: a note`.

   Result: The pointer changes to a hand cursor each time. A 1 px underline appears under `https://example.com/demo`, then under `plain.txt` only (not under `:1:`).

4. Release `Ctrl` and move the pointer over `OSC8_MAILTO`.

   Result: The pointer stays normal and no hover underline appears, because a click on this target does nothing.

### 5.2 TCT-OPEN: Click gate and fake opener log

1. Click `OSC8_HTTPS` without a modifier key.

   Result: `$FIXTURE/open.log` records `https://example.com/osc8`.

2. Hold `Ctrl` and click `https://example.com/demo`.

   Result: `$FIXTURE/open.log` records `https://example.com/demo`.

3. Hold `Ctrl` and click the absolute `plain.txt` path, then click the relative `plain.txt` path.

   Result: `$FIXTURE/open.log` records the canonical path of `$FIXTURE/work/plain.txt` twice.

4. Hold `Ctrl` and click `missing.txt`.

   Result: No new line appears in `$FIXTURE/open.log`.

5. Click `OSC8_MAILTO` without a modifier key.

   Result: No new line appears in `$FIXTURE/open.log`.

6. Hold `Ctrl` and click `./run.sh`.

   Result: `$FIXTURE/open.log` records the canonical path of `$FIXTURE/work` (the parent folder). The file `$FIXTURE/work/ran` does not exist.

## 6. Pass criteria

- Every step in tasks `TCT-HOVER` and `TCT-OPEN` matches its `Result:` line.
- `$FIXTURE/open.log` contains exactly five lines: the two `https://` URLs, two canonical paths to `plain.txt`, and one canonical path to `$FIXTURE/work`.

## 7. Cleanup

> **CAUTION:** REMOVE ONLY THE FIXTURE FOLDER THAT YOU MADE FOR THIS RUN. `rm -rf` deletes every file in that folder and nothing can restore it.

1. Close the Horizon window and delete the fixture folder:

   ```bash
   [ -n "$FIXTURE" ] && rm -rf "$FIXTURE"
   ```

   Result: The temporary fixture directory is removed.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with [the report template](../reports/TEMPLATE.md). If not, put the results in the pull request. Keep private evidence out of the repository.
