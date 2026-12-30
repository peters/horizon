---
procedure: attended-desktop
feature: One selected desktop with optional control
platforms: [linux, macos]
cost: none
destructive: yes
secrets: disposable SSH key and local portal restore token of the test account
owner: peters
---

# Attended desktop test procedure

## 1. Purpose

Check that the host shares only one display. Verify local consent, viewer
access, picture updates and the release of held input.

## 2. Applicability

Use the source build on GNOME Wayland or macOS 15.2 or later.
Use `--stdio` over private pipes only for HOST-01 and HOST-02.
A conversation desktop cannot use this test profile.
HOST-03 and HOST-04 use a separate test home with paired viewers.
HOST-04 needs a GNOME portal that can remember control.
Use a helper with `--direct` support for both conversation tests.
Each viewer must already have private access to TCP port 33589 at the
helper's Tailscale IPv4 address. The helper cannot unlock a screen.

## 3. Safety

> **CAUTION:** Use only a disposable account and a synthetic display.
> All windows on that display are visible. Control can change the account
> and type in the active app on another display. Use no real data.

Keep the machine unlocked for consent. Never disable a lock or use a
personal desktop to perform the test. Keep input, pictures and portal
tokens out of logs. Use a fresh account without a saved selection.
Trust all SSH callers who can run the helper as that user.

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
4. Prepare a synthetic document on a disposable desktop.

## 6. Tasks

### 6.1 HOST-01 — Check the protocol and local selection

1. Run `target/debug/horizon-desktop-host --tailnet`. Check that it
   refuses the old option. It must not issue a code or start a Home.
2. Run `target/debug/horizon-desktop-host --stdio` from an interactive
   terminal. It must refuse terminal input.
3. Save this test as `probe.py` outside the repository.

   ```python
   import subprocess
   import sys

   with subprocess.Popen(["target/debug/horizon-desktop-host", "--stdio"],
                         stdin=subprocess.PIPE, stdout=subprocess.PIPE) as host:
       def send(line):
           host.stdin.write(line + b"\n")
           host.stdin.flush()
       reply = host.stdout.readline(64)
       if "cancel" in sys.argv:
           assert not reply and host.wait(timeout=5) != 0
           sys.exit(0)
       assert reply == b"READY view\n"
       send(b"rate 5")
       def frame(line):
           kind, width, height, size = line.split()
           assert kind == b"JPEG" and 0 < int(size) <= 16 * 1024 * 1024
           assert 0 < int(width) <= 3840 and 0 < int(height) <= 2160
           data = host.stdout.read(int(size))
           assert len(data) == int(size) and data.startswith(b"\xff\xd8")
       frame(host.stdout.readline(64))
       send(b"rate 0")
       while (line := host.stdout.readline(64)) != b"PAUSED\n":
           frame(line)
       send(b"stop")
       host.wait(timeout=5)
   ```

4. Run `timeout 150s python3 /path/to/probe.py cancel`. Click **Cancel**.
   The probe must finish without a frame.

   > **CAUTION:** Select only the synthetic screen. All windows on that screen are visible.

5. Run `timeout 150s python3 /path/to/probe.py`. Select one screen.
   The probe must read a JPEG and a pause reply. The worker must exit.
6. Run the probe again. A new selection must be necessary.

### 6.2 HOST-02 — Check the input boundary

