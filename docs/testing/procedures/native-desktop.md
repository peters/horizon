---
procedure: native-desktop
feature: Read-only desktop source
platforms: [linux]
cost: none
destructive: no
secrets: temporary pairing code inside the test process
owner: peters
---

# Native desktop test procedure

## 1. Purpose

Check SYNC-207. A paired viewer must get a complete image from one
explicit output. The viewer must have no input to that desktop.

## 2. Applicability

Use Linux with a headless Sway output. This procedure does not cover
GNOME, KDE or capture on macOS.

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

### 6.4 DESK-04 — Check a separate desktop grant

Use the protocol tests on Linux or macOS. No display is necessary.

1. Run `cargo nextest run --locked -p horizon-hub -p horizon-sync-protocol -- sync_desktop`.
2. Check that the local publisher ID and a node request both fail.
3. Check that a viewer can use the same code after those requests.
4. Check that a terminal input closes the viewer connection.
5. Check that an absent grant, a disconnected source and a read-only
   source all prevent control. An ordinary Device keeps its access rules.

## 7. Pass criteria

All tasks give the specified results. The fixed panel ID is
`desktop-stream-screen`. The output name and the socket path stay
on the home. A restart needs a new explicit selection.

## 8. Cleanup

Follow section 8 of the [capture procedure](desktop-capture.md).
