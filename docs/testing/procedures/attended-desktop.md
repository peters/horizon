---
procedure: attended-desktop
feature: One selected desktop with optional control
platforms: [linux, macos]
cost: none
destructive: no
secrets: temporary viewer code
owner: peters
---

# Attended desktop test procedure

## 1. Purpose

Check that the host shares only one display. Verify local consent, viewer
access, picture updates and the release of held input.

## 2. Applicability

Use the source build on GNOME Wayland or macOS 15.2 or later.
Use a Sync viewer with support for Device panels and the desktop grant.
This procedure does not enable unattended access or a login screen.

## 3. Safety

> **CAUTION:** Use only a disposable account and a synthetic display.
> All windows on that display are visible. Control can change the account
> and type in the active app on another display. Keep the code private.

Keep the machine unlocked for consent. Never disable a lock or use a
personal desktop to perform the test. Do not send a code in a report.

## 4. Equipment and preconditions

Use the [build tools](../../agents/build.md). On GNOME, use the
[adapter requirements and tests](../../../crates/horizon-desktop-host/platform/linux/VERIFY.md).
On macOS, install the command line tools for the system SDK. For control,
use a disposable machine with Accessibility access for the helper.
If the system requests screen recording access, use only the test account.

## 5. Setup

1. Run these commands in the repository root.

   ```sh
   cargo test --locked -p horizon-desktop-host
   cargo build --locked -p horizon-desktop-host
   ```

2. On macOS, build the local companion in the same private directory.

   ```sh
   bash crates/horizon-desktop-host/platform/macos/test.sh
   bash crates/horizon-desktop-host/platform/macos/build.sh target/debug
   ```

3. Run `target/debug/horizon-desktop-host --help`.
4. Prepare a test document, a second display with a different color and
   a test viewer on loopback. Keep the terminal in the foreground.

## 6. Tasks

### 6.1 HOST-01 — Check the default session

1. Run `target/debug/horizon-desktop-host`. Cancel the system picker.
   Check that the host exits without a code.
2. Run the command again.

   > **CAUTION:** Share only the test display. Use only a trusted viewer.

3. Select one display. Pair the viewer with the displayed address and code.
4. Open **Shared desktop**. Check the image, pointer and a window resize.
   The other display must stay hidden. Check that input has no effect.
5. Check that a second viewer cannot redeem the same code.
6. Close the viewer connection. Check that the host exits.

### 6.2 HOST-02 — Check local permission and the viewer

1. Run `target/debug/horizon-desktop-host --control`. Deny control.
   Check that no code appears. On GNOME, also test with
   **Allow Remote Interaction** off.

   > **CAUTION:** Use only a test account. The viewer can operate this
   > account. Do not give the code to another person.

2. Run the command again. On macOS, choose **Allow control**. On GNOME,
   enable **Allow Remote Interaction**. Select the test display.
3. Pair a viewer. Open the Device. Check that input is off at first.
4. Enable interaction. Click each corner, type text, drag and scroll.
   Check the positions on both normal and high density displays.
5. Pause the watch during a drag. Start it again. The old frame and
   the held button must be gone. Repeat with a modifier key.
6. Hold a modifier without more input for eleven seconds. Check that
   the adapter releases it. Check the same case for a mouse button.
7. Stop interaction. Check that the picture updates and clicks have no effect.
8. Lock the test account. Check that sharing stops and does not resume
   on unlock. Repeat with the local stop control and with Ctrl+C.
9. Start again without flags. The default must still be view only.
   The old code and the saved viewer connection must fail.

### 6.3 HOST-03 — Check address selection

1. Without an active tailnet, add `--tailnet`. Check that the host
   refuses to give a code.

   > **CAUTION:** Use only two authorized test peers on a private tailnet.
   > This option adds a listener. The code grants access to the display.

2. With the tailnet active, run `target/debug/horizon-desktop-host --tailnet`.
3. Select the synthetic output. Check that listeners use only loopback
   and active tailnet addresses. Pair the second peer. Repeat HOST-01.
4. Verify that a start without `--tailnet` listens on loopback only.

## 7. Pass criteria

All applicable tests pass. No other workspace, prompt, file or terminal
is available. A denied grant, an old frame and a disconnected viewer
cannot cause input. The existing [foreground output](native-desktop.md)
stays read-only. An independent fallback never starts automatically.

## 8. Cleanup

1. Stop the host with Ctrl+C. Check that the child process and listeners
   are gone. Close the test viewer.
2. Check that the normal Home and saved board are unchanged.

## 9. Record of results

Record the build, OS, display scale, viewer type, transport and results.
Identify all simulated permissions and skipped checks. Do not include
private addresses, codes, real screen contents or account names.
