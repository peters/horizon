---
procedure: sync-contract
feature: Sync v2 contract between a home workstation and an away device
platforms: [linux]
cost: none
destructive: yes
secrets: none
owner: peters
---

# Sync contract test procedure

## 1. Purpose

This procedure compares a synthetic home board with its mirror on an away
device. It gives a result for each `RIG-nn` check of
[the sync contract](../../architecture/sync-contract.md).

## 2. Applicability

- Candidate: a build that has `crates/horizon-hub` and
  `crates/horizon-ui/src/app/sync.rs`.
- Platforms: Linux with Xvfb.
- This procedure does not test: network quality, the hub deployment, browser
  panel content, and a real board of a person.

## 3. Safety

> **CAUTION:** USE THE PRIVATE HOMES OF THE RIG ONLY. If a rig candidate starts
> with the home of a person, it publishes the terminals of that person to the
> rig hub.

> **CAUTION:** UNSET `WAYLAND_DISPLAY` AND `WAYLAND_SOCKET` BEFORE YOU START A
> CANDIDATE. If they are set, the candidate window opens on the desktop of the
> person.

## 4. Equipment and preconditions

- The candidate `horizon` and `horizon-hub` from the same commit.
- `Xvfb`, `openbox`, `xdotool` and `import` (ImageMagick).
- A state path for the run, here `$RIG`. Nothing other than this run uses it.
- Two free X displays, here `:97` and `:98`, and the free port `18788`.

The rig has three parts:

| Part | Display | Sync names |
|---|---|---|
| rig hub | none | `ws://127.0.0.1:18788/sync` |
| home candidate | `:98` | node `rig-home`, devices `dev-rig-home` and `dev-rig-home-node` |
| away candidate | `:97` | node `rig-away`, devices `dev-rig-away` and `dev-rig-away-node` |

## 5. Setup

1. Set `HORIZON` and `HUB` to the absolute paths of the candidate `horizon` and
   `horizon-hub`. Record the SHA-256 of the two files.

   Result: The report has the two digests and the commit.

2. Make the state path of the run and keep it in `RIG`.

   ```bash
   RIG=$(mktemp -d "$HOME/.cache/sync-rig-XXXXXX")
   ```

   Result: `$RIG` is a new, empty directory that only this run uses.

3. Make the pattern scripts in `$RIG`.

   ```bash
   cat > "$RIG/colors.sh" <<'SH'
   #!/bin/bash
   printf 'ROW01 plain\n'
   printf '\e[1mbold\e[0m \e[3mitalic\e[0m \e[4munderline\e[0m \e[7mreverse\e[0m \e[9mstrike\e[0m \e[2mdim\e[0m\n'
   for c in 31 32 33 34 35 36 91 92 93 94; do printf '\e[%sm c%s \e[0m' $c $c; done; printf '\n'
   for c in 41 42 43 44 45 46; do printf '\e[%sm b%s \e[0m' $c $c; done; printf '\n'
   printf '\e[38;5;208m256-orange\e[0m \e[38;2;255;105;180mtruecolor-pink\e[0m \e[48;2;0;80;160mtruebg\e[0m\n'
   printf 'unicode: æøå ÆØÅ → ✓ │┌─┐└┘ 日本語 한글 end\n'
   printf 'For details, see \033]8;;https://example.com/\033\\\033[4mExample guide\033[0m\033]8;;\033\\ today.\n'
   printf 'WIDE:%s:END\n' "$(printf '0123456789%.0s' $(seq 1 14))"
   printf '\e]0;rig-title-colors\a'
   printf 'LASTROW cursor-here>'
   exec sleep 100000
   SH
   cat > "$RIG/scroll.sh" <<'SH'
   #!/bin/bash
   for i in $(seq 1 3000); do printf 'scroll-line-%04d\n' $i; done
   printf 'SCROLL-DONE\n'
   exec sleep 100000
   SH
   cat > "$RIG/pager.sh" <<'SH'
   #!/bin/bash
   seq -f 'less-line-%04g' 1 500 > "$(dirname "$0")/pager.txt"
   exec less "$(dirname "$0")/pager.txt"
   SH
   cat > "$RIG/ticker.sh" <<'SH'
   #!/bin/bash
   i=0; while :; do i=$((i+1)); printf '\rtick %05d' $i; sleep 1; done
   SH
   chmod +x "$RIG"/*.sh
   ```

   Result: `$RIG` has four executable scripts.

