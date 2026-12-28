---
procedure: managed-desktop-panel
feature: Managed desktop in a conversation
platforms: [linux]
cost: none
destructive: yes
secrets: disposable operator key and existing test pairings
owner: horizon
---

# Managed desktop panel test procedure

## 1. Purpose

Check that one conversation can open a managed desktop on an authorized
home. Check which viewers can see the monitor and send input.

## 2. Applicability

Use the candidate Horizon build on a Linux home. Test a graphical home
and a headless home separately. Use the same candidate for both tests.
The target runs GNOME 50 on Wayland. This procedure tests the panel.
It does not install a worker, change site policy or test a login screen.

## 3. Safety

> **CAUTION:** GET AN EXPLICIT REQUEST FROM THE OWNER FOR EACH SHARE.
> The whole monitor can appear without a local picker. All authorized
> paired devices on this home can see it, also outside the conversation.

Use a private test home for one operator only. Trust all local users
and agents that can use its operator key. Stop if you cannot account
for every paired device. Keep the screen lock active. Use synthetic
content only. Keep the desktop contents and input out of logs.

## 4. Equipment and preconditions

- An isolated target with the [managed worker](managed-desktop.md),
  one active unlocked local seat and one logical monitor.
  The administrator must use the direct service command for both test
  sockets, `ExecStart=/usr/libexec/horizon-desktop-host --managed-direct-session`.
  The restricted SSH command and policy stay the same.
- A Home and paired viewers with `direct-desktop-v1`. Each viewer
  needs existing access to the target's Tailscale IPv4 address on TCP
  port 33589. Do not change network policy for this test.
- An administrator who can observe the GNOME indicator, notification
  and service journal on the test target.
- An isolated home with [protected aliases](managed-desktop-transport.md)
  and a test agent in a conversation. Use a second workspace for a
  separate test agent.
- A paired touch screen with **Full access** and a second away device
  with **View & approve**. Both belong to the same test operator.
  See [Device Sync setup](device-sync-setup.md).
- A synthetic editor document with a visible insertion point and
  distinct marks at all four corners of the screen.

Use these aliases for each test home. An alias must match
`[a-z0-9][a-z0-9_-]{0,47}` exactly.

| Alias | Test setup |
| --- | --- |
| `lab-1` | Both the home and the target permit control. |
| `lab-view` | The home permits view access only. |
| `lab-none` | No registration exists. |

## 5. Setup

1. On the isolated build machine, run the panel tests.

   ```sh
   cargo nextest run --locked -p horizon-core -p horizon-ui -- managed_desktop published_device_panel_schema sync_attended_desktop
   ```

   Result: The tests pass for both desktop operations.

2. Open the test conversation on the graphical home.

   Result: The agent can call `device_panel` in its workspace.

3. Call `device_panel` with this input.

   ```json
   {"operation":"list"}
   ```

   Result: No desktop panel exists. The target shows no active share.

Use `device_panel` in the same agent panel for each request unless a
step specifies another caller. Replace `ID` with the returned `panel_id`.
Use `inspect` for up to 30 seconds to check the connection. If a
request times out, list the panels before you do anything else.
Never retry automatically.

## 6. Tasks

### 6.1 PANEL-01 — Check the view on the graphical home

> **CAUTION:** SHARE ONLY THE TEST MONITOR. Each paired viewer can see
> all windows on that monitor.

1. Request the managed desktop without a control option.

   ```json
   {"operation":"managed_desktop","target_id":"lab-1"}
   ```

   Result: A Device panel named **lab-1** opens in the same workspace.
   The sidebar shows **DESK**. The conversation keeps keyboard focus.
   In a manual layout the desktop opens to the right of the conversation.
   Check that the panels do not overlap. Select **Fit active workspace** if necessary.
   The ID starts with `desktop-direct-` and ends with a lowercase UUID.
   The ID alone does not prove a connection.

