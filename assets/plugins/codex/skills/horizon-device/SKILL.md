---
name: horizon-device
description: Open attended or managed desktops and manage native VNC Device panels through the device_panel MCP tool. Device panels are read-only for agents. A person can choose control in a permitted session. Browser pages use horizon-browser.
---

# Horizon desktop and VNC Device panels

Use `device_panel` for attended desktops, managed desktops and VNC panels.
Browser pages use the `horizon-browser` skill and `browser_*` tools.
Never drive a browser with device input.

The source checkout also has a read-only Linux capture example in
`horizon-desktop`. It needs an explicit Wayland socket and a named output
on a compatible compositor such as Sway. Use only a task-owned isolated
desktop. See `docs/testing/procedures/desktop-capture.md`. This example
prints counts and dimensions. It creates no `device_panel` viewer.

### Personal Remote Desktop

On GNOME Wayland or macOS, a person can open **Settings** → **Remote Desktop**
on this computer. This needs the local desktop helper and a private Tailscale
connection. It works without a home or SSH. No MCP operation can turn it on
or approve a device.

> **CAUTION:** PAIR ONLY A TRUSTED DEVICE. It can see all windows on
> the shared screen and reconnect while Horizon runs and the computer is unlocked.

Use **Turn on** for view access. Choose **Allow control** first only if
the owner requests input. Select the screen on GNOME. On macOS, check
the main display. Use **Create QR code**. On the viewer, select
**My computers** and then **Add computer**.
Keep the code private. Compare the numbers on both screens. If they match,
select **Allow**. Otherwise, select **Cancel**.

If the session chooser appears at startup, select a session first.
The window checks for saved access only after a session opens.
**Stop sharing** ends one session. **Remove** revokes one device.
**Turn off** removes all pairings and saved permission. To change the mode,
turn off access and pair again. See
`docs/testing/procedures/remote-desktop-settings.md` in the source checkout.

### Shared desktop on Linux

Only the local operator can select an output with
`horizon home run --share-desktop OUTPUT` in a foreground terminal.
A paired viewer can open **Shared desktop** in the initial workspace.
The viewer sees the entire output, including other windows. The source
is always read-only. No MCP operation can start it or select an output.
Use only an isolated output and trusted devices for a test.
See `docs/testing/procedures/native-desktop.md` in the source checkout.

### Personal screen permission

Personal access uses a separate local permission on GNOME Wayland and
macOS. A portal can require a new selection. The Mac needs Screen Recording
and, for control, Accessibility and permission to send events. A device
pairing alone cannot grant these permissions. No MCP operation can grant
them. The person at the screen can stop a share. Never copy a portal token
or reuse an SSH grant. See
`docs/testing/procedures/personal-desktop-capture.md` in the source checkout.

### Open a managed desktop in this conversation

Use this route only at the explicit request of the owner for a specific
managed computer. Use the existing personal Home of the assigned operator.
The administrator must authorize this operator and set up the target.
The tool cannot install software, grant access or unlock a computer.

> **CAUTION:** CHECK THE AUDIENCE BEFORE EACH REQUEST. The entire monitor
> can appear without a local picker. All authorized paired devices on this
> Home can see it. The conversation link does not limit that audience.

If you cannot establish that the Home and its viewers belong to the
operator, stop. From the current agent panel, call `device_panel` with
the exact registered alias. This example requests view access only.

```json
{"operation":"managed_desktop","target_id":"lab-1"}
```

Use 1 to 48 characters that match `[a-z0-9][a-z0-9_-]{0,47}`.
The alias is the panel title. Never guess a target or supply an SSH
route, a key, an identity, a display or an endpoint.

> **CAUTION:** REQUEST CONTROL ONLY IF THE OWNER ASKS FOR IT. Input can
> change any active application. Each viewer with **Full access** can
> choose control if the target permits it.

For control, add `"request_control":true` to a new request. A person
must select **Interact** or **Take control**. An agent cannot send
input, take screenshots or record a shared desktop.

Keep the returned `panel_id`. Use `inspect` to check the connection.
The ID alone does not prove access. Tell the owner to open the linked
panel in the conversation. A headless home draws no local image.

Use `close` to end the share. Closing its conversation also ends it.
A lock, local stop or loss of permission ends access. Never reconnect, change routes or retry with less access
on a refusal. A new session needs a new explicit request. See
`docs/testing/procedures/managed-desktop-panel.md` in the source checkout.

### Open the owner's own computer without a person there

The owner can register a computer with an unattended profile. Use the
same `managed_desktop` operation and the exact alias. Always add
`"request_control":true`. A view request fails for such a profile.

