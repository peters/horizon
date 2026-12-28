# Native desktop sources

## Context

A Device panel can show a remote framebuffer through VNC. The home can
encode that framebuffer again for an away device. During a large scroll,
the viewer can receive different parts of a screen at different times.
A Linux home that runs the desktop can get a complete image directly.

## Decision

Only a person at a Linux foreground terminal can start the optional
share. Run `horizon home run --share-desktop OUTPUT` with an exact name.
The operator must authorize the entire output for all paired devices.
This includes the pointer and other windows. Use a separate VNC panel
for control or as a fallback. The home never switches sources by itself.

Use the [local capture crate](desktop-capture.md) on a compatible
Wayland compositor such as Sway. Only the local process selects an
output. No remote request, saved preset or pairing link can select it.
Keep the source out of saved board state and restart arguments.
See [Device Sync](device-sync.md) and [the contract](sync-contract.md)
for SYNC-207, SYNC-61 through SYNC-63 and SYNC-99 through SYNC-103.

The Device catalog entry can accept a first watch with zero dimensions.
The first watch starts capture. Move complete frames into the latest
frame slot. A slow encoder can skip superseded raw frames. Use the
existing Device Sync codec policy, CPU budget and key frame recovery.
The stream can use H.264 when all viewers support it. JPEG remains
available when a viewer or the home needs it. See the
[codec notice](../../THIRD_PARTY_NOTICES.md).

Use the same lock for publication and pause. Check the capture lease
under that lock. A zero rate invalidates pending work and clears both
the image and the cached size. A new watch starts with a full copy.
A terminal failure or a dropped source disables the bridge. A retained
panel handle cannot restart it. The bridge has no input dispatcher.
The catalog and handle both specify **View only**.

### Attended session for one viewer

Use `horizon-desktop-host` for a separate, temporary Home. A normal Home
has other panels and paired devices. A person who shares a display must
be able to select its viewer without giving that viewer the board.

The host uses a new private data directory, a random node ID, the restricted
[desktop grant](device-sync.md#one-desktop-in-a-separate-home-sync-210)
and one code. No code appears before the platform confirms the selection.
Only `--tailnet` adds active tailnet addresses to loopback. The existing
Device relay handles format negotiation, frame acknowledgements and
picture quality. The temporary root can receive a new verified codec
download. No guest can request a terminal, a file or a different display.

The default is view only. For control, require `--control`, a separate local
permission, the Full role, a live watch and a complete frame. This permits
input to the account, including keys to an active app on another display.
The display bounds limit the picture and pointer coordinates. They cannot
restrict the active application. Do not share an unattended computer.

Use a child process to keep native capture outside the Rust process.
On GNOME Wayland, the session portal returns one monitor and a private
PipeWire connection. For control, require both pointer and keyboard.
On macOS 15.2 or later, use the system display picker and ScreenCaptureKit.
Control also requires Accessibility access and a local confirmation.
For composed text, release the remote modifiers, send the text and
restore the modifiers. Keep physical shortcuts as separate key events.
Neither adapter uses a saved selection or an automatic fallback.

Limit a frame to 3840 × 2160 RGBA pixels. Send the latest complete frame
at the requested rate, at most 60 frames per second. At zero demand, clear
the frame slot, cancel queued input and release held controls. Discard
in-flight frames until the adapter acknowledges the pause. A new watch
needs a fresh frame. After ten seconds without input, a held key or button
causes the same pause and restart. This limits a stuck drag if the viewer
loses its input permission but continues to watch.

On GNOME, temporarily release Shift and Alt for composed text.
Ignore pointer positions outside a resized frame. Accept button releases
to prevent a stuck drag. The portal gives the logical size at selection.
Select the display again if its logical size changes.

A full input queue ends the session. A screen lock, a stopped adapter,
loss of the foreground terminal, viewer departure or the one-hour limit
ends sharing. An unused code expires earlier. Normal exit removes the
temporary state. A forced process kill can leave private temporary files.
No service restarts the session.

## Verification

Run the [attended desktop procedure](../testing/procedures/attended-desktop.md).
A viewer can watch after selection. With control, a click changes a test
window. Without local control permission, no click reaches the window.
The pause and idle tests require a new frame before input can resume.
Run the [GNOME adapter tests](../../crates/horizon-desktop-host/platform/linux/VERIFY.md).
Shift with A and Alt with @ must each produce one character.
An old pointer position must not cause a click or stop the session.


Run the [macOS adapter tests](../../crates/horizon-desktop-host/platform/macos/VERIFY.md).
Shift with A and Option with @ must each produce one character.
The test must restore the modifiers without a second press of a held arrow key.

Run the [native desktop procedure](../testing/procedures/native-desktop.md).
The protocol test uses a real loopback hub, a synthetic frame and a full
access subscriber. The first watch must produce a JPEG. The subscriber
cannot enable input. The last unwatch must release capture and pixels.

The foreground test also exercises a real compositor, the home, pairing,
a decoded JPEG and shutdown. The adapter tests
check the initial catalog entry, delivery without a pixel copy and the
end of a session. A result from a direct codec test alone does not
establish an app frame rate.
