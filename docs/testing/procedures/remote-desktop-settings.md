---
procedure: remote-desktop-settings
feature: Personal Remote Desktop in Settings
platforms: [linux, macos]
cost: none
destructive: yes
secrets: disposable desktop pairings and a private invitation
owner: horizon
---

# Remote Desktop in Settings

## 1. Purpose

Check direct access to one computer without a home. Check approval, stop,
removal and the state after a restart.

## 2. Applicability

Use the graphical candidate on Linux with GNOME Wayland or on macOS.
Use a compatible viewer. This test excludes managed computers and SSH.

## 3. Safety

> **CAUTION:** USE ONLY A DISPOSABLE DESKTOP. A viewer can see all
> windows on the selected screen. Control can change the active application.

Use a new operating system account and private application state.
Keep the lock active. Use synthetic content. Exclude QR codes, numbers,
device IDs and addresses from evidence. Never record the private pipes.

## 4. Equipment and preconditions

- A private test computer with Horizon and the matching
  `horizon-desktop-host` beside it. On macOS, include `horizon-desktop-macos`.
- The [Linux adapter](../../../crates/horizon-desktop-host/platform/linux/VERIFY.md)
  or [macOS adapter](../../../crates/horizon-desktop-host/platform/macos/VERIFY.md).
- Two disposable viewers on the same private Tailscale network as the computer.
  Use an existing permitted route.
- A synthetic document with a visible insertion point.

## 5. Setup

1. Run the tests on an isolated build machine.

   ```sh
   cargo nextest run --locked -p horizon-core -p horizon-ui -- personal_desktop remote_desktop
   ```

   Result: The tests pass without a live viewer.

2. Start the graphical candidate with no home.
3. Open **Settings**. Search for **QR**. Select **Remote Desktop**.

   Result: The section shows **Off**. **Allow control** is off.
   No screen selection dialog opens.

## 6. Tasks

### 6.1 RD-01 — Local permission and pairing

1. Select **Turn on** and refuse permission in the system dialog.

   Result: No viewer can connect. The page shows the permission instructions.

   > **CAUTION:** ALLOW ONLY THE SYNTHETIC SCREEN. A paired viewer can
   > reconnect while Horizon runs and the computer is unlocked.

2. Select **Turn on**. On GNOME, select the test screen in the system dialog.
   On macOS, check that the main display contains only test data.
   Allow screen recording if the system requests it.
   On GNOME, select **Remember This Selection**. On macOS, if necessary,
   allow access in **System Settings** and try again.
3. Select **Create QR code**. Select **Cancel**.
4. Repeat step 3 but wait for two minutes instead of canceling.

   Result: Each invitation disappears. No device appears.

   > **CAUTION:** SCAN ONLY WITH THE TEST VIEWER. The invitation is private.

5. Create a new QR code. On the first viewer, select **My computers**,
   and then **Add computer**. Scan the code.

   Result: The QR code disappears. Both screens show the same number.
   The viewer has no access yet.

6. Close Settings. Open **Remote Desktop** again.

   Result: The number disappears. The viewer has no access.

   > **CAUTION:** CHECK THE TWO NUMBERS BEFORE APPROVAL. A wrong choice
   > can give another device access to this screen.

7. Repeat step 5. If the numbers match, select **Allow**.
8. Open the screen on the viewer. Try to move the insertion point.

   Result: The list shows one paired device. The viewer shows the test
   document. The insertion point does not move.

### 6.2 RD-02 — Visibility, stop and restart

1. Resize the window from 1500 × 900 to 800 × 600.
2. Close Settings.

   Result: The controls stay within the window. **Stop sharing** stays
   visible during the session.

3. Select **Stop sharing**.

   Result: The viewer loses the picture. The pairing remains.

4. Restart Horizon normally. Reconnect from the paired viewer.
5. Lock the test computer locally.

   Result: The viewer loses the picture. The viewer cannot unlock the computer.

6. Unlock the test computer locally. Quit Horizon.
7. Start Horizon with `--ephemeral`. Leave Settings closed.

   Result: No helper starts automatically.

### 6.3 RD-03 — Remove a device and turn off access

1. Restart Horizon normally. Open **Settings** → **Remote Desktop**.
2. Repeat RD-01 step 7 with the second test viewer.
3. Select **Remove** for the first device. Select **Cancel**.

   Result: Both devices remain in the list.

   > **CAUTION:** REMOVE ONLY THE FIRST TEST DEVICE. It will need a new pairing.

4. Select **Remove** for that device. Select **Remove device**.
5. Try to reconnect from each viewer.

   Result: Only the second viewer can reconnect.

   > **CAUTION:** TURN OFF ONLY THE TEST COMPUTER'S REMOTE ACCESS.
   > This action stops sharing and removes all pairings and saved permission.

6. Select **Turn off**. Select **Turn off and remove all**.
7. Restart Horizon normally.

   Result: No helper starts automatically. Neither viewer can reconnect.
   The page shows **Off** and no paired device.

   > **CAUTION:** ALLOW CONTROL ONLY FOR THE TEST DOCUMENT.
   > Input can change the active application.

8. Select **Allow control**. Repeat RD-01 steps 2 and 7.
9. On the viewer, choose control. Move the insertion point.

   Result: The test document receives the action. Local stop ends access.

### 6.4 RD-04 — Failure cases

1. Use a separate test copy of Horizon without its helper.
2. Open **Remote Desktop**.

   Result: The page tells you to reinstall the application.

3. Repeat with the complete application on an isolated desktop without Tailscale.
4. Select **Turn on**.

   Result: The page gives network instructions. No other transport starts.

### 6.5 RD-05 — Start with the session chooser

1. Run `cargo nextest run -p horizon-ui -- remote_desktop_resume_waits_for_a_session_choice`.

   Result: Both chooser variants request one check after selection.
   The test uses no real helper.

2. Return to the test computer and profile from RD-03 step 9.
   Keep the paired viewer from that step. Open **Settings** → **General**.
   Set **When the window is closed** to **Quit Horizon**. Save the change.
3. Start a second instance with the same profile. Leave the session
   chooser open. Quit the first instance. Wait for its helper to exit.

   Result: The second instance has no helper while the chooser is open.

   > **CAUTION:** RESUME ONLY THE TEST SHARE. Check that the selected
   > display still contains only test data.

4. Select **Open New Session**. Leave **Settings** closed.
5. Connect from the paired viewer.

   Result: The computer starts one helper. The viewer can see the test
   display. **Stop sharing** ends the share.

   > **CAUTION:** REMOVE ONLY DISPOSABLE PAIRINGS.

6. Turn off access and confirm. Repeat steps 3 and 4.

   Result: No helper starts in the second instance.

## 7. Pass criteria

All applicable results match. Record each untested case. A test with
synthetic helper replies proves only the user interface.

## 8. Cleanup

> **CAUTION:** REMOVE ONLY DISPOSABLE DATA. Other users can lose access
> if you remove their pairings.

1. Repeat RD-03 step 6 on each enabled test computer.
2. Quit the test applications.
3. Remove the private test state.

   Result: No test helper, pairing or invitation remains.

## 9. Record of results

Record the build, platform and task results. Use the
[report template](../reports/TEMPLATE.md) if the run needs a permanent record.
Otherwise, put the results in the pull request. Keep the evidence private
until you remove all sensitive content.
