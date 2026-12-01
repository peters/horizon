---
procedure: session-pickup
feature: The Recent agent sessions window of the toolbar Menu
platforms: [linux, macOS]
cost: none
destructive: no
secrets: none
owner: peters
---

# Agent session pickup test procedure

## 1. Purpose

This procedure proves that **Recent agent sessions** in the toolbar Menu lists
local Claude Code, Codex and Pi conversations by folder, filters them, asks a
second time for live Claude conversations, and resumes a chosen conversation in
the workspace of its folder.

## 2. Applicability

- Candidate: a build that includes **Recent agent sessions** in the toolbar
  Menu.
- Platforms: Linux and macOS. The session stores of Claude Code, Codex and Pi
  use the same layout on both platforms.
- This procedure does not test: deletion of saved conversations, conversations
  of other agent programs, or remote workspaces.

## 3. Safety

> **CAUTION:** DO NOT USE YOUR OWN HOME DIRECTORY FOR THIS PROCEDURE. Use only
> the private home from step 5 so no step touches real agent conversations.

> **CAUTION:** USE ONLY SYNTHETIC CONTENT AND GENERIC REPOSITORY NAMES.
> Screenshots and recordings show the toolbar, the sidebar, the modal window and
> the panels.

## 4. Equipment and preconditions

- A frozen candidate and its SHA-256.
- An isolated desktop on Linux (`scripts/device-smoke/serve.py --native-view`)
  or a dedicated desktop session on macOS.
- Python 3 with the built-in `sqlite3` module.
- Small executable stand-ins for `claude`, `codex` and `pi` in the private home
  so the candidate finds each program on `PATH`.

## 5. Setup

1. Create a private home, two synthetic folders, executable stand-ins and four
   synthetic conversations:

   ```bash
   export PRIVATE_HOME=$(mktemp -d /tmp/horizon-pickup-XXXXXX)
   mkdir -p "$PRIVATE_HOME/bin" \
     "$PRIVATE_HOME/.claude/projects/-repo-alpha" \
     "$PRIVATE_HOME/.claude/sessions" \
     "$PRIVATE_HOME/.codex" \
     "$PRIVATE_HOME/.pi/agent/sessions/--repo-beta--" \
     "$PRIVATE_HOME/work/repo-alpha" \
     "$PRIVATE_HOME/work/repo-beta"
   for tool in claude codex pi; do
     printf '#!/bin/sh\nprintf "%s %%s\\n" "$*"\nexec cat\n' "$tool" > "$PRIVATE_HOME/bin/$tool"
     chmod 755 "$PRIVATE_HOME/bin/$tool"
   done
   python3 - "$PRIVATE_HOME" <<'EOF'
   import json, sqlite3, sys, time
   home = sys.argv[1]
   now_sec = int(time.time())
   alpha = f"{home}/work/repo-alpha"
   beta = f"{home}/work/repo-beta"

   def write_claude(folder, session_id, prompt):
       record = {"type": "user", "sessionId": session_id, "cwd": folder, "slug": "demo"}
       last = {"type": "last-prompt", "lastPrompt": prompt}
       path = f"{home}/.claude/projects/-repo-alpha/{session_id}.jsonl"
       with open(path, "w", encoding="utf-8") as handle:
           handle.write(json.dumps(record) + "\n" + json.dumps(last) + "\n")

   write_claude(alpha, "00000000-0000-0000-0000-000000000101", "Fix the build cache")
   write_claude(alpha, "00000000-0000-0000-0000-000000000102", "Write the retry test")

   db = sqlite3.connect(f"{home}/.codex/state_5.sqlite")
   db.execute(
       "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, source TEXT NOT NULL,"
       " title TEXT, cwd TEXT, updated_at INTEGER, archived INTEGER NOT NULL DEFAULT 0)"
   )
   db.execute(
       "INSERT INTO threads VALUES (?, '', 'cli', ?, ?, ?, 0)",
       ("00000000-0000-0000-0000-000000000103", "Refactor auth module", beta, now_sec),
   )
   db.commit()
   db.close()

   pi_path = f"{home}/.pi/agent/sessions/--repo-beta--/2026-01-02T00-00-00-000Z_00000000-0000-0000-0000-000000000104.jsonl"
   with open(pi_path, "w", encoding="utf-8") as handle:
       handle.write(json.dumps({"type": "session", "id": "00000000-0000-0000-0000-000000000104", "cwd": beta}) + "\n")
       handle.write(json.dumps({"type": "message", "message": {"role": "user", "content": [{"type": "text", "text": "Audit layout spacing"}]}}) + "\n")
   EOF
   ```

   Result: The private home holds two Claude conversations in `repo-alpha`, one
   Codex conversation in `repo-beta`, and one Pi conversation in `repo-beta`.

