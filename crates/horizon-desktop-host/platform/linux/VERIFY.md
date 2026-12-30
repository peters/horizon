# GNOME adapter checks

## Synthetic test

Use an isolated Linux test machine. Use the system Python interpreter.
On Ubuntu, the test needs these packages.

- `python3-gi`
- `gir1.2-gstreamer-1.0` and `gir1.2-gst-plugins-base-1.0`
- `gstreamer1.0-pipewire` and `gstreamer1.0-plugins-base`

The optional `python3-gst-1.0` package lets the adapter read a frame without an extra copy.
The `--gi-only` test hides the Python modules from this package in the test process.

Run these commands from the repository root.

```sh
timeout 25s /usr/bin/python3 -I -B crates/horizon-desktop-host/platform/linux/test_host.py -v
timeout 25s /usr/bin/python3 -I -B crates/horizon-desktop-host/platform/linux/test_host.py --gi-only -v
```

Result: All tests pass. A test double supplies D-Bus responses.
GStreamer generates the pixels. The tests use no real display or input device.
The tests check session ownership, lock state, consent, revocation, input limits, pause, resume, scale and blocked pipes.

## Direct video

The private `--video` option changes only the picture format and capture size.
It gives no permission to share a screen or send input.
The default path still sends raw frames to the JPEG encoder.

