---
procedure: machine-port-forwarding
feature: Sidebar SSH local port forwarding to Browser panels for registered machines
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Machine port forwarding test procedure

## 1. Purpose

This procedure makes sure that **MACHINES** forwards a remote TCP port over
`ssh -N -L` on `127.0.0.1` and opens a local Browser panel. It also makes sure
that each `ssh -N` child process stops on forward stop, machine removal, and
window close.

## 2. Applicability

- Candidate: a source build or release build with machine port forwarding.
- Platforms: Linux and macOS.
- This procedure does not test: paid cloud machine creation on external
  providers.

## 3. Safety

> **CAUTION:** USE ONLY SYNTHETIC PAGES, THROWAWAY LOOPBACK SSH KEYS, AND A
> PRIVATE HOME. Screenshots and recordings show workspace names, machine names,
> port numbers, and browser content.

## 4. Equipment and preconditions

- A frozen candidate and its SHA-256.
- An isolated desktop (`Xvfb` and `openbox` on Linux) with a private home and
  Chromium installed.
- A loopback `sshd` server on `127.0.0.1` with `AllowTcpForwarding yes` and a
  throwaway `ed25519` keypair.
- An HTTP fixture on `127.0.0.1` that serves a synthetic HTML page.
- A private `<home>/machines.json` file with mode `0600` that registers
  `dev-box` on the loopback `sshd` port.

## 5. Setup

1. Start the loopback `sshd` server and the HTTP fixture on the isolated
   desktop.

   Result: `ssh` connects to `127.0.0.1` without a password prompt, and the HTTP
   fixture answers on its loopback port.

2. Write `<home>/machines.json` with mode `0600` inside the private home.

   Result: `stat` reports permissions `0600` on `<home>/machines.json`.

3. Start the frozen candidate on the isolated desktop with `--ephemeral` and the
   private home.

   Result: The candidate window opens and shows `dev-box` under **MACHINES** in
   the sidebar.

## 6. Tasks

### 6.1 PROMPT — Open the port prompt and check port bounds

1. Right-click the `dev-box` row under **MACHINES**.

   Result: The context menu opens and shows **Forward port to Browser…**.

2. Click **Forward port to Browser…**.

   Result: A port prompt card opens under `dev-box` with quick port buttons
   (`:3000`, `:5173`, `:8080`, `:6006`) and **Forward & Open**.

3. Enter `0` in the port field.

   Result: The port field shows `0`.

4. Click **Forward & Open**.

   Result: The prompt stays open and shows `Enter a port 1–65535` in red.

5. When 16 forwards run (`MAX_PORT_FORWARDS`), open the prompt and click
   **Forward & Open** on a 17th port.

   Result: The prompt stays open and shows
   `Maximum active port forwards reached` in red.

### 6.2 FORWARD — Forward a port and open it in a Browser panel

1. Enter the loopback port of the HTTP fixture in the port field.

   Result: The port field shows the fixture port.

2. Click **Forward & Open**.

   Result: The prompt closes, and an indented forward sub-row appears under
   `dev-box` with a green dot. A Browser panel opens in the active workspace at
   `http://127.0.0.1:<local>` and shows the synthetic page.

3. Left-click the active forward sub-row under `dev-box`.

   Result: Horizon focuses the open Browser panel at `http://127.0.0.1:<local>`
   and does not open a second Browser panel.

### 6.3 STOP — Stop the port forward and check process cleanup

1. Click the `×` button on the forward sub-row.

   Result: The forward sub-row disappears from **MACHINES**. The `ssh -N` child
   process stops, and `127.0.0.1:<local>` refuses new TCP connections.

2. Forward the fixture port again until the forward sub-row shows a green dot.

   Result: The tunnel accepts connections on `127.0.0.1:<local>` again.

3. Close the candidate window.

   Result: The candidate stops within 5 seconds and leaves zero `ssh -N` child
   processes.

## 7. Pass criteria

- The port prompt refuses port `0` and ports above `65535`.
- The port prompt stays open and shows an error when a forward cannot start.
- Each `ssh -N` forward binds `127.0.0.1` only and never `0.0.0.0`.
- **Forward & Open** opens a local Browser panel when the tunnel becomes ready,
  and a second click focuses that Browser panel.
- When a new forward reuses a freed local port, Horizon navigates the open
  Browser panel to the new tunnel.
- When the operator stops a forward, removes a machine, or closes the candidate
  window, each `ssh -N` child process stops.

## 8. Cleanup

1. Stop the HTTP fixture, the loopback `sshd` server, and the isolated desktop.

   Result: No fixture processes remain, and the operator's desktop is untouched.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
