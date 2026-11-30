---
procedure: device-panel-host-identity
feature: Host identity discovery for device_panel and cast MCP callers
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device panel host identity test procedure

## 1. Purpose

This procedure makes sure that `device_panel` and `cast` resolve the active
candidate window for local Shell panels and external local MCP callers, keep
viewer ownership separate between sessions, and refuse ambiguous or absent
hosts.

## 2. Applicability

- Candidate: a frozen debug build of one exact commit, `<candidate-commit>`.
- Platforms: Linux with Xvfb, openbox and x11vnc; macOS with a dedicated desktop
  session for the `device_panel` tasks.
- This procedure does not test:
  - Physical Apple TV video output.
  - SSH tunnel host-key refusal, covered by
    [device-panel-ssh-trust](device-panel-ssh-trust.md).

## 3. Safety

> **CAUTION:** START THE VNC SERVER ONLY ON LOOPBACK OF AN ISOLATED DESKTOP. A
> VNC server bound outside loopback exposes the test display to the network.

## 4. Equipment and preconditions

- `Xvfb`, `openbox`, `x11vnc`, `xterm` and `python3` on Linux.
- A frozen candidate at `$SMOKE_BIN/horizon` with recorded SHA-256.
- An empty state path `$STATE` with private mode `0700`.

## 5. Setup

1. Create the state path `$STATE/home` with mode `0700` and `$STATE/horizon.yaml`.

   Result: `$STATE/home` exists with mode `0700`.

2. Start an isolated target display `:98` and an `xterm` window on `:98`.

   Result: Display `:98` shows the `xterm` window.

3. Start a loopback VNC server for `:98` on port `5998`:

   ```sh
   x11vnc -norc -no6 -display :98 -localhost -rfbport 5998 -viewonly -forever -shared -nopw -noxdamage -noshm
   ```

   Result: `127.0.0.1:5998` accepts loopback VNC connections.

4. Start an isolated desktop `:99` with `openbox`.

   Result: Display `:99` is ready for the candidate window.

## 6. Tasks

### 6.1 H01 — Refusal when no candidate window runs

1. Start `$SMOKE_BIN/horizon --browser-mcp` with `HOME=$STATE/home` and unset
   `HORIZON_BROWSER_ACTOR`, `HORIZON_PANEL_ACTOR` and
   `HORIZON_BROWSER_HOST_INSTANCE`, then call `device_panel` with
   `{"operation":"list"}`.

   Result: The reply has `status: "failed"` and `code: "host_unavailable"`.

### 6.2 H02 — External MCP session opens and renders a Device panel

1. Start the candidate on `:99`:

   ```sh
   DISPLAY=:99 HOME=$STATE/home "$SMOKE_BIN/horizon" --config "$STATE/horizon.yaml" --ephemeral
   ```

   Result: One candidate window opens on `:99` and writes one `0600` file in
   `$STATE/home/.horizon/runtime/live-hosts/`.

2. In the external `--browser-mcp` session of H01, call `device_panel` with
   `{"operation":"create","endpoint":"127.0.0.1:5998"}`.

   Result: The reply returns `status: "panels"` with `owned_by_caller: true` and
   one `panel_id`. The candidate window on `:99` shows the new Device panel.

3. Poll `device_panel` with `{"operation":"inspect","panel_id":"<panel_id>"}` at
   one-second intervals up to five seconds.

   Result: The reply shows `connection: "connected"`, `image_received: true` and
   `image_displayed: true`.

4. On Linux, call `cast` with `{"operation":"sources"}` in the same external MCP
   session.

   Result: The reply lists the active workspace and `source: {"kind": "application"}`
   with `requires_user_approval: true`.

### 6.3 H03 — Ownership isolation between external MCP sessions

1. Start a second `$SMOKE_BIN/horizon --browser-mcp` process with `HOME=$STATE/home`
   and no Horizon panel environment variables, then call `device_panel` with
   `{"operation":"close","panel_id":"<panel_id>"}`.

   Result: The reply has `status: "failed"` and `code: "not_owner"`. The Device
   panel stays open on `:99`.

### 6.4 H04 — Ambiguous host refusal and Shell panel disambiguation

1. Start a second candidate window on `:97` with the same `HOME=$STATE/home` and
   `--ephemeral --blank`.

   Result: Two `0600` lease files exist in
   `$STATE/home/.horizon/runtime/live-hosts/`.

2. In the external `--browser-mcp` session, call `device_panel` with
   `{"operation":"list"}`.

   Result: The reply has `status: "failed"` and `code: "ambiguous_host"`.

3. From the Shell panel of the first candidate window, start
   `$SMOKE_BIN/horizon --browser-mcp` and call `device_panel` with
   `{"operation":"list"}`.

   Result: The Shell panel supplies `HORIZON_PANEL_ACTOR` and
   `HORIZON_BROWSER_HOST_INSTANCE`. The reply has `status: "panels"` and lists
   `<panel_id>` with `owned_by_caller: false`.

4. Stop the second candidate window by its process ID.

   Result: The second candidate process exits.

5. In the first external `--browser-mcp` session, call `device_panel` with
   `{"operation":"close","panel_id":"<panel_id>"}`.

   Result: The reply has `status: "closed"`, one `0600` lease file remains in
   `$STATE/home/.horizon/runtime/live-hosts/`, and the Device panel closes on
   `:99`.

## 7. Pass criteria

- H01: External `device_panel` returns `host_unavailable` when no candidate
  window runs.
- H02: External `device_panel` opens, connects and displays the VNC desktop in
  the active candidate window without `HORIZON_BROWSER_*` environment
  variables, and `cast` keeps `requires_user_approval: true` on application
  capture.
- H03: A second external MCP session receives `not_owner` when it tries to close
  the first session's viewer.
- H04: External `device_panel` returns `ambiguous_host` while two candidate
  windows share one home, a Shell panel in the first window still resolves its
  own host, and external `device_panel` works again after the second window
  stops.

## 8. Cleanup

1. Stop the first candidate window, `x11vnc`, `xterm`, `openbox` and both
   `Xvfb` processes by their exact process IDs.

   Result: Display `:98`, display `:99` and `$STATE/home/.horizon/runtime/live-hosts/`
   have no active processes or lease files left.

2. Remove `$STATE`.

   Result: Temporary smoke files are removed.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
