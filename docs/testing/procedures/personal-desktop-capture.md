---
procedure: personal-desktop-capture
feature: Local permission for personal desktop capture
platforms: [linux, macos]
cost: none
destructive: yes
secrets: disposable GNOME portal grant
owner: horizon
---

# Personal desktop capture test procedure

## 1. Purpose

Check local enrollment, reuse and removal of permission for one display.
Check that a lock or local stop ends the share.

## 2. Applicability

Use the candidate Linux and macOS adapters. These checks cover the
[adapter contract](../../architecture/personal-desktop-capture.md).
They do not test pairing, network transport or installation.

## 3. Safety

> **CAUTION:** USE ONLY AN ISOLATED DESKTOP AND A DISPOSABLE ACCOUNT.
> The helper can expose all visible windows. Control can change the active application.

Use synthetic content only. Keep the screen lock active. Do not log
the pipes, portal token, picture or input. Do not use a personal display.

## 4. Equipment and preconditions

- For Linux, use GNOME Wayland, an unlocked local session, notification
  banners and a portal with persistent permission. Use the
  [Linux dependencies](../../../crates/horizon-desktop-host/platform/linux/VERIFY.md).
- For macOS, use Apple silicon, macOS 15.2 or later and the Swift compiler.
- For the live cases use a private local test parent with separate pipes.
  On macOS, start the companion from `platform/macos/build.sh`.
  On Linux, use `/usr/bin/python3 -I -B -c` with the source in the order
  from [adapter.rs](../../../crates/horizon-desktop-host/src/adapter.rs).
  Append only the adapter options in each step. Run as the test user.
  Keep standard input open and empty until the first response.
  Do not attach a terminal. Keep standard error separate.

## 5. Setup

1. On the isolated Linux machine, run both commands from the repository root.

   ```sh
   /usr/bin/python3 -I -B crates/horizon-desktop-host/platform/linux/test_host.py -v
   /usr/bin/python3 -I -B crates/horizon-desktop-host/platform/linux/test_host.py --gi-only -v
   ```

   Result: All `PersonalTest` cases pass. Setup starts no capture thread.
   A failed restoration cannot use the SSH preference.

2. On the Mac, run the synthetic test and build the companion.

   ```sh
   bash crates/horizon-desktop-host/platform/macos/test.sh
   bash crates/horizon-desktop-host/platform/macos/build.sh target/debug
   ```

   Result: The tests pass without any screen, event or permission request.
   A view registration cannot authorize control. A link cannot replace a registration.

## 6. Tasks

### 6.1 PERSONAL-01 — Local enrollment

1. In a fresh test account, request `--personal`.

   Result: No `READY` record or image arrives.

2. Request `--personal-setup`. Cancel the local prompt.

   Result: No `READY` record arrives. The adapter exits with an error.

   > **CAUTION:** ALLOW ONLY THE SYNTHETIC DISPLAY.
   > A later connection can use this permission without a new picker.

3. Request `--personal-setup` again. On the Mac, choose **Continue**.
   Allow Screen Recording. If the OS requires a restart, repeat setup after
   the change. On GNOME, select one monitor and **Remember This Selection**.

   Result: Setup writes only `READY view` with LF and exits successfully.
   No picture arrives. Without a reusable GNOME token, setup fails.

4. Request `--personal --control` with the view registration.

   Result: No `READY` record arrives. The view registration is unchanged.

### 6.2 PERSONAL-02 — Display, stop and reuse

> **CAUTION:** KEEP ONLY SYNTHETIC CONTENT ON THE TEST DISPLAY.

1. Request `--personal --video`. Keep the test parent in the background.

   Result: The adapter uses the selected GNOME monitor or the Mac main
   display. GNOME can request permission again. On macOS, no picker
   opens. A local notice includes **Stop sharing**. After `READY view`
   no picture arrives until there is demand.

2. Send `rate 15` with LF. After a complete picture, send `rate 0` with LF.

   Result: The adapter returns `PAUSED`. No later picture arrives.

3. Select **Stop sharing**. Repeat step 1 and lock the test computer.

   Result: Both actions stop the adapter. A locked computer refuses a new request.

4. Unlock locally. Repeat step 1. Switch the active user. On macOS,
   repeat with a change of main display. On GNOME, repeat with
   notification banners disabled before connection.

   Result: The adapter stops or denies the request. It selects no other display.

### 6.3 PERSONAL-03 — Control and removal

> **CAUTION:** REMOVE ONLY THE DISPOSABLE VIEW REGISTRATION.

1. Stop the test parent and remove its test device authorizations.
   Run `--personal-forget` in the same account.

   Result: The adapter exits successfully without output. A view request fails.

   > **CAUTION:** GRANT CONTROL ONLY IN THE ISOLATED ACCOUNT.

2. Repeat setup with `--personal-setup --control`. Approve keyboard
   and pointer access. On the Mac, allow **Accessibility** in
   **System Settings**. Repeat setup if the permission took effect later.

   Result: Only `READY control` with LF arrives. No picture arrives.

3. Request `--personal --control`. Send `rate 15` with LF. After the
   first complete picture, click in a synthetic editor and type a test word.

   Result: The test editor shows the word. The notice identifies control access.

4. Revoke the OS permission. Repeat the test with the parent pipes closed.

   Result: The adapter stops and releases held input. It cannot grant
   control when the OS refuses it.

## 7. Pass criteria

All synthetic tests pass. For live checks, require an explicit local choice,
an exact mode match, a visible stop action and no capture during setup.
Record any live case that could not run separately.

## 8. Cleanup

> **CAUTION:** REMOVE ONLY TEST PERMISSIONS AND TEST DATA.

Stop the test parent. Run `--personal-forget`. Remove the test account's
OS permissions separately. Remove the isolated desktop and test output.
