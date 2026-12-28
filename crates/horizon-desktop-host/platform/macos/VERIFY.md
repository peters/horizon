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