4. Make the home board. Its workspace order is not alphabetical.

   ```bash
   cat > "$RIG/home.yaml" <<YAML
   version: 14
   workspaces:
     - name: Zeta
       color: "#e06c75"
       position: [0, 0]
       terminals:
         - {name: colors, kind: command, command: $RIG/colors.sh, position: [20, 60], size: [900, 420]}
         - {name: scroll, kind: command, command: $RIG/scroll.sh, position: [940, 60], size: [420, 600]}
     - name: Alpha
       color: "#61afef"
       position: [0, 800]
       terminals:
         - {name: bash-input, kind: shell, position: [20, 860], size: [700, 360]}
         - {name: pager, kind: command, command: $RIG/pager.sh, position: [740, 860], size: [600, 360]}
     - name: Mike
       color: "#98c379"
       position: [1500, 0]
       terminals:
         - {name: ticker, kind: command, command: $RIG/ticker.sh, position: [1520, 60], size: [400, 200]}
   YAML
   ```

   Result: `$RIG/home.yaml` has the workspaces `Zeta`, `Alpha`, `Mike` in that
   order.

5. Start the rig hub.

   ```bash
   "$HUB" init --db "$RIG/hub.sqlite"
   "$HUB" serve --db "$RIG/hub.sqlite" --bind 127.0.0.1:18788 > "$RIG/hub.log" 2>&1 &
   echo $! > "$RIG/hub.pid"
   ```

   Result: The hub log shows `horizon-hub listening`.

6. Make two tokens for each candidate. Keep each token in a shell variable.

   ```bash
   tok() { "$HUB" issue-token --db "$RIG/hub.sqlite" --role full --name "$1" \
     --device-id "$2" ${3:+--node-id "$3"} | sed -n 's/^token=//p'; }
   HOME_NODE=$(tok rig-home dev-rig-home-node rig-home); HOME_SUB=$(tok rig-home dev-rig-home)
   AWAY_NODE=$(tok rig-away dev-rig-away-node rig-away); AWAY_SUB=$(tok rig-away dev-rig-away)
   ```

   Result: Each of the four variables holds one token.

7. Start one display with a window manager for each candidate.

   ```bash
   for d in :97 :98; do
     nohup Xvfb $d -screen 0 2200x1300x24 >/dev/null 2>&1 &
     echo $! > "$RIG/xvfb$d.pid"; sleep 1
     DISPLAY=$d nohup openbox >/dev/null 2>&1 &
     echo $! > "$RIG/openbox$d.pid"
   done
   ```

   Result: `xdpyinfo -display :97` and `xdpyinfo -display :98` answer, and `$RIG`
   has four PID files for the displays.

8. Start the home candidate.

   ```bash
   mkdir -p "$RIG/home-home" "$RIG/home-run"; chmod 700 "$RIG/home-run"
   env -i PATH=/usr/bin:/bin HOME="$RIG/home-home" DISPLAY=:98 SHELL=/bin/bash \
     TERM=xterm-256color LANG=C.UTF-8 XDG_RUNTIME_DIR="$RIG/home-run" \
     HORIZON_SYNC_HUB_URL=ws://127.0.0.1:18788/sync HORIZON_SYNC_NODE_ID=rig-home \
     HORIZON_SYNC_DEVICE_ID=dev-rig-home HORIZON_SYNC_NODE_DEVICE_ID=dev-rig-home-node \
     HORIZON_SYNC_DISPLAY_NAME=rig-home HORIZON_SYNC_NODE_TOKEN="$HOME_NODE" \
     HORIZON_SYNC_TOKEN="$HOME_SUB" \
     "$HORIZON" --ephemeral --config "$RIG/home.yaml" > "$RIG/home.log" 2>&1 &
   echo $! > "$RIG/home.pid"
   ```

   Result: The home candidate window shows three workspaces and five panels.