> **CAUTION:** THIS REQUEST UNLOCKS THE SCREEN OF THE COMPUTER. Make it
> only when the owner asks for that computer now. A person near its
> screen can see and use the open desktop.

Horizon installs its own helper over SSH. The computer locks again at
the end if it was locked at the start. Its user must be signed in to
GNOME 50 on Wayland. Never make or change a profile without the explicit
request of the owner. See `docs/testing/procedures/unattended-desktop.md`
in the source checkout.

The owner registers a computer in **Remote Hosts**: select the row, then
**Allow desktop** and **Allow and open**. The **Desktop** mode of that list
opens an allowed computer with Enter, and uses VNC for a computer that cannot
get the permission. On a home without a window, the owner runs
`horizon home desktops allow <computer> [--user <name>]` in a terminal and
answers the question. Give the owner this instruction. Never run the command
or answer the question for the owner: all devices with **Full access** get
control of that computer. `horizon home desktops` prints the exact aliases.
The home and the computer need Linux on the same processor type, and the
computer needs Tailscale SSH. The network must permit TCP port 33589 from the
home to the computer. `horizon home desktops remove <alias>` ends the
permission.

### Personal viewer connections

A local desktop controller can pair one viewer at a time. This mode needs
an eligible private tunnel address and TCP 33589. No Home, SSH or VNC is
in the connection. A local user must compare the numbers. Never request
the invitation or device key. No MCP operation can enroll a viewer.

The owner can run `horizon-desktop-host --personal-serve` in the foreground
after pairing. Close the controller first. This command cannot pair devices.
Stop it before you use the controller again. A local stop ends one share.
Remove the viewer to prevent a later connection. See
`docs/testing/procedures/personal-desktop-host.md` in the source checkout.

### Open an attended desktop in this conversation

For a computer with local approval, use `device_panel` with
`operation: "desktop"`. Use the current agent panel. No second Home,
address entry on the viewer or pairing code is necessary. For example:

```json
{"operation":"desktop","ssh":{"host":"lab.example","user":"viewer"},"identity":{"machine_name":"Lab desktop"}}
```

Ask for control only when the person asks to operate the computer.
Set `request_control` to true for that request. The person at the
computer selects the monitor and approves input. On GNOME the portal
can use a previous local approval. A request can share the screen
without another prompt. Only a viewer with **Full access** can choose
**Take control** or **Interact**. An agent cannot enable interaction,
take a screenshot or record the share.

The Horizon host must already trust the direct SSH destination.
Use a host, optional user and optional port. SSH configuration aliases,
jump hosts, passwords and custom options are unavailable. Install the
worker in `~/.local/lib/horizon/horizon-desktop-host` on the target.
On macOS put `horizon-desktop-macos` beside it. Do not copy software
or start sharing without permission.

Desktop packages from current source include the local worker beside
`horizon`. Keep the executables together on upgrade. This package
does not configure the SSH target path, grant screen access or start
a managed service. Older releases can lack the worker.

Use `inspect` to check the connection, `reveal` to show the panel and
`close` to end it. A headless host cannot report a local draw.
Loss of the SSH connection or a lock ends sharing. A new share
needs a new request.
A new share is visible to authorized viewers of the current Home.
Never publish private host names, session codes or screen contents.

### Direct desktop worker

A direct viewer needs an authenticated controller and
`horizon-desktop-host --direct`. An approved managed service on Linux
can use `--managed-direct-session`. The control channel issues temporary
grants. A separate pinned TLS connection carries pictures and input.
Use one eligible Tailscale IPv4 address and TCP port 33589. Selection
and control checks still apply. The viewer can request JPEG on this
same connection when it has no H.264 decoder.

Do not start the helper interactively or forward a proof. Never change
an access rule, start a service or send images through the Home when
the direct connection fails. Use HOST-06 in
`docs/testing/procedures/attended-desktop.md` for the isolated tests.

### View a desktop from a conversation

The `desktop` and `managed_desktop` operations create a fresh
`desktop-direct-<uuid>` panel. Use a compatible helper. Each viewer
needs existing access to the helper's Tailscale IPv4 address on TCP
port 33589. Paired viewing requires `direct-desktop-v1`. The Home
checks paired access. Pictures and input go directly between the viewer and
the helper over TLS. Never open a port, change a policy or try an older
helper or VNC to work around a refusal.

Wait for the first decoded picture before input. A direct control session
accepts the first click after the viewer acknowledges that picture.
A pause requires a new picture and acknowledgment.

