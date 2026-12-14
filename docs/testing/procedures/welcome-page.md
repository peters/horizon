---
procedure: welcome-page
feature: Welcome start page on an empty board
platforms: [linux, macOS]
cost: none
destructive: no
secrets: none
owner: peters
---

# Welcome start page test procedure

## 1. Purpose

This procedure proves that an empty board shows the Welcome start page with four
action tiles, **Pick up where you left off**, and the shortcut row. It checks
each tile action, the no-agent fallback notice, responsive column counts,
short-window scroll without board pan or zoom, an empty local home, an empty
synced home board (Full access, View & approve, and offline), and both themes.

## 2. Applicability

- Candidate: a source build or release build that contains
  `crates/horizon-ui/src/app/welcome.rs`.
- Platforms: Linux and macOS.
- This procedure does not test:
  - SSH connections after the Remote Hosts overlay opens.
  - Conversation deletion in **Recent agent sessions**.
  - Local browser prerequisites beyond creation of the `Browser` panel.

## 3. Safety

> **CAUTION:** DO NOT USE YOUR OWN HOME DIRECTORY FOR THIS PROCEDURE. Use only
> the private homes from section 5 so no step reads or changes real agent
> conversations or settings.

> **CAUTION:** USE ONLY SYNTHETIC CONTENT AND GENERIC REPOSITORY NAMES.
> Evidence from this run shows the toolbar, the sidebar, the Welcome start page
> and the panels.

## 4. Equipment and preconditions

- A frozen candidate and its SHA-256.
- An isolated desktop on Linux (`Xvfb` and `openbox`, or
  `scripts/device-smoke/serve.py --native-view`) or a dedicated desktop session
  on macOS.
- Python 3 with the `sqlite3` module.
- A local Chromium or Firefox installation when task W8 opens a live browser
  session.

## 5. Setup