9. Start the away candidate with the same command. Use `away` for `home`,
   `:97` for `:98`, the away tokens, and `--blank` in place of `--config`. The
   command then writes `$RIG/away.pid`.

   Result: After 25 seconds, the toolbar of the away candidate shows `Sync · 2`.

10. Make sure that `/proc/<pid>/exe` has the recorded SHA-256, for the PID in
    `$RIG/home.pid` and in `$RIG/away.pid`.

   Result: The two candidates are the recorded executable.

For each task, capture the two displays with
`import -display <display> -window root <file>.png` and compare the pictures.
To click with `xdotool`, activate and focus the candidate window, move the
pointer near the target, move it with `mousemove_relative`, then click.

## 6. Tasks

### 6.1 `RIG-01` — Workspace and panel order and names

1. Compare the sidebar of the away candidate with the sidebar of the home
   candidate.

   Result: The away sidebar shows `Zeta`, `Alpha`, `Mike` in that order, with
   the home names and colors. The panels of `Zeta` are `colors`, then `scroll`.

2. Stop the away candidate. Start it again with the same environment. Compare
   the sidebars again.

   Result: The order is the same as in step 1.

3. On the home candidate, make an empty workspace `Empty` with no panels.

   Result: The away sidebar and canvas show the empty workspace `Empty` in its
   home order (`SYNC-01`).

4. On the home candidate, add a `Device` panel in workspace `Empty`.

   Result: The away candidate shows a read-only placeholder panel with the panel
   name and the kind `Device` (`SYNC-07`).

5. On the home candidate, close the `Device` panel and remove workspace `Empty`.

   Result: Both the placeholder panel and workspace `Empty` go away on the away
   candidate.

### 6.2 `RIG-02` — Layout

1. Compare the canvas of the two candidates.

   Result: Each workspace and each panel of the away candidate has the position
   and the size of the home board.

2. On the home candidate, click **Grid** in the header of `Zeta`.

   Result: The panels of `Zeta` change on the home candidate, and the away
   candidate shows the same change.

### 6.3 `RIG-03` — Full screen and newest row

1. On the away candidate, click `Zeta` in the sidebar. Compare the `colors`
   panel with the home candidate.

   Result: The mirror shows the full `WIDE:` line from `WIDE:` to `:END`.

2. Compare the `scroll` panel with the home candidate.

   Result: The mirror shows `SCROLL-DONE`, which is the newest row.

### 6.4 `RIG-04` Attributes, colors, Unicode, title and hyperlinks

1. Compare the `colors` panel of the two candidates.

   Result: Bold, italic, underline, reverse, strike and dim agree. The 16
   colors, the 256-color text, the true-color text and the true-color background
   agree. The Unicode text and the box drawing agree.

2. Compare the row of the `colors` panel in the two sidebars.

   Result: The two rows show `colors — rig-title-colors`.

3. On the away device, click **Example guide** with no modifier key.

   Result: The default handler on the away device opens `https://example.com/`.

4. Click the word **today** in the same row.

   Result: The handler receives no new URI.

### 6.5 `RIG-05` — Live output

1. On the away candidate, click `Mike` in the sidebar. Capture the `ticker`
   panel of the two candidates in the same second.

   Result: The number of the mirror is the number of the source, or one less.

2. Capture the mirror five times at intervals of two seconds.

   Result: Each capture shows `tick NNNNN` and no other character.

### 6.6 `RIG-06` — Scrollback

1. On the away candidate, put the pointer on the `scroll` mirror. Scroll up
   160 wheel steps in four groups, with two seconds between the groups.

   Result: The mirror shows older lines after each group, down to a line number
   below `scroll-line-2100`.

2. Compare the history meter of the `scroll` panel on the two candidates.

   Result: The two meters show the same line count and the same limit.

### 6.7 `RIG-07` — Search

1. On the away candidate, click **Search across all terminals** and type
   `scroll-line-2990`.

   Result: The result list shows one match in the panel `scroll`.

### 6.8 `RIG-08` — Input

1. On the away candidate, click `Alpha` in the sidebar, then click in the
   `bash-input` mirror. Type `echo MIRROR-TYPED > "$RIG/input-ok"` with the real
   path, then press Enter.

   Result: The file `$RIG/input-ok` exists and holds `MIRROR-TYPED` one time.