Several devices can show the desktop at the same time, at most eight. On a
graphical Home select **Open here** to see the picture. **Close here** or
hiding the local panel ends only the local picture. On a paired phone, open
the linked panel in the conversation. On an away desktop, select **Open
here** in the panel. A visible panel there does not open the picture by
itself, because the slowest viewer sets the picture rate for all viewers.
The panel shows the names of the other connected devices. An older helper
permits only one viewer. Ask the owner to update it.
**Stop sharing** ends the share for everyone. Inspection cannot start
a viewer. A connected owner panel alone does not prove a live picture.

A retired `desktop-stream-<uuid>` panel stays offline. Ask the owner
to update the Home, viewer and helper. Request a new share only with
explicit permission. Never retry through a relay. The separate
`desktop-stream-screen` foreground share still permits viewing only.

### Attended desktop worker

The authenticated client starts `horizon-desktop-host --direct`.
The older `--stdio` profile cannot supply a direct panel. Do not start
either mode manually from a terminal. The desktop user
selects the display on GNOME Wayland or macOS 15.2 or later.
`--control` requires local permission for input. Control can affect
any focused app.

On GNOME only, the desktop user can opt in locally with
`horizon-desktop-host --remember-control`. On the next control request,
the user selects one monitor and enables **Allow Remote Interaction**
and **Remember This Selection** in the system picker. Any SSH caller
who can run the helper as that user can then request a new share
without a prompt. Trust all such callers and all viewers of the Home.

View mode always needs a new selection. An older portal or a withdrawn
grant can cause another prompt. If the user cancels or declines, the
helper clears the preference. An approval without a new restore token
applies only to this session. The user must opt in again to save a choice.
Never copy the token. No MCP operation can enable reuse.

To remove the choice for future requests, the desktop user first stops
the share and then runs `horizon-desktop-host --forget-control` locally.
Use either setup command only at the explicit request of the desktop
owner. A lock or loss of the SSH connection ends the session. Unlock locally
before a new request.
See `docs/testing/procedures/attended-desktop.md`.

Keep the existing VNC panel as a separate fallback. Select it explicitly.
Never open a different display automatically.

### Managed desktop worker on GNOME 50

This is a separate host protocol for an organization that has assigned
a trusted operator a restricted account and a Home. The administrator
must provision the SSH restriction, local sockets, service and expiring
policy separately. A direct panel needs `--managed-direct-session`.
The service must send standard error to the journal.
If the error channel shares a desktop descriptor, the worker exits
silently. Check the administrator test procedure for the service units.
No ordinary SSH login or saved portal selection
enables it. The site must trust every person with access to the operator
key. The target checks the local peer UID for view or control.

The Home resolves a managed target ID through a private profile.
A Shell panel, Command panel or external caller cannot open it.
The administrator must verify the Home audience and provision a dedicated
key and host pin. A client profile edit affects new requests only.
See `docs/testing/procedures/managed-desktop-transport.md` for the
profile format. Never read or return a key to check a profile.
Do not pass managed commands as SSH options, change access or try
another transport on failure. The worker requires one active unlocked
local GNOME 50 Wayland seat and one logical monitor. GNOME shows a
share indicator. The notification identifies the operator and offers
**Stop sharing**. A lock, local stop or loss of authorization ends the session.
See `docs/testing/procedures/managed-desktop.md` in the source checkout.

## Native VNC Device panel

Observe interactive native tests live through a **Horizon native VNC Device
panel in the user's current workspace**. Use a task-owned isolated desktop and
private application state. Do not use noVNC or a browser viewer, or substitute
screenshots or recordings for the live panel.

The `device_panel` operations are `desktop`, `managed_desktop`, `create`,
`list`, `inspect`, `screenshot`, `video`, `visibility`, `reveal`, `reconnect`
and `close`. The VNC instructions below apply to viewers made with `create`.
Use the public `device_panel` MCP tool for viewer lifecycle. Call
`operation: "list"` to discover panels in the caller's workspace. Create a
task-owned viewer with `operation: "create"` and the fixture's numeric loopback
`endpoint` (IP and nonzero port); retain its returned `panel_id`. This requires
a supporting Horizon host: an agent in a Horizon panel (agent, Shell, or
Command) uses that panel's workspace and host, and an external local MCP session
uses the active workspace when one Horizon window runs in the same Horizon home
(when multiple Horizon windows run, start the agent inside the target window).
The tool does not provision a desktop or forward input. The source checkout's
`scripts/device-smoke/README.md` describes the isolated fixture; launch it with
`--native-view` and use its `vnc_address`, not a browser URL.

