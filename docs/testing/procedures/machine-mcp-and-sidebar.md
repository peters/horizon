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

This procedure makes sure that the `machine` MCP tool registers, opens, lists,
and removes remote machines, and that the sidebar **MACHINES** section updates
live without a restart.

## 2. Applicability

- Candidate: a source build or release build with the `machine` MCP tool and
  sidebar **MACHINES** section.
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

2. Start the candidate on the isolated desktop with `--ephemeral` and the
   private home.

   Result: The candidate window opens with no **MACHINES** section in the
   sidebar.

## 6. Tasks

### 6.1 SET — Register `gpu-box` through `machine` MCP

1. Call the `machine` MCP tool on `<candidate> --browser-mcp` with the private
   home and `operation: "set"` for `gpu-box` (`NVIDIA A40`, `EU-SE-1`,
   `$0.59/h`, loopback `host`, `port`, `identity_file`, and `known_hosts_file`).

   Result: The tool returns `ok: true`, `live_host_notified: true`, and one
   entry in `machines`.

2. Examine `<home>/machines.json` and the sidebar in the candidate window.

   Result: `<home>/machines.json` has mode `0600`, and the sidebar shows
   **MACHINES** with count `1`, `gpu-box`, `NVIDIA A40 · EU-SE-1`, `$0.59/h`,
   and a muted outline status dot.

### 6.2 OPEN — Open a live SSH `tmux` panel and check status dot

1. Call the `machine` MCP tool with `operation: "open"` and `name: "gpu-box"`.

   Result: The tool returns `ok: true`, `live_host_notified: true`, a
   `panel_id`, and a `session` name that starts with `hz-`.

2. Examine the board and the `gpu-box` row in the sidebar.

   Result: A new SSH `tmux` panel opens and connects to `gpu-box`, and the
   `gpu-box` status dot in the sidebar turns green.

3. Call `machine` with `operation: "open"` and `name: "gpu-box"` one more time.

   Result: The tool returns the same `panel_id` and opens no second panel.

### 6.3 MENU — Inspect sidebar context menu and workspace placement

1. Right-click the `gpu-box` row in the sidebar.

   Result: The menu shows **Open tmux Shell**, **Open Claude Code in tmux**,
   **Open Codex in tmux**, **Place active workspace here**, and
   **Remove machine**.

2. Click **Place active workspace here**.

   Result: The active workspace row in the sidebar shows `gpu-box`.

### 6.4 REMOVE — Remove `gpu-box` live through `machine` MCP

1. Call the `machine` MCP tool with `operation: "remove"` and
   `name: "gpu-box"`.

   Result: The tool returns `ok: true`, `live_host_notified: true`, and an
   empty `machines` list.

2. Examine the sidebar and `<home>/machines.json`.

   Result: The **MACHINES** section disappears from the sidebar without a
   restart, and `<home>/machines.json` holds an empty JSON array with mode
   `0600`.

## 7. Pass criteria

- 6.1 shows **MACHINES** live in the sidebar with `gpu-box`,
  `NVIDIA A40 · EU-SE-1`, and `$0.59/h` without a restart or manual refresh.
- 6.2 opens a live SSH `tmux` panel with a green status dot on `gpu-box` and
  focuses the same panel on a repeat `open` call.
- 6.3 shows all five menu actions and places the active workspace on `gpu-box`.
- 6.4 removes `gpu-box` live from both the sidebar and `<home>/machines.json`.

## 8. Cleanup

1. Stop the candidate and the loopback `sshd` process on the isolated desktop.

   Result: Neither process remains in `ps`.

2. Remove the temporary state path and throwaway SSH keys.

   Result: The temporary folder no longer exists.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