2. Type `sleep 300` and press Enter. After two seconds, press `Ctrl+C`. Type
   `echo AFTER-CTRL-C` and press Enter. Press Up, then Enter.

   Result: The source panel shows `^C`, then `AFTER-CTRL-C` two times.

3. Click in the `pager` mirror and type `G`.

   Result: The source pager and the mirror show `less-line-0500`.

4. Focus the `bash-input` mirror.

5. Send the line `printf '%s' 'æøå ÆØÅ → 日本語 한글' > "$RIG/utf8-ok"` with the
   real path (`SYNC-24`).

   Result: The file `$RIG/utf8-ok` exists and holds the exact UTF-8 bytes
   `æøå ÆØÅ → 日本語 한글` unchanged, and the mirror shows the same characters.

### 6.9 `RIG-09` — New terminal on the away device

1. On the away candidate, with the workspace `Mike` active, press
   `Ctrl+Shift+N` and accept the directory.

   Result: The home candidate has a new panel in its workspace `Mike`. The home
   candidate shows no workspace with a device suffix.

2. Examine the catalog of the hub for the node `rig-away`.

   Result: The catalog holds no mirror panel of the away candidate.

3. Make the test program in the state path.

   ```bash
   cat > "$RIG/width-agent" <<'SH'
   #!/bin/sh
   set -- $(stty size)
   printf 'First PTY size (rows columns): %s %s\n' "$1" "$2"
   printf '<'
   printf '%*s' "$(($2 - 2))" '' | tr ' ' '='
   printf '>\n'
   while IFS= read -r line; do
     printf 'Current PTY size (rows columns): '
     stty size
   done
   SH
   chmod +x "$RIG/width-agent"
   ```

4. Add this preset to the configurations of the two width test candidates.
   Use the full path of the test program for `command`.

   ```yaml
   presets:
     - name: Width probe
       kind: open_code
       command: /path/to/width-agent
   ```

5. Add a workspace to the configuration of the width test home.

   ```yaml
   workspaces:
     - name: Demo workspace
       terminals:
         - name: Demo terminal
           kind: command
           command: /bin/cat
           size: [980, 490]
   ```

6. Start the home candidate in a new private `HORIZON_HOME` with `horizon home run`.
   Pair the away candidate with the headless home as in [SETUP-08](device-sync-setup.md).

7. On the away candidate, press `Ctrl+Shift+N` with **Demo workspace** active.
   If **New Terminal** opens, select **Width probe**.

   Result: The new panel has the width of its slot in the home workspace.
   The test program shows the size of that panel on its first line.
   The mirror shows the full line at the right edge of the terminal.

8. Type Enter in the mirror panel to show the current size.

   Result: The current size agrees with the first size.

9. Select **Fit** in the mirror title bar.
   Change the panel width with the resize grip.
   Type Enter to show the fitted size.

   Result: The title bar shows **Fitted**. The current columns agree with the
   new width.

10. Select **Fitted** in the mirror title bar.
    Type Enter to show the restored size.

    Result: The current size agrees with the first size.

11. Switch to **Local**. Add **Width probe** to a local workspace.

    Result: The first size agrees with the size of the local panel.

### 6.10 `RIG-10` — New panel on the home board

1. On the home candidate, with the workspace `Zeta` active, press
   `Ctrl+Shift+N` and accept the directory.

   Result: The away candidate shows a third panel in `Zeta`, after `scroll`.

### 6.11 `RIG-11` — Home workstation stops and starts

1. Stop the home candidate. Wait 12 seconds.

   Result: Each mirror shows `On rig-home · Offline` and keeps its output. The
   toolbar shows `Sync · 1`.

2. Start the home candidate again with the same environment. Wait 30 seconds.

   Result: The away candidate shows the home board, and the canvas shows the
   same workspace as before the stop.

### 6.12 `RIG-12` — Close a mirror on a View & approve device

This check uses the away candidate with the **View & approve** role. Stop the
away candidate. Write `$RIG/away-view.yaml` with these two lines, and start the
away candidate again with `--config "$RIG/away-view.yaml"` in place of
`--blank`:

```yaml
sync:
  role: view_and_approve
```