2. Examine the target.

   Result: GNOME shows a share indicator. The notification shows the
   operator label and **Stop sharing**. No display picker opens.

3. Examine the connection.

   ```json
   {"operation":"inspect","panel_id":"ID"}
   ```

   Result: `connection` becomes `connected`. The endpoint label contains
   the alias. The response omits the SSH route and the identity.
   The owner panel offers **Open here**. It shows no picture yet.

4. Select **Open here**. Make the panel narrow.
5. Select **Fit**.

   Result: All four marks remain visible. The image keeps its proportions.
   The alias, **View only** and **Stop sharing** remain legible.

6. Click the test document in the panel.

   Result: The insertion point does not move. The panel offers no
   **Interact** control.

7. Select **Close here**. Open the linked panel from the conversation
   on the touch screen.

   Result: The same alias and image appear. No new pairing is necessary.
   The viewer shows **View only** or a lock. It cannot take control.

8. On the target, select **Stop sharing**.

   Result: The touch screen loses the picture and input. The stopped
   panel stays in the workspace.

9. Close the stopped panel from its owner.

   ```json
   {"operation":"close","panel_id":"ID"}
   ```

   Result: The panel disappears. The conversation remains open.

### 6.2 PANEL-02 — Check refusals on the graphical home

1. Send each of these inputs as a separate request.

   ```jsonl
   {"operation":"managed_desktop"}
   {"operation":"managed_desktop","target_id":"../lab"}
   {"operation":"managed_desktop","target_id":"lab-1","ssh":{"host":"lab.invalid"}}
   {"operation":"managed_desktop","target_id":"lab-1","identity":{"machine_name":"Other"}}
   {"operation":"managed_desktop","target_id":"lab-1","display":1}
   ```

   Result: The tool refuses each request before it opens a panel.

   > **CAUTION:** CHECK THE TWO TEST ALIASES FIRST. A different
   > registration could permit access to another screen.

2. Send each of these inputs separately.

   ```jsonl
   {"operation":"managed_desktop","target_id":"lab-none"}
   {"operation":"managed_desktop","target_id":"lab-view","request_control":true}
   ```

   Result: A panel can appear before the access check ends. Each panel
   reports a failure without an image, private route or key path.
   No view request, attended session or other transport follows the refusal.

3. Close each failed panel as in PANEL-01 step 9.

   Result: The original panel list returns.

   > **CAUTION:** GET PERMISSION TO CONTROL THE TEST DESKTOP. Input can
   > change the active application.

4. Make the control request from PANEL-03 step 2 on the graphical home.

   Result: The new panel has a different ID. The owner panel has no picture.

5. Select **Open here**. Check that control starts off. Select **Interact**.
6. Click a blank line in the test document.

   Result: The insertion point moves to the selected line.

7. Select **Stop sharing** in the Horizon panel.
8. Close the stopped panel as in PANEL-01 step 9.

   Result: The target shows no active share.

### 6.3 PANEL-03 — Check control from an away device

1. Open a test conversation on the headless home.

   Result: The conversation works with the existing pairing.

   > **CAUTION:** REQUEST CONTROL ONLY FOR THE TEST DOCUMENT. Any viewer
   > with **Full access** can choose control of the active application.

2. Request a new session in that conversation.

   ```json
   {"operation":"managed_desktop","target_id":"lab-1","request_control":true}
   ```

   Result: The panel has a new ID. The worker starts once. The headless
   home draws no local image. Without a viewer, no stream starts.

3. On the touch screen, open the conversation outside full screen.
4. Tap the link for **lab-1** below the conversation header.

   Result: The viewer shows the live desktop. **Take control** is
   available. Control starts off.

5. Tap the document away from the insertion point.

   Result: The insertion point stays in place.

