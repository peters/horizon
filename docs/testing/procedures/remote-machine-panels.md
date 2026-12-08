---
procedure: remote-machine-panels
feature: Workspace machine placement, per-workspace remote folders, one-click remote tmux panels, remote terminfo setup, and auto-reconnect
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Remote machine panels test procedure

## 1. Purpose

This procedure makes sure that `<home>/machines.json` registers remote machines
and that the **Place** menu places workspaces on a machine. It also checks
per-workspace remote folders across a restart, remote `tmux` panel launch
without a local folder prompt, reconnect, and session cleanup. It also checks
that a remote `tmux` panel installs the `alacritty` terminfo entry on a host
without it, and uses `xterm-256color` when the host cannot compile it.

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
- Two synthetic folders `/tmp/demo-api` and `/tmp/demo-web` accessible to the
  loopback `sshd` account.
- A private `<home>/machines.json` file with mode `0600` that names `gpu-box` on
  the loopback `sshd` port.
- For task 6.8: a disposable Linux machine (for example a rented pod) that
  runs the candidate and the loopback `sshd`, with the `ncurses-term` package.
  On it:
  - The `alacritty` entries (`a/alacritty*`) are moved from the system
    terminfo folders to the private folder `/opt/local-terminfo/a/`.
  - The candidate starts with `TERMINFO=/opt/local-terminfo`, so its panels
    set `TERM=alacritty`.
  - Three accounts on the loopback `sshd`, each with a `machines.json` entry:
    - `with-entry`: the account has a copy of the entry in
      `~/.terminfo/a/alacritty`.
    - `no-entry`: the account has no `~/.terminfo` folder, like a stock host.
    - `no-tic`: the account has no `~/.terminfo` folder, and the `sshd`
      configuration has `Match User <no-tic-user>` with
      `SetEnv PATH=<folder>`. That folder holds links to the programs in
      `/usr/bin`, except `tic`.

## 5. Setup

1. Create `/tmp/demo-api` and `/tmp/demo-web` on the isolated desktop.

   Result: Both synthetic folders exist on disk.

2. Start the loopback `sshd` server on the isolated desktop.

   Result: `ssh` with the throwaway key connects to `127.0.0.1` without a
   password prompt.

3. Write `<home>/machines.json` with mode `0600` inside the private home.

   Result: `stat` reports permissions `0600` on `<home>/machines.json`.

4. Start the candidate on the isolated desktop with the private home.

   Result: The candidate window opens on the isolated desktop.

## 6. Tasks

### 6.1 PLACE — Place a workspace on `gpu-box`

1. If the Welcome start page is open, click the New workspace button in the
   sidebar header.

   Result: A workspace appears in the sidebar and on the board.

2. Right-click the workspace row in the sidebar.

   Result: The context menu opens and shows the **Place** section.

3. Click **gpu-box** under **Place**.

   Result: The sidebar workspace row shows `gpu-box` on its second line, and the
   workspace header pill on the board shows `· gpu-box`.

### 6.2 FOLDERS — Set separate remote folders on two workspaces on `gpu-box`

1. Right-click the first workspace header pill on the board.

   Result: The context menu shows **Remote folder** under **Place** with a path
   field and an **Apply** button.

2. Type `relative/path` in **Remote folder** and press `Enter`.

   Result: The menu stays open, shows a red message that the folder must start
   with `/`, and keeps the workspace header pill unchanged.

3. Replace the text in **Remote folder** with `/tmp/demo-api` and press `Enter`.

   Result: The menu closes, the workspace header pill shows
   `· gpu-box · demo-api`, and the pill tooltip shows `gpu-box:/tmp/demo-api`.

4. Click the New workspace button in the sidebar header to make a second
   workspace.

   Result: A second workspace appears in the sidebar and on the board.

5. Right-click the second workspace row in the sidebar.

   Result: The context menu opens and shows the **Place** section.

6. Click **gpu-box** under **Place**.

   Result: The second workspace header pill shows `· gpu-box`.

7. Right-click the second workspace header pill on the board.

   Result: The context menu shows **Remote folder** under **Place**.

8. Type `/tmp/demo-web` in **Remote folder**.

   Result: The **Remote folder** field shows `/tmp/demo-web`.

9. Click **Apply**.

   Result: The menu closes and the second workspace header pill shows
   `· gpu-box · demo-web`.

### 6.3 LAUNCH — Open remote `tmux` panels in each workspace folder

1. Hold `Ctrl` and double-click inside the first workspace on the board.

   Result: The **New Terminal** picker opens without **Dir** buttons on shell
   and agent rows.

2. Click **Shell** in the **New Terminal** picker.

   Result: An SSH panel opens in the first workspace on `gpu-box` without a
   folder picker and shows the `Connected` badge.

3. Type the command below in the first panel and press `Enter`:

   ```sh
   pwd && tmux display-message -p '#S'
   ```

   Result: The panel prints `/tmp/demo-api` and a session name that starts with
   `hz-` and ends with `-1`.

4. Hold `Ctrl` and double-click inside the second workspace on the board.

   Result: The **New Terminal** picker opens without **Dir** buttons.

5. Click **Shell** in the **New Terminal** picker.

   Result: An SSH panel opens in the second workspace on `gpu-box` and shows the
   `Connected` badge.

6. Type `pwd` in the second panel and press `Enter`:

   ```sh
   pwd
   ```

   Result: The second panel prints `/tmp/demo-web`.

### 6.4 PERSIST — Restart the candidate and clear one remote folder