Use the [H.264 parser](https://gstreamer.freedesktop.org/documentation/videoparsersbad/h264parse.html)
and at least one of these GStreamer encoders on the isolated computer.

- `nvh264enc` for NVIDIA hardware.
- `vah264enc` or `vah264lpenc` for VA hardware.
- `openh264enc` for software. Check the installed plugins with `gst-inspect-1.0`.
  The Ubuntu package `gstreamer1.0-plugins-bad` can supply the parser and this encoder.

1. Run both synthetic commands above with the parser and the software encoder.

   Result: `test_optional_openh264_first_delta_and_resume` runs without a skip.
   A 2048 × 512 source gives 1920 × 480 frames.
   After each start the first Annex B access unit contains SPS, PPS and IDR data.
   Each unit has at most 524288 bytes.
   Check that the rate change test also runs. It uses the rates 5, 30, 60 and 5
   without a pause. Only the first picture and the change to 60 start a new
   sequence. The caps stay at 30 and then at 60, so a lower rate does not
   increase the size of a picture. The same size limit applies.
   Without the two plugins this test skips. A skip gives no proof of H.264 output.

2. Check `test_video_fallback_keeps_the_same_display_geometry`.

   Result: With no encoder, the same source gives a raw `FRAME` at the same size.
   The worker can send JPEG on the direct connection.
   Only the raw capture queue can discard a frame. It keeps the latest sample.

3. Repeat the GNOME checks below with an approved direct viewer on each available hardware type.
   Use only the test account and synthetic content.
4. Send `rate 30`, then `rate 60`. Move the test window.
5. Send `rate 0`. After `PAUSED`, send `rate 30` again.

   Result: The image fits within 1920 × 1080. The viewer can decode the first image again.
   A control grant maps the corners and the center to the selected display.
   A lock or local stop ends the share. The encoder targets 4 Mbit/s.
   Record the active encoder, the measured rate and any fallback.
   Plugin availability alone cannot prove hardware use.

## GNOME session

Use a disposable VM with a private home and an unlocked GNOME Wayland session.
Use a regular account with no saved grant. Use only a synthetic document and a test viewer.
Keep the restore token private. Never print the contents of `~/.horizon-desktop/control`.
The session needs an active screen lock service, PipeWire, WirePlumber,
`xdg-desktop-portal` and `xdg-desktop-portal-gnome`.
For SSH, the account needs one active, local Wayland session in systemd-logind.
The helper checks the owner of the runtime directory, the session bus socket and the GNOME Shell service.
The portal supplies the PipeWire connection. Do not copy session variables from another account.

1. Run `cargo test --locked -p horizon-desktop-host`.
2. Run `cargo build --locked -p horizon-desktop-host`.
3. Install `target/debug/horizon-desktop-host` in the test account's `~/.local/lib/horizon/` directory.
4. Configure the test viewer to run this command with pipes for standard input and output.

   ```sh
   ssh -T user@host 'exec "$HOME/.local/lib/horizon/horizon-desktop-host" --stdio'
   ```

   Use the test account and host. Keep the SSH host key check active.
   Record only results and dimensions. Never send the binary output to a terminal.

5. Start the viewer. Click **Cancel** in the GNOME dialog.
   Result: The helper stops before it sends `READY`.
6. Start the viewer again.

   > **CAUTION:** SELECT ONLY THE SYNTHETIC DISPLAY. The viewer can see all windows on this display.

7. Click **Share** for one display.
   Result: The viewer receives `READY view`. It receives no image until it sends `rate 15`.
8. Send `rate 15` and decode the first image.
   Result: A `JPEG width height length` line precedes exactly that many JPEG bytes.
   The viewer shows the desktop. Pointer and keyboard commands have no effect.
9. Close SSH and start a new session with `--control` after `--stdio`.
10. Leave **Allow Remote Interaction** off.

    > **CAUTION:** SELECT ONLY THE SYNTHETIC DISPLAY. Sharing exposes the display to the test viewer.

11. Click **Share** for one display.
    Result: The helper rejects the incomplete grant.
12. Start the viewer again with `--control`.

    > **CAUTION:** USE ONLY THE TEST ACCOUNT. The viewer can control any active application.

13. Enable **Allow Remote Interaction** and share one display.
    Result: The viewer receives `READY control`. Input has no effect before the first image.
14. Send `rate 15`. Wait for the first image.
15. On a seat without a physical keyboard, click the test field and send `Sketch 28`
    as the first text. Repeat on a seat with an active keyboard. Scroll the document.
    Result: Each field contains all nine characters once. Scrolling moves the document.
16. Send 121 left arrow keystrokes to a test window with an event counter.
    Result: The counter shows 121 key presses and 121 key releases.
17. Send `rate 0` twice with a key and a mouse button down.
    Result: Both inputs are up. The viewer receives two `PAUSED` records after the last image.
18. Send `rate 15` again.
    Result: The viewer gets a new image. Control resumes only after that image.
19. Hold a modifier key. Send no input for 12 seconds.
    Result: The modifier is up. Image delivery resumes without an extra `PAUSED` record.
20. Lock the desktop.
    Result: The helper stops. Unlock does not resume the session.
21. Repeat the test with the GNOME stop control and with SSH disconnection.
    Result: Both actions stop the helper and release all held inputs.
    With the default settings, a new session requires new consent.

## Saved control grant

Use the test viewer and SSH command from step 4 of **GNOME session**.
For control, add `--control` after `--stdio`. The two setup options apply
only to the desktop account. They need no terminal input. The Rust test
`control_preferences_require_one_exact_flag` checks that the worker
rejects either setup option with `--stdio`.

> **CAUTION:** USE ONLY THE DISPOSABLE ACCOUNT. Any SSH caller who can
> run the helper as that user can request a new share without a prompt.

1. As the desktop user, run this command on the display machine.

   ```sh
   "$HOME/.local/lib/horizon/horizon-desktop-host" --remember-control
   ```

   Result: The command sets the preference and exits without a picker or stream.

2. Start the viewer with `--control`.

   Result: The picker opens. The viewer has no access yet.

   > **CAUTION:** USE ONLY THE TEST GRANT. The command can remove a saved choice.

3. While the picker is open, try this command on the display machine.

   ```sh
   "$HOME/.local/lib/horizon/horizon-desktop-host" --forget-control
   ```

   Result: The helper refuses the change while the request is pending.

4. Cancel the request.

   Result: The viewer gets no `READY control` reply.
   The helper removes the preference file. To save a selection, opt in again.

5. Repeat steps 1 and 2.

   > **CAUTION:** SELECT ONLY THE SYNTHETIC DISPLAY. Control can change
   > any active application of the test account.

6. Select one monitor.
7. Enable **Allow Remote Interaction**.
8. Enable **Remember This Selection**.
   If the picker has no such option, continue with the [older portal check](#portal-without-a-restore-token).
9. Click **Share**.

   Result: The viewer receives `READY control`.

10. Close the viewer.
11. Examine the permissions without access to the token.

    ```sh
    stat -c '%a %U' "$HOME/.horizon-desktop" "$HOME/.horizon-desktop/control"
    ```

    Result: The desktop user owns both items. The directory mode is
    `700` and the file mode is `600`.

12. Start the viewer without `--control`.

    Result: The picker opens. The view request cannot use the saved grant.

13. Cancel the request.

    > **CAUTION:** USE ONLY THE TEST VIEWER. The next request can share
    > the monitor without another prompt.

14. Start the viewer with `--control` again.

    Result: The viewer receives `READY control` without a new prompt.
    No image arrives before a positive rate.

15. Send `rate 15`.

    Result: The viewer shows the same monitor.

16. Stop the share with the GNOME stop control.

    Result: The worker stops. A new share needs a new request.

    > **CAUTION:** REMOVE ONLY THE TEST GRANT. The next request needs new approval.

17. Run the command from step 3 again.

    Result: The command succeeds.

18. Start the viewer with `--control` again.

    Result: The picker opens. The helper sends no `READY control` before approval.

19. Cancel the request.

[HOST-04](../../../../docs/testing/procedures/attended-desktop.md)
covers viewer roles and the screen lock with a test home.

## Portal without a restore token

> **CAUTION:** USE ONLY THE ISOLATED DESKTOP. The test viewer can operate
> the active application until the session ends.

1. If the picker is closed, follow steps 1, 2, 6 and 7 of **Saved control grant**.
2. If the picker shows **Remember This Selection**, leave it off.
3. Click **Share**.

   Result: The current share works. Without a restore token, the helper
   clears the preference. An older portal can show the picker each time.

4. Close the viewer.
5. Start the viewer with `--control` again.

   Result: The picker opens again. The desktop user must opt in again
   to save a choice.

6. Cancel the request.

Record the result separately. This test cannot prove a successful restore.

The [ScreenCast portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.ScreenCast.html)
supplies the monitor stream. The [RemoteDesktop portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html)
supplies pointer and keyboard access. A simulated lock state cannot prove the screen lock check.
