---
procedure: session-helpers
feature: Session helpers in the Details drawer
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: horizon
---

# Session helpers test procedure

This feature was removed on 29 December 2026. The procedure is a historical document.

## 1. Purpose

This procedure proves that the **Details** drawer shows the **Helpers** part
for sessions with subagents, displays active names, ages, ended counts, and
compact token totals, and hides the part when a session has no helpers or uses
an unsupported agent kind.

## 2. Applicability

- Candidate: desktop source build or release build of Horizon on Linux and
  macOS.
- Platforms: Linux and macOS.
- This procedure does not test: mirrored panels on an away device.

## 3. Equipment and preconditions

- Frozen candidate on Linux or macOS.
- Clean private home directory for an ephemeral run.
- Isolated desktop on Linux (`Xvfb`, `openbox`, `xdotool`, and `import`) or a
  dedicated macOS test desktop.

## 4. Setup

1. Create a synthetic Claude Code session file at
   `<private home>/.claude/projects/example-board/sess-demo.jsonl`.

   Result: The parent transcript file exists.

2. Create `<private home>/.claude/projects/example-board/sess-demo/subagents/`
   with two recent open helper files, one open helper file older than 60
   minutes, and 18 ended helper files with 1,234,000 total tokens.

   Result: The helper files and metadata files exist in the private home.

3. Start the candidate with the private home and `--ephemeral`.

   Result: The candidate window opens on an empty board.

## 5. Tasks

### 5.1 `SHP-01` - Active, unknown, and ended helpers in dark and light themes

1. Open a Claude Code panel bound to `sess-demo` at 600 px width in dark
   theme.

   Result: The panel opens and the attention worker scans the helper folder.

2. Click **Details** in the panel head.

   Result: The drawer opens directly below the head without changing the body
   size. It shows a **Helpers** part with `2 run now`, `1 unknown`, `18 ended
   (1.2M)`, each active helper name, the elapsed age, and `no sign for` on the
   old open helper.

3. Switch the appearance theme to **Light**.

   Result: The **Helpers** label and lines stay readable with full contrast.

### 5.2 `SHP-02` - Narrow panel wrapping

1. Resize the panel to 330 px width while the **Details** drawer stays open.

   Result: The **Helpers** lines wrap inside the drawer padding and do not
   overlap adjacent pairs or exit the panel border.

### 5.3 `SHP-03` - Session with no helpers and unsupported agent kind

1. Open a second Claude Code panel whose session has no `subagents/` folder
   and click **Details**.

   Result: The drawer shows no **Helpers** part and no zero count.

2. Open an Antigravity (`Agy`) panel and click **Details**.

   Result: The drawer shows no **Helpers** part and no zero count.

### 5.4 `SHP-04` - Helper restart after an answer

1. Append a new `user` JSONL line to one ended helper file of `sess-demo` and
   wait 2 seconds.

   Result: The **Helpers** part updates to `3 run now` and `17 ended`, and
   lists the restarted helper name.

## 6. Pass criteria

- Tasks `SHP-01` through `SHP-04` match each `Result:` line.
- No helper text other than the sanitized helper name appears in the drawer.
- No new file writes appear on disk for helper state.

## 7. Cleanup

1. Close the candidate window and remove the temporary private home directory.

   Result: No candidate process or temporary state directory remains.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../../../testing/reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
