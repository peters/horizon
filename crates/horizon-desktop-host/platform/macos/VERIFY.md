# Check composed text on macOS

Use an Apple silicon Mac with macOS 15.2 or later and the Swift compiler.
Run the test from the repository root.

~~~sh
bash crates/horizon-desktop-host/platform/macos/test.sh
~~~

The test uses a synthetic image and records input in memory. It does not
open the display picker, read the screen or send input to an application.

The viewer can send a modifier key before it sends the resulting text.
For example, the viewer can send **Shift** and then the text `A`.
The helper releases the modifiers from the viewer in reverse order.
It sends the text without modifiers and restores them in the original order.
Other keys stay down. The viewer sends physical shortcuts as key events.

The `composedText` test checks these results.

- **Shift** and `A` produce one uppercase letter. **Option** and `@` produce one `@`.
- **Command** and **Control** do not change text, Tab or Return into a shortcut.
- If the viewer holds both Shift keys, the first release keeps Shift active.
- A held arrow key has one press and one release. Text does not press it again.

The test checks the event sequence. For a live test, use only an isolated
desktop. Follow the [attended desktop procedure](../../../../docs/testing/procedures/attended-desktop.md).

## Check direct video

The private `--video` option uses [VideoToolbox](https://developer.apple.com/documentation/videotoolbox/encoding-video-for-low-latency-conferencing)
with hardware acceleration and low latency when available.
The encoder targets 4 Mbit/s and disables frame reordering.
It keeps one active frame and at most one newer surface.
If compression fails, the worker gets raw frames for JPEG until the next watch.
The default path continues to use raw frames.

1. Run the synthetic test above on Apple silicon.

   Result: The `video` test includes two encoder starts.
   Each start gives SPS, PPS and an IDR picture in one Annex B access unit.
   Each unit has at most 524288 bytes. Invalid NAL lengths fail the conversion.
   The center of a scaled Retina display maps to the correct desktop point.

2. Repeat the display and control checks below with an approved direct viewer.
3. Move the test window at `rate 30` and `rate 60`.
4. Send `rate 0`. After `PAUSED`, send `rate 30` again.

   Result: The viewer shows a fresh image after the pause. It fits within 1920 × 1080.
   The same local approval, **Stop control**, lock and input checks apply.
   The synthetic test does not prove a live frame rate or hardware selection.

## Check the standard I/O worker

Use a private test account with an active, unlocked console session.
Use a synthetic document and a test viewer. Keep SSH host key checks active.

1. Run `cargo test --locked -p horizon-desktop-host`.
2. Run `cargo build --locked -p horizon-desktop-host`.
3. Run `bash crates/horizon-desktop-host/platform/macos/build.sh target/debug`.
4. Install `horizon-desktop-host` and `horizon-desktop-macos` from `target/debug` together in `~/.local/lib/horizon/`.
5. Start the viewer with pipes to the test account. Use this command.

   ```sh
   ssh -T user@host 'exec "$HOME/.local/lib/horizon/horizon-desktop-host" --stdio'
   ```

6. Cancel the display picker.
   Result: The helper stops without a `READY` record.
7. Start the viewer again.

   > **CAUTION:** SHARE ONLY THE SYNTHETIC DISPLAY. The viewer can see all windows on this display.

8. Select one display. After `READY view`, send `rate 15`.
   Result: The viewer receives JPEG images. Input has no effect.
9. Close SSH. Repeat the connection with `--control` after `--stdio`.
   Result: Without Accessibility permission the helper refuses control.

   > **CAUTION:** USE A TEST ACCOUNT. Control permits input in any active application.

10. With Accessibility permission, allow control and select one synthetic display.
    Result: The viewer receives `READY control`.
11. Send `rate 15`. Wait for a complete JPEG image.
12. Click in the test document. Send the composed text cases above.
    Result: The document shows the expected characters.
13. Send `rate 0` with a modifier and a mouse button down.
    Result: Both inputs are up before `PAUSED`. The stream waits for a new positive rate.
14. Select **Stop control**. Repeat the test with screen lock and SSH disconnection.
    Result: Each action ends the session. A new connection requires new consent.
