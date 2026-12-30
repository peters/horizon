---
applyTo: "crates/horizon-desktop-host/**,crates/horizon-desktop/src/**,crates/horizon-core/src/device/desktop.rs,crates/horizon-ui/src/home_cli/desktop.rs,crates/horizon-ui/src/home_cli/mod.rs,crates/horizon-ui/src/home_cli/daemon.rs,crates/horizon-ui/src/app/sync/home_ctrl/desktop.rs,crates/horizon-sync-protocol/src/device.rs,crates/horizon-sync-protocol/src/direct_desktop.rs,crates/horizon-hub/src/device.rs,crates/horizon-hub/src/device/direct.rs,crates/horizon-core/src/device/attended.rs,crates/horizon-core/src/device/attended/**,crates/horizon-ui/src/device_widget/attended.rs,crates/horizon-ui/src/app/device_requests/desktop.rs,crates/horizon-hub/src/frame_relay.rs,crates/horizon-core/src/sync/device.rs,crates/horizon-core/src/sync/frame_jpeg.rs,crates/horizon-core/src/sync/device_video/encoder.rs,crates/horizon-core/src/sync/device_video/encoder/**,crates/horizon-core/src/sync/device_video/budget.rs,crates/horizon-core/src/device/sync_mirror.rs,crates/horizon-ui/src/device_widget/mirror.rs,crates/horizon-ui/src/device_widget/session.rs,crates/horizon-ui/src/app/sync/catalog.rs,crates/horizon-ui/src/app/sync/reconcile.rs,crates/horizon-ui/src/app/sync/ui.rs"
---

# Trust boundary of synced Device panels

The Sync v2 device frame path streams native VNC panel frames and interactive
actions between a home node, a sync hub, and paired away devices. The wire
validators live in `crates/horizon-sync-protocol/src/device.rs`, the hub relay
lives in `crates/horizon-hub/src/device.rs` and `crates/horizon-hub/src/frame_relay.rs`,
the off-UI-thread exporter and
decoder live in `crates/horizon-core/src/sync/device.rs`, and the mirrored
panel handle lives in `crates/horizon-core/src/device/sync_mirror.rs`.
The module boundary notes live in `docs/architecture/maintainability.md`.

The H.264 scaler checks the packed source length before it uses the
output buffer. It rejects empty dimensions and enlargement. Keep the
output, row and byte offsets private to each stream. A change between
RGB and RGBA must invalidate the byte offsets.

## Local consent for one Wayland output

A process in a foreground Linux terminal can select an output with
`horizon home run --share-desktop OUTPUT`. The home checks the foreground
process group of the terminal and requires a terminal for diagnostics.
It excludes this option from a restart. A saved board, a service start and
a Device watch request cannot enable the share. A process with shell access
can start its own home. This option does not isolate a shell from its owner.

Every paired device can watch the entire selected output. The share includes
all visible windows, notifications and the pointer. The home uses the ID
`desktop-stream-screen` and the title **Shared desktop**. The registration
contains no display path or output name. The home refuses an ID conflict.
The registration and the local handle both specify **View only**. The
source has no input dispatcher. The other panels keep their usual access
rules.

The [native source](../../architecture/native-desktop.md) uses the explicit
Wayland display and refuses an inherited socket. It checks the output name,
pixel format, dimensions and stride before it accepts an image. A request
to watch the Device can start capture only for that output. Zero demand
cancels the copy. A capture error ends the share. A closed source cannot
start again through an old handle. There is no automatic switch to VNC.

## Desktop grant

For a live direct desktop, require `desktop_control`, a connection and
`view_only = false` together. A missing flag is a denial. The foreground
source `desktop-stream-screen` never supplies this grant. Clear the
flag on other panels. A remote publisher controls its metadata. Never
use this flag to start local capture or to grant a role. Check the
sender role and the local handle for each action.

## Direct desktop grants

