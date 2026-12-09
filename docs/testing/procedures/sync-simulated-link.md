---
procedure: sync-simulated-link
feature: Device Sync simulated network UI and MCP control
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync simulated network test procedure

## 1. Purpose

This procedure proves that a person on an away desktop can turn on a simulated network profile in Settings, see the warning badge in the toolbar and popover, observe slower echo in a mirrored terminal panel, and stop the simulation with one click or through MCP.

## 2. Applicability

- Candidate: any build that includes the Developer Settings section, the toolbar simulated-link badge, and the `sync_simulated_link` MCP tool.
- Platforms: Linux (isolated desktop smoke fixture) and macOS desktop.
- This procedure does not test: kernel `tc netem` shaping (`sync-link-simulator.md`) or home-side shaping.

## 3. Equipment and preconditions

- A frozen candidate `horizon` binary and its recorded SHA-256 hash.
- On Linux: the isolated desktop fixture (`scripts/device-smoke/serve.py --native-view`) with `Xvfb`, `openbox`, `xdotool`, and `ffmpeg`.
- A local loopback home (`horizon home run` on `127.0.0.1`) paired with an away Horizon window using synthetic terminal panels only.

## 4. Setup

1. Start a local loopback home in a private `HORIZON_HOME` directory with a synthetic shell panel.

   Result: The home listens on `127.0.0.1` and prints a single-use pairing code.

2. Start an away Horizon window on the isolated desktop fixture and pair it with the loopback home.

   Result: The away window shows the mirrored terminal panel from the home and the Device Sync chip shows connected status.

## 5. Tasks

### 5.1 SIMLINK-01: Disabled state without an away connection

1. Open **Settings** and select **Developer** in a Horizon window that is not connected as an away device.

   Result: The **Simulate network** card shows the controls disabled and displays one line that says the feature is available only while connected to a home as an away device.

### 5.2 SIMLINK-02: Start simulation from Settings and inspect toolbar badge

1. On the connected away window, open **Settings** and select **Developer**.

   Result: The **Simulate network** card lists `Off` and all nine canonical profiles (`clean`, `mid-haul`, `long-haul`, `satellite`, `lossy-mobile`, `blackout`, `train`, `weak-cell`, `geo-satellite`) with their numeric summaries, plus durations `15 min`, `1 h` (default), and `4 h`.

2. Select `satellite` and click **Start**.

   Result: The card shows `Active` and the remaining time. A warning-colored badge (`Simulated: satellite 60 min`) appears next to the Device Sync chip in the toolbar.

3. Close **Settings** and type in the mirrored terminal panel.

   Result: Characters echo to the mirrored terminal panel with visible delay compared to the direct link.

### 5.3 SIMLINK-03: Popover banner and one-click stop

1. Click the Device Sync toolbar chip to open the popover.

   Result: The popover shows a warning banner with the active profile, its numeric summary, the remaining time, and a **Stop** button.

2. Close the popover and click the warning badge (`Simulated: satellite ...`) in the toolbar.

   Result: The warning badge disappears at once, the away connection reconnects directly, and typing echo returns to direct speed.

### 5.4 SIMLINK-04: Memory-only behavior across restart

1. Start `mid-haul` in **Settings -> Developer**, then quit and restart the away Horizon window in the same private home.

   Result: After restart, no simulated link badge appears and **Settings -> Developer** shows `Off`.

### 5.5 SIMLINK-05: MCP `sync_simulated_link` operations and typed errors

1. Call `sync_simulated_link` with `{"operation": "status"}` against the running away window.

   Result: The reply has `ok: true`, `away_connected: true`, and `active: false`.

2. Call `sync_simulated_link` with `{"operation": "start", "profile": "satellite", "duration_secs": 900}`.

   Result: The reply has `ok: true`, `away_connected: true`, `active: true`, `profile: "satellite"`, and `remaining_secs` near `900`.

3. Call `sync_simulated_link` with `{"operation": "start", "profile": "invalid"}` and with `{"operation": "start", "profile": "satellite", "duration_secs": 10}`.

   Result: The replies fail with typed error codes `unknown_profile` and `duration_out_of_bounds`.

4. Call `sync_simulated_link` with `{"operation": "stop"}`.

   Result: The reply has `ok: true`, `away_connected: true`, and `active: false`.

## 6. Pass criteria

- All five tasks (`SIMLINK-01` through `SIMLINK-05`) produce their expected results.
- The away window does not persist the simulated link in `settings.sqlite`.
- No private host names, IP addresses, or credentials appear in screenshots, recordings, or logs.

## 7. Cleanup

1. Stop the away Horizon window, the isolated desktop fixture, and the local loopback home.

   Result: All fixture processes exit and no temporary state remains.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
