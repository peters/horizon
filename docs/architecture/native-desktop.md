# Native desktop sources

## Context

A Device panel can show a remote framebuffer through VNC. The home can
encode that framebuffer again for an away device. During a large scroll,
the viewer can receive different parts of a screen at different times.
A Linux home that runs the desktop can get a complete image directly.

An organization can also assign support operators to a managed computer.
The organization needs separate view and control permissions and a way
to withdraw access during a session.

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

### Conversation desktop

Use `device_panel` with the `desktop` operation to request one panel
in the current agent workspace. Bind it to the caller. The panel title
comes from the optional machine label. Use **Shared desktop** when
the label is absent. Never publish the SSH destination as the title.
The owner link controls placement. Any authorized viewer in this Home
can request the selected display.

For an attended request, start `horizon-desktop-host --direct` over
authenticated SSH. Add `--control` only on a control request. Require
an existing trusted host key. Ignore SSH configuration files. Do not
accept a shell command or forward ports or agents. Require the exact
reply `READY direct-v1 view` or `READY direct-v1 control` for the
requested mode after approval. Keep the managed profile separate.

Both `desktop` and `managed_desktop` create a
[direct Device](device-sync.md#direct-desktop-activation-sync-216).
SSH carries only setup, grant and shutdown records. Give each viewer
a temporary connection to the helper's numeric Tailscale IPv4 address
on TCP port 33589. Check the TLS certificate pin before sending the
viewer proof. The helper must check the proof before it accepts commands.
No pairing code or Home credentials go to the display machine.
A failed direct connection must leave the panel without a picture.
Do not start a relay or change network access.

A retired `desktop-stream-<uuid>` panel stays offline under
[SYNC-218](device-sync.md#retired-desktop-relay-sync-218).
An upgrade cannot activate an existing share. A new request needs a
new ID and a compatible viewer, Home and helper.

The helper prefers H.264. A codec failure can select JPEG. A viewer
can request `format jpeg` before its first rate on the TLS connection.
The local **Open here** viewer uses the Home settings at share creation.
It uses only an installed, verified OpenH264 library in that Home.
**Use JPEG only** or a missing decoder selects direct JPEG. The local
viewer cannot download a codec. Both formats keep the same direct
path for frames and input.

An open owner panel does not start a viewer by itself. Select
**Open here** to watch locally. A headless Home can supply grants to
paired viewers. **Close here** or a hidden local panel releases the local grant,
held controls and image. **Stop sharing** ends the share for all viewers.
Input requires a control grant, a fresh picture and explicit viewer
selection. A paired viewer also needs **Full access**.

Do not save or reconnect an attended panel. A new request has a new
identity. A restored workspace cannot grant access. A lock, loss of SSH or a
local stop must end the session and remove its frames. A VNC viewer
remains a separate choice.

### Desktop packages

Install the native worker beside Horizon. A desktop installation needs
a matching helper without a second download. Each platform archive contains
`horizon` and `horizon-desktop-host`. Both macOS archives also contain
`horizon-desktop-macos`. The archive checksum covers the full set.
Homebrew installs that set in one version directory. A local macOS app
puts the same set in `Contents/MacOS`. The main executable still sets
the minimum macOS version. The native adapter needs macOS 15.2 or later.

Use only the named regular executables from the build. Stop packaging
if one is missing or is a symbolic link. On macOS, each program
must contain code for the native architecture. Put the executable path
before `-verify_arch`. The option takes a list of architectures. Some
versions of `lipo` read a path after that option as another architecture.

Compile the capture companion first on macOS. An incompatible SDK must
stop the build before the longer Rust build starts.
A macOS x64 build without a cache can take more than 30 minutes before
the archive check. Allow 45 minutes for this platform in the check and
release jobs. Keep the 30-minute limit for the other platforms.

A recovery build of a tag before the host crate keeps the original
single executable. An update replaces the full set. The package supplies
no service, credentials, desktop permissions or SSH setup. A user must
authorize access separately.

### Attended display worker

Use a worker for one authenticated session. It cannot add a node or
register a viewer. Keep `--stdio` and `--managed-session` for private
worker tests. Neither profile can start a conversation desktop.
Reject an old reply before the first grant.

The default mode is view only. For control, require `--control`, local
permission and an explicit choice by a viewer with **Full access**.
Control can operate the active app on another display. Do not share an
unattended computer.

Use a child process to keep native capture outside the Rust process.
On GNOME Wayland, the session portal returns one monitor and a private
PipeWire connection. For control, require both pointer and keyboard.
On macOS 15.2 or later, use the system display picker and ScreenCaptureKit.
Control also requires Accessibility access and a local confirmation.
For composed text, release the remote modifiers, send the text and
restore the modifiers. Keep physical shortcuts as separate key events.
The macOS picker requires a fresh selection for each request.
Neither adapter can select another display as a fallback.

The adapter can supply private RGBA frames. The `--stdio` test
transport sends a JPEG with a byte count on standard output. It limits
a JPEG to 16 MiB. Its six input records carry demand, pointer, scroll,
key, text and stop. Require an exact mode reply before the first command.

Compare the incoming RGBA bytes with the previous frame in the same
buffer. Keep the equal prefix. Read the rest into the buffer at the
first difference. This avoids a second full image and skips compression
and transmission for an exact repeat. Compare the dimensions too.
A changed size or a new watch must start with a complete image.
The same rule applies after an idle release. The viewer needs this
first image before it can send input. A partial record is an error.

Limit a frame to 3840 × 2160 RGBA pixels. Send the latest complete frame
at the requested rate, at most 60 frames per second. At zero demand, clear
the frame slot, cancel queued input and release held controls. Discard
in-flight frames until the adapter acknowledges the pause. A new watch
needs a fresh frame. After ten seconds without input, a held key or button
causes the same pause and restart. This limits a stuck drag if the viewer
loses its input permission but continues to watch.

On GNOME, temporarily release Shift and Alt for composed text.
A seat without a keyboard can lose the first characters while an app
gets keyboard focus. On the first valid text or key press, send a
`NoSymbol` pair. Wait 120 ms before the first character. Keep the queue
in order and let a pause or lock cancel the input during this interval.
A pointer action alone must not start this process.
Ignore pointer positions outside a resized frame. Accept button releases
to prevent a stuck drag. The portal gives the logical size at selection.
Select the display again if its logical size changes.

A screen lock, a stopped adapter, a closed pipe or the one-hour limit
ends sharing. Unlock the desktop locally before a new request.
A restart cannot open a panel or resume a session.

### Encode a picture at the source

The private display adapters can encode H.264 before a picture leaves
the computer. A separate JPEG encoder and a second video encoder take
time and send more data for each change. Only a worker that can read
both picture formats can select the private adapter option, `--video`.
The standard I/O worker keeps its current JPEG format.

In this mode, fit one display in 1920 × 1080 pixels. Keep the aspect
ratio and use even dimensions. Map input from the transmitted image
to the original display. Prefer a low latency hardware encoder.
On Linux, try the installed GStreamer H.264 encoders. On macOS, use
VideoToolbox. Select the payload on the serial frame queue. Try H.264
first. Convert the pixels to RGBA only if the encoder is off or returns
no data. Use explicit branches so a fallback autoclosure does not capture
a pixel buffer that does not conform to `Sendable`.
Request 4 Mbit/s and no reordered frames. This value
does not limit the rate of the connection.

On Linux, the encoder divides its bit rate by the frame rate in its
input caps. The result is the bit budget of each picture. Set the caps
to the selected rate, but not lower than 30. Start a new sequence only
if the rate becomes higher than the caps or the size changes. A lower
rate keeps the encoder and the budget. If the budget increases when the
rate falls, a slow route gets slower at each reduction, and the rate stays
at its minimum. Limit the group to 30 pictures. Limit
the buffer of the NVIDIA encoder to 600 kbit. Its default gives a key
picture of about 250 kB, which stops a mobile route. After each start or
resume, require parameter sets and an IDR picture.
Send one Annex B access unit per record. Limit it to 512 KiB.
Discard obsolete raw samples before compression. Never discard a
reference picture and continue the same compressed sequence.
On failure, start a new sequence or send the raw frame for JPEG at
the same size. Keep the same permission, display and pause rules.
The option has no effect on access, storage or the network route.

### Grant a direct desktop connection

A whole picture over SSH and a second encoding at the Home add delay
to each click. In `--direct` mode, keep only the lifetime of the share
and the right to open one connection on the authenticated SSH channel.
Send the pictures and the input directly between the viewer and the worker.
A lock, a local stop or loss of the SSH channel still ends the share.
Keep the existing selection, policy, control and time limits. The worker
cannot change the firewall, install a service or unlock a desktop.

The attended command is `horizon-desktop-host --direct [--control]`.
The Linux managed service uses `--managed-direct-session` on its approved
local socket. The restricted SSH command and the policy do not change.
Do not start a second worker or use the image transport if a check fails.

#### Authorization channel

Use ASCII lines with LF. After selection, require `READY direct-v1 MODE`
or `READY managed-direct-v1 MODE`. MODE is `view` or `control`. A viewer
can request a lower permission. Use these commands for each viewer.

- `OPEN ID MODE DIGEST` requests one temporary listener. ID is a nonzero
  unsigned 64-bit decimal number. DIGEST is 64 hex digits. It is the
  SHA-256 digest of a random 32-byte proof that the viewer keeps.
- `OFFER ID IPV4 MODE PIN` gives the numeric tunnel address and the
  SHA-256 digest of the DER leaf certificate in hex. A failure gives
  `UNAVAILABLE ID`. A new viewer never replaces another viewer.
  Refuse a grant above [the limit of eight](#several-viewers-of-one-desktop).
- Send `RENEW ID` every three seconds. Require `RENEWED ID`. Stop after
  12 seconds without renewal. Use `CLOSE ID` to end the grant.
  `CLOSED ID` ends it. Discard a message for an old ID.

Use only one assigned tunnel address on `tailscale0` on Linux or a
numbered `utun` interface on macOS. Require a canonical IPv4 address
in `100.64.0.0/10`. Exclude the network and broadcast addresses,
`100.100.0.0/24`, `100.100.100.0/24` and `100.115.92.0/23`.
Fail if the address is absent or ambiguous. Bind only this address
on TCP port 33589. Check the source range too.

#### Viewer channel

Use a fresh certificate and TLS 1.3 without session tickets. The viewer
checks the pin before it sends its proof. The first 32 application bytes
are the proof. A failed check gives no data. Admit one correct proof
within nine seconds. Limit pending handshakes to four and each handshake
to three seconds. Close the listener and all other handshakes when no
grant waits for a proof. Grants that wait at the same time share one
listener and one certificate. The proof selects the grant.

The worker sends `READY MODE`. A viewer without a video decoder must
send `format jpeg` once before the first rate. Send `rate N` to start
or change the rate, from 1 to 60 pictures per second. Send `rate 0` to
pause. The worker releases input and sends `PAUSED` after all old
pictures. Send `PAUSED` only to a viewer that asked for a pause. Use `stop`
to end a grant. A new viewer must use a new proof.

A picture starts with `H264 WIDTH HEIGHT LENGTH SEQ` or
`JPEG WIDTH HEIGHT LENGTH SEQ` and LF. Read exactly LENGTH bytes.
Use the limits in [Encode a picture at the source](#encode-a-picture-at-the-source).
SEQ starts at 1 and increases by one, also across pauses. Send `ack SEQ`
after each decode, in order. Limit the window to four pictures. Stop
after four seconds without the oldest acknowledgment. Keep the shortest
reply time of the last five to ten seconds, at most 250 ms. It shows the
length of the route, also after a change to another network. Reduce
the source rate when a reply takes 140 ms longer, and at least 180 ms.
Increase the rate up to the request when a reply takes less than 60 ms
longer, or less than 90 ms. Fixed limits alone keep a distant viewer at
the lowest rate. Wait at least 500 ms between adjustments. Never skip a
dependent video picture. The rate must return to the request after a
short interruption of the route.

A viewer that can show the quality of the stream offers the TLS protocol
`horizon-desktop-stats/1` (ALPN). The worker then sends `STATS RATE DELAY`
between two pictures, at most once a second. RATE is the source rate that
the worker uses now. DELAY is the mean time in milliseconds from the send
of a picture to its acknowledgment. Send the first line after the first
acknowledgment and none in a pause. Send the lines also for a still
screen: only the source can tell a still screen from a slow route,
because both give few pictures. Use the TLS negotiation because an older
viewer stops on an unknown line and an older worker stops on an unknown
command. Without the protocol on both sides, the channel is unchanged.
The lines contain no picture, input, address or name.

Use the same bounded pointer, scroll, key and text commands as for the
local adapter. Input needs a control grant and an acknowledged picture
from the current watch. A view grant refuses input. A late acknowledgment
from before a pause cannot enable input.

For direct connections, first put the complete picture in the bounded
queue. Then record delivery if the stream is still active. Only then
wake the network worker. A fast acknowledgment can otherwise reach the
input check before the delivery record. Never hold the input lock while
waiting for queue capacity. The pipe output records delivery only after
the full write.

### Several viewers of one desktop

Several devices often show the same desktop, for example a computer and
a phone. Thus a direct share permits eight viewers at the same time. No
viewer can end the picture of another viewer. Capture and encode the
screen one time for all viewers, because a second capture needs a second
approval and more processor time. These rules follow from one stream:

- A new viewer needs a complete picture. Restart the encoder to get one.
  The other viewers get no `PAUSED`, but they can see a short stop.
- The slowest viewer sets the picture rate for all viewers. Use the lowest
  rate that an active viewer can receive. Thus an away desktop that only
  shows the board must not open the desktop by itself.
- If one active viewer has no video decoder, send JPEG to all viewers.
  That viewer gets no video picture before the change of format.
- A viewer that is more than 600 ms late gets no more pictures until it is
  up to date. It then gets a complete picture, at most each five seconds.
  A viewer that does not reply for four seconds loses its grant. The other
  viewers continue.
- Each viewer has its own proof, permission, sequence numbers and input
  check. Each viewer with control can send input, and the last input wins.
  When a viewer leaves with a key or a button down, restart the capture.
  This releases the input.

An older helper permits one viewer. It answers `UNAVAILABLE` to a second
`OPEN`, and the first viewer continues. The personal pairing profile also
permits only one viewer, because it has no Home that shows who is connected.

### Remember control on GNOME Wayland

A person who often shares the same monitor can let the GNOME portal
restore the selection. By default, the helper asks for local selection
on each request. View-only sessions never save or use a control grant.

The desktop user opts in locally with `horizon-desktop-host --remember-control`.
This command sets a preference. It does not start a share or grant control.
On the next control request, the user selects one monitor in the system picker.
The user enables **Allow Remote Interaction** and **Remember This Selection**.
The helper keeps the preference and the portal restore token in the
private file `~/.horizon-desktop/control`. The Home and its viewers never
receive the token.

The grant applies to the desktop account. Trust every SSH caller who can
run the helper as that user. A caller can request a new share without
another prompt. Any authorized viewer in the Home can request that share.
The grant does not apply to another desktop user.

A conversation control request runs `horizon-desktop-host --direct --control`.
The portal can restore the grant or ask the user to select again.
An old portal can ask each time. Before it sends a saved choice to
the portal, the helper removes the file. It saves only the replacement
from the portal.
If the request fails or the user cancels, the file stays absent. If the portal supplies no new token, the approved session
works only for this request. The desktop user must opt in again to retry.

Require a live portal session with one monitor, pointer and keyboard
before the worker replies. A missing or withdrawn grant cannot give
control. The viewer still needs **Full access** and must choose control.
Neither the transport nor an MCP operation can change the preference.

The desktop user stops the active share and runs
`horizon-desktop-host --forget-control` locally. This removes the saved
choice for future requests. The helper refuses a change while a request
uses the saved choice. A lock ends the session even with a saved selection.
The helper cannot unlock the desktop.

### Managed desktop worker on GNOME 50

Managed access requires a separate decision by the administrator of the
computer. The site assigns a trusted operator a Home and a restricted
SSH account on the computer. The operator can use only the access that
the site grants to that account. The target sees only the operator UID.
The site must restrict access to the assigned Home and its operator key.

The attended worker uses local approval or a saved portal selection.
The managed worker uses administrator authorization. It reads no portal
restore token. The attended modes and `--remember-control` cannot grant
managed access. Use only the approved alias on the
existing Home. The target does not need its own Home or pairing.

The site must provision the restricted accounts, keys, sockets, service
and policy separately. Without this setup the host denies access.
No install step supplies credentials or starts a service automatically.
The site controls policy distribution, revocation and log collection.
There is no central policy connection from the worker. A central change
takes effect on the target only after the site delivers it there.

For each connection, SSH runs the fixed `--managed-relay` command.
It accepts only a request for view or control. Each mode has a separate
local socket. For a direct share, the service manager starts
`--managed-direct-session` as the desktop user for each connection.
The worker checks the socket and the peer UID against the local policy.
The notification identifies the operator by label. A label cannot grant access.

The relay requires a live, empty SSH channel and a local listener
owned by root. The owner requires `READY managed-direct-v1 view` or
`READY managed-direct-v1 control` for the requested mode. Reject an
attended reply and the old `READY managed-v1` profile of `--managed-session`.
A view request stays read-only even when the policy also permits control.

This mode uses the private ScreenCast interface of GNOME 50 on Wayland.
Control also needs the private RemoteDesktop interface.
The desktop user must have one active, local, unlocked seat.
Require one logical monitor with one output. Reject extended or cloned layouts.
GNOME shows the share indicator. A local notification shows the operator
label and a **Stop sharing** action.

The operator can see all windows on that monitor. Control can change
the active application. Do not select another session, monitor or
transport on failure.

The worker checks the policy and socket every 500 ms. Any change to
the policy text ends all sessions, even a change for another operator.
Policy removal, grant expiry or loss of the required socket permissions
also ends the session. Allow time for bounded shutdown after detection.

A screen lock, **Stop sharing**, disconnection or the one-hour limit
ends the session.
The worker cannot unlock the screen or reconnect. The service journal
receives admission, denial and end events from standard error.

A service can inherit the desktop socket as its error channel. Before
any session message, check all three file descriptors. If standard
error shares the device and inode of either data descriptor, exit
with failure and write nothing. Do the same if a check fails. The
worker can detect a shared descriptor. Only the administrator can
ensure that a separate channel sends events to the local journal.

### Unattended desktop of your own account

A person can already sign in over SSH to a computer that has no person
in front of it. That account can unlock its own GNOME session. A local
picker or an administrator policy adds no protection against this
account. It only stops the person who must do the work. Use a separate
mode for this case: `--unattended-direct`.

The owner of the Home makes one local profile for each computer. The
first line is `horizon-unattended-v1`. No profile exists by default.
The profile is the standing permission. It has no expiry. Delete the
profile, or remove the SSH access of the Home, to end the permission.
Use the `managed_desktop` operation and the same alias rules. All full
devices of the Home can control the computer without its password. The
profile must acknowledge this audience.

The profile requires `access control`, because the SSH account owns the
desktop. A view limit would be false. Require a pinned host key. Use the
private key in the profile. When the profile has no key, use only the
authentication that the private network gives. Never use the SSH agent
or the default keys of the person.

Horizon installs the helper. Before each session, the Home sends one
fixed command that keeps the installed copy or writes a new one. The
file name is the SHA-256 digest of the helper beside Horizon. The target
checks the digest before it uses the file. Thus the target always runs
the version of the Home, and an update of Horizon needs no separate
rollout. The command writes only in `~/.local/lib/horizon/unattended`.
It needs no administrator. It refuses a different system or processor.
A Home that is not Linux has no helper for the target. Refuse there
before any connection.

The worker accepts a locked local session only in this mode. It uses
these steps:

1. Unlock the session through logind.
2. Stop the idle lock with a GNOME session inhibitor.
3. Wait until GNOME reports an open screen. Stop after 10 seconds.
4. Show the notification with **Stop sharing**, then start the capture.

If the session was locked, lock it again at the end. Do this also when
a later step fails. If the session was open, leave it open. A process
that the system kills cannot lock the screen. Its inhibitor ends with
it, and the idle lock of GNOME applies. A lock during the session, a
local stop, a disconnection or the 12-hour limit ends the session.

End the session also after two minutes without an authorized viewer. A
broken network can hide the end of the SSH connection for hours. The
grant of a viewer needs a renewal from the Home, so the target detects
a lost Home without a message. The screen then locks. The person selects
the computer again to continue.

A screen on site shows the desktop while the session is open. A person
there can use the computer. This is a known limit of the GNOME session.
The user must be signed in to GNOME. The worker does not start a login
session after a restart. Set automatic login for such a computer.

Use the primary monitor of an extended layout. A person who works on the
computer can see and stop the share, so refusal gives no protection. A
report of the same layout, for example when a screen wakes, does not end
the session. A change of the primary monitor ends it. The hidden banner
setting of GNOME does not refuse the session.

The managed mode does not change. It still refuses a locked screen, an
extended layout and hidden notifications. The Home accepts only
`READY unattended-direct-v1 control` for an unattended profile.

### Managed client transport

The client accepts a target ID and a request for view or control.
Resolve the ID only on the connection worker. Read one profile from
`managed-desktops/<id>` in the operator's Horizon directory. The profile
must acknowledge the existing Home audience. A site must use one trusted
operator per Home and review all paired devices. The target sees an
operator account. It cannot distinguish clients within a Home.

Use a separate key and one pinned host key for that ID. A local view
profile cannot request control. A control profile still needs the target
grant. Use one direct SSH process with a fixed command. Disable external
configuration, the key agent, forwarding, password prompts and host key
updates. Accept only the managed reply for the requested mode. Keep the
attended and managed handshakes separate. Do not retry with another
identity or protocol.

The operating system account and the site administrator are trusted.
A process with the same account can use or replace the operator key.
Local profile edits affect new requests. Only target-side revocation
or session termination can withdraw current access.

### Managed desktop in a conversation

Give `device_panel` a separate `managed_desktop` operation. Accept a
registered `target_id` and an optional `request_control`. The default
is view. Only a live agent panel can use this operation. A shell,
command or external caller cannot own a managed session. A person at an
away device uses [the list of the home](#managed-desktop-from-an-away-device).

Create a new temporary Device panel for each request. Link the panel
to the conversation. Place a new desktop beside its caller in a manual
layout. Leave the other panels, keyboard focus and camera in place.
Use the workspace layout when it is automatic. Use a fresh direct
desktop ID and the existing owner metadata. A paired viewer can open
the desktop from that conversation. The link controls placement. Any
authorized viewer can request the screen. Several can watch at a time.

A request for control makes interaction available only after the
target permits it. The viewer must choose control. Agents cannot
send input, capture an image, record or reconnect to the desktop.
A Sync mirror must not become a local viewer through a reconnect.
Close the managed desktop with its conversation, even if a panel
has moved. Never store the route or restore a managed session.

### Managed desktop from an away device

A person must reach an allowed computer without an agent as a messenger.
Thus the home gives its away devices a list of the targets with a valid
`control` or `unattended` profile. Each entry has the local ID, the state
on the private network, the time of the last contact and the ID of the
panel with a live session. It never has the host, the user, the port, a
key or a view target. Read the profiles and `tailscale status` on a worker
each minute. Start no process when the home has no target. When the state
is unknown, show it as unknown and permit the attempt.

An away device with **Full access** opens a target with one board action.
The action names the target and a new `desktop-direct-<uuid>` for the
panel. The device selects this ID, so that a retry cannot open the target
twice and the device knows which panel to show. The home accepts only a
target of its own list. The action cannot add a target or change access:
[the operator does this on the home](#allow-and-open-a-computer-on-the-home).

The panel has no conversation owner. The home keeps its keyboard focus.
A target has one session at a time: refuse a second panel while a session
is live, and replace a panel whose session ended. The rules for the
viewer, for control and for the end of the session are the same as in a
conversation.

### Allow and open a computer on the home

Before this decision the operator wrote the profile and copied the host key
by hand. That work kept the function from most computers. Thus give the
operator two equal ways on the home: **Allow desktop** in **Remote Hosts**,
and `horizon home desktops allow <computer>` for a home without a window.
No MCP tool and no board action can do this. The operator is the person who
answers the question. The command thus needs a foreground terminal.

The question names the computer, the user and the audience: all devices with
**Full access** can see and control the computer, also when it is locked. The
answer has its own button. Enter must not give the permission, and Escape
ends the question. The user is the user that signs in to the computer.

Horizon then does these steps on a worker:

1. Find the computer in `tailscale status` by its address. Take the Ed25519
   host key from the same reply. The coordination server confirms this key.
   Do not trust a key at first sight and do not read `known_hosts`.
2. Write an unattended profile and the pin in a folder whose name is not a
   target ID. No list and no request can use this folder.
3. Sign in with the options of a real session. The private network must
   authenticate the home. Check for Linux, the processor type of the home and
   `gnome-shell`. The check changes nothing on the computer.
4. Connect to TCP port 33589 on the Tailscale IPv4 address of the computer.
   The picture does not go through SSH, so SSH access is not sufficient. The
   helper listens only during a session. Thus a refused connection passes,
   and no reply in five seconds fails. This check covers the home, not each
   away device.
5. Rename the folder to the target ID. When a step fails, delete the folder
   and give the reason. Never replace a target that exists.

The target ID is the label in lower case. Two computers can get the same ID.
Refuse the second. Do not make a private key, and do not install Tailscale
SSH or change its rules. Only a home on Linux can give the permission,
because only that home has the helper for the target.

**Stop allowing desktop** and `horizon home desktops remove <computer>` delete
the profile. An open session continues until its panel closes. Keep a target
that has its own key: the operator made it by hand, and the key can have no
other copy.

**Open desktop** is on the row of each allowed computer. A computer matches
by the address of its profile, never by its label. The button brings a live
session into view. If no session is live, it opens a panel and replaces the
panels of ended sessions, as for an away device. The panel shows its picture
when the desktop is ready. The person asked for the picture in this window, so
**Open here** is not necessary. The overlay offers **Allow desktop** on the
selected row and on the row below the pointer, because a network can have
hundreds of computers.

The overlay has two modes: **SSH** and **Desktop**. **Desktop** replaces the
VNC mode, because VNC needs a server on the computer and does not open a
locked screen. In this mode, Enter or a click on the selected row does the same as the
button of the row:

- **Open desktop** for an allowed computer.
- **Allow desktop** for a computer that can get the permission. This only
  shows the question.
- **Open VNC** for each other computer. VNC also stays in the menu of each
  row, for a computer that fails the check.

The private network does not tell the processor of a computer. If the tags
name only a different processor, offer VNC at once. If no tag names a
processor, or the tags disagree, step 3 decides.

**Allow and open** gives the permission and then opens the desktop. The person
asked for both with one button. If the person closes the overlay during the
check, keep the permission but do not open the desktop, also when the person
opens the overlay again before the check ends. An open desktop unlocks a
screen, and the person ended that request.

## Verification

Run `UnattendedTest` in the
[Linux adapter tests](../../crates/horizon-desktop-host/platform/linux/VERIFY.md)
and the [unattended desktop procedure](../testing/procedures/unattended-desktop.md).
A locked screen must open for the session and lock again at the end.
A refused unlock, inhibitor or capture must give no picture, and the
screen must lock again. An open screen must stay open.

Run `only_an_unattended_desktop_ends_when_no_viewer_is_left`. A desktop
without a viewer must end after two minutes. An attended share must stay.

Run `installs_one_private_verified_copy_and_starts_only_that_version`
and `damaged_copy_is_never_installed`. A second connection must keep the
copy. A copy with a wrong digest must not stay on the target. Run
`another_processor_gets_no_copy` and
`home_without_a_linux_helper_refuses_before_a_connection`. No file must
reach a target that cannot run the helper.

Run `unattended_route_is_explicit_control_only_and_can_use_network_authentication`
and `sync_unattended_desktop_accepts_only_its_own_control_reply`.
A view profile and the reply of another mode must fail.

Run `the_list_of_allowed_targets_has_only_those_that_a_control_request_can_open`
and `reach_comes_from_the_node_with_the_same_name_or_address`. A view
profile, a link and a profile that another account can read must not be in
the list. Run the `sync_open_desktop` tests. The same request twice must
give one panel. An unknown target must open nothing, and a live session
must stay. Do the [desktop list procedure](../testing/procedures/sync-desktop-list.md).

Run the tests in `device::attended::managed::allow`. An allowed computer must
open until the permission ends. A computer that fails the check must leave no
folder. A computer without a confirmed key, a name in use and a target with
its own key must be refused. Run the tests in `remote_hosts_overlay::desktop`
and `remote_hosts::desktops`. Enter and Escape must not give a permission. A
second press of **Open desktop** must not start a second session. In
**Desktop** mode, Enter must open an allowed computer, show the question for a
new computer, and open VNC for each other computer. A new permission must
open the computer only while the same overlay is open. A computer that refuses the
desktop port must pass the port check, and a silent address must fail it. Run
`home_desktops_lists_allows_and_removes`. Do the
[allow desktop procedure](../testing/procedures/allow-desktop.md).

Run `picture_is_committed_before_a_viewer_can_acknowledge_it` with
[HOST-06](../testing/procedures/attended-desktop.md#66-host-06--check-the-direct-worker).
For JPEG and H.264, the wake byte must be absent until the delivery
callback runs. The first acknowledged press and release must arrive.
The same input before an acknowledgment must have no effect.

Run [HOST-06](../testing/procedures/attended-desktop.md#66-host-06--check-the-direct-worker).
The loopback viewer receives a picture and sends a click. Only grant
commands and replies use the authorization channel. A connection reset
before authentication must leave the invitation open. An incorrect proof,
a second viewer and a click from a view grant fail. A stalled viewer
loses its grant. A new viewer cannot receive the previous picture.

Run [HOST-05](../testing/procedures/attended-desktop.md#65-host-05--check-encoding-on-the-source).
A fresh decoder must get a complete first picture after resume.
With no encoder, the same sample must produce a raw frame at the same
size. A malformed length must fail before the viewer gets a picture.
Run `test_optional_lower_rate_keeps_the_picture_budget_and_the_sequence`.
Only a rate above the caps can start a new sequence.

Run `rate_returns_to_the_request_after_a_short_dip_of_the_route`. The rate
falls during the interruption and returns to 30, also with a route of
250 ms. Run `rate_returns_to_the_request_after_the_route_becomes_longer`.
A change from 20 ms to 200 ms must not keep the rate low. Run
`rate_stays_low_on_a_route_that_cannot_carry_the_request` and
`slow_viewer_has_a_bounded_window_and_rate_recovers_below_the_request`.
A route that is slow from the first picture must reduce the rate.

Run `report_gives_the_active_rate_and_the_mean_reply_once_a_second`. A
still screen must keep the last delay. There must be no report before the
first reply and none in a pause. Run
`jpeg_only_viewer_cannot_send_input_and_the_next_viewer_can_select_video`.
A viewer that offers the statistics protocol must get a `STATS` line. A
viewer that does not offer it must get only the lines that it knows.

Run `cargo nextest run -p horizon-desktop-host -- several source` for
[several viewers](#several-viewers-of-one-desktop). In the normal case, a
second viewer starts with a complete picture and the first one continues.
In the boundary cases, a slow viewer does not stop the other, a viewer that
leaves releases its button, and a ninth viewer gets a refusal. A viewer
without video that starts together with a video picture stays connected and
gets the first JPEG picture.

Run [DESK-07](../testing/procedures/native-desktop.md) and
`sync_direct_desktop_requires_exact_profile_and_permission`.
A direct share must wait for **Open here** or a paired viewer.
A wrong helper profile must fail before any viewer gets a picture.

Run the [managed panel procedure](../testing/procedures/managed-desktop-panel.md).
A paired viewer must see the alias and the live screen. A request
with an SSH route must fail. Close the conversation. The managed
desktop must close and another conversation must stay open. Run
`managed_desktop_ends_with_the_conversation_even_across_workspaces`
and `sync_managed_desktop_mirrors_cannot_be_acquired_or_recorded_as_local_viewers`.

Run the [managed transport procedure](../testing/procedures/managed-desktop-transport.md).
A valid profile and grant must deliver a frame. A wrong pin must prevent
worker admission. A view profile must refuse a control request before
SSH starts. Run `sync_direct_desktop_hub_revocation_reaches_approved_managed_helper`.
Revocation must close the grant on the managed helper.

Run [DESK-08](../testing/procedures/native-desktop.md). A retired panel
must remain offline beside a working foreground share.

Run `managed_session_keeps_diagnostics_off_both_desktop_descriptors`.
An invalid socket with separate standard error must give an audit
record and no desktop bytes. The same socket with shared standard
error must give no bytes on either channel and a failure status.

Run `policy_selects_exact_users_and_maximum_access` and
`any_change_or_expiry_invalidates_an_active_grant`. Run the
[managed desktop procedure](../testing/procedures/managed-desktop.md).
A view grant must supply frames and refuse input. A control grant must
permit input only after the first frame. A missing policy or ambiguous
seat must prevent access. A live policy change, a lock or **Stop sharing**
must end the stream. The journal must exclude images and input data.

Run `sync_attended_desktop_belongs_to_the_conversation_and_is_not_saved`.
The panel must have its calling agent as its owner. A restart must not
restore the panel or its SSH route. Run
`captured_keyboard_hint_does_not_widen_a_shared_desktop`.
The keyboard controls must fit in the narrow panel.

Run the desktop host tests. In
`only_consecutive_identical_images_at_the_same_size_are_skipped`,
a repeat must send no bytes. A new size must send a full JPEG.
In `a_split_frame_keeps_its_prefix_and_does_not_consume_the_next_record`,
a change in the last byte must keep the correct prefix. A truncated
record must fail. In `identical_picture_after_each_pause_restores_control`,
a fresh frame must restore input after each type of pause.

Run [PACKAGE](../testing/procedures/release-without-surge.md#54-package--desktop-executables)
and `python3 -B scripts/test_desktop_release.py -v`. The archive must
contain only the executables for its platform. Homebrew must install
the same files. In `test_mac_archive_from_relative_release_directory`,
the relative path from the build job must give the three macOS programs.
In `test_macos_companion_build_failure_stops_before_cargo`, a failed
companion build must not start Cargo.
Run `python3 -B scripts/test_detect_ci_build_inputs.py -v`. Only the
macOS x64 archive job has the longer time limit in both workflows.
In `test_bundle_upgrade_and_incomplete_build`, a complete
build replaces all three programs. A missing adapter leaves the previous
installation intact. In `test_mac_rejects_mixed_architectures`,
a program for a different processor stops both packaging paths.

Run the [attended desktop procedure](../testing/procedures/attended-desktop.md).
A positive rate must give a bounded JPEG after local selection.
The host must reject the old listener flag and refuse input in view mode.
A zero rate releases controls before the pause reply.

Run HOST-04 on a GNOME portal that supports a saved selection.
A fresh control request can use the grant after local setup.
A view-only request must still show the picker. After the user removes
the grant, a control request must require local approval again.
A locked desktop must supply neither a picture nor input.

Run the [GNOME adapter tests](../../crates/horizon-desktop-host/platform/linux/VERIFY.md).
Shift with A and Alt with @ must each produce one character.
The first text must arrive in full on a seat without a keyboard.
A pause during keyboard setup must discard the first key.
An old pointer position must not cause a click or stop the session.


Run the [macOS adapter tests](../../crates/horizon-desktop-host/platform/macos/VERIFY.md).
The synthetic video test checks the H.264 dimensions, byte count and
payload. The raw frame test compares the header and every pixel byte.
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
