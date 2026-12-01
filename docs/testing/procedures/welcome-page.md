---
procedure: welcome-page
feature: Empty-board Welcome start page, four action tiles, keyboard focus, and Pick up where you left off rows
platforms: [linux, macOS]
cost: none
destructive: no
secrets: none
owner: peters
---

# Welcome start page test procedure

## 1. Purpose

This procedure proves that an empty Horizon board shows the four-tile Welcome
start page (**What do you want to do?**), supports keyboard focus and activation
with `Tab` and `Enter` or `Space`, lists recent local agent conversations under
**Pick up where you left off** with **Show all**, and starts the selected workflow
when a tile is pressed.

## 2. Applicability

- Candidate: a build that includes `crates/horizon-ui/src/app/welcome.rs`.
- Platforms: Linux and macOS.
- This procedure does not test: remote SSH connections after Remote Hosts opens,
  or full session deletion flows.

## 3. Safety

> **CAUTION:** DO NOT USE YOUR OWN HOME DIRECTORY FOR THIS PROCEDURE. Use only
> the private home from step 5 so no step reads or modifies real agent
> conversations or settings.

> **CAUTION:** USE ONLY SYNTHETIC CONTENT AND GENERIC REPOSITORY NAMES.
> Screenshots and recordings show the toolbar, the sidebar, the start page and
> the panels.

## 4. Equipment and preconditions

- A frozen candidate and its SHA-256.
- An isolated desktop on Linux (`Xvfb` + `openbox` or
  `scripts/device-smoke/serve.py --native-view`) or a dedicated desktop session
  on macOS.
- Python 3 with the built-in `sqlite3` module.
- Small executable stand-ins for `claude` and `codex` in the private home so
  `PATH` lookup finds an agent program without calling external services.

## 5. Setup

1. Create a private home, two synthetic project folders, executable stand-ins
   and two synthetic conversations:

   ```bash
   SMOKE_ROOT="$(mktemp -d /tmp/horizon-welcome-smoke.XXXXXX)"
   PRIVATE_HOME="$SMOKE_ROOT/home"
   mkdir -p "$PRIVATE_HOME/bin" \
     "$PRIVATE_HOME/.claude/projects/-projects-api-gateway" \
     "$PRIVATE_HOME/.codex" \
     "$PRIVATE_HOME/projects/api-gateway" \
     "$PRIVATE_HOME/projects/web-dashboard"

   for tool in claude codex; do
     cat > "$PRIVATE_HOME/bin/$tool" <<EOF
   #!/bin/sh
   printf 'Started %s (%s) in %s\n' "$tool" "$*" "$PWD"
   exec sleep 3600
   EOF
     chmod 755 "$PRIVATE_HOME/bin/$tool"
   done

   python3 - "$PRIVATE_HOME" <<'PY'
   import json, os, sqlite3, sys, time
   home = sys.argv[1]
   now_s = int(time.time())
   api_dir = f"{home}/projects/api-gateway"
   web_dir = f"{home}/projects/web-dashboard"

   sid1 = "11111111-1111-4111-8111-111111111111"
   p1 = f"{home}/.claude/projects/-projects-api-gateway/{sid1}.jsonl"
   with open(p1, "w") as fh:
       fh.write(json.dumps({"type": "user", "sessionId": sid1, "cwd": api_dir}) + "\n")
       fh.write(json.dumps({"type": "last-prompt", "lastPrompt": "Add retry backoff to upload worker"}) + "\n")

   conn = sqlite3.connect(f"{home}/.codex/state_5.sqlite")
   conn.execute("""
       CREATE TABLE threads (
           id TEXT PRIMARY KEY,
           rollout_path TEXT NOT NULL DEFAULT '',
           created_at INTEGER NOT NULL,
           updated_at INTEGER NOT NULL,
           source TEXT NOT NULL DEFAULT 'cli',
           cwd TEXT NOT NULL,
           title TEXT NOT NULL,
           archived INTEGER NOT NULL DEFAULT 0
       )
   """)
   conn.execute(
       "INSERT INTO threads (id, created_at, updated_at, cwd, title) VALUES (?, ?, ?, ?, ?)",
       ("22222222-2222-4222-8222-222222222222", now_s - 900, now_s - 600, web_dir, "Refactor auth session middleware"),
   )
   conn.commit()
   conn.close()
   PY
   ```

   Result: `$PRIVATE_HOME` contains synthetic Claude Code and Codex transcripts
   plus executable stand-ins in `$PRIVATE_HOME/bin`.

2. Start the frozen candidate in ephemeral mode against `$PRIVATE_HOME`:

   ```bash
   HOME="$PRIVATE_HOME" PATH="$PRIVATE_HOME/bin:$PATH" <candidate> --ephemeral
   ```

   Result: Horizon opens an empty board (`WORKSPACES 0`) at `1400x900` or larger
   and shows the Welcome start page.

3. Check the SHA-256 of the running process executable (`/proc/<pid>/exe` on
   Linux) against `SHA256SUMS`.

   Result: Both digests match.

## 6. Procedure

Give each result to the report with the task ID.

1. **W1 — Four tiles, pickup section and shortcut row.** Inspect the empty
   canvas.

   Result: The page shows:
   - Heading **What do you want to do?** and its lead sentence.
   - Four equal-height tiles in one row on a wide window:
     1. **Run agents side by side** (**Start with one agent**)
     2. **Open a project folder** (**Choose a folder**)
     3. **Connect another machine** (**Open Remote Hosts**)
     4. **A browser that stays signed in** (**Open a browser**)
   - Section **Pick up where you left off** (`2 folders`) with **Show all** and
     one newest row for `web-dashboard` and `api-gateway`.
   - Shortcut row **You know Horizon already?** naming **New terminal**,
     **Quick Nav** and **Remote Hosts**.

2. **W2 — Keyboard focus ring and activation.** Press `Tab` three times, then
   press `Space`, then press `Escape`.

   Result: Each `Tab` moves a visible focus ring across the tiles (**Run agents
   side by side**, **Open a project folder**, **Connect another machine**).
   `Space` opens **Remote Hosts**. `Escape` closes **Remote Hosts** and returns
   to the Welcome start page.

3. **W3 — Show all opens Recent agent sessions.** Click **Show all** on the
   **Pick up where you left off** header, then press `Escape`.

   Result: The **Recent agent sessions** modal window opens with both folders
   listed. `Escape` closes the modal window.

4. **W4 — Starting a tile leaves the empty-board start page.** Click **Open a
   project folder** (**Choose a folder**) and select `projects/web-dashboard`
   (or click **Run agents side by side** and select `projects/api-gateway`).

   Result: Horizon creates the workspace on the board, opens the panel inside
   it, and hides the Welcome start page as soon as the board holds a workspace.

## 7. Pass criteria

- W1 through W4 match their expected results with zero crashes or panics.
- The running executable digest matches the frozen candidate digest.

## 8. Teardown

1. Close the test Horizon window and stop any isolated display server or
   stand-in processes started in step 5.
2. Delete `$SMOKE_ROOT`:

   ```bash
   rm -rf "$SMOKE_ROOT"
   ```

   Result: No test process or temporary directory remains.
