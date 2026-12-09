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

   Result: The reply has `ok: true`, `away_connected: true`, `active: false`, and `measurements` with the final counters from the run.

### 5.6 SIMLINK-06: Scripted profile and schedule matrix with measurements

1. Call `sync_simulated_link` with `operation: "start"`, `profile: "weak-cell"`, and `duration_secs: 120`, then send synthetic terminal output on the home.

   Result: The away device reconnects through the `weak-cell` proxy and receives the synthetic terminal output.

2. Call `sync_simulated_link` with `{"operation": "status"}` and read `measurements.up` and `measurements.down`.

   Result: The reply has non-zero `bytes_forwarded`, `frames_forwarded`, `frames_delayed`, `delay_p50_ms`, `delay_p95_ms`, `delay_max_ms`, and `first_frame_after_reconnect_ms`.

3. Call `sync_simulated_link` with `{"operation": "reset"}`, send a second synthetic burst, and call `status` again.

   Result: `reset` zeroes all counters while `active` stays `true`, and the second burst increments the counters from zero.

4. Start a 3-step `schedule` (`clean` 20 s, `weak-cell` 20 s, and `custom` with `delay_ms: 220`, `jitter_ms: 30`, `loss_percent: 2.0` for 20 s).

   Result: `status` reports `schedule.step: 1`, `schedule.total_steps: 3`, and `schedule.step_remaining_secs`, and the toolbar badge shows `(1/3)`.

5. Wait for step 2 and call `status`.

   Result: `status` reports `schedule.step: 2` with `profile: "weak-cell"`, and the toolbar badge shows `(2/3)`.

6. Start a `custom` set (`delay_ms: 250`, `jitter_ms: 40`, `loss_percent: 2.5`, `down_kbit: 400`, `up_kbit: 200`, `blackout_every_secs: 15`, `blackout_for_secs: 2`, `duration_secs: 120`).

   Result: The toolbar badge shows `Simulated: custom ...`, and **Settings -> Developer** shows the active custom summary with an enabled **Stop** button.

7. Call `sync_simulated_link` with `{"operation": "stop"}`.

   Result: The reply returns `ok: true`, `active: false`, `measurements.blackout_in_progress: false`, and final counters, and the toolbar badge disappears.

## 6. Pass criteria

- All six tasks (`SIMLINK-01` through `SIMLINK-06`) produce their expected results.
- The away window does not persist the simulated link in `settings.sqlite`.
- No private host names, IP addresses, or credentials appear in screenshots, recordings, or logs.

## 7. Cleanup

1. Stop the away Horizon window, the isolated desktop fixture, and the local loopback home.

   Result: All fixture processes exit and no temporary state remains.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
