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
The tests examine consent requests, revocation, input limits, pause, resume, scale and a blocked output pipe.

## GNOME session

Use a disposable VM with a private home and an unlocked GNOME Wayland session.
Use a regular account. Use only a synthetic document and a test viewer.
The session needs an active screen lock service, PipeWire, WirePlumber,
`xdg-desktop-portal` and `xdg-desktop-portal-gnome`.
Keep the default loopback listener. Record only results and dimensions.

1. Run `horizon-desktop-host` in a foreground terminal.
2. Click **Cancel** in the GNOME dialog.
   Result: The helper stops before it shows a code.
3. Run `horizon-desktop-host --control`.
4. Leave **Allow Remote Interaction** off.

   > **CAUTION:** SELECT ONLY THE SYNTHETIC DISPLAY. The viewer can see all windows on this display.

5. Click **Share** for one display.
   Result: The helper rejects the incomplete grant.
6. Run `horizon-desktop-host` again.

   > **CAUTION:** SHARE ONLY WITH THE TEST VIEWER. The code gives access to the display.

7. Share one display with the test viewer.
   Result: The viewer shows the desktop. Pointer and keyboard commands have no effect.
8. Stop the helper with Ctrl+C.
9. Run `horizon-desktop-host --control` again.
   Result: GNOME requests new consent.

   > **CAUTION:** USE ONLY THE TEST ACCOUNT. The viewer can control that account.

10. Enable **Allow Remote Interaction** for one display.

    > **CAUTION:** SEND THE CODE ONLY TO THE TEST VIEWER. It gives control of the display.

11. Connect the test viewer with the new code.
12. In the synthetic document, click, scroll and type five characters.
    Result: The input reaches the correct location. The document contains five characters.
13. Send a burst of 121 left arrow keystrokes to a local test window with an event counter.
    Result: The counter shows 121 key presses and 121 key releases.
14. Pause the stream with a key and a mouse button down.
15. Resume the stream.
    Result: The viewer gets a new frame. The key and button are up.
16. Lock the desktop.
    Result: The helper stops. Unlock does not resume the session.
17. Repeat the test with the GNOME stop control instead of the lock.
    Result: The helper stops. The next session needs new consent.

The [ScreenCast portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.ScreenCast.html)
supplies the monitor stream. The [RemoteDesktop portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html)
supplies pointer and keyboard access. A simulated lock state cannot prove the screen lock check.