1. Create a populated private home, an empty private home, agent stand-ins, a
   no-agent `PATH` directory, and two synthetic conversations:

   ```bash
   SMOKE_ROOT="$(mktemp -d /tmp/horizon-welcome-smoke.XXXXXX)"
   PRIVATE_HOME="$SMOKE_ROOT/home"
   EMPTY_HOME="$SMOKE_ROOT/empty-home"
   NO_AGENT_BIN="$SMOKE_ROOT/no-agent-bin"
   mkdir -p "$PRIVATE_HOME/bin" \
     "$PRIVATE_HOME/.claude/projects/-projects-api-gateway" \
     "$PRIVATE_HOME/.codex" \
     "$PRIVATE_HOME/projects/api-gateway" \
     "$PRIVATE_HOME/projects/web-dashboard" \
     "$EMPTY_HOME" \
     "$NO_AGENT_BIN"

   ln -sf /bin/sh "$NO_AGENT_BIN/sh"

   for tool in claude codex; do
     cat > "$PRIVATE_HOME/bin/$tool" <<EOF
   #!/bin/sh
   printf 'Started %s (%s) in %s\n' "$tool" "$*" "$PWD"
   exec sleep 3600
   EOF
     chmod 755 "$PRIVATE_HOME/bin/$tool"
   done

   python3 - "$PRIVATE_HOME" <<'PY'
   import json, sqlite3, sys, time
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

   Result: `$PRIVATE_HOME` holds synthetic Claude Code and Codex records plus
   stand-ins in `$PRIVATE_HOME/bin`. `$EMPTY_HOME` holds no session files, and
   `$NO_AGENT_BIN` holds only `sh`.

2. Start the frozen candidate in ephemeral mode against `$PRIVATE_HOME`:

   ```bash
   HOME="$PRIVATE_HOME" PATH="$PRIVATE_HOME/bin:$PATH" <candidate> --ephemeral
   ```

   Result: The candidate window opens an empty board (`WORKSPACES 0`) at
   `1400 × 900` points or larger and shows the Welcome start page.

3. Compare the SHA-256 of the candidate process executable (`/proc/<pid>/exe` on
   Linux) with `SHA256SUMS`.

   Result: Both digests match.

## 6. Tasks

Give each result to the report with the task ID.

### 6.1 W1 — Four-column layout, pickup section and shortcut row

1. Examine the empty board in the candidate window at `1400 × 900` points.

   Result: The Welcome start page shows:
   - **What do you want to build?** and its lead sentence.
   - Four tiles of equal height in one row, each with a `92`-point drawing band:
     1. **Develop an app** (**Start with one agent**)
     2. **Open a project** (**Choose a folder**)
     3. **Open a remote terminal** (**Open Remote Hosts**)
     4. **Preview a website** (**Open a browser**)
   - **Pick up where you left off** (`2 folders`) with **Show all** and rows for
     `web-dashboard` and `api-gateway`.
   - **You know Horizon already?** with keys for **New terminal**, **Quick Nav**
     and **Remote Hosts**.

### 6.2 W2 — Responsive columns, compact drawings and short-window scroll

1. With the sidebar open, resize the candidate window to `1000 × 900` points.

   Result: The page block is narrower than `900` points. The four tiles stand in
   two rows of two tiles of equal height.

2. At a width of `1400` points, shorten the candidate window slowly from `900`
   points to `600` points.

   Result: As the available height decreases, the drawing band in each tile
   steps from `92` points to `30` points and then to `0` points.

3. With the sidebar open, resize the candidate window to `800 × 600` points.

   Result: The page block is narrower than `520` points. The four tiles stack in
   one column without drawing bands, keep their top space, and show a vertical
   scroll area.

4. Turn the mouse wheel down (or press `Page Down`) over the Welcome start page.

   Result: The Welcome start page scrolls down to **Pick up where you left off**
   and **You know Horizon already?**. The dots on the board do not pan.

5. Turn the mouse wheel up (or press `Page Up`) over the Welcome start page.

   Result: The Welcome start page scrolls back to **What do you want to build?**.
   The dots on the board do not pan.

6. Hold `Ctrl` (`Cmd` on macOS) and turn the mouse wheel over the Welcome start
   page.

   Result: The board zoom stays at `100%` and the dot spacing does not change.

7. Resize the candidate window back to `1400 × 900` points.

   Result: The four tiles stand in one row again with `92`-point drawing bands.

### 6.3 W3 — Keyboard focus ring and Remote Hosts tile

1. Use Tab to move from the location button to **Open a remote terminal**.

   A focus ring moves from the location button to
   **Test websites and apps**, then to **Develop an app**,
   **Open a project** and **Open a remote terminal**.

2. Press `Space`.

   Result: The Remote Hosts overlay opens.

3. Press `Escape`.

   Result: The Remote Hosts overlay closes and the Welcome start page stays
   visible.

### 6.4 W4 — Show all opens Recent agent sessions

1. Click **Show all** in the **Pick up where you left off** header.

   Result: The **Recent agent sessions** dialog opens and lists `web-dashboard`
   and `api-gateway`.

2. Press `Escape`.

   Result: The **Recent agent sessions** dialog closes and the Welcome start
   page stays visible.

### 6.5 W5 — Light theme

1. Click **Menu** in the toolbar.

   Result: The toolbar Menu opens.

2. Click **Settings**.

   Result: The **Settings** panel opens and hides the Welcome start page while
   **Settings** covers the board.

3. Set **Theme** to `light`.

   Result: The preview switches the candidate window to the light palette.

4. Click **Save**.

   Result: The status bar in **Settings** shows **Saved**.

5. Click **Close** in **Settings**.

   Result: The Welcome start page shows on the warm light board with dark text
   and light tile surfaces. Tile drawings, tile outlines, pickup rows and
   shortcut chips are all readable.

### 6.6 W6 — Open a project folder tile

1. Click **Open a project**.

   Result: The **New workspace** dialog opens.

2. Select `$PRIVATE_HOME/projects/web-dashboard` in the list.

   Result: Horizon creates workspace `web-dashboard`, opens a `Shell` panel in
   that directory, and hides the Welcome start page.

3. Close the candidate window.

   Result: The candidate process stops.

### 6.7 W7 — Agent tile when an agent program is on `PATH`

1. Start the frozen candidate again against `$PRIVATE_HOME`:

   ```bash
   HOME="$PRIVATE_HOME" PATH="$PRIVATE_HOME/bin:$PATH" <candidate> --ephemeral
   ```

   Result: The candidate window opens an empty board in the saved light theme
   and shows the Welcome start page.

2. Click **Develop an app**.

   Result: Horizon creates `Workspace 1`, hides the Welcome start page, and
   opens **Select terminal directory** for the first installed agent preset
   (`Codex` or `Claude Code`, in **Presets** order).

3. Click **Skip (use default)** in **Select terminal directory**.

   Result: The agent panel starts in `Workspace 1` and prints `Started codex` or
   `Started claude` from `$PRIVATE_HOME/bin`.

4. Close the candidate window.

   Result: The candidate process stops.

### 6.8 W8 — Empty home without sessions and Browser tile

1. Start the frozen candidate against `$EMPTY_HOME`:

   ```bash
   HOME="$EMPTY_HOME" <candidate> --ephemeral
   ```

   Result: The Welcome start page shows **What do you want to build?**, the four
   tiles, and **You know Horizon already?**. The **Pick up where you left off**
   section does not appear.

2. Click **Preview a website**.

   Result: Horizon creates `Workspace 1`, opens a `Browser` panel in it, and
   hides the Welcome start page.

3. Close the candidate window.

   Result: The candidate process stops.

### 6.9 W9 — Agent tile fallback when no agent program is on `PATH`

1. Start the frozen candidate with `$EMPTY_HOME` and `$NO_AGENT_BIN`:

   ```bash
   HOME="$EMPTY_HOME" PATH="$NO_AGENT_BIN" SHELL=/bin/sh <candidate> --ephemeral
   ```

   Result: The candidate window opens the Welcome start page on an empty board.

2. Click **Menu** in the toolbar.

   Result: The toolbar Menu opens.

3. Click **Settings**.

   Result: The **Settings** panel opens.

4. Click **Presets** in the Settings menu.

   Result: **Panel presets** lists the configured presets, with `Shell` first.

5. Click **New preset** in the card heading to append a `Shell` preset at the
   end of the list.

   Result: A new `Shell` preset row appears at the bottom of **Panel presets**.

6. Click **Delete** on the first `Shell` preset row so an agent preset stands
   first.

   Result: An agent preset stands at the top of **Panel presets** and a `Shell`
   preset remains below it.

7. Click **Save**.

   Result: The status bar in **Settings** shows **Saved**.

8. Click **Close** in **Settings**.

   Result: **Settings** closes and the Welcome start page appears again.

9. Click **Develop an app**.

   Result: Horizon shows the notice
   `No agent program was found (...). This is a terminal. Install an agent here or use a home.` and
   creates `Workspace 1`. The Welcome start page hides, and **No matching
   agent · Choose a terminal folder** opens for the `Shell` preset. At 800 by
   600 the heading stays visible after the notice disappears.

10. Click **Skip (use default)** in the terminal folder picker.

    Result: A `Shell` panel opens in `Workspace 1`.

11. Close the candidate window.

    Result: The candidate process stops.

### 6.10 W10: Empty synced home with Full access

1. Pair the away desktop to a live synthetic home (`cloud-node`) that has zero
   workspaces and zero panels, with the **Full access** role.

   Result: The toolbar shows `cloud-node`.

2. Select `cloud-node` in the board switcher so the window shows the home board.

   Result: The Welcome start page shows:
   - **What do you want to build on cloud-node?**
   - `Your project files, agents and browsers stay on cloud-node. You can return from another device.`
   - Three tiles of equal height in one row: **Develop an app**
     (**Start with one agent**), **Open a project** (**Choose a folder**),
     and **Preview a website** (**Open a browser**).
   - No **Open a remote terminal** tile, no **Use this computer as a home**
     card, and no **Pick up where you left off** list.
   - Footer key hint for **Quick Nav** only (no **New terminal** and no
     **Remote Hosts**).

3. Click **Open a project**.

   Result: The home folder picker opens for `cloud-node`.

4. Press `Escape` to close the home folder picker.

   Result: The Welcome start page stays visible.

5. Click **Develop an app**.

   Result: Horizon creates a workspace with the name `Workspace 1` on
   `cloud-node`. The local workspaces do not change this number. When that
   workspace appears in the board summary within 15 seconds, Horizon creates a
   panel in it with the first agent preset in **Presets** order whose agent
   `cloud-node` reports as installed. If `cloud-node` reports no such agent,
   Horizon uses the first `Shell` preset, or a default terminal. A preset of an
   agent that `cloud-node` does not have never starts there. The Welcome start
   page hides.

6. Close the workspace on `cloud-node` so the home board is empty again.

   Result: The Welcome start page appears again on `cloud-node`.

7. Click **Preview a website**.

   Result: Horizon creates a workspace on `cloud-node`. When that workspace
   appears in the board summary within 15 seconds, Horizon creates a `Browser`
   panel in it and hides the Welcome start page.

### 6.11 W11: Empty synced home with View & approve

1. Pair the away desktop to a live empty home (`cloud-node`) with the
   **View & approve** role and show the `cloud-node` board.

   Result: The Welcome start page shows **Workspaces on cloud-node** and `cloud-node has no workspace yet. This device can view and
   approve only.` No action tiles appear.

### 6.12 W12: Empty synced home offline or connecting

1. Stop the `cloud-node` home process while the away desktop shows its empty
   board.

   Result: While `cloud-node` is offline or connecting, the Welcome start page
   does not appear.

### 6.13 W13 — Local start with a workspace on a paired home

1. Use the private homes from W10 with a browser panel on `cloud-node`.

   Result: The home has one workspace and one browser panel.

2. Select the empty local board on the away desktop.

   Result: The local Welcome start page appears.

3. Click **Open a browser**.

   Result: A browser panel appears in a new local workspace. The home still
   has one panel.

> **CAUTION:** CLOSE ONLY THE EMPTY TEST WORKSPACE AND ITS BROWSER.
> If you close another workspace, you can lose work.

4. Close the local test workspace.

   Result: The local Welcome start page appears again.

5. Use Tab to select **Start with one agent**.

   Result: The tile has a focus ring.

6. Press Enter.

   Result: The folder picker asks for a local folder for the agent.

7. Select the local test folder.

   Result: The test agent starts in that folder. The home still has one panel.

### 6.14 W14 — Choose where to work

1. Start the private client with no saved home. Select **Connect to a home**
   above **Develop an app**.

   Result: The connection form opens. No project, code or home is created.

2. Press Escape. Select **Open a project**.

   Result: The client asks for a local folder. No test account is necessary.

3. Cancel the folder selection. Use the paired client from W13. Select
   **Choose a home** on the empty local board.

   Result: The list shows the saved home and the local board. Selecting the
   button alone leaves the local board active.

4. Select the empty home from W10. Select **Switch computer**.

   Result: The heading names the home. The list lets you return to the
   local board. The role and access stay the same.

5. Check both boards at the window sizes in W2. Use Tab and Enter to
   operate the location button.

   Result: The heading wraps. The location button stays above the tiles.
   The first action is visible without scrolling the whole page.

### 6.15 W15 — No agent matches the home

1. Use the private home from W10 with a shell and no agent programs.
   Select its empty board with Full access.

   Result: The heading names the home.

2. Select **Develop an app**.

   Result: A terminal opens on the home. A notice identifies the terminal
   and gives two options. Install an agent there or check **Settings** →
   **Presets**. The notice wraps inside the sidebar. At 800 by 600 the
   workspace list stays inside the same border. No agent starts on the client.

3. Use a second empty home. Start the same action and select the local board
   before the home sends the workspace summary.

   Result: The local board shows no notice about the remote terminal.

### 6.16 W16 — Find test access on the selected computer

1. Select **Test websites and apps** above **Develop an app** on the
   empty local board.

   Settings opens at **This device → Browsers**. It shows
   **Check access**. No account is necessary and no test starts.

2. Close Settings. Select a saved home with an empty board and
   **Full access**. Use Tab to select the same button. Press Enter.

   **Home → Connections** names the selected home. No product
   is granted and no test starts. The local profile stays unchanged.

3. Use a narrow window. Repeat with **View & approve**.

   When there is too little space, the two buttons stack.
   The limited board offers only the location action above the tiles.

## 7. Pass criteria

- Tasks W1 through W16 match their expected results with zero crashes or panics.
- The candidate executable digest matches `SHA256SUMS`.

## 8. Cleanup

1. Stop any isolated desktop server or stand-in process from section 5.

   Result: No test process remains active.

2. Delete `$SMOKE_ROOT`:

   ```bash
   rm -rf "$SMOKE_ROOT"
   ```

   Result: The temporary directory and both private homes are gone.