After the check, stop the away candidate and start it again with `--blank`.

1. On the away candidate, click the row of `ticker` in the sidebar, then click
   the close control of that row.

   Result: The `ticker` mirror closes and does not come back.

2. Stop and start the away candidate again with the same state path. Wait 15
   seconds.

   Result: The `ticker` mirror stays closed after the restart.

3. On the mirror of a different panel, click the close control in the title bar.

   Result: That mirror closes and does not come back in 15 seconds.

4. Open the **Device Sync** popover, find the closed mirror under **Dismissed
   Mirrors**, and click **Reopen**.

   Result: The mirror shows again with its output.

### 6.13 `RIG-13` — Close a panel on the home board

1. On the home candidate, close the panel `scroll` in workspace `Zeta`.

   Result: The panel `scroll` goes away from `Zeta` on the away candidate in
   less than five seconds. The panel `colors` stays in `Zeta` at its position
   and size.

2. On the home candidate, close the panel `ticker` in workspace `Mike`.

   Result: The panel `ticker` goes away on the away candidate, and the empty
   workspace `Mike` stays in the sidebar and on the canvas of the away
   candidate.

3. On the home candidate, remove the empty workspace `Mike`.

   Result: The workspace `Mike` goes away from the away candidate.

### 6.14 `RIG-14` — Check the in-process Home service

1. Run the Home service integration tests of `horizon-core`.

   ```bash
   cargo test -p horizon-core --test sync home_service::
   ```

   Result: Two tests pass. `SyncHomeService::start` refuses `0.0.0.0` and `::`,
   makes `0600` `sync-home.sqlite` and `sync-home-local-token`, and publishes
   the home board with no external `horizon-hub` process.

2. Run the multi-address hub and device-status tests of `horizon-hub`.

   ```bash
   cargo test -p horizon-hub --test auth_and_inputs multi_address_binding_device_presence_and_atomic_pairing_code_cancellation
   ```

   Result: The test passes. A new `create_code` call cancels the old code,
   `devices` omits `HOME_LOCAL_DEVICE_ID`, `revoke` disconnects the away device,
   and `stop` keeps paired records.

### 6.15 `RIG-15` — Home board and local board switch

1. Start the away candidate with one local workspace `Local Notes` and sync
   active against the home candidate.

   Result: The away candidate shows the home workspaces (`Zeta`, `Alpha`, `Mike`)
   with no device suffix. The local workspace `Local Notes` stays out of view in
   the sidebar, canvas, minimap, search, and command palette.

2. Click the Device Sync control in the toolbar, then click the **Local** row in
   **Show in this window**.

   Result: The away candidate shows `Local Notes` only and keeps the local board
   selected across sync updates. The control shows **Local** and the name of
   the home.

3. Click the row of the home in **Show in this window**.

   Result: The away candidate shows the home board again and keeps `Local Notes`
   saved on disk.

4. With **Local** selected (or on a **View & approve** device while the home
   board shows), select `+` in the sidebar to make a new local workspace.

   Result: Horizon shows **Local** with the new local workspace in the sidebar
   and on the canvas, and keeps **Local** selected across sync updates.
   A click on the row of the home in **Show in this window** shows the home
   board again.

### 6.16 `RIG-16` — Home machines and Fit to this device (`SYNC-08`, `SYNC-20`, `SYNC-27`)

1. Register a machine entry in the `machines.json` file of the home candidate
   with no `machines.json` entry and no SSH key on the away candidate.

   Result: The **Machines** section of the away sidebar shows the home machine
   name, metadata, and any watched `tmux` sessions of the home workstation.

2. On the away candidate, select the home machine row in the **Machines**
   section of the sidebar.

   Result: The home candidate opens the SSH/tmux panel locally, and the away
   candidate shows its mirror without reading any local SSH keys.

3. Note the columns and rows of the `colors` panel on the home candidate.
   Change the width of the `colors` mirror on the away candidate to a smaller
   width, then select **Fit** in the mirror title bar (or **Fit to this
   device** in its context menu).

   Result: The home candidate changes the size of the source terminal to match
   the away mirror size, and the mirror title bar shows **Fitted**. Dragging
   the resize grip of the `colors` panel on the home candidate does not
   override the fitted terminal size while the lease stays active. If a second
   away device selects **Fit** on the same panel while the first lease is
   active, the home candidate rejects the request (`fitted by another device`),
   keeps the first device's size, and the second device clears **Fitted**.

