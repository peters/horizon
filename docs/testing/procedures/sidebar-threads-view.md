---
procedure: sidebar-threads-view
feature: Sidebar Workspaces and Threads views
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sidebar Threads view test procedure

## 1. Purpose

This procedure proves that the sidebar switches cleanly between the Workspaces view and the Threads view. It also proves group sequence, Git branch and pull-request facts, pinned and resolved thread marks, live external Claude sessions, panel focus, session resume, frame cache behavior, and restart persistence.

## 2. Applicability

- Candidate: any source build or release build that includes `sidebar/threads.rs`.
- Platforms: Linux (isolated desktop) and macOS (dedicated desktop session).
- This procedure does not test: claude.ai remote web projects.

## 3. Safety

> **CAUTION:** DELETE ONLY THE STATE PATH THAT THIS RUN CREATED. If you delete another path, you can lose saved sessions or settings.

## 4. Equipment and preconditions

- A frozen candidate with a recorded SHA-256 hash.
- On Linux, `Xvfb`, `openbox`, `x11vnc`, `bwrap`, `dbus-daemon`, and Python 3.
- Synthetic agent scripts for Claude, Codex, and Pi inside a task-owned state path.
- At least five synthetic Claude or Codex session transcripts in the private home.

## 5. Setup

1. Freeze the candidate into a task-owned directory and record its SHA-256 hash.

   Result: `SHA256SUMS` holds one line for the frozen candidate.

2. Create synthetic Git workspace folders `horizon`, `localci`, and `docs-site` inside a new state path with checked-out branches (`main`, `feat/minimap-attention`, `docs/ste-install`).

   Result: All three Git folders exist on disk with valid `.git/HEAD` branch references.

3. Seed five synthetic session transcripts from the last 14 days into the private home, and include a `pr-link` record (`PR #142`) on the session used for **READY FOR REVIEW**.

   Result: Five ready sessions exist in `.claude/projects` and `.codex` of the private home, and one open session carries `PR #142`.

4. Start the fixture with `--saved-session`, `--reuse-state`, and `--panels` for Claude, Codex, and Pi panels.

   Result: The candidate window opens on the isolated desktop in the **Workspaces** view.

5. Compare `/proc/<pid>/exe` of the candidate process with `SHA256SUMS`.

   Result: The executable path and SHA-256 hash match the frozen candidate.

## 6. Tasks

### 6.1 STV-BASE — Workspaces view baseline and frame cost

1. Examine the top of the 210-point sidebar in the **Workspaces** view.

   Result: The view switch selects **Workspaces**, and **WORKSPACES** shows the workspace count beside **+** and **Fit**.

2. Examine each workspace row and its open panel rows.

   Result: Workspace tiles, attention words, panel tree lines, and the **MACHINES** group match the design guidelines.

3. Move the pointer across the sidebar for five seconds and examine the frame rate counter.

   Result: The candidate window stays responsive and builds no new thread list while in **Workspaces**.

### 6.2 STV-GROUPS — Threads view groups, counts, and live transitions

1. Click **Threads** in the top view switch of the sidebar.

   Result: **Threads** shows the selected fill and outline, and the caption changes to **THREADS** with the visible row count.

2. Examine the sequence of group captions and status dots from top to bottom.

   Result: Non-empty groups appear in the sequence **NEEDS YOU**, **READY FOR REVIEW**, **WORKING**, **IDLE**, and **NOT OPEN**.

3. Examine the **NEEDS YOU**, **READY FOR REVIEW**, **WORKING**, **IDLE**, and **NOT OPEN** thread rows.

   Result: **NEEDS YOU** shows **Permission** or **Question** in yellow, **READY FOR REVIEW** shows **PR #142** when a pull request is known (or the branch name otherwise), **WORKING** and **IDLE** show the folder's Git branch, and **NOT OPEN** shows three dashed tiles plus **2 more in the last 14 days**.

4. Change `.git/HEAD` in a **WORKING** or **READY FOR REVIEW** folder to `refs/heads/main`.

   Result: Within one worker poll, the row updates its branch to `main` and hides any pull request recorded on the previous branch.

5. Send a work-ledger event that moves a **WORKING** panel to `Done` while another panel has focus.

   Result: Without a restart, that thread row moves into **READY FOR REVIEW** and group counts update at once.

6. Move the pointer across the **Threads** view without a state change.

   Result: The sidebar paints from the cached thread list and starts no file read on the UI thread.

### 6.3 STV-ACTIONS — Panel focus, N more expansion, and Resume

1. Pan the board away from the panel in **READY FOR REVIEW**, then click its thread row.

   Result: Horizon focuses that panel, moves the board to show it, and moves the seen row to **IDLE**.