6. Open the same panel on the **View & approve** device.

   Result: The second device cannot display the screen or send input
   while the first viewer holds the grant.

   Leave the panel on both devices. Open it on the **View & approve**
   device alone. Check that it shows the screen without control.
   Leave the panel there. Reopen it on the touch screen.

   > **CAUTION:** USE ONLY SYNTHETIC INPUT. A tap can change the active application.

7. On the touch screen, select **Take control**.
8. Tap a blank line in the test document.
9. Send the text `Sketch 28` with the viewer keyboard.

   Result: All nine characters appear once on the selected line.
   Only the touch screen shows the change. The headless home reports
   `image_displayed: false`.

10. Select **Stop control**.

    Result: Another tap sends no input. The picture remains live.

11. Return to the conversation on the touch screen.
12. Change the text locally on the target.
13. Open the same panel again on the touch screen.

    Result: The viewer shows the new text. No old image or held input
    returns. Control requires a new selection.

14. Turn the touch screen from portrait to landscape.

    Result: The picture keeps its proportions. The title and controls
    remain legible. The viewer stays in view mode.

### 6.4 PANEL-04 — Check ownership, lock and removal

Keep the session from PANEL-03 open.

1. Send each request from the owner panel.

   ```jsonl
   {"operation":"reconnect","panel_id":"ID"}
   {"operation":"screenshot","panel_id":"ID"}
   {"operation":"video","panel_id":"ID","action":"start"}
   ```

   Result: Each request returns `unsupported`. The share stays live.

2. From the agent in the other workspace, request `inspect` for the same ID.

   Result: The request returns `panel_unavailable`.

   > **CAUTION:** CHECK LOCAL ACCESS TO THE TEST ACCOUNT. The worker
   > cannot unlock the desktop.

3. Lock the target locally.

   Result: The indicator disappears. The away device shows an offline
   desktop without the last image or a control option.

4. Unlock the target locally.

   Result: The panel stays offline. The worker does not start again.

5. With the offline panel open on the touch screen, repeat PANEL-01 step 9.

   Result: The viewer leaves the panel. The closure notice names **lab-1**.
   The link disappears from the conversation.

### 6.5 PANEL-05 — Check a fresh request and restart

> **CAUTION:** CHECK THE AUDIENCE AGAIN. A new request can share the
> monitor without a local prompt.

1. Repeat PANEL-01 step 1 on the headless home.

   Result: A fresh ID appears. The previous request for control has no
   effect. The viewer can only view the desktop.

   > **CAUTION:** RESTART ONLY THE TEST HOME. A restart stops all
   > active sessions on that home.

2. Restart the test home with its original private state.

   Result: The managed panel does not return. The target stops the
   share. The registered alias alone starts no session.

### 6.6 PANEL-06 — Close the conversation

> **CAUTION:** USE A DISPOSABLE CONVERSATION. Closing it ends the share
> and removes the test panel.

1. Repeat PANEL-01 step 1 in a new test conversation.
2. Keep the other test conversation open.
3. Close the first conversation.

   Result: Its desktop closes. The target shows no active share.
   The other conversation stays open.

4. Request the same alias from a Shell panel, a Command panel and
   an external caller.

   Result: Each request fails with `caller_unavailable`. The target
   shows no active share.

## 7. Pass criteria

All tasks give the specified results. The owner can place a panel in
the conversation. Only a permitted viewer can choose control. A stopped
session never resumes. No request changes the alias or the site policy.

## 8. Cleanup

1. Close any remaining test panels.

   Result: The target shows no active share.

2. Ask the administrator to examine the test journal.

   Result: The journal shows the operator and access mode for admitted
   sessions and a session end for each. Local refusals start no session.

3. Stop the isolated test homes.

   Result: The operator's regular home and its pairings stay unchanged.

## 9. Record of results

Record the build hashes and the result for each task. Use the
[report template](../reports/TEMPLATE.md) if the run needs a report.
Otherwise, put the results in the pull request. Keep private routes,
credentials, input records and screen contents out of the report.
