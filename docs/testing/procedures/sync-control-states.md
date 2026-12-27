---
procedure: sync-control-states
feature: Device Sync toolbar control states, failure classification, and popover status banners
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync control states and banners test procedure

## 1. Purpose

This procedure proves that the toolbar control and the **Device Sync** popover
show distinct states for all `A4` states, the `Not connected` state in `A3`
after **Stop being home** when saved homes remain available, and the three
status banners. It covers requirement `SYNC-50` and `SYNC-85` of
[the sync contract](../../architecture/sync-contract.md).

## 2. Applicability

- Candidate: a build that includes `crates/horizon-ui/src/app/sync/ui/state.rs`,
  `crates/horizon-ui/src/app/sync/ui/chip.rs`,
  `crates/horizon-ui/src/app/sync/ui/health.rs`, and
  `crates/horizon-ui/src/app/sync/ui/banners.rs`.
- Platforms: Linux desktop or `Xvfb` with `openbox` and `xdotool`; macOS for
  unit and local desktop checks.
- This procedure does not test: guided setup screens `H1`–`H3`, `A1`, `A3`, or
  multi-home switching.

## 3. Safety

> **CAUTION:** USE PRIVATE TEMPORARY DIRECTORIES ONLY. If a test writes into
> `~/.horizon`, it changes saved settings or credentials.

## 4. Equipment and preconditions

- Rust toolchain version 1.95 or newer.
- Candidate `horizon` and `horizon-hub` binaries (debug or release).
- Private temporary directories under `/tmp` for the hub, home instance, and
  away instance.
- Synthetic home and device names only, for example `cloud-node` and `laptop`.

## 5. Setup

1. Record the SHA-256 digest of the `horizon` and `horizon-hub` binaries.

   Result: You have both digests for the test record.

2. Make isolated temporary directories under `/tmp` for the hub, home, and away
   instances.

   Result: No state touches the real `~/.horizon` directory or real tailnet
   devices.

3. Start the isolated `horizon-hub` or an in-process home service on loopback
   with synthetic home name `cloud-node`.

   Result: The hub accepts WebSocket connections on `127.0.0.1:<port>/sync`.

## 6. Tasks

### 6.1 CTRL-01 — Unit and integration state classification checks

1. Run the `control_states` test module in `horizon-ui`.

   ```bash
   cargo test -p horizon-ui control_states -- --nocapture
   ```

   Result: All tests pass. The tests prove all eight `A4` states, dynamic
   toolbar button width bounds, all three banners with **Retry** click output,
   live `RefusedPairingCode` and `RemovedDevice` classification, `retry_now`
   backoff wakeup, and toolbar and popover output for `guided_setup: false` and
   `guided_setup: true`.

### 6.2 CTRL-02 — Idle and connecting states

1. Start the away candidate with sync enabled and no configured home or hub.

   Result: The toolbar control shows `Sync` with a muted dot. When you open the
   popover, the header pill shows `Not set up`. Horizon starts no sync worker
   thread and writes no sync file.

2. Start a pairing or reconnect action while the worker thread connects.

   Result: The toolbar control shows `Sync...` with an amber dot. When you open
   the popover, the header pill shows `Connecting...`.

### 6.3 CTRL-03 — Refused pairing code

1. Pair the away candidate against `cloud-node` with a wrong or expired code,
   for example `AAAA-BBBB`.

   Result: The toolbar control shows `Sync · Error` with a red dot and red
   border, never neutral `Sync`. When you open the popover, the header pill
   shows `Error` and the text
   `This code does not work. Make a new code on the home.`

### 6.4 CTRL-04 — Unreachable home and Retry action

1. Set the away candidate to a saved home `cloud-node` on a closed loopback
   port with no server on that port.

   Result: The toolbar control shows `Sync · Error` with a red dot and red
   border. When you open the popover, the header pill shows `Error` and the red
   banner shows title `Cannot reach cloud-node`, text
   `Make sure that Tailscale is on.`, and a **Retry** button.

2. Start the home service on that port.

   Result: The loopback port accepts WebSocket connections.

3. Click **Retry** in the red banner.

   Result: The subscriber wakes from reconnect backoff at once without UI-thread
   I/O and connects or reports the next authentication state.

### 6.5 CTRL-05 — Connected home and home offline

1. Pair the away candidate with a valid code from `cloud-node`.

   Result: The mirrored workspace appears. The toolbar control becomes wider to
   fit `cloud-node` with a green dot. The popover header pill shows `Connected`.

