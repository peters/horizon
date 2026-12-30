---
procedure: sync-desktop-list
feature: Allowed desktops of a home on an away device
platforms: [linux, macos]
cost: none
destructive: yes
secrets: SSH access of the test Home to a disposable computer
owner: horizon
---

# Desktop list of a home

## 1. Purpose

Check that an away device gets the list of the computers that a home
allows. Check that the device can open one, and only one of the list.

## 2. Applicability

Use two test instances of Horizon, or one test home and one other away
device. Use a private home folder for each instance.

This procedure does not test the picture, the input or the lock of the
target. Use [the unattended desktop procedure](unattended-desktop.md).

## 3. Safety

> **CAUTION:** THIS PROCEDURE OPENS THE SCREEN OF A COMPUTER.
> Use a disposable target with synthetic data. A person near its screen
> can see and use the open desktop during the session.

Delete the profiles at the end.

## 4. Equipment and preconditions

- A test home with one paired device with **Full access** and one paired
  device with **View & approve**.
- The target and the profile `lab-1` from the setup of
  [the unattended desktop procedure](unattended-desktop.md).

## 5. Setup

1. Run the tests that need no target.

   ```sh
   cargo nextest run --locked -p horizon-sync-protocol --test desktop_targets_v2
   cargo nextest run --locked -p horizon-hub --test home_health_relay
   cargo nextest run --locked -p horizon-core -- allowed
   cargo nextest run --locked -p horizon-ui -- sync_open_desktop sync_desktop_list
   ```

   Result: All tests pass.

2. Copy the folder `managed-desktops/lab-1` to `managed-desktops/lab-2`.
   In `lab-2/target`, change the host to `offline.example`. In
   `lab-2/known_hosts`, change the alias to `horizon-managed-lab-2`.

## 6. Tasks

### 6.1 LIST-01 — Read the list

1. Start the home. Connect the device with **Full access**. Wait one minute.

   Result: The device gets `lab-1` as online and `lab-2` without a state.
   It gets no host name, user, port or key.

2. Set the mode of `lab-2/target` to `0644`. Wait one minute.

   Result: `lab-2` goes away. `lab-1` stays.

### 6.2 LIST-02 — Open a computer

1. Put the keyboard focus in a terminal of the home. Open `lab-1` from the
   device.

   Result: One Device panel opens on the home. The terminal keeps the
   focus. The device gets the picture of the target.

2. Send the same request again with the same panel ID.

   Result: The home has one panel. The picture continues.

3. Send a request for `lab-1` with a new panel ID.

   Result: The home refuses it. The first session continues.

4. Close the viewer. Wait for the end of the session. Open `lab-1` again.

   Result: One new panel replaces the panel that ended.

### 6.3 LIST-03 — Refuse other requests

1. Send a request for `lab-9`.

   Result: The home refuses it and opens no panel.

2. Delete the folder `lab-1`. Send a request for `lab-1` in less than one
   minute.

   Result: The session does not start. The device gets no picture.

3. Send a request for `lab-2` from the device with **View & approve**.

   Result: The home refuses it and opens no panel.

### 6.4 LIST-04 — Lose the home

1. Stop the home.

   Result: The list goes away on the device. It does not show old states.

2. Start the home again.

   Result: The list comes back.

## 7. Cleanup

1. Delete the folder `managed-desktops` of the test home.
2. Stop the test instances. Delete their home folders.

## 8. Results

Record the commit, the operating systems and the result of each task in
the pull request.
