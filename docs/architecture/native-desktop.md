# A read-only native desktop source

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

## Verification

Run the [native desktop procedure](../testing/procedures/native-desktop.md).
The protocol test uses a real loopback hub, a synthetic frame and a full
access subscriber. The first watch must produce a JPEG. The subscriber
cannot enable input. The last unwatch must release capture and pixels.

The foreground test also exercises a real compositor, the home, pairing,
a decoded JPEG and shutdown. The adapter tests
check the initial catalog entry, delivery without a pixel copy and the
end of a session. A result from a direct codec test alone does not
establish an app frame rate.