2. Set the window of the away candidate to 1600, then 900, then 800 pixels
   wide. Then set it to 1600 pixels again.

   Result: At 1600 pixels and at 900 pixels, the toolbar shows **Horizon**, the
   tagline and the frame-rate reading at the left of the search field. At
   800 pixels, the tagline does not show and the frame-rate reading stays. The
   Sync control stays at each width, and no control overlaps the search field.
   At 1600 pixels again, the tagline comes back.

3. Stop `cloud-node` while the away candidate stays open.

   Result: The toolbar control shows `cloud-node · Offline` with a muted dot.
   The mirrored board keeps its last terminal output. When you open the popover,
   the header pill shows `Offline` and the amber banner shows
   `cloud-node is offline` with text
   `You see its last output. The board connects again when the home starts.`

### 6.6 CTRL-06 — Home removed this device

1. Start `cloud-node` again.

   Result: `cloud-node` accepts connections on its loopback port.

2. Revoke the away device on `cloud-node`.

   Result: The hub disconnects the away session and rejects reconnect with HTTP
   `401`. The away toolbar control shows `Sync · Error` with a red dot and red
   border. When you open the popover, the header pill shows `Error` and the text
   `The home removed this device. Pair again to connect.`

### 6.7 CTRL-07 — Home mode counts and Tailscale off banner

1. Run a Horizon instance in Home mode with Tailscale off and zero online away
   devices.

   Result: The toolbar control shows `Home` with a green dot. When you open the
   popover, the header pill shows `Home` and the amber banner shows
   `Tailscale is not on` with text
   `Other devices cannot reach this home. Start Tailscale on this computer.`

2. Connect two away devices to the home.

   Result: While home health is `Healthy`, the toolbar control shows `Home` and
   `2 devices` with a green dot, and shows the warning or alert health badge
   instead when home health is `Busy` or `Overloaded`. When you open the
   popover, the header pill shows `Home · 2 online`.

### 6.8 CTRL-08 — Mirror workspace layout presets

1. On the home instance, open a workspace with at least two terminal panels and
   click **Rows** in its layout toolbar.

   Result: The home panels arrange in rows. On the **Full access** away
   instance, the mirror workspace toolbar shows **Rows** as selected.

2. On the **Full access** away instance, click **Grid** in the mirror workspace
   toolbar.

   Result: The away instance sends `ArrangeWorkspaceAction` to the home. The
   home workspace switches to **Grid**, and the away mirror updates to **Grid**
   from the home summary.

3. On the **Full access** away instance, click **Default** in the mirror
   workspace toolbar.

   Result: The home workspace switches to manual placement (`Default`), and the
   away mirror toolbar shows **Default** as selected.

4. Pair a second away instance with the **View & approve** role and inspect the
   mirror workspace toolbar.

   Result: The mirror toolbar shows the home's active preset as selected. The
   layout buttons are disabled and clicks send no action.

### 6.9 CTRL-09 — Not connected state in A3 after Stop being home

1. On an away device with at least one saved home, open **Device Sync** (`A3`).
2. Click **Use this computer as a home** under **Homes**.

   Result: Horizon shows the inline local-board prompt.

3. Accept the inline local-board prompt.

   Result: The toolbar control shows `Home` and the popover opens in Home mode.

4. Click **Stop being home**.

   Result: Horizon shows the inline stop prompt.

5. Click **Stop home**.

   Result: Horizon stops the home service and returns the toolbar control to
   `Sync`. When you open **Device Sync**, screen `A3` shows the `Not connected`
   pill and lists each saved home so you can select one to connect again.

## 7. Pass criteria

- Tasks `CTRL-01` through `CTRL-09` pass with no regressions.
- Every refused code, removed device, and unreachable failure shows
  `Sync · Error` in the toolbar, never neutral `Sync`.
- Toolbar labels widen for home names and clamp cleanly within the toolbar
  width bounds.

## 8. Cleanup

1. Stop the temporary `horizon`, `horizon-hub`, `openbox`, and `Xvfb`
   processes.

   Result: No test process runs.

2. Delete the temporary `/tmp` state directories.

   Result: No temporary files stay on disk.

## 9. Record of results

Put the test results and animated GIF in the pull request body. If a formal
qualification record is necessary, write a report in `docs/testing/reports/`
from [the report template](../reports/TEMPLATE.md). Keep private evidence out of
the repository.