Only the [direct grant protocol](../../architecture/device-sync.md#direct-desktop-connection-grant-sync-215)
applies to `desktop-direct-` and a canonical lower-case UUID.
A stored board cannot prove that a source is live. Check the publication
on the current connection. Treat the endpoint as untrusted. Check the
numeric address, fixed port and certificate before sending a proof.
The address alone does not authenticate the target. Each endpoint
must enforce the grant timeout. Clear the image and release held input
when the grant ends. Never log the endpoint, digest or proof.
Do not start a relay, create a second pairing or change network access
if the viewer cannot connect. The protocol alone opens no listener.

## Conversation requests

A panel actor can request a desktop only in its workspace. The actor can
supply labels, a direct host, a user, a port and a request for control.
Validate these fields. Do not accept a command, SSH options, forwarding
or caller credentials. Require the existing host key and batch mode.
Send only the fixed command and the optional control switch. Never try
VNC after an error. The owner link selects the conversation. It does not
change which paired viewers can see panels. Do not allow agent capture,
video or reconnect on an attended panel.

For a [direct request](../../architecture/device-sync.md#direct-desktop-activation-sync-216),
check the exact SSH readiness profile and mode. Never accept a legacy
reply or treat a request as approval. A direct handle can grant one
connection. It cannot read images or send input. Opening a conversation,
inspecting the panel or publishing metadata cannot start a local viewer.
**Open here** must use a grant with the same checks as a paired viewer.
Hiding the local viewer must clear its picture and release the grant.

A retired `desktop-stream-<uuid>` panel can identify an older share.
Clear its dimensions, connection and control flag. Require view only.
[SYNC-218](../../architecture/device-sync.md#retired-desktop-relay-sync-218)
excludes both conversation ID formats from the frame and input paths
of the hub. An old peer, a saved action or a mixed watch cannot switch
the transport. Preserve ordinary VNC, browser and foreground targets.

## Attended host and native adapters

Keep `--stdio` and `--managed-session` separate for private worker tests.
The `--stdio` profile uses private pipes and opens no network listener.
Never select them in response to a failed grant or a missing capability.
The host has no pairing code, account store or publisher credentials.
Only a direct session can offer a temporary TLS endpoint. Use private
pipes for the native adapter. The process that starts the host must
authenticate the remote machine. The person at that machine
must select a display unless the GNOME portal restores that user's grant.
Only the installed executables are trusted. Use an absolute interpreter
path in isolated mode on Linux. On macOS keep the companion beside the
host in a directory that only its owner can write.
The host accepts only the expected consent mode. Check the frame header,
dimensions, length and pause count before publishing pixels. A process
failure ends the share. Never log input or pixels.

The GNOME grant applies to one desktop account. Trust every SSH caller
who can run the helper as that user. A new request can share the screen
with the Home without a new prompt. The setup command only sets a
preference. A control request in the picker needs local approval.

Use the home directory from the system account record. Require mode
`0700` on `.horizon-desktop` and `0600` on its regular file `control`.
Check the owner. Reject links. For a saved preference, lock the directory
until the portal returns the `Start` result or the request ends.
Remove the old token before use. Save a new token only after a valid grant.
Never send a token through SSH, Sync or MCP. Never log it.

Do not use the token in view mode. On each control request, require
a live portal session for one monitor with pointer and keyboard.
A lock must stop the session. A saved grant cannot unlock the screen.

Treat all viewer commands as untrusted. Only the local control grant can
install an input dispatcher. Accept commands only after a frame in this
watch. Pass numeric operands and bounded hex text over a private pipe.
Do not pass commands to a shell. Drop old input on pause. Release holds
on pause, on stop and after ten seconds without input. A lock signal or
loss of the selected display must stop capture. The desktop user can stop
sharing locally. A control grant can operate any focused app as that user.
The display selection does not isolate a single app or prevent changes to
the account.

## Source video on the private adapter pipe

Only the local worker can request video. The option grants no access.
Check the selected surface, dimensions, layout and byte count before use.
The encoder and parser are installed local components. An encoded picture
must be one Annex B access unit of at most 512 KiB. After a reset, start
with SPS, PPS and IDR. Never resume with a dependent picture.
On a format or encoder failure, send a complete raw frame at the same
size or end the stream. Map coordinates to the approved display.
Keep compressed images and input out of logs. The adapter does not
verify the identity of a remote viewer.

## Direct worker on the selected display

For `--direct` and `--managed-direct-session`, trust the authenticated
parent to grant one connection up to the current local permission.
A compromised parent can select a viewer. The parent cannot grant
control to a view-only worker. A recipient with control can change
anything that the desktop user can change.

Do not trust a network address as proof of identity. Bind only the
single eligible tunnel address during an invitation. Check the range
of the peer and limit pending TLS handshakes. A different VPN can
use the same address range. The network policy must limit access too.
Give each grant a fresh TLS key and certificate. Send only the digest
of the certificate on the authorization channel. Never send a picture
or input on that channel. Never log an offer, a proof or a private key.

Require TLS 1.3 and a matching viewer proof before any picture or input.
Compare proof digests in constant time. Consume an invitation once.
Fail closed on stale grants, a bad length or sequence number, a missing
pause marker or a lost worker. Apply the same frame and command limits
to each viewer. A slow viewer cannot queue more than four unacknowledged
pictures. Drop queued input and release held buttons on loss of access.
Several viewers get the same pictures, but each needs its own proof and
permission. Never forward input or a proof from one viewer to another.
Give a new viewer only pictures from after its proof. These controls
do not prevent denial of service or recording by an authorized viewer.

## Managed desktop on GNOME 50

An administrator must provision this mode separately. Deny by default.
The site must restrict the assigned Home to the trusted operator.
The target can identify only the local socket peer. Anyone who can use
the same operator account or key has that account's authority. A Home
role, panel owner, SSH command argument or label cannot prove identity.

Require a separate key-only SSH account for each operator. The only SSH
entry point is the administrator's forced command `/usr/libexec/horizon-desktop-host --managed-relay`.
Do not permit a shell, PTY, agent, forwarding, user startup commands or
other services on that account. Never evaluate the request in a shell.
Use an exact command to choose the view or control socket. Reject all
other requests. An ordinary SSH login must not enable managed access.
Require a live, empty transport and a root listener at the fixed path.

Keep the socket paths and policy under root control. The worker runs as
the desktop user. Require the UID from the accepted socket, the correct
socket for the requested mode and a valid policy for that desktop UID.
Reject root and desktop accounts as operators. Enforce the maximum
access and expiry on the target. Trust only the system clock of the
managed computer. Never fall back to an attended grant or VNC.

Stop if the policy changes or disappears, the grant expires or the
socket no longer meets the ownership and mode requirements. Keep these
checks active even when the viewer requests no frames. To revoke live
access, the site must change the policy on the target. An SSH key or
group change alone cannot close an accepted socket.

A lock or **Stop sharing** must end capture and release input.
Check that standard error is separate from the desktop stream before
writing any message in service mode. Fail silently if this check fails.
The administrator must also prevent indirect forwarding of the journal.
Use the journal for target admission, denial and session end. Include
the operator UID and requested mode when known. Never log key material,
raw commands, input or frames. The [managed desktop procedure](../../testing/procedures/managed-desktop.md)
gives the setup and failure cases.

## Managed client profiles

Treat target IDs, requested access and all channel output as untrusted.
Accept a bounded lowercase ASCII ID only. The caller cannot supply a
route, key, path, SSH setting or command. Reject missing or ambiguous
profiles. Require the directory and its parents to be under the control
of the current account or root. The target directory and its parent
must be private. Reject linked or public profile files. Require one
pinned Ed25519 host key and the dedicated identity. Ignore SSH config,
other trusted hosts and the user's key agent. Never echo SSH diagnostics
or profile data in an error.

The operator account, host key provisioning and local SSH executable
are trusted. Processes with the same UID can replace files or start the
client themselves. The profile binds a Home to a site operator, not a
particular paired viewer. Require explicit acceptance of the Home audience
before connecting. The worker on the target remains responsible for
live revocation. A failed managed handshake must not expose pixels or
forward input. Never substitute an attended session or another transport.

## Managed panel requests

Require a live agent conversation on this host. Accept only the target
ID and a control request. Reject SSH routes, identity overrides and
display selectors. Do not return operator account details or a key
path. Use a new desktop ID for each request. The owning conversation
can close the panel. Closing that conversation ends the session.
Do not restore the panel from the session store.

The ownership link does not limit access to the conversation. All
authorized paired viewers can request the screen. Several can watch
at a time. A viewer with Full access can
choose control only after a control grant. Keep control off by default.
Deny agent capture and local reconnection for these panels and their
mirrors. See the [panel procedure](../../testing/procedures/managed-desktop-panel.md).

## Untrusted: device frames, watch demands, desktop names, and device actions

Every `DevicePanelMeta`, `DeviceWatch`, `DeviceWatchDemand`, `DeviceFrame`,
`DeviceFrameAck`, and `DeviceAction` from a network peer is untrusted input.

- **Metadata carries no secrets or network endpoints.** `DevicePanelMeta`
  (`PanelSummary` field `26`) contains only `framebuffer_width`,
  `framebuffer_height`, `connected`, `desktop_name`, `view_only` and `desktop_control`. It never
  contains a VNC host, port, password, or SSH target.
  `sanitize_device_panel_meta` clamps framebuffer dimensions to `3_840` by
  `2_160` (`MAX_DEVICE_PIXELS = 8_294_400`) and strips control and
  bidi-formatting characters from `desktop_name` up to `MAX_LABEL_CHARS`
  (`128`).
- **Frame delivery stays RAM-only and on demand.** `DeviceWatch` caps targets
  at `MAX_DEVICE_WATCH_TARGETS` (`16`), refuses duplicate `(node_id, panel_id)`
  pairs, and clamps width to `[160, 3_840]`, height to `[120, 2_160]`, frame
  rate to `[1, 15]` for JPEG and `[1, 60]` for H.264 (`MAX_DEVICE_H264_FPS`),
  and quality to `[30, 90]`. `aggregate_device_watch_demand`
  returns `active_watchers = 0` when no subscriber watches a panel, so unwatched
  panels send zero bytes and use zero encoder CPU. In
  `crates/horizon-hub/src/frame_relay.rs` and `crates/horizon-hub/src/device.rs`,
  `DeviceFrameCache` (a `FrameCache<DeviceFrame>`) stores either the
  newest JPEG `DeviceFrame` or one bounded H.264 group (the newest key frame
  and its ordered delta frames, capped at `MAX_H264_GROUP_FRAMES`
  (`120`) frames and `MAX_H264_GROUP_BYTES` (`8 MiB`) per panel) per
  `(node_id, panel_id)` in memory under the global `32 MiB`
  (`MAX_DEVICE_HUB_FRAME_BYTES`) LRU cap and writes zero bytes to SQLite.
  A new H.264 key frame or a new `stream_id` replaces the panel group. If a
  delta frame would exceed the frame count or byte bound, the hub drops the
  group, marks the panel as needing a key frame, and asks the node by
  increasing `DeviceWatchDemand.key_frame_epoch` at most once per second per
  panel. A request that the rate limit holds back is not lost:
  `flush_deferred_key_frame_requests` sends it when the interval ends, and
  again each interval until a key frame arrives. The epoch of a panel only
  goes up while the owning node connection lives, also when the last watcher
  leaves and a watcher comes back. `DeviceSlotState` enforces per-subscriber 1-in-flight `DeviceFrameAck`
  pacing with a `3` s timeout for JPEG, and an ordered per-subscriber group
  cursor with an `8`-frame in-flight window for H.264 that never skips a delta
  and resets to needing a key frame after the `3` s timeout. A subscriber that
  did not declare `device-video-v1`, or asked for JPEG, never receives H.264
  frames, and mixed-format watchers force JPEG demand to the node. A subscriber
  key frame request (`DeviceWatchTarget.key_frame_epoch`) rewinds only that
  subscriber's cursor when the hub holds a key frame and reaches the node only
  when the hub holds none. Node disconnect or takeover reconnect resets
  per-node groups, key-frame state, and subscriber cursors, and subscriber
  disconnect clears watches to `active_watchers = 0`. In
  `crates/horizon-hub/src/session/outbound.rs`, `DeviceFrame` sends only in the
  bulk part of a step, after control and screen traffic and in turn with the
  other bulk lanes (`SYNC-181`).
- **Encoded frames enforce strict size, pixel, and format bounds.**
  `sanitize_device_frame` requires `frame_rev > 0`, framebuffer and encoded
  dimensions within `3_840` by `2_160` and `MAX_DEVICE_PIXELS` (`8_294_400`),
  `encoded_width <= framebuffer_width`, `encoded_height <= framebuffer_height`,
  and non-empty `data` up to `MAX_DEVICE_FRAME_BYTES` (`524_288` bytes). For
  `DeviceFrameFormat::Jpeg`, it requires JPEG magic bytes (`FF D8 FF`),
  `key_frame = false`, and `stream_id = 0`. For `DeviceFrameFormat::H264`, it
  requires an Annex B start code (`00 00 01` or `00 00 00 01`) at the start of
  `data` and `stream_id > 0`.
- **Off-UI-thread export and header-checked decode enforce caps and zero disk writes.**
  In `crates/horizon-core/src/sync/device.rs`, `DeviceFrameExporter` reads
  `DeviceSessionBridge::latest_frame` only on `horizon-sync-pub` while
  `active_watchers > 0`. It skips unchanged frames by sequence, dimensions, and
  a deterministic 64-bit word hash, downscales proportionally without upscaling,
  encodes baseline 4:4:4 JPEG with libjpeg-turbo through `turbojpeg` in
  `crates/horizon-core/src/sync/frame_jpeg.rs`, and steps down JPEG quality (and
  resolution if needed) to stay within `MAX_DEVICE_FRAME_BYTES` (`524_288`
  bytes). The encoder input is the home's own frame buffer, not data from a
  peer. `encode_rgb_jpeg` checks non-zero dimensions and exact RGB8 byte length
  before the C library reads the buffer, and `decode_device_frame_rgb` keeps
  decoding of frames from a home on the Rust decoder of `image`. When `sync.device_mirror.video_codec`
  is `auto`, the runtime library is verified and loaded, and demand selects H.264,
  `H264PanelStream` in `crates/horizon-core/src/sync/device_video/encoder.rs`
  encodes even-dimension RGBA (device) or RGB (browser) frames into single-thread
  constrained baseline Annex B H.264 access units with a forced key frame on
  stream start, on a rising `key_frame_epoch`, and at least every `90` frames
  (`H264_KEY_FRAME_INTERVAL`), bumps `stream_id` on restart or size change,
  retries at lower bitrate or size if an access unit exceeds `524_288` bytes,
  and drops any frame that still exceeds the cap. `EncodeBudgetController` in
  `crates/horizon-core/src/sync/device_video/budget.rs` is owned by
  `PublisherRuntime` and shared across all watched device panels and H.264
  browser panels on `horizon-sync-pub`; it measures moving-average encode time
  per panel and scales all watched panels down equally (never below `5` fps)
  when total load exceeds `sync.device_mirror.encode_budget_percent`. Because
  device and browser exporters also share the single `DeviceVideoLibraryManager`
  on `PublisherSlot`, `3` consecutive encode failures on either panel kind mark
  the shared manager failed and stop H.264 on that home until restart.
  `DeviceFrameExporter` publishes each watched panel's budget-adjusted demanded
  rate through an atomic value on `DeviceSessionBridge` (`0` when unwatched) and
  clears it when the last watcher leaves, the publisher session ends, or the
  panel closes. The device widget clamps the effective VNC source rate to `30`
  fps (`appctl_vnc::ViewOptions.max_fps`), never writes the raised rate into the
  panel's stored option, and restores the panel's own option when demand clears.
  The home node decodes no new untrusted wire data on this path; the runtime
  library loader boundary lives in `docs/review/trust-boundaries/device-video-library.md`.
  On `horizon-sync-sub`,
  `decode_device_frame_rgb` parses the JPEG header before allocating pixel
  memory, checks header dimensions against `3_840` by `2_160`,
  `MAX_DEVICE_PIXELS` (`8_294_400`), and wire `encoded_width` and
  `encoded_height`, and writes decoded pixels only into RAM-only
  `DeviceFrameSlot` with zero SQLite writes.
- **Interactive actions require `DeviceRole::Full`, short TTLs, and explicit opt-in.**
  `authorize_input_for_role` and `evaluate_node_input` refuse
  `ClientInputPayload::DeviceAction` from `DeviceRole::ViewAndApprove` and
  `DeviceRole::Unspecified` with `InputOutcome::RoleDenied`.
  `effective_client_input_ttl_ms` sets `DEFAULT_DEVICE_ACTION_TTL_MS`
  (`5_000` ms) and caps TTL at `MAX_DEVICE_ACTION_TTL_MS` (`5_000` ms).
  `sanitize_device_action` requires finite `[0.0, 1.0]` normalized pointer and
  scroll coordinates, `button_mask <= 0xFF`, non-zero scroll deltas within
  `[-32, 32]`, non-zero X11 `keysym`, and non-empty `text` up to `4_096` bytes
  with no NUL byte. In `crates/horizon-core/src/device/sync_mirror.rs`,
  `SyncDeviceMirrorHandle` starts with `interactive_enabled = false`, blocks
  input until a `Full`-role viewer enables it on a non-`view_only` panel, and
  resets `interactive_enabled` to `false` if remote `DevicePanelMeta` sets
  `view_only = true`. On the home node, `dispatch_device_action` rejects
  actions with `InputOutcome::RoleDenied` whenever `SyncDeviceHandle::is_view_only`
  is `true`, and `DeviceSessionBridge::detach_live_source` clears any
  registered input dispatcher.
- **A stopped desktop must leave no visible image.** For the reserved
  desktop IDs, treat a missing source or missing metadata as a disconnect.
  Disable interaction and clear the frame on the subscriber worker.
  A saved board must never enable a desktop again. The viewer must
  discard its old texture even if the connection returns between paints.
  Require a fresh image and a new choice to interact. See
  [DESK-05](../../testing/procedures/native-desktop.md).
- **UI mirror defaults to View only, gates watches by visibility, and never exposes endpoints.**
  In `crates/horizon-ui/src/app/sync/catalog.rs`, local VNC panels publish only
  non-secret `DevicePanelMeta` and `SyncDeviceHandle`. In
  `crates/horizon-ui/src/app/sync/reconcile.rs`, remote device panels fall back
  to `SyncPlaceholder` unless the hub advertises `device-frames-v1`. In
  `crates/horizon-ui/src/app/sync/ui.rs`, off-screen device mirrors emit zero
  `DeviceWatch` targets and stay out of terminal `SetSubscription` slots. In
  `crates/horizon-ui/src/device_widget/mirror.rs`, mirrored panels never start a
  local VNC session, default to **View only**, enable **Interact** only for
  `DeviceRole::Full` on non-`view_only` panels, and release held keys and
  buttons before disabling input. In
  `crates/horizon-ui/src/device_widget/session.rs`, the home input dispatcher
  holds only a weak session reference and detaches on disconnect or drop.

## What the guarantees do not cover

- **Transport encryption belongs to the network layer.** This module runs in
  memory and relies on the surrounding tunnel or TLS proxy for transport
  confidentiality.
- **An authenticated `Full` peer can send arbitrary bounded VNC input.** A
  paired peer with `DeviceRole::Full` can send valid pointer, scroll, key, and
  text actions to a connected interactive device panel.
- **An authenticated node controls its published desktop pixels and video stream.**
  A node with a valid grant can publish arbitrary valid JPEG frames, arbitrary
  Annex B H.264 bytes, and bounded desktop names for its own panels. The hub
  checks only the Annex B start code, byte cap, and `stream_id > 0` on H.264
  frames and does not parse H.264 NAL units. A subscriber's H.264 decoder must
  treat every relayed byte as untrusted input.
