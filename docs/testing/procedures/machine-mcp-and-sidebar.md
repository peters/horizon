---
procedure: machine-mcp-and-sidebar
feature: Public machine MCP tool and live sidebar Machines section
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Machine MCP and sidebar test procedure

## 1. Purpose

This procedure makes sure that the `machine` MCP tool registers, partially
updates, opens, lists, and removes remote machines. It also makes sure that the
Remote Hosts overlay adds and removes machines and that the sidebar
**MACHINES** section updates live without a restart.

## 2. Applicability

- Candidate: a source build or release build with the `machine` MCP tool, the
  Remote Hosts overlay, and the sidebar **MACHINES** section.
- Platforms: Linux and macOS.
- This procedure does not test: paid cloud machine creation with provider CLIs.

## 3. Safety

> **CAUTION:** USE ONLY SYNTHETIC CONTENT, THROWAWAY LOOPBACK SSH KEYS, AND A
> PRIVATE HOME. Screenshots and recordings show workspace names, machine names,
> and terminal output.

## 4. Equipment and preconditions

- A frozen candidate and its SHA-256.
- An isolated desktop (`Xvfb` and `openbox` on Linux) with a private home.
- A loopback `sshd` server on `127.0.0.1` with a throwaway `ed25519` keypair,
  an isolated `known_hosts` file, and `tmux` installed.
- No `<home>/machines.json` file in the private home before setup.

## 5. Setup

1. Start the loopback `sshd` server on the isolated desktop.

   Result: `ssh` with the throwaway key connects to `127.0.0.1` without a
   password prompt.

2. Add the loopback host key to `<home>/.ssh/known_hosts`.

   Result: `<home>/.ssh/known_hosts` holds the loopback `ed25519` host key.

3. Write a `dev-box` host entry in `<home>/.ssh/config` for `127.0.0.1`, the
   loopback `sshd` port, and the throwaway key.

   Result: `ssh dev-box` connects to `127.0.0.1` without a prompt.

4. Start a detached `tmux` session named `dev_1` over `ssh dev-box`.

   Result: `tmux list-sessions` on the loopback host shows `dev_1`.

5. Start the candidate on the isolated desktop with `--ephemeral` and the
   private home.

   Result: The candidate window opens with no **MACHINES** section in the
   sidebar.

## 6. Tasks

### 6.1 SET — Register and partially update `gpu-box` through `machine` MCP

1. Call the `machine` MCP tool on `<candidate> --browser-mcp` with the private
   home and `operation: "set"` for `gpu-box` (`NVIDIA A40`, `EU-SE-1`,
   `$0.59/h`, `task: "Build release"`, `started_at_millis` set 24 minutes in the
   past, loopback `host`, `port`, `identity_file`, and `known_hosts_file`).

   Result: The tool returns `ok: true`, `live_host_notified: true`, and one
   entry in `machines`.

2. Examine `<home>/machines.json` and the sidebar in the candidate window.

   Result: `<home>/machines.json` has mode `0600`. The **MACHINES** section pins
   at the bottom of the sidebar with `MACHINES · 1`, the total hourly rate, and
   today's cost. The `gpu-box` row shows `Build release · NVIDIA A40`,
   `24m · $0.24`, and a muted outline status dot.

3. Call `machine` with `operation: "set"` for `cpu-box` with the loopback
   `host`, `task: "Unpriced run"`, and no `price_per_hour`.

   Result: The tool returns `ok: true` and stamps `started_at_millis` on
   `cpu-box`. The **MACHINES** header shows `MACHINES · 2` and the cost
   `$0.59/h + ? · $0.24 + ? today`. The `cpu-box` row shows no cost.

4. Put the mouse pointer on the **MACHINES** header row.

   Result: The tooltip shows `Hide machines` and
   `1 running machine has no price`.

5. Call `machine` with `operation: "remove"` and `name: "cpu-box"`.

   Result: The header shows `MACHINES · 1` and `$0.59/h · $0.24 today`
   with no `+ ?`. The tooltip shows only `Hide machines`.

6. Call `machine` with `operation: "set"`, `name: "gpu-box"`, loopback `host`,
   `folder: "/tmp"`, `price_per_hour: ""`, `task: ""`, and
   `started_at_millis: 0`.

   Result: The tool returns `ok: true`, clears `price_per_hour`, `task`, and
   `started_at_millis`, sets `folder` to `/tmp`, and keeps `identity_file`,
   `port`, and `NVIDIA A40 · EU-SE-1`.