4. Keep the `colors` mirror fitted for more than 300 seconds while connected,
   then stop the away candidate without releasing fit and wait 300 seconds.

   Result: Periodic 60-second renewals keep the lease active while connected;
   after the away candidate stops, the home candidate expires the lease after
   300 seconds and sets the source terminal back to its initial columns and
   rows.

5. Select **Fitted** (or **Release fit** in the context menu), or close the
   mirror on the away candidate.

   Result: The home candidate sets the source terminal back to its initial
   columns and rows.

### 6.17 `RIG-17` Remote panel and workspace actions (`SYNC-09`, `SYNC-25`, `SYNC-26`)

1. Make a test folder with a space in its name on the home. Show the home
   board on a **Full access** away device. Select `+` in the sidebar.

   The **New workspace on home** prompt opens. It shows no local folders.

2. Enter the absolute path of the test folder. Select **Create workspace**.
   Add a **Shell** panel to the new workspace on the away device. Enter `pwd`.

   The home creates the workspace. The away device shows the workspace and
   the shell on the home board. The command shows the test folder.

3. Hold Ctrl and double-click empty space on the home board. Enter an
   absolute path to a folder that does not exist on the home. Select **Create
   workspace**.

   The home creates the workspace with its default folder. The away device
   shows a notice that the path does not exist.

4. Open **New workspace on home** again. Leave the field empty. Select
   **Create workspace**. Then switch to **Local** and select `+`.

   The home uses its default folder without a notice. On **Local**, `+`
   creates an empty workspace on the away device.

5. On the away candidate, rename the `ticker` mirror panel to `ticker-renamed`
   and drag it to a new position on the canvas.

   Result: The home candidate renames the `ticker` panel to `ticker-renamed`
   and moves it to the new position.

6. On the away candidate, rename the `Mike` mirror workspace to `Mike-2` and
   drag the workspace label to a new position on the canvas.

   Result: The home candidate renames `Mike` to `Mike-2` and updates its
   position.

7. On the away candidate, open the context menu of the `ticker-renamed` mirror
   and select **Close on home**.

   Result: The home candidate closes the panel, and the mirror leaves the away
   board. `RIG-18` checks the other close controls.

8. On a **View & approve** away candidate, open the context menu of a mirror
   panel and workspace.

   Result: **Close on home** and **Close Workspace on Home** do not show, and
   attempts to send remote board actions fail without starting a local panel in
   a mirror workspace.

### 6.18 `RIG-18` Close a mirror on a Full access device (`SYNC-33`, `SYNC-78`)

Use the away candidate with the **Full access** role (`--blank`).

> **CAUTION:** EACH STEP STOPS A PANEL ON THE HOME CANDIDATE. Use only the rig
> panels.

1. On the away candidate, click the close control in the title bar of the
   `colors` mirror.

   Result: The home candidate closes `colors` in less than five seconds. The
   mirror goes away on the away candidate and does not come back. **Device
   Sync** shows no row **Dismissed mirrors**.

2. On the away candidate, click the row of `scroll` in the sidebar, then click
   the close control of that row.

   Result: The home candidate closes `scroll`, and the mirror goes away on the
   away candidate. The workspace layout on the home has no empty slot.

3. On the home candidate, add a **Shell** panel to `Mike`. On the away
   candidate, open the menu of the workspace `Mike` and select **Close all
   panels**.

   Result: The home candidate closes every panel in `Mike`, and the away
   candidate shows the same board as the home candidate.

4. Stop the away candidate. Start a build without `SYNC-78` on the same state
   path, close one mirror with the title bar `×`, and stop it. Start the
   candidate again on that state path.

   Result: The mirror that the older build hid shows again, and **Device
   Sync** shows no row **Dismissed mirrors**.

5. Stop the home candidate. Wait until the away candidate shows the home as
   offline. On the away candidate, click the close control in the title bar
   of a mirror.

   Result: The mirror goes away on the away candidate, and **Device Sync**
   shows it under **Dismissed mirrors**. Start the home candidate again. The
   panel still runs on the home.