A VNC server on another machine's loopback is reached with optional `ssh` in
create: `{ "host": "lab", "user": "deploy", "port": 2222 }` (user and port
optional). `endpoint` is then the address as seen from that SSH host, typically
`127.0.0.1:5900`. Horizon runs `ssh -W` with its own SSH configuration and
keys, with strict host-key checking pinned regardless of `ssh_config`, so the
host must already be trusted in `known_hosts`; never pass credentials, key
paths or ssh options. Labels may only contain letters, digits, `.`, `_`, `-`
(and `:` in an IPv6 host), at most 253 characters for the host and 64 for the
user, and are refused otherwise, so nothing reaches ssh as an option or a shell
fragment. Inspect and list report `ssh` for tunnelled viewers, and
`connection_error` carries ssh's last lines when the tunnel fails.

An untrusted host is a refusal, not an unreachable host. When the tunnel fails
that way, inspect returns `connection_failure`: `code: "host_not_trusted"` when
ssh holds no `known_hosts` entry, or `code: "host_key_changed"` when
`known_hosts` holds a different key. It also carries `ssh_host_key` with the
`host` and `port`, `ssh_host_key.observed` with the `key_type` and `sha256`
fingerprint that the host presented to a probe, and `action`, which is what the
person does. The probe repeats the tunnel's own ssh configuration, so the
fingerprint is the key that ssh saw; `observed` is absent when a `ProxyJump`, a
`ProxyCommand` or a `HostKeyAlias` keeps a direct probe from repeating that
connection, and `action` then says which one applies. Do not retry either code;
they need a person. Report the host, the observed fingerprint and the action,
and say that a host key must be compared with the machine out of band before it
is added. Never accept a host key, write `known_hosts` yourself, or claim that
a probe proves which machine answered.
When the person reports that the host is trusted, call `reconnect` and inspect
again. Without a code, `connection_error` alone stands and the failure may be a
network or ssh configuration problem.

When known, include optional `identity` in create: `machine_name`, `hostname`,
`ip_addresses` (numeric IPv4/IPv6 list), and `tailscale_name`. These are labels
supplied by the session creator, not verified identity. Use details for the
actual target machine; never substitute the local tunnel endpoint or the
viewer's own hostname. Omit unknown fields. Inspect/list return these labels.

On a home while one or more away devices watch a device panel through Device
Sync, `device_panel` panel records (`list`, `inspect`, and other operations that
return panel state) include a read-only `mirror` object with `watchers`,
`picture_format` (`H.264` or `JPEG`), and `reason` in plain English for `JPEG`.
The status is home side only, refreshes on the host tick (so it can be up to one
second old), and is absent when no away device watches the panel. Horizon on a
desktop asks for JPEG for each mirrored device panel, so a desktop away device
gives `JPEG` with `Not every watching device asked for H.264`.

Creation returns immediately. Use `operation: "inspect"` and the returned id to
check `connection: "connected"`. For a visible, on-screen viewer, also verify
`image_received`, `image_displayed` and an advancing `frame_sequence` while target
output changes. `visible` is only a presentation setting; an image can be off
canvas or clipped. Current hosts keep uploading about once a second while a
viewer is not drawn, so `frame_sequence` keeps advancing off canvas; older hosts
pause uploads there, so also accept an advancing `received_frame_sequence` while
target output changes as reception evidence. That counter tracks received image
updates independently of the uploaded-image `frame_sequence`. Establish live
presentation once per connection (`image_displayed` with advancing frames). If
the viewer later reports `not_rendered` with `outside_canvas` while
`last_displayed_age_millis` is present, the person navigated away: keep testing
and recording, do not pause the lane, and do not reveal again just to advance
counters.
Both counters reset on reconnect and neither is a heartbeat: a stationary desktop
is not a connection failure. Older hosts may omit reception progress; do not
interpret a missing/default-zero counter as a failure. Set
`operation: "visibility", visible: true` for a hidden owned viewer, then verify
actual presentation. Never claim that a separate isolated viewer is visible to
the user merely because its screenshot is available.

Check this automatically; never ask a human to confirm visibility or advancing
frames. Save at least three timestamped public inspections, two seconds apart.
The current `frame_sequence` counts uploaded images, not independent transport
heartbeats. An unchanged sequence on a static or unknown target does not prove a
stalled connection. A displayed static image proves presentation only; changing
target output and sequence advancement are needed for live-motion evidence.

