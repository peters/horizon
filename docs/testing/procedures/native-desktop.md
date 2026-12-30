---
procedure: native-desktop
feature: Desktop source and shared desktop disconnect
platforms: [linux]
cost: none
destructive: yes
secrets: disposable pairing or temporary test code
owner: peters
---

# Native desktop test procedure

## 1. Purpose

Check SYNC-207. A paired viewer must get a complete image from one
explicit output. The viewer must have no input to that desktop.
Check SYNC-210 and SYNC-216 separately. A stopped desktop must leave
no picture or input on the away desktop. Only one viewer can hold a
direct grant. Check SYNC-218 with an older publisher. A retired
conversation desktop must stay offline beside a working foreground share.

## 2. Applicability

Use Linux with a headless Sway output for DESK-01 through DESK-03.
For DESK-04 and DESK-05, use the test platform in the linked host
procedure. Use a disposable away desktop for DESK-05.
For DESK-07, use the direct helper and an isolated graphical Home.
DESK-06 and DESK-08 use only Rust tests on Linux or macOS. Skip the
display setup and cleanup for these two tasks.

## 3. Safety

> **CAUTION:** USE ONLY A DISPOSABLE TEST SESSION. All paired devices
> can see the entire output. Do not select a personal display.

## 4. Equipment and preconditions

Use the [build tools](../../agents/build.md), Sway and the Linux
`script` utility. Use a private test home with no existing services.
The live test uses temporary credentials and a local hub on a free port.

## 5. Setup

1. Follow [the capture procedure](desktop-capture.md) through DC-1.
   Keep the private compositor and the shell variables for this test.
2. Set the private output to 1920 × 1080.

   ```bash
   export XDG_RUNTIME_DIR="${runtime:?}" WAYLAND_DISPLAY="${socket:?}"
   unset WAYLAND_SOCKET WAYLAND_DEBUG HORIZON_BROWSER_ROOT
   swaymsg -s "$runtime"/sway-ipc.*.sock output HEADLESS-1 mode 1920x1080
   ```

   Result: The command reports success.

## 6. Tasks

### 6.1 DESK-01 — Check the source and the relay

1. Run the tests from the checkout.

   ```sh
   cargo nextest run --locked -p horizon-core -- device::desktop
   cargo nextest run --locked -p horizon-ui -- sync_desktop_share
   ```

   Result: The tests pass. A viewer with **Full access** cannot enable
   input. A late frame after a pause cannot replace the new image.
   The source stops on a conflict with an existing panel.
   The foreground test stays on the ignore list until DESK-02.

### 6.2 DESK-02 — Check the foreground home

> **CAUTION:** VERIFY THE PRIVATE DISPLAY AND THE TEST OUTPUT.
> The test pairs a temporary viewer and shares the entire output.

1. Run the end-to-end test in a foreground terminal.

   ```sh
   HORIZON_TEST_DISPOSABLE_SWAY=HEADLESS-1 script -qec \
     'cargo test --locked -p horizon-ui --bin horizon sync_desktop_share_from_foreground_sway -- --ignored --nocapture --test-threads=1' /dev/null
   ```

   Result: One test passes. The home shows **Shared desktop** next to
   the command panel. The paired viewer gets a 640 × 360 JPEG.
   The source dimensions are 1920 × 1080. The viewer cannot enable
   **Interact**. Only the command panel remains in the saved board.

### 6.3 DESK-03 — Check the fallback and the limits

1. Run the Device Sync tests with the original Device panel tests.

   ```sh
   cargo nextest run --locked -p horizon-core -p horizon-ui -- device
   ```

   Result: The existing Device tests pass. The VNC panel keeps its
   own endpoint and input permission. A desktop capture error
   disables the shared source. It cannot change the VNC connection.

2. Check the command without a foreground terminal in a private home.

   ```sh
   cargo run --locked -p horizon-ui --bin horizon -- home run --share-desktop HEADLESS-1 </dev/null
   ```

   Result: The process rejects the request. No share starts.

### 6.4 DESK-04 — Check the desktop grant

1. Run `cargo nextest run --locked -p horizon-sync-protocol -- sync_desktop`.
2. Check that a missing grant, a disconnected source and a read-only
   source all prevent control. An ordinary Device keeps its access rules.
3. Follow the [host procedure](attended-desktop.md) to check that the
   helper cannot issue a pairing code or start a Home listener.

### 6.5 DESK-05 — Check the open viewer after a disconnect

1. Run the tests on the isolated build machine.

   ```sh
   cargo nextest run -p horizon-core -p horizon-ui -- synced_desktop_
   ```

   Result: Revocation removes the decoded picture and the texture.
   A late frame cannot enable input or restore the picture.

   > **CAUTION:** SHARE ONLY AN ISOLATED TEST MONITOR. Use disposable
   > test accounts and synthetic content. All paired viewers can see it.

2. Open an authorized desktop as in [HOST-03](attended-desktop.md)
   or [PANEL-03](managed-desktop-panel.md). Use an away desktop
   with **Full access**. Keep the panel open.
3. Put a visible mark in the test document. Confirm the mark on
   the away desktop. Make the panel smaller. Select **Fit active workspace**.
4. Stop sharing on the target. Leave the viewer open.

   Result: The desktop shows **Disconnected**. The image and
   the mark disappear. The panel says that control is off.
   The viewer cannot send input. The **Interact** button must
   stay hidden until the viewer receives a new image.

   > **CAUTION:** REPEAT ONLY WITH A DISPOSABLE PAIRING. The next
   > action removes access for that device.

