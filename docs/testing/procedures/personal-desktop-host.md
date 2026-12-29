---
procedure: personal-desktop-host
feature: Direct desktop enrollment and connection
platforms: [linux, macos]
cost: none
destructive: yes
secrets: disposable invitation and viewer key
owner: horizon
---

# Personal desktop host test procedure

## 1. Purpose

Check direct access to one computer without a Home. Check that the local
owner can stop a session and remove a saved viewer.

## 2. Applicability

Use the candidate host on GNOME Wayland and macOS. Test the same protocol
on both platforms. This procedure does not test SSH, managed access, VNC
or a public network.

## 3. Safety

> **CAUTION:** USE ONLY AN ISOLATED TEST ACCOUNT AND A SYNTHETIC SCREEN.
> Control allows input in all active applications. Never record the QR
> code, the comparison, the device key or private addresses.

## 4. Equipment and preconditions

- Rust, Cargo and nextest with the [build requirements](../../agents/build.md).
- For the manual checks, use the [capture requirements](personal-desktop-capture.md).
  Use a compatible local controller, a test viewer and an unlocked desktop.
  Both endpoints need an existing private route for TCP 33589.
- Use a new account without an existing pairing, an SSH session or a Home.
  Stop other desktop hosts in this test account.

## 5. Setup

1. Run `cargo build --locked -p horizon-desktop-host`.
2. On macOS, run
   `bash crates/horizon-desktop-host/platform/macos/build.sh target/debug`.
3. Run `target/debug/horizon-desktop-host --personal-serve` in the local
   test account before setup.

   Result: The command fails. There is no listener or screen selection.

## 6. Tasks

### 6.1 PDH-1 — Check the protocol without a display

1. Run `cargo nextest run --locked -p horizon-desktop-host`.

   Result: All applicable tests pass. The `direct::personal` suite uses a
   test listener and private pipes. It does not open a real display.
   It checks the stored record, tunnel loss, timeouts, wrong numbers,
   spent invitations, restart, input, concurrent connections and removal.

2. Run `cargo nextest run --locked -p horizon-desktop-host -- direct::tests`.

   Result: Existing attended connections still require their own grant.

### 6.2 PDH-2 — Check setup and pairing

> **CAUTION:** USE ONLY THE TEST DISPLAY. A paired viewer can see all
> content on that display after it connects.

1. Use the local controller to enable view access. Cancel the operating
   system request. Check that the viewer cannot connect.
2. Repeat setup. Approve access to the test display.

   Result: No viewer receives a picture during setup.

3. Request an invitation. Wait two minutes. Try the expired invitation.

   Result: The host refuses it. No device is saved.

> **CAUTION:** KEEP THE INVITATION PRIVATE. An invitation permits a
> request to pair with this account.

4. Request a new invitation. Scan it on the test viewer.
5. Cancel the comparison on the computer.

   Result: No share starts. A second attempt with that invitation fails.

> **CAUTION:** CHECK THE TWO NUMBERS YOURSELF. Approval gives the selected
> viewer access on later connections.

6. Repeat with a new invitation. Approve only if both numbers match.
7. Connect. Try to send input from the view session.

   Result: The host shows a local sharing notice. The viewer receives the
   synthetic screen. Input cannot change it.

### 6.3 PDH-3 — Check restart and removal

1. Stop locally. Check that the image ends. Close the controller.
2. Start the controller again. Connect with the saved device.

   Result: The computer keeps its identity. The session needs no new pairing.
   The operating system can still require permission.

3. Lock the test desktop during the share.

   Result: The connection ends. The viewer cannot unlock the desktop.

> **CAUTION:** REMOVE ONLY THE TEST DEVICE. A removed viewer needs
> another invitation.

4. Unlock locally. Reconnect. Remove the viewer on the computer.

   Result: The active connection ends. The saved key cannot reconnect.

> **CAUTION:** USE ONLY A DISPOSABLE ACCOUNT. Disable removes all
> personal device records for the desktop user.

5. Disable access. Restart the controller.

   Result: Personal access stays off. The listener stays closed.

> **CAUTION:** USE ONLY A SYNTHETIC TEST APPLICATION. A viewer with
> control can type and click in other applications.

6. Repeat setup and pairing with control. Click a test button in the
   viewer. Stop sharing with the local stop action.

   Result: The button changes once. Later input has no effect.

## 7. Pass criteria

All automated and applicable manual checks pass. Record untested OS
permissions and hardware separately. Never count loopback checks as
physical device tests.

## 8. Cleanup

> **CAUTION:** REMOVE ONLY TEST DATA. Disable removes all saved devices
> for this test account.

1. Turn off access in the controller. Close it.
2. Remove the test computer from the viewer.

   Result: The test user has no active share, saved viewer or listener.

## 9. Record of results

Use the [report template](../reports/TEMPLATE.md) if a report is necessary.
Otherwise, put the results in the pull request. Exclude all private data.