### 6.2 OPEN — Open a live SSH `tmux` panel and override `folder`

1. Call the `machine` MCP tool with `operation: "open"` and `name: "gpu-box"`.

   Result: The tool returns `ok: true`, `live_host_notified: true`, a
   `panel_id`, and a `session` name that starts with `hz-`.

2. Examine the board and the `gpu-box` row in the sidebar.

   Result: A new SSH `tmux` panel opens and connects to `gpu-box`, and the
   `gpu-box` status dot in the sidebar turns green.

3. Call `machine` with `operation: "open"` and `name: "gpu-box"` one more time.

   Result: The tool returns the same `panel_id` and opens no second panel.

4. Call `machine` with `operation: "open"`, `name: "gpu-box"`, and
   `folder: "/var/tmp"`.

   Result: A second SSH `tmux` panel opens in `/var/tmp`, and
   `<home>/machines.json` still keeps `folder` set to `/tmp`.

### 6.3 OVERLAY — Add and remove `dev-box` from the Remote Hosts overlay

1. Open the Remote Hosts overlay.

   Result: The Remote Hosts overlay lists `dev-box` from `<home>/.ssh/config`.

2. Right-click the `dev-box` row.

   Result: The context menu shows **Pin to Machines**.

3. Click **Pin to Machines**.

   Result: The header shows `Pinned "dev-box" to Machines`, and the sidebar
   **MACHINES** section adds `dev-box` with watched session `dev_1`.

4. Right-click the `dev-box` row in the Remote Hosts overlay.

   Result: The context menu shows **Remove from Machines**.

5. Click **Remove from Machines**.

   Result: The header shows `Removed "dev-box" from Machines`, and `dev-box`
   leaves the sidebar **MACHINES** section and `<home>/machines.json`.

6. Press `Escape`.

   Result: The Remote Hosts overlay closes.

### 6.4 MENU — Inspect sidebar context menu and workspace placement

1. Right-click the `gpu-box` row in the sidebar.

   Result: The menu shows **Open tmux Shell**, **Open Claude Code in tmux**,
   **Open Codex in tmux**, **Place active workspace here**, and
   **Remove machine**.

2. Click **Place active workspace here**.

   Result: The active workspace row in the sidebar shows `gpu-box`, and the pinned **MACHINES** section stays at the bottom of the sidebar.

3. Click the **MACHINES** header row to fold the section.

   Result: The section folds to the header row and hides `gpu-box`.

4. Click the **MACHINES** header row again.

   Result: The section opens and shows `gpu-box`.

### 6.5 REMOVE — Remove `gpu-box` live through `machine` MCP

1. Call the `machine` MCP tool with `operation: "remove"` and
   `name: "gpu-box"`.

   Result: The tool returns `ok: true`, `live_host_notified: true`, and an
   empty `machines` list.

2. Examine the sidebar and `<home>/machines.json`.

   Result: The **MACHINES** section disappears from the sidebar without a
   restart, and `<home>/machines.json` holds an empty JSON array with mode
   `0600`.

## 7. Pass criteria

- 6.1 shows **MACHINES** live in the sidebar with live uptime, accrued cost,
  and task text, adds `+ ?` and a tooltip count for a running machine that has
  no price, keeps omitted fields on a partial `set` call, and clears
  `price_per_hour`, `task`, and `started_at_millis` when set to `""` or `0`.
- 6.2 opens a live SSH `tmux` panel, focuses the same panel on a repeat `open`
  call, and opens a new panel in `/var/tmp` when `folder` is set while
  `<home>/machines.json` stays unchanged.
- 6.3 adds `dev-box` through **Pin to Machines** with live watched `tmux`
  session `dev_1` and removes it through **Remove from Machines**.
- 6.4 shows all five menu actions, places the active workspace on `gpu-box`,
  keeps **MACHINES** pinned at the bottom of the sidebar, and folds and opens the
  section from its header row.
- 6.5 removes `gpu-box` live from both the sidebar and `<home>/machines.json`.

## 8. Cleanup

1. Stop the candidate and the loopback `sshd` process on the isolated desktop.

   Result: Neither process remains in `ps`.

2. Remove the temporary state path and throwaway SSH keys.

   Result: The temporary folder no longer exists.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