1. Close the candidate window cleanly.

   Result: The candidate process exits and saves the session in the session
   folder.

2. Start the candidate again with the same private home.

   Result: Both workspaces open with `· gpu-box · demo-api` and
   `· gpu-box · demo-web` on their header pills.

3. Right-click the second workspace header pill on the board.

   Result: The context menu shows `/tmp/demo-web` in **Remote folder** and a
   **Clear** button.

4. Click **Clear** under **Remote folder**.

   Result: The menu closes and the second workspace header pill shows
   `· gpu-box`.

### 6.5 OVERLAY — Open a one-click `tmux` preset from Remote Hosts

1. Press `Ctrl+Shift+H` to open the **Remote Hosts** overlay.

   Result: The **Remote Hosts** overlay lists `gpu-box` with source `machines`.

2. Right-click the `gpu-box` row and click **Open tmux Shell**.

   Result: The **Remote Hosts** overlay closes and a new SSH `tmux` panel opens
   on `gpu-box`.

### 6.6 RECONNECT — Drop the SSH client and observe auto-reconnect

1. Send `SIGTERM` to the local `ssh` child process of the first panel so it
   exits with status `255`.

   Result: The panel titlebar shows the `Reconnecting` status dot and label and keeps the last
   terminal text on screen.

2. Wait 4 seconds.

   Result: Horizon starts a new `ssh` connection, reattaches to the `hz-...-1`
   `tmux` session, and shows the `Connected` status dot and label.

### 6.7 LIFECYCLE — Close one panel and quit the candidate

1. Click the close button on the second workspace panel.

   Result: The panel closes on the board.

2. Run `tmux list-sessions` over `ssh` on `gpu-box`.

   Result: The closed panel session is gone and session `hz-...-1` still runs.

3. Close the candidate window cleanly.

   Result: The candidate process exits.

4. Run `tmux list-sessions` over `ssh` on `gpu-box`.

   Result: Session `hz-...-1` still runs on `gpu-box` so a saved session can
   reattach on the next start.

### 6.8 TERMINFO — Remote hosts with and without the `alacritty` entry

> **CAUTION:** TASK 6.8 CHANGES THE SYSTEM TERMINFO FOLDERS. DO THIS
> TASK ONLY ON A DISPOSABLE MACHINE, NEVER ON A WORKSTATION.

1. Run the command below on the isolated desktop:

   ```sh
   TERM=alacritty ssh -t -p <port> -i <key> <no-entry-user>@127.0.0.1 'tmux -u new-session -A -s bare-check'
   ```

   Result: `tmux` stops with `missing or unsuitable terminal: alacritty`. This
   result shows that the account does not have the entry.

2. Open the sidebar **MACHINES** section, right-click `with-entry`, and click
   **Open tmux Shell**. Type the command below in the panel and press `Enter`:

   ```sh
   tmux display-message -p '#{client_termname}'
   ```

   Result: The panel opens and prints `alacritty`.

3. Right-click `no-entry` and click **Open tmux Shell**. Type the same command
   in the panel and press `Enter`.

   Result: The panel opens and prints `alacritty`. The file
   `~/.terminfo/a/alacritty` of `<no-entry-user>` exists.

4. Write down the modification time of `~/.terminfo/a/alacritty` of
   `<no-entry-user>`. Open a second panel on `no-entry`.

   Result: The second panel prints `alacritty` for the same command. The
   modification time does not change, so Horizon did not install the entry
   again.

5. Right-click `no-tic` and click **Open tmux Shell**. Type the same command in
   the panel and press `Enter`.

   Result: The panel opens and prints `xterm-256color`. `<no-tic-user>` has no
   `~/.terminfo` folder.

6. Remove `~/.terminfo` of `<no-entry-user>`. Set its login shell to `bash`,
   `zsh`, `dash`, `fish` and `tcsh` in turn (`usermod -s`). Do step 3 again for
   each shell, and remove `~/.terminfo` after each shell.

   Result: For each login shell, the panel opens and prints `alacritty`.

7. Run `find ~ -newer ~/.ssh/authorized_keys` for each account.

   Result: Apart from the files of the login shell itself (for example the
   `fish` configuration), only `~/.terminfo` is new. Horizon did not use
   `sudo`.

## 7. Pass criteria

- 6.1 shows `gpu-box` in **Place**, on the sidebar row, and on the workspace
  pill.
- 6.2 refuses an invalid folder inline and sets `/tmp/demo-api` and
  `/tmp/demo-web` on two workspaces on `gpu-box`.
- 6.3 opens live `tmux` panels in `/tmp/demo-api` and `/tmp/demo-web` with no
  local folder picker.
- 6.4 keeps both workspace remote folders across a restart and clears one
  override back to `gpu-box`.
- 6.5 lists `gpu-box` in the **Remote Hosts** overlay and opens a `tmux` panel
  from the row menu.
- 6.6 shows `Reconnecting` on connection loss and reattaches to the same `tmux`
  session.
- 6.7 removes the `tmux` session of an explicitly closed panel and keeps the
  `tmux` session of an open panel when Horizon exits.
- 6.8 keeps `alacritty` on `with-entry`, installs the entry once and uses
  `alacritty` on `no-entry` for each login shell, and uses `xterm-256color` on
  `no-tic`.

## 8. Cleanup

1. Stop the candidate and the loopback `sshd` process on the isolated desktop.

   Result: Neither process remains in `ps`.

2. Remove the temporary state path, synthetic folders, and throwaway SSH keys.
   Delete the disposable machine of task 6.8.

   Result: The temporary folders no longer exist.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
