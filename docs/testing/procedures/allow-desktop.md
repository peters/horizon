---
procedure: allow-desktop
feature: Allow and open the desktop of a computer from Remote Hosts or the command line
platforms: [linux]
cost: none
destructive: yes
secrets: Tailscale SSH access of the test Home to a disposable computer
owner: horizon
---

# Allow desktop test procedure

## 1. Purpose

Check that a person can allow, open and remove the desktop of a computer on
the home. Check that a failure stores nothing.

## 2. Applicability

- Candidate: a build with **Allow desktop** in **Remote Hosts**.
- Platforms: a home on Linux. A home on macOS must not show **Allow desktop**.
- This procedure does not test the input, the lock or the end of a session.
  Use [the unattended desktop procedure](unattended-desktop.md).

## 3. Safety

> **CAUTION:** THIS PROCEDURE GIVES ALL DEVICES WITH FULL ACCESS CONTROL OF
> A COMPUTER. Use a disposable target with synthetic data and a private home.

> **CAUTION:** THIS PROCEDURE OPENS THE SCREEN OF A COMPUTER. A person near
> its screen can see and use the open desktop during the session.

## 4. Equipment and preconditions

- A test home on Linux with a private home folder and an isolated desktop.
- A disposable target `lab` on the same Tailscale network, with the same
  processor type, GNOME 50 and a person who is signed in.
- Tailscale SSH on the target. The rules of the network permit the home to
  sign in as `support` without a web page.
- A second Linux computer `other` on the network without Tailscale SSH.

For the layout only, put a program with the name `tailscale` first in `PATH`.
It prints a synthetic reply for `status --json`. The check always starts
`/usr/bin/ssh` with an empty environment. Thus use a disposable machine, and
replace that file there with a program that exits with 0. Then do ALLOW-01,
ALLOW-02 and ALLOW-05.

## 5. Setup

1. Run the tests that need no target.

   ```sh
   cargo nextest run --locked -p horizon-core -- managed::allow allowed
   cargo nextest run --locked -p horizon-ui -- remote_hosts_overlay::desktop remote_hosts::desktops home_cli::desktops
   ```

   Result: All tests pass.

2. Start the candidate. Open **Remote Hosts**.

   Result: The rows show the computers of the network.

## 6. Tasks

### 6.1 ALLOW-01 — Read the question

1. Move the pointer to the row of `lab`.

   Result: **Allow desktop** shows at the end of the row. The rows of other
   systems, for example a phone, do not show it in **SSH** mode.

2. Type `support@` in the filter. Click **Allow desktop** on `lab`.

   Result: A question below the row names `support`, `lab` and all devices
   with full access. No terminal opens.

3. Press Enter. Then press Escape.

   Result: Enter does nothing. Escape ends the question, and the overlay
   stays open. The folder `managed-desktops` does not exist.

### 6.2 ALLOW-02 — Allow a computer

> **CAUTION:** THE NEXT STEP GIVES THE PERMISSION.

1. Open the question again. Click **Allow and open** in the question. Keep
   the overlay open.

   Result: The row shows **Checking…**. Then the overlay closes and one Device
   panel opens.

2. Examine `managed-desktops/lab`.

   Result: The folder has mode `0700` and only the files `target` and
   `known_hosts`, with mode `0600`. No other folder is beside it.

### 6.3 ALLOW-03 — Refuse a computer

1. Do ALLOW-02 step 1 for `other`.

   Result: A notice tells that Tailscale SSH is off. The row shows **Allow
   desktop** again. `managed-desktops` has no folder for `other`.

2. Change the filter to a user that cannot sign in to a second test target.
   Do ALLOW-02 step 1 for that target.

   Result: A notice tells that the home cannot sign in. No folder stays.

3. Block TCP port 33589 from the home to a third test target in the rules of
   the network. Do ALLOW-02 step 1 for that target.

   Result: After approximately five seconds, a notice tells that the network
   blocks TCP port 33589. The overlay stays open. No folder stays.

4. Remove the permission of `lab`. Do ALLOW-02 step 1 again, but push Escape
   while the row shows **Checking…**.

   Result: The overlay closes. No panel opens. The next time that you open
   the overlay, the row of `lab` shows **Open desktop**.

5. Do step 4 again, but open the overlay again before the check ends.

   Result: The overlay stays open. No panel opens.

### 6.4 ALLOW-04 — Open the desktop

1. Lock the screen of `lab`. Click **Open desktop**.

   Result: The overlay closes. One Device panel opens in the selected
   workspace and shows the desktop without **Open here**.

2. Open **Remote Hosts**. Click **Open desktop** again.

   Result: The same panel gets the focus. No second panel opens.

3. Close the panel.

   Result: The screen of `lab` locks.

### 6.5 ALLOW-05 — Remove the permission

1. Open **Remote Hosts**. Open the menu of the row `lab`. Click **Stop
   allowing desktop**.

   Result: The row shows **Allow desktop** again. The folder `lab` is gone.

### 6.6 ALLOW-06 — Use the command line

1. Run `horizon home desktops allow lab --user support < /dev/null`.

   Result: The command fails. It tells that a person at a terminal is
   necessary. Nothing is stored.

2. Run `horizon home desktops allow lab --user support` in a terminal. Press
   Enter at the question.

   Result: Nothing is changed.

3. Run the command again. Type `y`.

   Result: The command tells that the devices can open the desktop.

4. Run `horizon home desktops`. Then run `horizon home desktops remove lab`
   two times.

   Result: The list shows `lab` and its state, without an address. The second
   removal tells that no allowed computer has this name. The list then has no
   computer.

### 6.7 ALLOW-07 — Use the Desktop mode

1. Open **Remote Hosts**. Push Tab.

   Result: **Desktop** is selected beside **SSH**. There is no **VNC** mode.

2. Select an allowed computer. Push Enter.

   Result: The desktop opens, as in ALLOW-04 step 1.

3. Open the overlay in **Desktop** mode again. Select a Linux computer that is
   not allowed. Push Enter two times. Then push Tab.

   Result: The first Enter shows the question. The second Enter does nothing.
   Tab ends the question and selects **SSH**.

4. Push Tab. Move the pointer to a computer with a different system. Then move
   it to a Linux computer with a tag for a different processor.

   Result: Each row shows **Open VNC**.

5. Click **Open VNC**.

   Result: A Device panel opens through SSH to the VNC port.

6. Right-click an allowed computer.

   Result: The menu has **Open over VNC** and **Save VNC shortcut**.

## 7. Pass criteria

- Only the button in the question and `y` in a terminal give the permission.
- A failure leaves no file.
- One computer has one session.

## 8. Cleanup

1. Remove the permission. Stop the test home. Delete its home folder.

   Result: No profile and no process of the test stays.

## 9. Record of results

Record the commit, the system and the result of each task in the pull request.