Recover only the task-owned viewer, with at most one visibility request when
hidden and one reconnect when stopped or disconnected. Inspect again after each
request; do not reconnect a healthy connection merely because its image is not
displayed. Do not close/recreate viewers in a loop. Retain the attempt budget
across retries for the same incident. For a viewer that has never presented an image,
a connected, visible, unpresented viewer requires `operation: "reveal"` on hosts
advertising it. Current hosts return `navigation_preserved` once this viewer has
presented a non-discarded image, including after reconnect or ownership transfer.
Restored viewers also preserve the saved canvas when their previous display
history is unavailable; reconnect grants transport ownership, never navigation
permission. Keep background testing, recording and inspection running; use the
UI to return to the viewer when needed. Never close/recreate it to bypass this
protection.
Reveal an owned viewer at most once; it changes the viewport without reconnecting
and answers once the host has drawn the viewer, or after at most three seconds
with the presentation reason and host exclusion that kept it off screen (a host
running no UI frames cannot draw it and answers when that bound expires). In the
reveal answer, `image_displayed` is true only for a draw after the reveal applied.
A drawn image is not live-motion proof. When diagnostics are present, record
connection generation, decoded-frame sequence and age, sampling pause, last
displayed age and presentation reason. Current hosts keep reception and bounded
uploads active while hidden or off canvas; older hosts may pause them. Neither
`not_rendered` nor a legacy sampling pause proves a transport failure;
`awaiting_frame` differs from `clipped`. Decoded pixels alone do not prove
display. Older hosts may lack reveal or diagnostics: record
`presentation_unverified` and the missing capability instead of asking the user
to move or watch the panel. Continue non-interactive checks. Never restart the
user's Horizon to upgrade these capabilities without authorization.

`operation: "reconnect"` explicitly connects and acquires an unowned/restored
viewer; do not take another owner's panel. Restored viewers stay stopped until
reconnected. `operation: "close"` closes an owned viewer without terminating its
target. On `host_timeout`, list before retrying a mutation because it may have
completed. If the tool, supporting host or visible native viewer is unavailable,
report the blocked lane. Do not fall back to noVNC, edit private runtime files,
restart active sessions, or automate the developer's desktop.

## Read-only boundary and external input

Attended desktops, managed desktops and VNC panels are read-only for
agents. Only a person with permission can select **Interact** or
**Take control**. A tool request cannot switch on control.
Configure separate tools such as `peters/appctl` independently for
authorized automation of an isolated display. Native View controls
affect local rendering only.

## VNC viewer screenshots and video

These operations apply only to VNC panels made with `create`.
Panels made with `desktop` or `managed_desktop` refuse screenshots and
video, even for the owner. Never use another tool to bypass that restriction.

Use `device_panel` with `operation: screenshot` and the owned `panel_id` to get
full connected desktop pixels as a private PNG with dimensions. Local crop and
scale controls do not affect this capture. Optional `copy_to_clipboard` defaults
false; `clipboard_requested` proves native host dispatch, not OS acknowledgement.
Stopped, disconnected, or no-frame viewers refuse capture. Capture changes no
visibility, focus, canvas, or Interact state. Only eight exports remain until
panel close or normal host exit. A screenshot does not replace live-motion evidence.

`device_panel video` operations are `start`, `status`, and `stop`.
For feature evidence, use `device_panel` with `operation: video`, the owned
`panel_id`, and `action: start|status|stop`. Start before the flow. It records the
full VNC desktop as private WebM without audio, targets 5 fps at the full desktop
size, and continues offscreen. Every action requires the exact owning agent. It
stops on disconnect, after five minutes, or at 256 MiB. The host writes a frame
only when the desktop changed, so a screen that changes less often keeps every
state and reports a low `effective_fps`.
The target is not a guarantee: a whole desktop is re-encoded per frame, so a
1600 × 900 desktop with continuous motion recorded about 6 fps in a release
build and about 3 fps in a debug build on a 48-thread reference host, and noisy
or larger desktops record less.
Stop is asynchronous: read status at a bounded interval until
`recording.capture.active` and `recording.finalizing` are both false. Then read
`recording.capture.quality` and `encoder_failed`, and decode representative
frames. `quality` is `unknown`, `good`, `degraded` or `poor`; `degraded` and
`poor` mean the host wrote fewer of the states the desktop offered, so a brief
state can be absent. Report that instead of claiming the recording shows motion,
and do not present a `poor` recording as motion evidence.
The file path is on the Horizon host. Copy it before panel close or four subsequent
recordings. Browser pages use `browser_video`.

On older hosts without viewer video, use a recorder explicitly scoped to the
owned isolated display. If recording is unavailable or stalls, report that lane;
still images do not replace motion evidence. Keep finalized evidence private.
Public demonstrations use generic fixtures and synthetic content only.
Client-side scaling does not reduce VNC wire bandwidth.

Close only task-owned viewers and application/display fixtures, then verify
children exited and target configuration expired. Horizon injects `device_panel`
on the browser MCP; this skill does not start a viewer or register any external
input server.
