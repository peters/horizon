---
procedure: direct-desktop-viewer
feature: Direct desktop on an away device
platforms: [linux, macos]
cost: none
destructive: yes
secrets: disposable test pairing
owner: peters
---

# Direct desktop on an away device

## 1. Purpose

Check SYNC-217. After **Open here**, a visible Device can receive
pictures directly from the helper. Only a viewer with a current grant and an explicit choice
can send input. A disconnect clears the picture and control.

## 2. Applicability

Use the candidate for the home and the away desktop. Use a helper
that supports the direct protocol. This procedure checks the subscriber.
It does not measure video latency or authorize a deployment.

## 3. Safety

> **CAUTION:** USE ONLY DISPOSABLE TEST ACCOUNTS AND A TEST MONITOR.
> An authorized viewer can see the entire monitor. Control can affect
> any application that has focus.

Keep the test on the approved private network. Do not record session
codes, input, network addresses, proofs or certificate digests.

## 4. Equipment and preconditions

- Use an isolated home and a separate away desktop with private state.
- Use disposable pairings with **Full access** and **View & approve**.
  See the [setup procedure](device-sync-setup.md).
- Use a test helper that the away desktop can reach through the
  tailnet on TCP port 33589. Use the existing approved route.
- Use an authorized synthetic display with a test document and
  a visible clock. Use one viewer at a time, except in VIEW-04.
- Use a separate ordinary Device for the baseline.

## 5. Setup

1. Run the subscriber tests on the isolated build machine.

   ```sh
   cargo nextest run --locked -p horizon-core -- sync_direct_desktop
   ```

   Result: The tests pass. A direct watch produces a grant request.
   Only the ordinary Device goes into the watch on the hub.
   The loopback tests use a private TLS server. If its fingerprint is
   incorrect, it must receive no proof. With the correct fingerprint,
   the first image arrives before input. A button press and release
   stay in order during pointer movement.

2. Open the ordinary Device on the away desktop.

   Result: The picture appears. The panel starts in **View only**.

## 6. Tasks

### 6.1 VIEW-01 — Check a visible panel

> **CAUTION:** SHARE ONLY THE TEST MONITOR. Check all paired devices
> on the home before you permit access.

1. Request an authorized direct desktop from the test conversation.
   Use [HOST-03](attended-desktop.md) or [PANEL-03](managed-desktop-panel.md).
2. Show the panel on the away desktop with **View & approve**.
   Wait for 5 seconds.

   Result: The panel shows **Open here** and no picture.

3. Select **Open here**.

   Result: The clock changes in the panel. **Interact** stays unavailable.

4. Keep the panel visible for 15 seconds.

   Result: The picture continues past the first 12-second grant.

5. Make the panel smaller.
6. Select **Fit active workspace**.

   Result: The entire image fits the panel. No old picture appears.

7. Show a different panel in full screen.
8. Return to the desktop panel.

   Result: The panel shows **Open here** and no picture.

9. Select **Open here**. Then select **Close here**.

   Result: A fresh image appears with control off. After **Close here**,
   the picture disappears and the panel shows **Open here**.

10. Move the test panel out of view.

### 6.2 VIEW-02 — Check input and loss of permission

> **CAUTION:** PERMIT CONTROL ONLY ON THE TEST DISPLAY. A key can
> change data in any application that has focus.

1. Start a fresh share with a control grant on the test helper.
2. Select **Open here** in the panel with **Full access**.

   Result: The first image appears with control off.

3. Select **Interact**.
4. Click the test document in the image.
5. Type a short test word.

   Result: The test document shows the word once. The pointer
   selects the correct position after a resize.

6. Stop the share on the helper.

   Result: The image disappears. The panel shows **Open here**.
   The viewer cannot send input.

7. Start the away desktop again with the same private profile.

   Result: The cached board cannot restore the picture or control.

### 6.3 VIEW-03 — Check loss of a connection

> **CAUTION:** USE ONLY A DISPOSABLE PAIRING. Revocation removes
> the access of the selected away device.

1. Repeat steps 1 through 5 of VIEW-02.
2. Revoke the test device on the home.

   Result: The last image disappears. Control turns off.
   The viewer cannot send a command from the old session.

3. Examine the results of the subscriber tests in section 5.

   Result: A missing capability, a refused request or a missed
   renewal gives no access. A late reply or image cannot restore
   the connection. A new grant uses a different proof and request ID.
   If the socket stops during renewal, the final reply clears the
   pending close for that request only. The direct path creates no
   input record.

### 6.4 VIEW-04 — View from several devices at the same time

Use two paired viewers. Name them `Viewer A` and `Viewer B`. Use a hub
with `direct-desktop-viewers-v1` and a helper of the candidate.

1. Select **Open here** on Viewer A. Wait for the picture.
2. Select **Open here** on Viewer B.

   Result: The clock changes on both viewers. Viewer A can have a short
   stop. After a maximum of 5 seconds, Viewer A shows
   `Also connected: Viewer B` and Viewer B shows
   `Also connected: Viewer A`. The panel on the home shows both names.

3. Wait for 15 seconds. Do not touch the viewers.

   Result: The clock continues on both viewers.

4. Select **Open here** in the panel on the home.

   Result: The home also shows the picture. Both viewers add the name of
   the home to their list.

5. Select **Close here** on Viewer A.

   Result: The picture on Viewer B continues. After a maximum of
   5 seconds, the name of Viewer A disappears from Viewer B.

6. Stop the network of Viewer B for 15 seconds.

   Result: The picture on the home continues.

7. Do steps 1 and 2 again with an older helper that permits one viewer.

   Result: Viewer B says that the connection was refused while Viewer A
   had the desktop open, and that an older desktop helper accepts only one
   device. The picture on Viewer A continues.

## 7. Pass criteria

All tasks give the specified results. The ordinary Device keeps its
usual transport. The direct panel never uses a relay.

## 8. Cleanup

1. Stop the test helper and the test sessions.

   > **CAUTION:** REMOVE ONLY DISPOSABLE TEST PROFILES. The next
   > step removes all data in the selected profiles.

2. Remove the private profiles that this test created.

## 9. Record of results

Record the builds, roles, test names and results in the pull request.
Use only synthetic visual evidence. Report an untested live case
separately from a test with an isolated channel.
