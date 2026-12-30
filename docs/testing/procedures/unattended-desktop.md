---
procedure: unattended-desktop
feature: Unattended desktop of your own account
platforms: [linux]
cost: none
destructive: yes
secrets: SSH access of the test Home to a disposable computer
owner: horizon
---

# Unattended desktop

## 1. Purpose

Check that a person can open the desktop of a locked computer without
its password. Check that the computer locks again after the session.

## 2. Applicability

Use a Linux or macOS Home for the client tests. A session needs a Linux
Home and a Linux target with the same processor type. The target needs
GNOME 50 on Wayland.

## 3. Safety

> **CAUTION:** THIS PROCEDURE UNLOCKS A SCREEN AND CONTROLS A COMPUTER.
> Use a disposable target with synthetic data. A person near its screen
> can see and use the open desktop during the session.

The profile has no expiry. Each full device of the Home can control the
target. Delete the profile at the end.

## 4. Equipment and preconditions

- A private Home with an agent conversation and one paired viewer.
- The complete Horizon package on the Home. `horizon-desktop-host` must
  be in the same folder as `horizon`.
- A target where the test account is signed in to GNOME. Set a screen
  lock.
- SSH access from the Home to that account, and the Ed25519 host key of
  the target from a trusted source.
- Existing access from the viewer to the Tailscale IPv4 address of the
  target on TCP port 33589.

## 5. Setup

1. Run the tests that need no target.

   ```sh
   cargo nextest run --locked -p horizon-core -- device::attended
   timeout 25s /usr/bin/python3 -I -B crates/horizon-desktop-host/platform/linux/test_host.py -v
   ```

   Steps 2 to 5 make the profile by hand. To test **Allow desktop**, use
   [the allow desktop procedure](allow-desktop.md) instead.

2. Make the folder `managed-desktops/lab-1` in the Home directory of
   Horizon. Set mode `0700` on both folders.
3. Write the file `target` with this text. Set mode `0600`.

   ```text
   horizon-unattended-v1
   host desktop.example
   port 22
   user support
   access control
   acknowledge all-paired-devices-can-view-and-full-can-control
   ```

4. Write the file `known_hosts` with one line. Set mode `0600`.

   ```text
   horizon-managed-lab-1 ssh-ed25519 <public host key of the target>
   ```

5. If the private network does not authenticate the Home, put a dedicated
   Ed25519 private key in the file `identity`. Set mode `0600`. Do not add
   a public key file.

## 6. Tasks

### 6.1 UNATT-01 — Open a locked computer

1. On the target, lock the screen. Run
   `loginctl show-session <id> -p LockedHint`.
   - **Result:** The value is `yes`.
2. Call `device_panel` in the conversation.

   ```json
   {"operation":"managed_desktop","target_id":"lab-1","request_control":true}
   ```

3. Open the panel on the viewer. Select **Take control**. Type in the
   test field.
   - **Result:** The desktop appears without a password. The text appears.
   - **Result:** The target shows the notification with **Stop sharing**.
4. Wait for longer than the idle lock time of the target.
   - **Result:** The desktop stays open.
5. Close the panel.
   - **Result:** `LockedHint` is `yes` within 5 seconds.
6. Open the panel again.
   - **Result:** The folder `~/.local/lib/horizon/unattended` on the
     target has one file. Its time did not change.

### 6.2 UNATT-02 — Leave an open computer open

1. Unlock the target locally. Open and close a session.
   - **Result:** The target stays unlocked.
2. Open a session. Lock the target locally.
   - **Result:** The session ends. The target stays locked.
3. Open a session. Select **Stop sharing** on the target.
   - **Result:** The session ends.

### 6.3 UNATT-03 — Refuse a wrong request

1. Lock the target. Repeat the request without `request_control`.
   - **Result:** The panel shows an error. The target stays locked.
2. Change one character of the host key in `known_hosts`. Request control.
   - **Result:** The panel shows an error. The target stays locked.
3. Correct the key. Sign the user out of GNOME on the target. Request
   control.
   - **Result:** The panel tells you to check the GNOME sign-in.

### 6.4 UNATT-04 — Leave the session without a viewer

1. Lock the target. Open a session. Stop the viewer. Keep the panel.
   - **Result:** The target locks again after two minutes.
2. Open a session. Stop the network of the Home.
   - **Result:** The target locks again within three minutes, without a
     message from the Home.

### 6.5 UNATT-05 — Restart the computer

Do this task only on a target with automatic login.

1. Restart the target. Wait until SSH answers and the screen is locked.
   Open a session.
   - **Result:** The desktop appears without a person at the target.

## 7. Pass criteria

- [ ] A locked target opened without a password and locked again.
- [ ] An open target stayed open.
- [ ] Each refused request left the target locked and gave no picture.
- [ ] The target had one private copy of the helper.

## 8. Cleanup

1. Close the panels. Delete the folder `managed-desktops/lab-1`.
2. On the target, delete `~/.local/lib/horizon/unattended`.
3. Make sure that the target is locked.

## 9. Record of results

Write the commit, the GNOME version, the time from the request to the
picture and the result of each task in the pull request.