5. Start a new authorized test share. Revoke the test device on the Home
   while the mark is visible.

   Result: The viewer has no picture or input. A cached board cannot
   restore either one. After the test, remove the disposable profiles.

### 6.6 DESK-06 — Check direct connection grants

Use a test machine with the [build tools](../../agents/build.md).
This task uses temporary local accounts in a private test hub.
It needs no display, network change or desktop worker.

1. In the repository root, run
   `cargo nextest run --locked -p horizon-sync-protocol -p horizon-hub -- sync_direct_desktop`.

   Result: The wire tests accept a numeric target and its certificate
   digest only in `Ready`. Invalid IDs, service addresses and invalid
   proof lengths fail. A mixed watch keeps only the other panels.
2. Examine the result of the tests for access and renewal.

   Result: Only the requester gets the reply. A second viewer cannot
   take the grant. A viewer with **View & approve** can request a view.
   It cannot request control. A renewal without a reply cannot extend
   the 12-second limit.
3. Examine the revoke, replacement, storage and blocked writer tests.

   Result: The publisher gets a close request after a revoke.
   A queued grant cannot reach a new connection. A blocked writer
   discards the old grant. A direct input action creates no input row.

These tests cover the protocol and the hub. They do not prove a direct
TLS connection, video delivery or input on a target.

### 6.7 DESK-07 — Check exclusive viewing on a direct panel

1. Run the tests on the isolated build machine.

   ```sh
   cargo nextest run --locked -p horizon-core -p horizon-ui -- sync_direct_desktop_
   ```

   Result: An incompatible helper or hub cannot start a paired stream.
   An old grant cannot supply a new offer after a publisher reconnect.
   In `sync_direct_desktop_local_video_uses_only_the_configured_home_and_codec`,
   the JPEG option excludes the decoder path. In
   `sync_direct_desktop_watch_uses_the_configured_limit_without_raising_relay_rates`,
   a focused direct panel requests 30 fps at the default limit.
   The ordinary Device still requests 10 fps.

   > **CAUTION:** SHARE ONLY THE SYNTHETIC DISPLAY. Each authorized
   > viewer can request the complete screen.

2. Start a view request on a graphical Home as in [HOST-03](attended-desktop.md)
   or [PANEL-01](managed-desktop-panel.md). Approve the attended request.
3. Leave the owner panel visible. Inspect it before opening a viewer.

   Result: The ID starts with `desktop-direct-`. The panel offers
   **Open here**. Inspection supplies no image.

4. Select **Open here**. Try to open the same panel on the paired viewer.
   On an away desktop, select **Open here** in the panel.

   Result: Only the local panel has a picture. The paired device cannot
   use a relay to bypass the active grant.

5. Leave the panel on the paired device. Hide the local panel.
6. Change the test document on the target. Reopen the local panel.

   Result: The local picture stays clear. The panel offers **Open here** again.

7. Open the panel on the paired device. Examine the local panel.

   Result: Only the paired device shows the changed document.
   **Open here** is unavailable while that viewer holds the grant.

8. Select **Stop sharing** in the owner panel.

   Result: Both panels have no image or input. No second helper starts.

### 6.8 DESK-08 — Reject a retired conversation desktop

1. Run these tests on the isolated build machine. The tests use
   temporary storage and local connections.

   ```sh
   cargo nextest run --locked -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- sync_direct_desktop_ sync_attended_desktop_
   ```

   Result: An older publisher can list `desktop-stream-<uuid>`. The
   panel keeps its name. It has zero dimensions, no connection and
   no control. The local client cannot create a share with this ID.

2. Examine `sync_direct_desktop_mixed_watch_keeps_the_foreground_and_ordinary_panels`
   and `sync_direct_desktop_has_no_frame_watch_or_input_relay`.

   Result: Device and browser watches keep their other valid targets.
   Neither conversation ID format accepts a demand, a frame, a frame
   acknowledgment or an input action on the relay.

3. Examine `sync_direct_desktop_older_peer_can_watch_the_foreground_but_cannot_relay_a_retired_share`.

   Result: The older viewer receives the foreground image. The hub
   rejects a frame for the retired panel with `invalid_frame`.

4. Examine `sync_direct_desktop_rejects_relay_input_before_sqlite` and
   `sync_direct_desktop_upgrade_refuses_queued_desktop_actions_and_preserves_ordinary_input`.

   Result: A new action for either conversation ID creates no input
   row. An older queued action gets `Refused`. Ordinary input still
   reaches its target.

5. Examine `sync_direct_desktop_subscriber_refuses_retired_actions_after_upgrade`.

   Result: The away device reopens the SQLite cache. It refuses saved
   actions for both conversation ID formats and clears their payloads.
   Ordinary actions retain their order and sequence numbers.

6. Examine `sync_direct_desktop_subscriber_filters_old_and_direct_targets_without_losing_other_watches`
   and `sync_direct_desktop_home_rejects_retired_registrations_and_conversation_demand`.

   Result: The old image disappears. The Home omits retired panels.
   A direct watch can request a grant. Only ordinary Devices and
   the foreground source can request frames from the Home.

## 7. Pass criteria

All tasks give the specified results. The foreground panel ID is
`desktop-stream-screen`. Each conversation request gets a new ID.
The output name and the socket path stay on the home. A restart of
the foreground source needs a new explicit selection.

## 8. Cleanup

Follow section 8 of the [capture procedure](desktop-capture.md).