2. Click **2 more in the last 14 days** below the **NOT OPEN** group.

   Result: **NOT OPEN** expands to show all five closed sessions, and the **THREADS** count increases by two.

3. Click **Resume** on a thread row in **NOT OPEN** for `docs-site`.

   Result: Horizon focuses the `docs-site` workspace, opens a panel bound to that session ID, and removes the row from **NOT OPEN**.

4. Hover over an open thread row and click its **Pin thread** control (or right-click the row and click **Pin thread**).

   Result: The **PINNED** group appears at the top of the **Threads** view before **NEEDS YOU** and keeps the row's state dot and structured fact.

5. Hover over another thread row and click its **Mark as resolved** control (or right-click the row and click **Mark as resolved**).

   Result: The **RESOLVED** group caption appears at the bottom of the **Threads** view in its closed state (`>`), shows the resolved count, and hides the resolved row.

6. Click the **RESOLVED** group caption.

   Result: **RESOLVED** expands (`v`), shows the resolved thread row, and updates the **THREADS** count.

### 6.4 STV-EDGE — Empty groups and absent presets

1. Mark or look at every panel in **READY FOR REVIEW** so zero unread completed turns remain.

   Result: The **READY FOR REVIEW** group caption disappears and shows no zero count.

2. In an isolated run with no Claude preset in **Settings**, click **Resume** on a Claude row in **NOT OPEN**.

   Result: No panel opens, and the sidebar shows a red notice that points to **Settings**, **Presets**.

3. Start a helper process outside Horizon. Immediately write `<private_home>/.claude/sessions/<helper_pid>.json` with `pid`, a canonical `sessionId`, `cwd`, `name`, `status` (`"working"` or `"permission"`), and `startedAt` set to the helper process start time in Unix milliseconds (within 5 seconds before and 120 seconds after the operating-system process start time; on Linux, if you include `procStart`, set it to the start ticks in `/proc/<helper_pid>/stat`).

   Result: Within one worker poll, the external Claude session appears in its matching state group with its registry `name`, `Outside` fact, and outlined tile, and clicking the row opens no duplicate panel.

4. Start a second helper process outside Horizon and write `<private_home>/.claude/sessions/<second_pid>.json` without `startedAt`, then update `<second_pid>.json` with a stale `startedAt` set 10 minutes before the helper process started.

   Result: No live external row appears for `<second_pid>.json` in either state.

5. Stop both helper processes and remove `<helper_pid>.json` and `<second_pid>.json`.

   Result: Within one worker poll, the valid external row leaves the live state group.

### 6.5 STV-PERSIST — Selected view and thread marks across a restart

1. Leave **Threads** selected with one pinned thread and one resolved thread, then close the candidate window cleanly.

   Result: The candidate exits, `settings.sqlite` stores `sidebar_view: threads`, and the saved session runtime state stores `thread_marks`.

2. Start the fixture again with the same state path, `--saved-session`, and `--reuse-state`.

   Result: The candidate window opens directly in the **Threads** view, keeps the pinned thread in **PINNED**, and keeps the resolved thread in **RESOLVED** (closed by default until clicked).

3. Click **Workspaces** in the view switch.

   Result: The sidebar returns to the **Workspaces** view and queues the updated choice to `settings.sqlite`.

## 7. Pass criteria

- The **Workspaces** view keeps identical rows, colors, and controls.
- The **Threads** view shows non-empty groups in the exact sequence (**PINNED**, **NEEDS YOU**, **READY FOR REVIEW**, **WORKING**, **IDLE**, **NOT OPEN**, **RESOLVED**) with exact counts.
- Open thread rows show the folder's Git branch on **WORKING** and **IDLE**, and show `PR #<n>` (falling back to the branch) on **READY FOR REVIEW** only while on that pull request's branch.
- Pinning moves a thread to **PINNED** at the top, and resolving moves a thread to **RESOLVED** at the bottom (closed by default).
- Live Claude sessions running outside Horizon show their registry `name` and state group without spawning a duplicate panel on click.
- Attention transitions move thread rows between groups without a restart.
- A click on an open thread row focuses its panel and moves the board to it.
- **Resume** opens a closed session in the workspace of its folder.
- The selected sidebar view and pinned/resolved thread marks stay after a restart.

## 8. Cleanup

> **CAUTION:** DELETE ONLY THE STATE PATH AND FROZEN CANDIDATE DIRECTORY FROM THIS RUN. Do not touch `~/.horizon` on the workstation.

1. Stop the fixture if it still runs.

   Result: No child process of the fixture remains in the process list.

2. Delete the task-owned state path and the frozen candidate directory.

   Result: Both temporary directories are removed from disk.

## 9. Record of results

Put the candidate commit, SHA-256 hash, task results, and GIF recording in the pull request body. Keep private paths and host details out of the repository.
