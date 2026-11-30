---
procedure: remote-machine-panels
feature: Workspace machine placement, one-click remote tmux panels, and auto-reconnect
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Remote machine panels test procedure

## 1. Purpose

This procedure makes sure that `<home>/machines.json` registers remote machines,
that the **Place** menu places a workspace on a machine, that new terminal and
agent panels open over `ssh` inside `tmux` without a local folder prompt, and
that reconnect and panel close rules work.

## 2. Applicability

- Candidate: a source build or release build with workspace machine placement.
- Platforms: Linux and macOS.
- This procedure does not test: paid cloud machine creation with provider CLIs.

## 3. Safety

> **CAUTION:** USE ONLY SYNTHETIC CONTENT, THROWAWAY LOOPBACK SSH KEYS, AND A
> PRIVATE HOME. Screenshots and recordings show workspace names, host aliases,
> and terminal output.

## 4. Equipment and preconditions

- A frozen candidate and its SHA-256.
- An isolated desktop (`Xvfb` and `openbox` on Linux) with a private home.
- A loopback `sshd` instance on `127.0.0.1` with a throwaway `ed25519` keypair
  and `tmux` installed.
- A private `<home>/machines.json` file with mode `0600` that names `gpu-box` on
  the loopback `sshd` port.

## 5. Setup

1. Start the loopback `sshd` server on the isolated desktop.

   Result: `ssh` with the throwaway key connects to `127.0.0.1` without a
   password prompt.

2. Write `<home>/machines.json` with mode `0600` inside the private home.

   Result: `stat` reports permissions `0600` on `<home>/machines.json`.

3. Start the candidate on the isolated desktop with `--ephemeral` and the
   private home.

   Result: The candidate window opens with a default workspace on the board.

## 6. Tasks

### 6.1 PLACE — Place a workspace on `gpu-box`

1. Right-click the workspace row in the sidebar.

   Result: The context menu opens and shows the **Place** section.

2. Click **gpu-box** under **Place**.

   Result: The sidebar workspace row shows `gpu-box` on its second line, and the
   workspace header pill on the board shows `· gpu-box`.

### 6.2 LAUNCH — Open a remote `tmux` panel without a local folder prompt

1. Hold `Ctrl` and double-click inside the workspace on the board.

   Result: The **New Terminal** picker opens without **Dir** buttons on shell
   and agent rows.

2. Click **Shell** in the **New Terminal** picker.

   Result: A new SSH panel opens inside the workspace, connects to `gpu-box`
   without a folder picker, and shows the `Connected` badge.

3. Type the command below in the panel and press `Enter`:

   ```sh
   tmux display-message -p '#S'
   ```

   Result: The panel prints a session name that starts with `hz-` and ends with
   `-1`.

### 6.3 OVERLAY — Open a one-click `tmux` preset from Remote Hosts

1. Press `Ctrl+Shift+H` to open the **Remote Hosts** overlay.

   Result: The **Remote Hosts** overlay lists `gpu-box` with source `machines`.

2. Right-click the `gpu-box` row and click **Open tmux Shell**.

   Result: The **Remote Hosts** overlay closes and a new SSH `tmux` panel opens
   on `gpu-box` with session suffix `-2`.

### 6.4 RECONNECT — Drop the SSH client and observe auto-reconnect

1. Send `SIGTERM` to the local `ssh` child process of the first panel so it
   exits with status `255`.

   Result: The panel titlebar shows the `Reconnecting` badge and keeps the last
   terminal text on screen.

2. Wait 4 seconds.

   Result: Horizon starts a new `ssh` connection, reattaches to the `hz-...-1`
   `tmux` session, and shows the `Connected` badge.

### 6.5 LIFECYCLE — Close one panel and quit the candidate

1. Click the close button on the second panel (`hz-...-2`).

   Result: The panel closes on the board.

2. Run `tmux list-sessions` over `ssh` on `gpu-box`.

   Result: Session `hz-...-2` is gone and session `hz-...-1` still runs.

3. Close the candidate window cleanly.

   Result: The candidate process exits.

4. Run `tmux list-sessions` over `ssh` on `gpu-box`.

   Result: Session `hz-...-1` still runs on `gpu-box` so a saved session can
   reattach on the next start.

## 7. Pass criteria

- 6.1 shows `gpu-box` in **Place**, on the sidebar row, and on the workspace
  pill.
- 6.2 opens a live `hz-...-1` `tmux` panel on `gpu-box` with no local folder
  picker.
- 6.3 lists `gpu-box` in the **Remote Hosts** overlay and opens a `tmux` panel
  from the row menu.
- 6.4 shows `Reconnecting` on connection loss and reattaches to the same `tmux`
  session.
- 6.5 removes the `tmux` session of an explicitly closed panel and keeps the
  `tmux` session of an open panel when Horizon exits.

## 8. Cleanup

1. Stop the candidate and the loopback `sshd` process on the isolated desktop.

   Result: Neither process remains in `ps`.

2. Remove the temporary isolated-desktop state path and throwaway SSH keys.

   Result: The temporary folder no longer exists.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