6. Stop the away candidate and start it again on the same state path.

   Result: The mirror from step 5 shows again, and **Device Sync** shows no
   row **Dismissed mirrors**.

7. Pair a second away candidate with the home candidate through a pairing
   link, with the **Full access** role, so that it has a saved home and does
   not use `HORIZON_SYNC_HUB_URL`. Do step 4 and then steps 5 and 6 on this
   candidate.

   Result: The results are the same as in steps 4, 5 and 6. A device with a
   saved home starts its subscriber on a different path than the rig
   environment, and each path must show the hidden mirrors again.
### 6.19 `RIG-19` Restart a mirror panel on its home (`SYNC-124`)

This check uses a home board with one agent panel. The program of the panel
writes one line with a count at each start, so the count shows each restart.

1. Make the test program in the state path. Stop the home candidate. Add the
   workspace to `$RIG/home.yaml` and start the home candidate again with the
   command of setup step 8.

   ```bash
   cat > "$RIG/restart-agent" <<'SH'
   #!/bin/sh
   count_file="$(dirname "$0")/restart-agent.count"
   count=$(( $(cat "$count_file" 2>/dev/null || echo 0) + 1 ))
   echo "$count" > "$count_file"
   printf 'agent start %s on %s\n' "$count" "$(hostname)"
   exec sleep 100000
   SH
   chmod +x "$RIG/restart-agent"
   cat >> "$RIG/home.yaml" <<YAML
     - name: Agents
       color: "#c678dd"
       position: [1500, 800]
       terminals:
         - {name: probe-agent, kind: open_code, command: $RIG/restart-agent, position: [1520, 860], size: [700, 300]}
   YAML
   ```

   Result: The home candidate and the away candidate show the panel
   `probe-agent` with the line `agent start 1`.

2. On the away candidate, with the **Full access** role, open the menu of the
   `probe-agent` mirror and select **Restart**.

   Result: In less than five seconds, the home candidate shows
   `agent start 2` in `probe-agent`, and the mirror on the away candidate shows
   the same line. `$RIG/restart-agent.count` holds `2`. The away candidate
   started no program of its own: `pgrep -f 'sleep 100000'` shows one process,
   and its parent is the home candidate. The panel on the away candidate is
   still a mirror with the label of the home.

3. Stop the home candidate. Wait until the away candidate shows the home as
   offline. On the away candidate, select **Restart** in the menu of the
   `probe-agent` mirror.

   Result: The mirror keeps its last output. A notice tells the person that the
   home is not connected. `$RIG/restart-agent.count` does not change, and
   `pgrep -f 'sleep 100000'` shows no process.

4. Start the home candidate again. Start the away candidate with the **View &
   approve** role (see `RIG-12`). Select **Restart** in the menu of the
   `probe-agent` mirror.

   Result: A notice tells the person that the device can only view. The count
   in `$RIG/restart-agent.count` is the count from the start of the home in
   this step, and it does not change.


## 7. Pass criteria

- Each task gives its result on the recorded candidate.
- The run has a result for each `RIG-nn` check of
  [the sync contract](../../architecture/sync-contract.md).
- A check that failed has the same status in the contract, or the contract
  changes in the same pull request.

## 8. Cleanup

1. Stop the processes of the rig by the PID files in `$RIG`.

   ```bash
   for f in home away hub openbox:97 openbox:98 xvfb:97 xvfb:98; do
     kill "$(cat "$RIG/$f.pid")"
   done
   ```

   Result: No process of the rig runs. No other process stopped.

> **CAUTION:** DELETE ONLY THE STATE PATH THAT THIS RUN MADE IN SETUP STEP 2. If
> `RIG` is empty or names a different directory, the command deletes data that
> does not belong to the rig.

2. Delete the state path of the run.

   ```bash
   rm -rf -- "${RIG:?}"
   ```

   Result: The pattern scripts, the private homes and the hub store are gone.

## 9. Record of results

Put the result of each task and the two digests in the pull request. If the run
must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). Use the rig content only in
pictures. Keep private evidence out of the repository.
