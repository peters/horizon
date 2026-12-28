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
timeout 15s /usr/bin/python3 -I -B crates/horizon-desktop-host/platform/linux/test_host.py -v
timeout 15s /usr/bin/python3 -I -B crates/horizon-desktop-host/platform/linux/test_host.py --gi-only -v
```

Result: All tests pass. A test double supplies D-Bus responses.
GStreamer generates the pixels. The tests use no real display or input device.
The tests check session ownership, lock state, consent, revocation, input limits, pause, resume, scale and blocked pipes.

## GNOME session

Use a disposable VM with a private home and an unlocked GNOME Wayland session.
Use a regular account. Use only a synthetic document and a test viewer.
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
    Result: Both actions stop the helper and release all held inputs. A new session requires new consent.

The [ScreenCast portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.ScreenCast.html)
supplies the monitor stream. The [RemoteDesktop portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html)
supplies pointer and keyboard access. A simulated lock state cannot prove the screen lock check.