2. Start the candidate on the isolated desktop with `HOME="$PRIVATE_HOME"` and
   `PATH="$PRIVATE_HOME/bin:$PATH"`.

   Result: The candidate window opens on the isolated desktop with an empty
   board.

## 6. Tasks

Give each result to the report with the task ID.

### 6.1 P1 — Open Recent agent sessions and resume one row

1. Click **Menu** in the toolbar, then click **Recent agent sessions**.

   Result: The **Recent agent sessions** modal window opens over a backdrop. It
   shows `4 sessions in 2 folders · Newest first`, the folder groups
   `repo-alpha` and `repo-beta`, and **Open all (2)** on each folder header.

2. Click **Open** on `Refactor auth module`.

   Result: The modal window closes. Horizon creates the workspace `repo-beta`
   and opens one Codex panel that resumes `00000000-0000-0000-0000-000000000103`
   in `repo-beta`.

### 6.2 P2 — Filter conversations in the window

1. Open **Menu** and click **Recent agent sessions**.

   Result: The window shows `3 sessions in 2 folders · Newest first` because one
   conversation is now open in a panel.

2. Click the filter field and type `pi spacing`.

   Result: Only `Audit layout spacing` under `repo-beta` stays visible, and
   **Open all** hides while the filter is active.

3. Replace the filter text with `no-such-conversation`.

   Result: The window shows `No conversation matches this filter.`.

4. Clear the filter field and press Escape.

   Result: All three remaining rows show again, and Escape closes the window.

### 6.3 P3 — Live-session second confirmation and Open all

1. Write a live Claude registry entry that names the shell PID for conversation
   `00000000-0000-0000-0000-000000000101`:

   ```bash
   pid=$$
   printf '{"pid": %s, "sessionId": "00000000-0000-0000-0000-000000000101"}' "$pid" \
     > "$PRIVATE_HOME/.claude/sessions/$pid.json"
   ```

   Result: The registry file exists in `$PRIVATE_HOME/.claude/sessions/`.

2. Open **Menu** and click **Recent agent sessions**.

   Result: `Fix the build cache` shows `open in another program`.

3. Click **Open** on `Fix the build cache`.

   Result: No panel opens. A red notice says that Claude has this conversation
   open now, and the button changes to **Open anyway**.

4. Click **Open anyway** on `Fix the build cache`.

   Result: Horizon creates the workspace `repo-alpha`, opens the Claude panel
   for `00000000-0000-0000-0000-000000000101`, and closes the window.

### 6.4 P4 — Missing folder state

> **CAUTION:** DELETE ONLY `$PRIVATE_HOME/work/repo-beta`. Do not delete any
> folder outside `$PRIVATE_HOME`.

1. Close the open panel in `repo-beta`, then remove `$PRIVATE_HOME/work/repo-beta`:

   ```bash
   rm -rf "$PRIVATE_HOME/work/repo-beta"
   ```

   Result: The folder `repo-beta` no longer exists in `$PRIVATE_HOME/work`.

2. Open **Menu** and click **Recent agent sessions**.

   Result: Each row under `repo-beta` shows `folder is gone`, and a click on its
   **Open** button starts no panel.

3. Recreate `$PRIVATE_HOME/work/repo-beta`:

   ```bash
   mkdir -p "$PRIVATE_HOME/work/repo-beta"
   ```

   Result: The folder `repo-beta` exists again.

### 6.5 P5 — Every conversation open in a panel

1. Open **Menu**, click **Recent agent sessions**, and open each remaining row.

   Result: Every synthetic conversation has an open panel on the board.

2. Open **Menu** and click **Recent agent sessions**.

   Result: The window shows no row and says `Every conversation of this computer
   is open in a panel.`.

3. Close one agent panel, then open **Menu** and click **Recent agent sessions**.

   Result: That conversation appears in the list again.

## 7. Pass criteria

- P1 opens **Recent agent sessions** from **Menu**, shows folder groups and
  resumes a chosen conversation in a workspace named after its folder.
- P2 filters rows by title and program, shows the empty-filter message when none
  match, and closes on Escape.
- P3 marks a live Claude conversation `open in another program`, blocks the
  first press, and opens it on **Open anyway**.
- P4 marks rows of a removed directory `folder is gone` and starts no panel.
- P5 reports when every conversation is open in a panel and restores a row after
  its panel closes.

## 8. Cleanup

> **CAUTION:** DELETE ONLY `$PRIVATE_HOME`. Do not delete any other directory.

1. Close the candidate window and stop the isolated desktop fixture.

   Result: The candidate process and fixture processes stop.

2. Remove the private home:

   ```bash
   rm -rf "$PRIVATE_HOME"
   ```

   Result: The synthetic stores are gone, and your own home directory was not
   changed.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