1. Run the tests from section 5. Check the command limits and consent mode.
2. On GNOME, follow the [GNOME session steps](../../../crates/horizon-desktop-host/platform/linux/VERIFY.md#gnome-session).
   On macOS, follow the [input checks](../../../crates/horizon-desktop-host/platform/macos/VERIFY.md).
3. Close the parent process during selection. Check that the picker closes.
   Lock the test session after selection. The host must stop.

### 6.3 HOST-03 — Open a desktop from a conversation

1. Build Horizon on a private test machine. Use an isolated Home with a
   test agent panel and a paired viewer. Check that the ordinary Device
   viewer and the browser remain separate.

   > **CAUTION:** Use only a disposable display user on a test host.
   > The selected screen becomes visible to authorized viewers in this Home.

2. Install the worker in `~/.local/lib/horizon/horizon-desktop-host`
   for that user. On macOS install the companion beside it.
   Use a trusted direct host name and an existing SSH key. Check that
   `ssh -F none -o BatchMode=yes -o StrictHostKeyChecking=yes lab.example true`
   works. Replace `lab.example` with the test host.

   > **CAUTION:** Do not use a private screen or enter a password.
   > Use only synthetic text in the test document.

3. In the agent panel call `device_panel` with this input:

   ```json
   {"operation":"desktop","ssh":{"host":"lab.example"},"identity":{"machine_name":"Lab desktop"}}
   ```

4. Check for **Lab desktop** in the same workspace before selection.
   Cancel the picker. Check that the panel shows no frame. A reconnect,
   recording or agent screenshot must fail. Close the panel.
5. Repeat step 3. Select the synthetic screen. Select **Open here**.
   Check for **View only**,
   an updated picture, correct proportions after resize and a correct
   **Fit** view. Check that the sidebar says **DESK**. The VNC label
   must stay on VNC panels. Hide the panel and open it on the paired viewer only.
   Check that the picture updates. Close the panel.

   > **CAUTION:** Control can operate any focused app of this test user.

6. Repeat with `"request_control":true`. Allow local interaction.
   Check for a fresh `desktop-direct-` ID. Open the panel on the paired
   viewer. Check that an initial tap sends no input.
   Choose **Interact** or **Take control**. Click and type in the test
   document. Check that the keyboard hint and image fit in a narrow
   panel. A read-only viewer must not have this option.
7. Close the last view. Change the document and open a view again.
   Check that no old picture or held key returns. Lock the display.
   The viewer must lose its picture and input. Restart the Home.
   The panel must not return. Check that no new pairing was necessary.
8. Run `cargo nextest run --locked -p horizon-core -p horizon-hub -p horizon-sync-protocol -p horizon-ui -- attended_desktop device::attended`.

### 6.4 HOST-04 — Remember control on GNOME Wayland

Use the test account and the installed helper from HOST-03.
Keep one viewer with **Full access** and one read-only viewer.

> **CAUTION:** USE ONLY THE DISPOSABLE ACCOUNT. Any SSH caller who can
> run the helper as that user can request control without another prompt.
> All authorized viewers in the home can see the selected monitor.

1. As the GNOME desktop user, run this command on the display machine.

   ```sh
   "$HOME/.local/lib/horizon/horizon-desktop-host" --remember-control
   ```

   Result: The helper saves a preference and exits without a prompt.
   It starts no panel or listener.

2. Repeat HOST-03 step 3 with `"request_control":true`.

   Result: The GNOME picker opens. The viewer has no picture or input.

3. Check that the picker offers **Remember This Selection**.
   If the option is absent, cancel the request.
   In that case, record the restore test as unavailable and follow
   the [older portal check](../../../crates/horizon-desktop-host/platform/linux/VERIFY.md#portal-without-a-restore-token)
   in place of steps 4 through 19.

   > **CAUTION:** SELECT ONLY THE SYNTHETIC DISPLAY. Control can change
   > any active application of the test account.

4. Select one monitor.
5. Enable **Allow Remote Interaction**.
6. Enable **Remember This Selection**.
7. Click **Share**. Open the panel on one paired viewer.

   Result: The viewer shows the selected desktop.

8. Close the panel.
9. Repeat the view-only request from HOST-03 step 3.

   Result: The picker opens. The request cannot use the saved control grant.

10. Cancel the request.

    > **CAUTION:** CHECK THE VIEWERS IN THE HOME. The next request can
    > show the monitor without another local prompt.

11. Repeat step 2. Open the new panel on the viewer with **Full access**.

    Result: The portal restores the selected monitor. The panel has a new ID.
    No viewer has control at first. The read-only viewer cannot select control.

    > **CAUTION:** USE ONLY THE SYNTHETIC DOCUMENT. Control can change
    > any active application of the test user.

12. On the viewer with **Full access**, choose **Take control** or **Interact**.
13. Type in the test document.

    Result: The text appears on the selected monitor.

14. Lock the GNOME desktop.

    Result: The image disappears. Input stops.

15. Make a new control request while the desktop is locked.

    Result: The request cannot show the image or unlock the desktop.

16. Unlock the desktop locally.

    Result: The old share stays closed. A new share needs a new request.

    > **CAUTION:** REMOVE ONLY THE TEST GRANT. Other callers of this
    > account lose the saved choice.

17. Run this command as the desktop user.

    ```sh
    "$HOME/.local/lib/horizon/horizon-desktop-host" --forget-control
    ```

18. Repeat step 2.

    Result: The picker requires local approval again. No frame appears before approval.

19. Cancel the request.

### 6.5 HOST-05 — Check encoding on the source

Use the synthetic tests. They do not need a display grant.

1. On Linux, run both commands in
   [Synthetic test](../../../crates/horizon-desktop-host/platform/linux/VERIFY.md#synthetic-test).
   Use the parser and the software encoder in
   [Direct video](../../../crates/horizon-desktop-host/platform/linux/VERIFY.md#direct-video).

   The first picture and the first picture after a pause contain
   SPS, PPS and IDR. Check that the encoder test ran without a skip.
   A missing encoder gives a raw image at the same size.
   Check the test that uses the rates 5, 30, 60 and 5 frames per second.
   The encoder input caps must be 30, 30, 60 and 60. Only the first
   picture and the change to 60 start a new sequence. Each new sequence
   must start with a key frame of at most 524288 bytes.

2. On macOS, run the build and test commands in the
   [adapter procedure](../../../crates/horizon-desktop-host/platform/macos/VERIFY.md).
   Check the [video results](../../../crates/horizon-desktop-host/platform/macos/VERIFY.md#check-direct-video).

   Each start gives a complete first picture. A bad NAL length fails.
   The center of a scaled image maps to the center of the test display.

3. Run `cargo test --locked -p horizon-desktop-host` again.

   The standard I/O worker still sends JPEG. View access refuses input.
   The tests save no permission and listen only on loopback.

### 6.6 HOST-06 — Check the direct worker

Use a private test checkout. These tests use loopback and synthetic
input. They need no display access or change to the network policy.

1. Run `cargo nextest run --locked -p horizon-desktop-host`.
   Check `authenticated_viewer_gets_media_and_input_directly_while_ssh_carries_only_authority`.
   Reset a connection before the worker accepts it. The next viewer
   can still connect. A silent connection and an incorrect proof
   must not take the grant.
   The accepted viewer gets a JPEG and an H.264 picture. A click
   before the first acknowledgment has no effect. After the acknowledgment,
   the source gets one press and one release. Close the connection.
   The authorization pipe has only grant replies.
   Check `picture_is_committed_before_a_viewer_can_acknowledge_it`.
   The network reader gets no wake byte before the delivery callback.
   Check this order for both JPEG and H.264.
2. Check `jpeg_only_viewer_cannot_send_input_and_the_next_viewer_can_select_video`.
   A view grant can select JPEG. A click ends that grant. The next
   viewer gets video only after the previous pause marker.
   A late format change must end the connection.
3. Check `slow_viewer_has_a_bounded_window_and_rate_recovers_below_the_request`.
   Four pictures fill the window. A late acknowledgment reduces the
   rate. A prompt acknowledgment permits recovery. A stopped reader
   loses its grant.
   Check `rate_returns_to_the_request_after_a_short_dip_of_the_route`.
   The rate returns to 30 after a two second interruption.
   Check `report_gives_the_active_rate_and_the_mean_reply_once_a_second`.
   A still screen keeps the last delay. A pause gives no report. In the
   test of step 2, the first viewer does not offer the statistics
   protocol and gets no `STATS` line. The second viewer gets one.
4. Check `direct_endpoint_excludes_tunnel_service_and_other_interfaces`.
   A service address and a LAN address must fail the address check.
   Run HOST-05 again. Check the JPEG-only test on each platform.
   Check the source before and after the test. No display grant,
   service or listener stays on the machine.

## 7. Pass criteria

All applicable tasks give the specified results. No separate Home or code appears.
View mode always requires local selection and never requests input.
Only a control request on GNOME can use the saved choice.

## 8. Cleanup

Stop any active share on the isolated desktop.
If HOST-04 stopped before step 17, remove the test grant as in that step.
Close the test document and the isolated desktop. Remove the test script.
