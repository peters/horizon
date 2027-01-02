# ADR: Device Sync architecture and verification contract

- **Status:** Accepted (2026-12-03, `main`, Epics #2147 and #2158)
- **Scope:** `crates/horizon-sync-protocol/`, `crates/horizon-hub/`,
  `crates/horizon-core/src/sync*`, `crates/horizon-core/src/config/sync*`,
  `crates/horizon-core/src/terminal/{ansi_export,mirror}.rs`,
  `crates/horizon-ui/src/app/sync*`, `crates/horizon-ui/src/app/headless*`,
  `crates/horizon-ui/src/home_cli*`

## Context

Horizon manages terminals, coding agents, browsers, and remote machines on one
board. People need to work against that same live board from a second computer
on Linux or macOS without a separate server setup, manual URLs, manual bearer
tokens, or terminal commands on an away device. They also need a headless home
on a computer with no display, and continued operation for existing separate-hub
setups.

An away user can receive a pairing link in terminal output or on the
clipboard. The sender can supply a misleading label. A change to the list
of discovered homes can also remove the selected address. The user needs
to check the destination and see which board opens after pairing.

## Decisions

### 1. One home and one or more away devices, one board at a time

One computer is the **home**. It owns the live board, PTYs, coding agents, and
machines. Each other computer is an **away device** that mirrors one home board
at a time and forwards actions to that home. Horizon does not merge boards and
does not move a home to another computer. An away device keeps a list of paired
homes (`sync.homes`) and switches between them or toggles its **Local** board
without deleting local workspaces (`SYNC-01`–`SYNC-09`, `SYNC-49`).

On an away device, the subscriber also measures local input latency on its own
monotonic clock (`SYNC-107`, `SYNC-108`). Typing echo measures the time from a
keystroke to the first screen change of that panel. A keystroke starts a sample
only when no sample is pending for that panel and the panel had no keystroke for
at least the current median echo time, so fast typing gives samples only from
the first keystroke after a pause. Unrelated output that changes the screen
first can shorten a sample. A probe that sees no screen change or frame within
3 seconds ends without a sample, so a key that changes nothing on screen cannot
make a long sample. Browser
response uses the same one-probe-in-flight rule per browser panel (from click,
key, text insert or wheel to the next browser frame), alongside watched browser
frame rate and per-input hub delivery time from `InputStatus`. The subscriber
keeps a rolling window of 60 seconds and 200 samples with p50, p95, max and
count, keeps at most one pending echo or browser probe per panel and a bounded
delivery queue, resets pending probes on disconnect and reconnect, and writes at
most one `horizon::sync::latency` info log line each 30 seconds while samples
arrive. The Sync popover shows **Typing echo** and **Browser response** rows
next to the hub round-trip reading and hides each row while it has no samples.

An away device also supports opt-in predictive local echo for mirrored terminal
panels (`sync.predictive_echo`, default `false`, `SYNC-110`). The **Predict typing**
toggle sits next to the latency rows in the Sync popover and persists through
`settings.sqlite` without restarting the subscriber connection. Predictions
appear only when the setting is on, the panel accepts input (not blocked and not
view-only), and the typing echo p50 (or hub round-trip time before samples
exist) is at least 40 ms. The pure model in `crates/horizon-core/src/sync/predict.rs`
keeps at most 64 pending predictions per panel and starts in a hidden state
after Enter, Tab, Escape, any control or modifier key, paste, cursor move,
resize, mismatch, expiry, or focus change: the first character is tracked but
not drawn until the real mirror echo confirms both the cell character and cursor
advance, which keeps password prompts and other no-echo input invisible.
Confirmed predictions are removed; any mismatch, cursor row change, or age past
`max(2 x typing echo p95, 1 s)` drops all predictions and returns to the hidden
state. Predictions are suppressed in the alternate screen (`INPUT_MODE_ALT_SCREEN`),
when the cursor is hidden, or when scrolled back. Visible predictions paint in
the normal foreground with a theme accent underline and move the drawn cursor
after the last prediction.

The session file of an away desktop keeps the view of each board apart: the
local board, and the board of each home by its node ID (`board_views`). A view
is the pan and the zoom, the frames of the workspaces at that time, and the
workspace nearest the centre. A mirror workspace is not in the session file,
and its position comes from the home, so a raw pan offset can point at an
empty area on the next start. The first board of a home in a run thus opens
relative to the saved workspace, found by its home ID or by its name, with the
fallbacks of `horizon_core::plan_view_restore` (`SYNC-114`). That one-time
restore replaces the view only when the board of the home replaces the board
on screen; a later board summary does not move the view. There is one
exception. When the board opens from the offline cache, the restore runs one
more time on the first board that the home sends, because that board can be
without the workspace of the saved view. It runs only if the person did not
pan or zoom in between. No timer is necessary: a home that does not connect
leaves the view on the board of the cache.

### 2. In-process hub on loopback and tailnet addresses only

On a home, `SyncHomeService` (`crates/horizon-core/src/sync/home.rs`) runs
`horizon-hub` inside the Horizon process against `~/.horizon/sync-home.sqlite`
(`0600`). `resolve_home_listen_addrs` (`crates/horizon-core/src/sync/home/tailnet.rs`)
binds `127.0.0.1` first and adds only the non-wildcard tailnet addresses of the
computer, never `0.0.0.0` or `::` (`SYNC-52`). Tailscale encrypts the `ws://`
transport between devices. A standalone `horizon-hub` server remains supported
through **Advanced setup** and continues to connect unchanged after updates
(`SYNC-53`).

### 3. Single-use eight-character codes, server-enforced roles, zero idle cost

Pairing uses single-use eight-character codes with a 10-minute TTL and a
20-failure lockout that cancels all active codes (`SYNC-44`). The home sets the
role (**Full access** or **View & approve**) when it makes the code, and the
server enforces that role on the wire (`SYNC-28`, `SYNC-45`). A valid code is
the consent of the owner. Thus a device ID that the home holds for an away
device, active or revoked, pairs again with a new code: the home replaces the
token and the role of that row, and the earlier token stops at once
(`SYNC-68`). A code does not replace a device that publishes a node. Away devices
adopt the server-granted role (`adopt_granted_role = true`) and store each
home's bearer token in a separate `0600` file (`sync-home-token-<home_id>`) and
cache (`sync-cache-<device_id>-<home_id>.sqlite`). Before a person chooses a
role or configures a hub URL, Horizon spawns zero sync threads and writes zero
sync files (`SYNC-40`).

**Confirm a pairing link and show the home board.**

A local terminal, a mirrored terminal and the clipboard can contain a link
from an unknown person. In guided setup, a Ctrl-click (Command-click on macOS)
or a paste in **Pairing code or pairing link** opens one confirmation
(`SYNC-47`). Horizon shows the parsed address, including an explicit port,
and keeps the code out of the confirmation. The address stays fixed while
discovery changes its results. Only **Pair & Connect** sends the code.
**Cancel** and Escape discard the draft. There is no platform URL handler
or new protocol message.

A new pairing and a switch to a saved home use the same rule for board
selection (`SYNC-49`). The away device waits for the selected home to
report an online node. A home with no workspaces opens its own empty
board. A summary from the offline cache must not select the board during
pairing. If the home refuses the code, the previous saved home can connect
again.

The green **Connected to _home name_** message belongs to one pairing attempt
(`SYNC-50`). It needs a saved access token and a live connection to the
board on screen. The message replaces a notice from the previous board.
The pairing popover hides board notices so that the address stays clear.
A long name wraps beside the sidebar. The message expires after five
seconds. A change of board, a disconnect or an error clears it.
Ordinary reconnects do not show it.

Each peer `Hello` frame also carries two additive optional string fields under
protocol version `2` (`SYNC-149`). `client_software` (field `9`, max `32` bytes)
is `"horizon-desktop"` for the desktop client and `"horizon-home"` for a
headless home. `client_version` (field `10`, max `64` bytes) is
`<version>+<commit>` when `HORIZON_BUILD_COMMIT` gives a valid short hex commit
(`7` to `12` hex digits) or when Git resolves the short commit and its ref files
at build time. When Git or its ref files are absent (for example, a source
archive or file copy without `.git`), `client_version` is `<version>` only so a
build never sends a stale commit. The build script does not add a `-dirty`
suffix because Cargo does not rerun the script on unrelated working-tree edits
and release builds edit `Cargo.toml` before compilation.

Boundary validation restricts both fields to ASCII `[A-Za-z0-9._+-]`, maps
omitted values to `"unknown"`, and replaces invalid values with `"invalid"`
before they reach logs. The home keeps both values with the session and logs
them on connect, at the end of the session
([decision 58](#58-the-log-says-why-a-session-ended-sync-248)) and on refused or
failed panel file, upload, discard, folder list, and repository clone requests.
Panel file fetch and preview refusals also record `path_scope`
(`"working_folder"` for `PanelFilePreview` or `"home_wide"` for
`PanelFileRequest`) and never record private file paths. Both request paths
allow the same roots through `resolve_panel_file_location`; `path_scope` tells
which request the client sent. Both `Hello` fields are self-declared and for
diagnosis only: they never affect access control, capability negotiation, or
protocol branching.

An authenticated away device can also revoke its own pairing with
`DeviceSelfRevoke` (field `70`) when `Welcome.capabilities` includes
`device-self-revoke-v1` (`SYNC-95`). The request holds no device ID. The hub
revokes only the authenticated session's device ID, sends
`DeviceSelfRevokeResult` (field `71`), and disconnects each session of that
device with the same effects as **Revoke**. Both **Full access** and **View &
approve** away devices can send the request. The hub refuses node publisher
sessions, devices with a node publish grant, and `HOME_LOCAL_DEVICE_ID` with a
fatal `ProtocolError` and makes no change. An older home that does not know
field `70` decodes an empty envelope, sends a fatal `invalid_frame` error, and
keeps the device active. After self-revoke, the old token fails and the device
can pair again with a new code (`SYNC-68`).

**List and remove another away device from an away device (`SYNC-235`).**

A home can run without a window, for example on a rented computer. Then a person
who erased a computer has only the shell of the home to remove its pairing. Thus
an away device with **Full access** can do it.

- **Rule.** `PairedDevicesRequest` (field `127`) asks for the list. With
  `remove_device_id` and `remove_paired_at_ms`, it first removes that pairing.
  `PairedDevicesReply` (field `128`) always has the list after the operation. The
  hub answers from its store and sends nothing to a node. The capability is
  `paired-devices-v1`. The hub puts it in `Welcome` only when the device names
  it, the role is **Full access**, and the device has no node and no node publish
  grant.
- **Reason for the role.** A device with **Full access** can type
  `horizon home revoke` in a terminal of the home. The list thus gives no new
  right. A **View & approve** device cannot type there, and it does not get the
  list or the names of the other devices.
- **Reason for the pairing time.** The same device ID can pair again while an old
  list shows. The hub removes the pairing only when its time agrees with the
  list, so it never ends a pairing that the person did not see.
- **Limits.** The list has only away devices: no node publisher and not
  `HOME_LOCAL_DEVICE_ID`. A device cannot remove itself here, because **Unpair**
  also deletes its local data. A session gets 8 answers in one second, then
  `BUSY`. A repeated request ID, or a request without the capability, ends the
  session.
- **On the desktop.** The Sync menu shows the row **Other devices** when the home
  has one or more. **Remove** asks for a confirmation. The request belongs to one
  connection and never waits in the input outbox: after a disconnect, the person
  sees a new list and decides again.
- **Older versions.** A home without the capability shows no row, and the device
  sends nothing. `horizon home revoke` and **Revoke** on the home stay correct.
- **Length of the `Welcome` list.** The other capabilities already fill the 32
  names that an older device accepts (`MAX_CAPABILITIES`). A device refuses a
  longer list and cannot connect. Each build that names `paired-devices-v1`
  accepts 64 names (`MAX_WELCOME_CAPABILITIES`), so the hub uses that limit only
  for a device that names it. A `Hello` has 32 names at most.
- **Removed messages.** Fields `131` to `136` of `SyncEnvelope` and field `13` of
  `Hello` belonged to `stories-v1`, `story-actions-v1` and `story-films-v1`. These
  capabilities are gone. The numbers are reserved, because test builds of 28 and
  29 December 2026 know them. Such a build sends these messages only when
  `Welcome` names the capability. No hub names it now, so the build sends none.
- **No CLI command or MCP tool.** `horizon home devices` and `horizon home revoke`
  on the home have the same function.

Verify the normal case with
`sync_paired_devices_full_access_lists_and_removes_another_device` and
`a3_removes_another_device_of_the_home_after_a_confirmation`. Verify the limits
with `sync_paired_devices_never_removes_itself_a_publisher_or_a_later_pairing`,
`sync_paired_devices_is_offered_beside_every_other_capability`,
`sync_paired_devices_refuses_other_roles_publishers_and_unnamed_use`,
`sync_paired_devices_limits_a_flood_and_refuses_a_repeated_request` and
`a3_shows_no_other_devices_with_view_and_approve_access`. The manual check is
[`SETUP-13`](../testing/procedures/device-sync-setup.md).

**Recover an away device with a trusted computer (`SYNC-168`).**

A lost away device can still have an open terminal and its bearer. A
replacement needs a fresh identity because input sequence numbers belong
to a device. Before a loss, let an authenticated away device pin one public
key for its own pairing. Use `horizon recovery setup` on a private computer.
A second setup with a different key needs ordinary pairing first. A revoke
or ordinary pairing ends that trust.

The replacement makes a fresh bearer for each home and commits to all of
them in one reference. On the trusted computer, `horizon recovery approve`
signs the reference for up to ten minutes. The signer leaves 30 seconds
for clock differences inside that limit. The command needs no connection to a
home. Each home independently checks its part of the approval, replaces
the active pairing with a fresh device ID and the same role, and closes
the old sessions under the same lock as revocation. Never move a node
grant or accept a retired pairing. A lost reply can be checked with the
staged replacement credential. An unreachable home can still accept the
old credential. This extension adds no listener and leaves the version 2
frames unchanged. It requires a client that implements
[the recovery exchange](../testing/procedures/trusted-recovery.md).

### 4. Terminal grid export

The home exports text, SGR attributes and OSC 8 hyperlinks from the parsed
`alacritty_terminal` grid. The exporter in `crates/horizon-core/src/terminal/ansi_export.rs`
sends screen snapshots (`ScreenSnapshot`) and scrollback batches (`LineLogBatch`).
The away device renders them in a PTY-less terminal in `crates/horizon-core/src/terminal/mirror.rs`.

To keep keystroke echo responsive without polling (`SYNC-109`), both `horizon-sync-sub` and
`horizon-sync-pub` use `mio::Poll` with a per-session `mio::Waker` (`crates/horizon-core/src/sync/ws_poll.rs`).
Queued inputs, catalog updates, PTY output, and pending scrollback after a partial export wake the session immediately, while idle sessions
sleep up to 1 second between periodic checks. On the home, `OutputWakeState` signals the publisher
once per dirty transition per panel, and `OutputCoalescer` (`crates/horizon-core/src/sync/output_coalesce.rs`)
exports the first change after a quiet period of at least `poll_interval` immediately (`FIRST_OUTPUT_COALESCE`)
while batching further output within `poll_interval` under the existing upper rate bound. On the away device,
`update_panel` applies each received terminal delta to attached mirror handles before it writes the SQLite cache.

When the epoch, dimensions, and order match, `SyncMirrorHandle` appends only the new scrollback lines to the mirror grid instead of a full replay. Under `SharedSub`, `update_panel` builds a small `MirrorUpdate` and calls `apply_mirror_update` on each attached handle without a full state clone. Any stamp mismatch, epoch reset, resize, page prepend, jump above 2,048 lines, or top slack above 512 lines falls back to a full rebuild. Limit: the top of the mirror history can keep up to 512 lines that the home dropped, while the screen always matches the home.

`SyncSubscriberCache::persist_panel_write` commits each changed delta in one immediate transaction with primary-key range deletes and skips unchanged repeats. When an input is queued, `read_inbound` exits its 16-frame loop after the current frame, so the input waits for at most one frame. Inbound catch-up keeps arrival order and advances by at least one frame per outbound flush cycle.

To notice a silent dead link while the person types (`SYNC-113`), `horizon-sync-sub` runs a per-session
`DeadLinkProbe` (`crates/horizon-core/src/sync/subscriber/dead_link.rs`) on its local monotonic clock.
When the oldest unacknowledged outbound input is at least `ack_probe_after = clamp(3 x hub RTT, 1.5 s, 6 s)`
old (6 s when no hub RTT samples exist) and no `Ping` is in flight, the subscriber sends one existing `Ping`
frame at once. If no frame arrives from the hub within `dead_after = ack_probe_after` after that probe,
the subscriber ends the session with the typed reason `"no answer from the hub"`, records the outage in
`HubLatencyHistory`, closes the dead socket, and reconnects with `reconnect_min`. Any inbound frame clears
the active probe, and the subscriber sends at most one probe `Ping` per `ack_probe_after`. Without
unacknowledged input, the 10-second `Ping` and 25-second silence rules stay unchanged and no extra pings
go out. The poll timeout (`next_sub_poll_timeout`) includes the probe deadlines so the loop wakes on time
without polling. On reconnect, the outbox replays unacknowledged inputs and the hub deduplicates by
sequence number. The replay keeps unexpired inputs in order.

The hub RTT of this rule is the larger one of two times (`HubPings::dead_link_rtt`):

- The p95 of the answers in the last 15 minutes (`HubLatencyHistory`). It includes the answers on earlier
  connections.
- The newest answer time on this connection. Until the first `Pong`, this is the time from the `Hello` to the
  `Welcome`. A `Pong` does not count when it arrives two times, when it belongs to an earlier connection, or
  when it needs 10 s or longer (`PING_INTERVAL_MS`).

The time to the `Welcome` can include work of the hub. That work only makes the first limit longer, and never
longer than 6 s. When the history has no answer, the limit is 6 s.

A `Ping` can already be in flight, for example the 10-second `Ping` or the first `Ping` of a connection. The
subscriber then sends no second one, and the session ends at the latest one of these three times:

- `ack_probe_after` after the oldest unacknowledged input.
- `ack_probe_after` after the `Ping`, or after the last frame from the hub if that frame is newer.
- 3 s after the older one of the `Ping` and the input. An input without a `Ping` in flight gets at least the
  same time: 1.5 s before the probe and 1.5 s after it.

Reason: a connection that is alive must not end because the link became slower. The p95 of a full history shows
a slower link only at the fifth slow answer. That is about 50 s on a connection that stays, and a connection that
ends before its first `Pong` adds no answer. The first `Ping` of a connection and an input that goes out again
start at the same time. The hub thus had only 1.5 s for both, and each new connection ended in the same way when
an answer needed 2 s.

An input directly after the 10-second `Ping` also had only 1.5 s for its answer. With this rule, the connection
stays when the hub answers each `Ping` and each input in less than 3 s.

Limits:

- When the answer time goes up to 3 s or more, the rule can end a connection that is alive. This occurs one time,
  and the input then needs about 15 s. The next connection gets its limit from the time to its `Welcome`.
- After one slow answer, the limit is up to 6 s until the next answer. A link that dies in this time ends the
  session at most 12 s after the input.
- A link that dies directly after a connect ends the session after 3 s when the hub needed at most 1 s for its
  answers, and after 6 s when it needed 2 s or more.
- A hub that needs more than 5 s for its `Welcome` gets no connection (`HELLO_TIMEOUT_MS`).

A classified mirror write can return an in-memory receipt for the sequence range
reserved under the subscriber lock. Each write, including a delayed Enter, has
its own receipt. A caller can distinguish a local refusal from a pending write
without keeping another copy of the input. Only final delivery outcomes for
all chunks at the original destination confirm the write. A hub acknowledgement
alone cannot confirm delivery to the home terminal. A missing record, expired
wait or replaced store leaves the result uncertain. Reading a receipt never
sends bytes, changes expiry or grants a role.

For **Answer** on a waiting question (CONV-127), a delayed key could act on a different
prompt. A desktop with Full access rechecks the current panel and conversation under the
subscriber lock before it enqueues the fixed opening key. The key uses a 500 ms lifetime
in the same outbox. The operation refuses a panel with earlier pending input. The
subscriber tracks the sequence number but keeps the key only in the current batch in
memory. The worker checks the same waiting group again before dispatch. A disconnect
discards the key. On the next welcome the cache expires its unacknowledged entry.
Ordinary terminal typing keeps its lifetime and replay behavior. A change at home
can still race delivery of a key already in transit. See [CV-132](../testing/procedures/conversation-view.md).

This choice avoids raw PTY desynchronization after reconnects and blocks unsafe
escape passthrough (such as clipboard writes or terminal queries), while
preserving SGR attributes (bold, dim, italic, underline, inverse, strikeout),
16-color, 256-color, 24-bit truecolor RGB, Unicode, box drawing, and
full-screen programs (`SYNC-10`–`SYNC-18`). Mirrors scale the full source
screen to fit the panel. A mirror panel has the position and size of the home
panel. When the person moves or resizes a mirror panel, the away device sends
the new layout to the home on release and keeps the panel in place until the
home publishes it (`SYNC-74`). The home terminal then gets the grid of its new
panel size. A home window does this in the terminal widget. A headless home
does it in its run loop (`SYNC-75`). With `features.conversation_pty_width`
set to `fixed` (default) and `features.conversation_view` on, an agent panel that
entered Conversation view keeps at least 120 columns by 30 rows, still capped
by `bounded_terminal_grid`; with `follow_panel`, the terminal follows the panel size. The grid is
in canvas points, so a 5K screen and a 1080p screen show the same rows and
columns. A **Fit to this
device** lease gives one terminal the size of one away device and keeps it
until release (`SYNC-20`).

Each screen snapshot also carries the keyboard and paste modes of the home
terminal (`ScreenSnapshot.input_modes`). The mirror sets them on its own
terminal, so the away device encodes keys and pastes as the home terminal
does. Agents such as Claude Code and Codex turn on the Kitty keyboard
protocol. Without these modes, Ctrl+Enter and Shift+Enter arrive as Enter
(`SYNC-73`). The home, each away device and a separate `horizon-hub`, if one
is used, must have `SYNC-73`: an older hub drops the field when it encodes the
snapshot again.

After a restart of the home, each terminal has a new epoch. Its first lines and
its first screen are separate messages, and the lines can arrive first. The
lines do not give the modes. Until the first screen of the new epoch arrives,
the mirror keeps the last known keyboard and paste modes, and that screen then
replaces them all (`CONV-329`). There are two reasons:

- Without the Kitty keyboard flags, Shift+Enter in the Terminal view goes out
  as Enter. The agent then gets the first line as a full message.
- Without the paste mode, a message from the message field goes out as two
  inputs. The home then does not examine the field before the Enter
  (`SYNC-204`).

The second reason is about the check, not about the text. Claude Code 2.1.358
gets a message of two lines from the message field as one message, with and
without paste marks. Codex and Agy were not tested.

The mirror keeps only these modes. It does not keep the old screen or the
alternate screen, and mouse modes are not carried. The modes also end when the
mirror gets a state without a home terminal (epoch 0), and when the panel
closes. The rule needs no wait before a send. Limits:

- The first screen can arrive before the restarted program turned its modes on.
  That screen has them off, and the mirror obeys it. Until the program turns
  them on and the next screen arrives, Shift+Enter goes out as Enter.
- When the restarted home runs a program that takes no paste, a message that
  goes out before its first screen has paste marks.
- A panel that is not visible gets no screen, so it can keep the old modes
  until the person shows it. The person cannot type in it or send a message
  from it. One input can go to it: the path of a file, when the upload ends
  after the panel was hidden. If the restarted program takes no paste, that
  path has paste marks around it.
- A panel that this device shows for the first time has no known modes before
  its first screen. In a test, this time was less than 0.1 s on a good link
  and about 0.9 s on a simulated weak mobile link. In this time, Shift+Enter
  goes out as Enter.

The home closes each link at a row boundary or a change of text attributes.
The mirror opens the URI with the handler on the away device when the person clicks its label.
An older hub or away device that removes OSC 8 shows the label as text.

For a new terminal, the home calculates the initial PTY size from the panel
body after it applies the workspace layout (`SYNC-25`). With
`features.conversation_pty_width` set to `fixed` (default) and
`features.conversation_view` on, an agent panel that opens in Conversation
view starts at 120x30 or larger. A headless home can
calculate this size without a window. A fit lease starts only with **Fit to
this device**.

For `CreatePanel`, the home looks for a preset with the same name and
panel kind. A new Codex panel can have a unique name. If no preset
matches and the request has no command, the home adds `--no-alt-screen`
like the default preset. This keeps the program on the main screen for
Conversation view. The [approval rule](agent-auto-mode.md) stays the same.

### 5. Progressive, cancellable Tailscale discovery

`SyncHomeDiscovery` (`crates/horizon-core/src/sync/discover.rs`) invokes
`tailscale status --json` off the UI thread (with macOS path fallbacks when
`tailscale` is absent from `PATH`), ranks personal, desktop, and
workstation-tagged peers ahead of tagged fleet nodes (`prioritized_count`), and
probes up to `1024` online peers on `/sync/probe` with at most `32` concurrent
workers (`SYNC-48`). When a tailnet mixes prioritized peers and tagged fleet
nodes, discovery streams the prioritized results first (typically under one
second even on tailnets with hundreds of fleet nodes) and then scans the
remaining peers with immediate cancellation when the popover closes or a new
scan starts.

On the home side, `discover_home_tailnet` and `parse_home_tailnet_status`
(`crates/horizon-core/src/sync/home/tailnet.rs`) classify the local Tailscale
state as `Ready`, `Missing`, `Stopped`, `SignedOut` (with a validated
`https://` `AuthURL`), or `LoopbackOnly`, and `run_tailscale_recovery`
(`crates/horizon-core/src/sync/home/tailnet/recovery.rs`) runs bounded,
non-shell recovery (`tailscale up --timeout=2s` or `/usr/bin/open -a Tailscale`
on macOS). While a home is not tailnet-reachable, `home_ctrl` probes Tailscale
off the UI thread and calls `rebind_home_for_tailnet` to stop and restart
`SyncHomeService` on the loopback and tailnet addresses (`SYNC-52`) with no
Horizon restart once tailnet IPs appear. An unchanged-IP guard prevents a
rebind loop if the same unbindable IP repeats until an explicit retry runs.
Repeated `open_or_start_local_home` keeps the same home service and valid
pairing code, and starting a local home from away mode preserves `sync.homes`
and rolls back to the previous away board if local home start fails (`SYNC-85`).

### 6. Identical windowless run loop and user services for `horizon home`

`horizon home` runs the same `HorizonApp` state loop without a window or GPU
(`docs/architecture/headless-home.md`), keeps subcommands `code`, `devices`,
`revoke`, `stop`, and `restart` over private local IPC, and installs per-instance
`systemd --user` units on Linux or `launchd` user agents
(`~/Library/LaunchAgents/io.horizon.home[.<hash>].plist`) on macOS (`SYNC-51`).
`horizon home stop` stops the service and removes its unit file cleanly.
`horizon home join` runs on an away device with no window. It pairs the device
with the pairing steps of **Pair & Connect** (`horizon_core::sync::away_pair`)
and writes the same settings and home token (`SYNC-47`). It stops when a window
or a home uses the same `HORIZON_HOME`, because the window would write over the
settings.

A pairing asks the home for its name one time and waits at most 300 ms, so that
a slow link does not delay it. When no answer comes in that time, the address is
the name. The board of the home then gives the name, because each away device
gets the board after the connection. `late_home_name` is the one rule for the
window and for `horizon home join`. It replaces only the label of the address,
and only when the board names one other computer. The command first saves the
pairing. Then it waits at most five seconds for the board. If no name comes, the
address stays and the pairing is complete. A second pairing without an answer
keeps the saved name. A second pairing with an answer takes the name that the
home gives, because the settings do not record who chose the old name.

#### Read-only output of a foreground home (SYNC-207)

A home can show a local desktop without a VNC connection. Only an explicit
`horizon home run --share-desktop OUTPUT` in a foreground Linux terminal
selects a complete Wayland output. This option requires a compatible
compositor such as Sway. All paired devices can see the output, including
the pointer and other windows on that output. The workspace is a location
on the board. It does not restrict who can see the image.

The home adds one Device registration to the home catalog after startup.
The panel ID is `desktop-stream-screen` and the title is **Shared desktop**.
The home uses the active local workspace from the first catalog. It keeps
that workspace when focus changes. It saves neither a local panel nor a
setting. A service start or a planned restart does not select an output.

[The native source](native-desktop.md) gets frames only on demand. It uses
the Device relay from decision 9, with the usual codec policy. **View only**
applies even for a device with **Full access**. A capture error, loss of
the foreground terminal, an unavailable workspace or a panel ID conflict
ends the share. A separate VNC panel keeps its own connection and access
rules. The home never selects it automatically.

#### Direct desktop activation (SYNC-216)

A conversation can stay open on a headless Home. It must not start
a viewer. For each `desktop` or `managed_desktop` request,
create a temporary Device with ID `desktop-direct-<uuid>`. Use a fresh
canonical lower-case UUID. Publish the conversation owner on the same
node. Keep the existing Device metadata. Publish this Device only with
`direct-desktop-v1`. Attach a grant handle without a media or input bridge.
An old hub cannot convert this panel to a relayed desktop.

The owner panel starts one authenticated SSH worker per share. Require
the exact profile and mode from the [display worker](native-desktop.md#conversation-desktop).
Expose a control grant only during a live control session. Match each
request to the current connection and handle. Use a fresh worker ID
for each open. Discard a late reply after cancellation or reconnection.
Close the outstanding remote grant when the publication ends.

A paired viewer uses the grant in SYNC-215. The local **Open here**
action uses the same worker directly. Both compete for one slot.
Hiding the local panel or selecting **Close here** ends a local watch.
**Stop sharing** ends the worker and any viewer. Send pictures and
input only on the direct connection. Do not retry with a legacy helper,
a relayed watch or VNC. This rule does not change SYNC-207.

The local viewer and the focused direct away panel request the viewer's
`sync.device_mirror.max_fps` limit, up to 60 frames per second.
An unfocused visible direct mirror requests at most four frames per
second. These limits are requests. They do not guarantee a frame rate.

#### Desktop input grant (SYNC-210)

A display source must not start a second Home. It has no Home listener,
pairing endpoint or publisher identity. A desktop is a Device in the current Home.
The Home retains its normal access checks. The host of the display
requires local permission for attended sharing or a separate
[administrator grant](native-desktop.md#managed-desktop-worker-on-gnome-50)
for managed sharing. On GNOME, the portal can restore a
[control grant](native-desktop.md#remember-control-on-gnome-wayland)
for the same desktop user. The Home cannot enable this option.
Do not copy the Home credentials to the display machine.

On an away desktop, only the subscriber can update the live state of
a shared desktop. A cached board can still show the old status after
a disconnect. Clear the decoded image and disable interaction when
the source, its metadata or the connection is lost. Discard frames
while the desktop is offline. On the next paint remove the image
from the panel. Wait for a new frame before showing the desktop
or the **Interact** button again.
This rule applies to the reserved desktop IDs. Keep the existing
behavior of ordinary VNC panels.

Field 6 of `DevicePanelMeta` is `desktop_control`. The hub keeps the flag
only for a connected desktop with `view_only` clear. A missing flag
means **View only** for that desktop. For ordinary Devices the hub
clears the flag and keeps the normal policy. The flag describes the source. It
does not give a viewer a role or override the local input dispatcher.
The foreground home in SYNC-207 never requests control.

#### Retired desktop relay (SYNC-218)

The old conversation path sent each picture over SSH for a second
encoding at the Home. These extra steps can delay the next picture.
Use the direct path in SYNC-216 for all new conversation desktops.
An older publisher can still list `desktop-stream-<uuid>` with a
canonical lower-case UUID. Keep its title and owner for identification.
Mark it offline with zero dimensions, `view_only` set and
`desktop_control` clear. It cannot get a direct grant. After an
upgrade, the owner must request a new share.

Reserve both conversation ID formats in the Device and browser paths.
Remove these IDs from mixed watches. Keep all other valid targets.
Do not relay demand, pictures, frame acknowledgments or input for
either ID. Refuse input before storage. Refuse a pending action from
an older hub queue before dispatch. An upgraded subscriber must also
refuse saved actions for either ID in its outbox. The hub needs no
frame cache or pause handshake for these shares. The foreground
`desktop-stream-screen` in SYNC-207 still uses the normal Device path.

#### Direct desktop connection grant (SYNC-215)

The hub authorizes a connection. It opens no listener for desktop media.

Both the viewer and the publisher must send `direct-desktop-v1` in
`Hello` and receive it in `Welcome`. If the capability list is full,
the hub omits this capability. Do not send grant messages in that case.
Use a fresh Device panel ID of
`desktop-direct-` followed by a canonical lower-case UUID. The publisher
must list the connected panel on its current connection. The owner panel
selects a conversation. It gives no access rights.

Use this sequence on the authenticated Sync connection. The hub keeps
the grant in RAM. The hub never puts either message in the board,
the input queue or the store.

1. The viewer sends `DirectDesktopRequest` (envelope field 125).
   `node_id` (1) and `panel_id` (2) identify the target.
   `request_id` (3) is a nonzero uint64. Increase this number for
   each new `Open` on the connection. `operation` (4) is `Open` (1).
   Make a fresh random proof of 32 bytes. Send its SHA-256 digest
   in `proof_sha256` (5). Keep the proof on the viewer.
   Set `control` (6) only to request permission for input.
   The hub permits eight Open attempts per device in 12 seconds.
2. The hub checks the active publisher. It permits eight viewers per panel
   and one grant per panel for each viewer connection.
   Control requires **Full access**, `desktop_control` and a panel
   that permits input. The publisher must also check its local grant.
   The hub assigns a unique request ID for the publisher. It restores
   the viewer ID in each reply. A grant belongs to these two connections.
3. The publisher sends `DirectDesktopReply` (envelope field 126).
   Fields 1 to 3 repeat the target and the publisher request ID.
   `outcome` (4) is `Ready` (1). Only this reply has a numeric
   Tailscale IPv4 address in `ipv4` (5) and a 32-byte
   `certificate_sha256` (6). The digest is SHA-256 of the DER leaf
   certificate for this session. `control` (7) states the maximum
   permission for this viewer. A reply can reduce the requested permission.
   It cannot increase it. Input still needs an explicit action
   by the viewer.
4. The viewer connects directly to that address on TCP port 33589.
   Accept only a dotted decimal IPv4 address in `100.64.0.0/10`.
   Exclude `100.64.0.0`, `100.127.255.255`, `100.100.0.0/24`,
   `100.100.100.0/24` and `100.115.92.0/23`.
   Check the certificate digest before sending the proof through TLS.
   The target checks the proof before it sends pixels or accepts input.
   Accept one connection for each proof. Never send the proof or a Home token
   through the grant messages.
5. The viewer sends `Renew` (2) every 3 seconds. Keep the same
   target and request ID. Wait for `Renewed` (2) before the next
   request. A grant expires after 12 seconds without renewal.
   The hub counts from the request and extends the grant only after
   the publisher replies. Ignore a second renewal while one waits.
   Ignore renewals less than one second after the previous request.
   Each endpoint must also stop on timeout.
6. Send `Close` (3) to end the grant. `Closed` (4) and
   `Unavailable` (3) end the request. Only `Open` has a proof digest.
   Only `Open` and `Ready` can have the control flag. Do not send
   unspecified operations or outcomes (0).

Several devices can view one desktop at the same time. A new viewer never
ends the grant of another viewer. Each device shows who else is connected,
because a person must know who can see and use the computer. Both the hub
and the receiver of a name must negotiate `direct-desktop-viewers-v1`. The
hub omits it when `direct-desktop-v1` is absent. Each build that names it
accepts a `Welcome` with more than 32 capabilities, also a publisher.
A peer without this capability receives none of these fields.

- The hub puts the names of the other devices with a grant in
  `viewer_names` (8) of `Ready`, `Renewed` and `Unavailable`. Each renewal
  replaces the list, so it is at most a few seconds old. The name is the
  display name from the pairing. Only the hub sets it, and it ignores a
  name from a publisher.
- The hub puts the name of the viewer in `viewer_name` (7) of the `Open`
  that it sends to the publisher. The panel of the owner then shows who is
  connected. The hub ignores a name from the viewer.
- The publisher sets `home_views` (9) in `Ready` or `Renewed` while a person
  has the desktop open on the Home. The hub clears this field and adds the
  name of the Home to `viewer_names`.
- Show at most eight names. A name of a device shows a grant. It does not
  prove that the person looks at the picture.

An older helper permits one viewer and refuses the second. The hub also
refuses a ninth viewer, too many `Open` requests and an `Open` for a full
queue. A refusal contains the names of the connected devices but no reason.
With eight names, the panel says that the desktop accepts no more devices.
With fewer names, it tells the person to try again, and gives an older
helper as a possible cause. Update the helper to permit several viewers.

End the grant when a connection closes or changes, a device loses access,
the panel closes or the source loses its permission. Ignore late replies.
Discard queued grants and renewals. A peer can already have received
bytes before a revoke. Stop input and clear the image on loss of the
grant. A new connection needs a new request and proof.

The hub carries no watch, frame, frame acknowledgment, demand or input
for these IDs. If direct access fails, show that it is unavailable.
Never switch to a relay.

### 7. Opt-in panel file fetch with home-side checks

An away device with the **Full access** role can fetch a PNG, JPEG, GIF, WebP,
or PDF file of at most `20 MiB` — plus MP4 (`video/mp4`) or QuickTime
(`video/quicktime`) videos when both the home and away peer negotiate
`panel-file-fetch-video-v1`, and UTF-8 text files when they negotiate
`panel-file-fetch-text-v1` ([Text files from panel output](panel-file-text.md)) —
that an agent named in a panel's output
(`SYNC-54`–`SYNC-57`). The capabilities `panel-file-fetch-v1` and
`panel-file-fetch-video-v1` are declared in `Hello` and echoed in `Welcome`, so
older hubs and away devices keep working without fatal frame errors: a home
refuses video files with `PanelFileOutcome::Refused` whenever the hub's
`Welcome` omits `panel-file-fetch-video-v1`, and the hub converts any
unnegotiated video chunk into `PanelFileOutcome::Refused` whenever either peer
omits `panel-file-fetch-video-v1`. The setting
`sync.allow_panel_file_fetch` defaults to `false` for new and existing homes and
is stored in `settings.sqlite`. The home node sends the file in chunks of at
most `256 KiB`, with one chunk in flight until a `PanelFileChunkAck` arrives.
The hub relays the chunks with no disk or cache storage and enforces the role,
one active transfer per device, a rate limit and a timeout.
The home node returns `PanelFileOutcome::Disabled` with an empty `detail` field
when the setting is off without inspecting files, and otherwise runs panel
output verification and file opening off `horizon-sync-pub` on a bounded
`horizon-panel-file` worker (at most `4` concurrent opens, waking the session
when ready) so typing echo and terminal export never stall behind a file click
(`SYNC-148`). `contains_output_text` scans newest-first in `256`-row slices
(`OUTPUT_SEARCH_SLICE_ROWS`), releases the terminal lock between slices, checks
plain and hard-wrapped paths in one pass, carries soft-wrap boundary and
continuation context across every slice cut so it gives the same answer as the
unsliced scan (`false` at the caps), and bounds each scan to `24_500` rows
(`MAX_OUTPUT_SEARCH_ROWS`). It enforces panel output presence, canonical root
and dot-component rules, pre-open regular-file checks (never opening devices,
sockets, or FIFOs), single-open `openat` + `O_NOFOLLOW`, `fstat` regular-file
and process-uid ownership checks in both roots, magic-byte content checks, and
uniform `PanelFileOutcome::Refused` refusals off the UI thread.

The messages and the home node checks (`SYNC-56`), the hub relay and the away
device client (`SYNC-54`, `SYNC-57`) are built. The command that sets the
setting comes in a later change. Until then, `SYNC-55` has the status
`Not built`.

### 8. Panel file transfer

An away device and a home can declare `panel-file-transfer-v1` in protocol version 2. An upload uses field 43 with the same chunk layout as a download (plus optional `file_name` on field 11, additive with no protocol version bump). The home replies on field 44. A successful final reply contains the path. A preview uses field 45 and receives the existing download chunks on field 41. Fields 40 to 42 keep their existing meaning. A home that declares `panel-file-upload-any-v1` alongside `panel-file-transfer-v1` accepts any regular non-empty file of up to `2 GiB` (`MAX_PANEL_UPLOAD_BYTES`, `8192` chunks of `256 KiB`), using the detected image or PDF media type when the signature matches and `application/octet-stream` otherwise; an older home without `panel-file-upload-any-v1` keeps the `20 MiB` image and PDF upload rule, and the fetch and preview direction always keeps the `20 MiB` image and PDF allowlist (`MAX_PANEL_FILE_BYTES`).

The home reads `sync.allow_panel_file_fetch` at startup. It checks the setting and the local panel for every upload chunk and preview request. The publisher accepts at most 16 unfinished uploads and 4 GiB of declared upload data, and streams each chunk directly into a temporary `.part` file (`0600`) without holding the file in memory. An upload is a temporary file (`SYNC-99`). The home keeps it in a private folder of the panel below `horizon/panel-files` in the cache folder of the home user, not in the temporary folder, because that folder can have a quota and is empty after a restart. The home generates a UUID file name and appends the lowercased extension of the original file name when it is 1 to 10 ASCII letters or digits, else no extension (falling back to the detected image or PDF extension when an older client omits `file_name`). When an upload arrives, the home removes the uploads of that panel that are older than 7 days, and refuses the new file with `RateLimited` if the panel folder would hold more than 4 GiB or 1024 entries, or if the cache filesystem would have less than 1 GiB free after the file; it deletes no newer file for it. A panel that is absent from the catalog for 10 minutes loses its uploads and its folder. The folder `~/.horizon-panel-files` of earlier versions gets no new file, and its uploads leave it after 7 days. A preview uses the same root check as a panel file fetch (`resolve_panel_file_location`): it serves a supported file named in the panel output that resolves (after symbolic links) to the panel's working folder, its own private upload folder, the home folder minus the refuse list, or the user temporary folder, with relative paths resolved against the panel's working folder only and `..` refused. See [the transfer checks](../testing/procedures/sync-panel-file-fetch.md).

To keep uploads fast on loopback and higher-latency links (`SYNC-102`), each hub connection loop uses `mio::Poll` with a per-session `mio::Waker` so queued frames send immediately instead of waiting for the 15 ms socket read timeout. In addition, peers that declare `panel-file-upload-window-v1` alongside `panel-file-transfer-v1` allow up to `8` upload chunks (`2 MiB`) in flight in strict ascending sequence order over existing fields `43` and `44`. The hub enforces the `8`-chunk window and sequence order, keeps `1`-in-flight stop-and-wait for devices without `panel-file-upload-window-v1`, paces `1`-in-flight (buffering at most `7` chunks in RAM) when forwarding to an older home node without `panel-file-upload-window-v1`, and gives an active upload at least 2 hours total while keeping the idle timeout between chunks or replies.

An away device and a home can also declare `panel-file-discard-v1` (`SYNC-105`). A **Full access** away device sends `PanelFileDiscard` (field `46`) with either the `saved_path` from a completed upload or the `upload_request_id` of an upload in progress, and receives `PanelFileDiscardReply` (field `47`). The hub enforces **Full access**, capability, in-flight, rate, and timeout checks, and sends a cancel discard to a capable home when an uploading device disconnects so the home removes the private `.part` file immediately (the home streams the upload into a private `.part` file while chunks arrive). If a cancel or device disconnect arrives after the final upload chunk is already forwarded to the home and waiting for its reply, the hub keeps the relay in a cancel-pending state instead of dropping it, swallows the upload replies for the cancelled upload, sends a saved-path `PanelFileDiscard` to the home when the final reply returns a `saved_path`, and answers the device's discard request with that delete outcome (or the mapped error / `TimedOut` / `Unavailable`). The home scopes `saved_path` through `UploadRoots` to that panel's private upload folder below `horizon/panel-files/node-<digest>/` in the user cache folder (or the legacy `~/.horizon-panel-files/panel-<digest>/` folder of the same panel), verifies the store's upload name form (`is_upload_name`), opens the folder handle with `O_DIRECTORY | O_NOFOLLOW` and private ownership checks, and unlinks only a regular, user-owned file through `statat(AT_SYMLINK_NOFOLLOW)` and `unlinkat`, on the publisher thread one after the other with saves, with no recursive delete. Absent files return `NotFound`. Symlinks, directories, `..`, other panels, non-upload names, and outside paths return `Refused`. Because the away device names the file by its saved path, any **Full access** device of the owner can delete an upload that another **Full access** device saved in the same panel. An away device does not send `PanelFileDiscard` unless `Welcome` confirms `panel-file-discard-v1`.

A discard that waits for the final reply of the home can end in two ways. If the home
does not reply before `panel_file_timeout`, the device gets `TimedOut`. If the home goes
offline first, the device gets `Unavailable`. The first event decides the outcome. So
each of the two tests has its own hub with its own limit:

- `sync_discard_final_chunk_timeout` has a limit of 1 second, and the home stays online.
- `sync_discard_final_chunk_node_offline` has a limit of 30 seconds, which is longer than
  the test waits for a reply. The test closes the home after the hub has the discard.

An away desktop uses the upload when the person drops a file on a mirrored terminal panel, pastes an image into it (`SYNC-93`), or pastes text that names local regular files (`SYNC-139`). A path of the away desktop names nothing on the home, so the away desktop uploads the file instead of typing the local path. For pasted text on a mirrored panel, a pure parser in `horizon-core` (`pasted_paths.rs`) checks whether every non-empty line (at most `8`) is an absolute path, a `~/` path, or a local `file://` URI; a bounded worker thread (`pasted_path_check.rs`) then checks with `symlink_metadata` (and `metadata` for symlinks) that every candidate names a regular file on this machine that the upload accepts (not empty, `2 GiB` or less of any type when the home declares `panel-file-upload-any-v1`, else `20 MiB` or less image or PDF) within a `250 ms` deadline, holding later keyboard events for that panel until the check settles so later input does not overtake the paste. If any candidate fails the check or the deadline passes, the away desktop pastes the original text unchanged. While a pasted-path upload sends or shows a failure card, the card offers a **Type the original path** button that cancels the upload and types the original local text; the button does not appear on drag-and-drop cards or after the home paths are typed. A worker thread checks each file of the drop (a regular file, not empty, `2 GiB` or less when the home declares `panel-file-upload-any-v1`, else `20 MiB` or less image or PDF) before the first send and opens each file handle for streaming. The subscriber thread then reads and sends the files chunk by chunk in order, stopping with `FileChanged` if a file changes length during transfer. A card in the lower right corner of the panel shows each file with its state, and a tool (a glyph and a short text) and a line in the head of the panel show the progress of the drop. The card and the tool are paint only: they repaint at a frame rate only while a drop is in progress, and only in the window that shows the panel. When the home saved all files, the away desktop types their paths on the home into the panel, with the quotes and the last space of a local drop. When all files are on the home, the card says so and closes after a short time. If a file fails, the away desktop types nothing and the card gives the cause (the sync notice gives it when no window shows the card, because the panel is not on the screen or is too narrow for it): the file, the access role, a home with panel files off, a home or hub without the capability, or a full home. One drop holds at most 8 files. A file that the home saved before a later file failed stays in the panel folder. A mirrored browser panel accepts no file drop, because its page runs on the home.

The view of a mirrored agent panel decides the place of a dropped or pasted file (`SYNC-93`). When the panel shows the Conversation view with the conversation document of the home, the file becomes a tile in the composer tray, as on a local panel, and the away desktop types nothing into the panel. The person then sees the file before the agent gets it, and can remove it. When the panel shows the Terminal view, or the home sent no conversation document, the upload above types the saved paths. The away desktop reads the conversation document of the home for this decision, because a mirrored panel has no local conversation source.

A file in the composer tray of a mirrored agent panel is also a file of the away desktop (`SYNC-93`). The tile keeps the path on the away desktop, so that the thumbnail and the preview read the file of the person. The away desktop starts the same upload for each new tile, one file for each job. The tile shows the progress, and **Send** stays refused while a tile has no path on the home. When the home saved the file, the away desktop keeps the saved path for that tile and types nothing. A **Send** writes the saved path of each tile before the text, in the place where a local panel writes the local path. The away desktop does not add a saved path to the files that it can read for the panel, because that path names a file of the home. If the upload cannot start or fails, the away desktop removes the tile and the card gives the cause. When a tile leaves the tray, its saved path leaves the away desktop too, so the same file goes to the home again when the person attaches it again. A path of the away desktop thus never goes to a mirrored panel from the composer.

An away desktop uses the fetch when the person opens a file path in a mirrored terminal panel with Ctrl+click or Cmd+click (`SYNC-94`). The path names a file on the home, so the away desktop does not give it to a program of its own. It sends the path that the panel shows to the home. A coding agent wraps a long path in its own text, so the path can be on 2 to 8 rows with the indentation of the agent before each subsequent row; the away desktop joins those rows, and the home accepts the joined path when the panel shows it in that shape (`SYNC-104`). The home applies its rules for a fetch: the setting, the **Full access** role, the full path in the output of that panel, an allowed type, 20 MiB or less, and a place in the home folder of the user or in the temporary folder. Below the home folder, the home refuses the paths of its refuse list: the folders of keys and passwords, cloud accounts, browser and mail profiles, the state of Horizon and the trash. It serves a different hidden folder, for example `~/.config/app` or the folder of a coding agent such as `~/.claude`, and the uploads of the panel that the request names. The click opens a preview window above the board, and the board under it gets no input. The subscriber thread receives the file and the window shows the progress. A worker thread then keeps the file in a private folder of the away desktop and decodes a picture for the window. The local name has only letters, digits, `-` and `_` from the name on the home, and the suffix of the type that the subscriber checked against the first bytes. The folder holds the 16 newest files and goes away when Horizon exits. The decode (`horizon_core::picture`) accepts a picture of at most 16384 pixels on a side, has a memory limit, and makes the result at most 4096 pixels on a side for the texture; an animated picture shows its first frame. The [picture preview](#picture-preview-on-the-away-desktop) follows the size of its host window. The [PDF preview](#pdf-pages-on-the-away-desktop) shows one page at a time. If Horizon cannot show a picture or page, the window shows a card. The file actions apply to the original bytes. A worker thread saves or opens the file. **Save to Downloads** writes the file to the Downloads folder of the person (the folder that `user-dirs.dirs` records on Linux, or `Downloads` in the home folder) under the safe name and the checked suffix, with a number in brackets when a file has that name. **Open in the image viewer** or **Open in the PDF viewer** gives the private copy to the program that the desktop uses for its type. **Copy the home path** puts the path on the clipboard. Horizon opens the file in an external viewer only after the person clicks the open button. If the fetch fails, the window gives the cause. The home gives one answer for each refusal of a path, so the window lists the rules of the home and cannot name the one that failed. A click on a picture in Conversation view opens the same window ([the rule](conversation-view.md#7-embeds-are-the-extension-point)). A `file://` link opens nothing, because the home sends only a path that the panel shows as text. The mirror terminal does not record where the terminal of the home soft-wrapped a line. To read a path that the home wrapped, the away desktop continues a path after each row that has text in its last column, for at most 64 rows in each direction. If a program fills a row and starts different text on the next row, the path is too long and the home refuses it.

#### Picture preview on the away desktop

A tall picture used to limit horizontal movement after a zoom in a wide window.
The preview now uses 90 % of the width and height of the current Horizon
window, including the border. This gives the picture room to move in both
directions. The window uses the current top left position without a second
layout pass. A failure card can use less space.

**Fit** centres the whole picture with the same scale on both axes.
A small picture grows to at most two screen pixels or one point per file
pixel, whichever is larger. A manual zoom keeps the file pixel under the
pointer until an edge limits movement. A resize keeps the scale and the
centre of a manual view within the new limits. A picture that fits on one
axis stays centred on that axis.

A drag, a pinch or a trackpad movement changes the view directly. The
operating system supplies trackpad momentum. Only a discrete wheel step
has a short transition in Horizon. With reduced motion the step is
immediate. The preview draws the visible part of one texture. A gesture
starts no fetch or decode, and the preview requests no frames at rest.

#### PDF pages on the away desktop

The same preview shows one PDF page at a time. Each page starts in
**Fit**. **Previous** and **Next** or Page Up and Page Down select a
page. Horizon keeps the current page visible while it prepares the next
one. Saving and opening always use the complete file from the home.

The away desktop already holds the checked file. A page turn uses those
bytes again without a new fetch. Once the file is ready, closing the
source panel leaves the preview and any page request open. A Sync worker
starts a short-lived copy of Horizon to render the page with Hayro.
This keeps PDF parsing and its temporary allocations out of the desktop
process. The child reads from a pipe before any desktop startup. It
receives no file name. It uses fonts in the file or bundled fallback fonts.
The desktop does not follow links or run document actions.

A window up to 1600 physical pixels on its longer axis uses at most
2048 pixels on a page side. A larger window uses at most 2560.
The device texture limit also applies. A smaller page buffer saves
memory and transfer time in small windows. The fixed raster can lose
detail at high zoom. A resize, pan or zoom reuses the texture.
Only a page turn replaces it. There is no cache of previous pages.

The worker checks the page count, size and exact pixel length. It
cancels the child when the preview closes and gives it at most eight
seconds for the exchange. Before it reads the input, the child requests
OS limits on CPU, memory and core files. On macOS, the address space
limit includes the mappings in place at startup plus 640 MiB. A smaller inherited
limit takes precedence on all platforms. See the [limits of these checks](../review/trust-boundaries/sync-subscriber.md).
If the page cannot be rendered, the file actions stay available.

### 9. On-demand RAM-only VNC device mirroring with View only default

A home VNC device panel publishes non-secret `DevicePanelMeta`
(`framebuffer_width`, `framebuffer_height`, `connected`, `desktop_name`,
`view_only`) and an off-UI-thread `SyncDeviceHandle` (`SYNC-61`–`SYNC-63`).
`DeviceSessionBridge` owns the shared atomic `cached_dims` slot reused by every
`SyncDeviceHandle` built across catalog rebuilds, updates it whenever live VNC
framebuffer dimensions are observed (on session metadata, liveness checks, and
frame reads), and clears it on disconnect so non-1080p remote pointer and scroll
actions never silently fall back to `(1920, 1080)` after a catalog rebuild. When
the home draws no frame for the panel (on a headless home or in a hidden or
minimized window), each pass reads the session status without image conversion
or texture upload, updates `connected` and the server details, detaches the
bridge when the session disconnects or stops, and publishes the updated catalog
when the state changes. The
capability `device-frames-v1` is declared in `Hello` and `Welcome`, so an away
device falls back to a placeholder on an older hub and upgrades to a live mirror
when the hub declares `device-frames-v1`. Away devices send quantized
`DeviceWatch` targets only while the panel is visible (10 FPS / q75 focused,
4 FPS / q55 unfocused, zero off-screen) and never consume terminal
`SetSubscription` slots. `render_fullscreen_panel` updates `panel_screen_rects`
to contain only the fullscreen panel's screen rect (dropping stale background
canvas rects), and `quantized_watch_size` multiplies logical panel dimensions by
the viewport's `pixels_per_point` (clamped to `1.0..=4.0`) before 16-pixel
quantization so HiDPI and fullscreen away mirrors request native resolution
within protocol caps. The hub relays frames after the urgent messages, in turn
with the other bulk data ([decision 28](#28-urgent-messages-before-bulk-data-sync-181)),
with a bounded 32 MiB RAM-only cache and zero SQLite writes. Mirrored device
panels open in **View only** mode by default; **Interact** is enabled only for a
**Full access** viewer when the home panel is not read-only, and forwards
pointer, scroll, key and text actions with a 5 s TTL only while **Interact** is
on. The home's live VNC input dispatcher tracks the remote held pointer button
mask so `DeviceInputCommand::Scroll` preserves held buttons instead of clearing
them to `0`, and translates `\r`, `\n` (collapsing `\r\n`), `\t`, and `\x08` in
`DeviceInputCommand::Text` to X11 Return, Tab, and BackSpace keysyms in sequence
with printable characters. To avoid flooding the 64-slot subscriber outbox,
mirrored pointer moves coalesce adjacent `PointerMoved` events to at most one
move per frame (flushed before button, wheel, and pointer-leave events) with a
`0.5` logical pixel distance dedup against the last sent position. When a
mirrored device panel stops rendering (hidden, culled, collapsed, or covered),
`DeviceUiState::finish_frame` also releases any held mirrored keys and pointer
buttons via `release_mirror_input`. While a fullscreen `Device` panel (local or
mirrored) has keyboard capture active (`keyboard_captured() == true`),
`handle_fullscreen_toggle` does not intercept `Escape` to exit fullscreen so
`Escape` reaches the remote desktop while clicking outside the image or pressing
the explicit fullscreen toggle shortcut still exits.

The capability `device-video-v1` extends the device frame path with an Annex B
H.264 stream format (`DeviceFrameFormat::H264`, one access unit per
`DeviceFrame`) for lower bandwidth (`SYNC-99`, `SYNC-100`). `DeviceFrame` adds
`key_frame` (field `11`) and `stream_id` (field `12`, non-zero for H.264 and
changed on encoder restart or size change). `DeviceWatchTarget` adds
`key_frame_epoch` (field `8`) and `DeviceWatchDemand` adds `key_frame_epoch`
(field `9`) so an away device can ask for a key frame without a new envelope
variant. A node, hub, or away device without `device-video-v1` keeps the JPEG
path unchanged. When all watchers of a panel and the owning node declare
`device-video-v1` and ask for H.264, the hub sends H.264 demand; if watchers
disagree or lack the capability, the hub sends JPEG demand so the node runs one
encoder stream per panel. For H.264, the hub keeps one bounded RAM-only group
per panel (the newest key frame and its ordered delta frames, capped at 120
frames and 8 MiB per panel inside the 32 MiB global cap) and one ordered cursor
per subscriber with an 8-frame ACK window. Storing a device frame immediately
wakes every unpaused watcher whose slot has a ready frame via its `mio::Waker`,
`DeviceWatch` wakes the session when ready frames already exist, and
`has_outbound_pending` accounts for ready device frames so `DeviceFrameAck` and
`DeviceWatch` do not stall on the 15 ms socket poll timeout. The media lanes
send one frame per turn alongside active urgent control traffic (`InputAck`,
`InputStatus`, `Pong`), up to the full `8`-frame H.264 window without an ACK. A delta that would exceed the bound
drops the group and asks the node for a key frame at most once per second. A
3-second ACK timeout resets that subscriber's cursor to wait for a new key
frame. A subscriber key frame request rewinds only that subscriber's cursor
when the hub holds a key frame and reaches the node only when the hub holds
none.

A home gets its H.264 encoder from the vendor prebuilt OpenH264 `2.7.0` shared
library, loaded at run time (`SYNC-101`). Horizon does not build the library
from source. `crates/horizon-core/src/sync/device_video/library.rs` holds one
pinned entry for each supported target, with the SHA-256 of the archive and of
the library. `DeviceVideoLibraryManager` does no file or network work at start.
On the first request it starts one worker thread, `horizon-openh264-fetch`. The
worker uses the stored file in `<horizon_root>/codecs/openh264/`, or downloads
the pinned archive over HTTPS from `ciscobinary.openh264.org`, checks the two
digests, and writes the file with mode `0600` in a `0700` folder. A bounded
process-wide verification cache keyed by canonical path, file length,
modification time, Unix device/inode, and pinned SHA-256 avoids repeating
Horizon's full-file hash when the verified binary is unchanged and keeps one
verified `OpenH264API` handle resident so closing the last encoder or decoder
does not unload and re-relocate the shared library on encoder restarts or
decoder key frames. Any metadata change, symlink, or load error invalidates the
cache entry and runs full SHA-256 verification (removing mismatched files);
`openh264-sys2`'s safe `from_blob_path` loader remains the sole DSO entry point
under `#![forbid(unsafe_code)]`. The manager reports its state as `Disabled`,
`Idle`, `Downloading`, `Ready`, `UnsupportedTarget` or `Failed`.

When `sync.device_mirror.video_codec` is `auto` (the default), the first watched
device panel asks the manager for the library (`SYNC-102`, `SYNC-103`). While the
library is not ready, and after a failure, the exporter sends JPEG and the home
does not advertise `device-video-v1`. When the library is ready, the publisher
connects again one time, without backoff, so that its `Hello` advertises
`device-video-v1`.

The device and browser encoders share the same bilinear filter for
`SYNC-102` and `SYNC-116`. Keep the source bytes when the size is the same.
For half size on both axes, sum four samples with one final rounding step.
For other reductions up to 3:1 in width, reuse one row of 16-bit values
to keep all fractional bits between axes. For larger reductions, read
only the source pairs that contribute to each output pixel. This limits
the work on wide sources. The byte offsets depend on both widths and
the number of bytes per pixel. Each stream owns its buffers.

Each watched H.264 panel runs one single-thread, low-complexity (`Complexity::Low`),
screen-content real-time, constrained baseline encoder with adaptive quantization
enabled (`adaptive_quantization(true)`) and bounded quantizer range
(`QpRange::new(18, 38)`) to avoid both near-lossless QP bloat on static regions
and severe QP 39–51 blockiness on screen text (no B-frames), on even downscaled
dimensions (no upscaling, bounded by `sync.device_mirror.max_height`, default
`1080`) using a reusable per-stream fixed-point bilinear pixel scaler
(`scale_pixels_into`) with zero per-frame scaling heap allocations. Watcher
`quality` (`30` to `90`) maps piecewise linearly to target bitrate: `30` -> `500`
kbit/s, `50` -> `1.0` Mbit/s, `55` -> `1.25` Mbit/s, `70` -> `2.0` Mbit/s,
`75` -> `2.5` Mbit/s, `90` -> `4.0` Mbit/s. The exporter emits a forced key
frame on stream start, on a rising `key_frame_epoch`, and at least every `90`
frames, bumps `stream_id` on restart or encoded size change, and retries
oversized frames (`> 512 KiB`) along a graduated ladder (stepping bitrate down
to `60%`, `35%`, and `250` kbit/s at full target dimensions before halving
dimensions at `50%` bitrate, then half-resolution floor, then quarter-resolution
floor, or dropping the frame) so no frame exceeds `512 KiB`. Protocol FPS bounds
allow `1` to `60` fps for H.264 (`MAX_DEVICE_H264_FPS`) while keeping JPEG
capped at `15` fps (`MAX_DEVICE_FPS`). `sync.device_mirror.max_fps` defaults to
`30` (`1` to `60`), and `sync.device_mirror.encode_budget_percent` defaults to
`50` (`25` to `400`, share of one CPU core for all H.264 encoders together).
`EncodeBudgetController` tracks only H.264 panels (JPEG device and browser
panels are excluded from the H.264 CPU budget), measures a moving average of
steady-state encode time per active panel (excluding one-time library load and
encoder initialization spikes so the first frame does not throttle the stream),
expires stale reservations for panels that have not encoded a frame within
`2` seconds (`PANEL_IDLE_WINDOW`) so static panels stop throttling active ones,
scales all active H.264 panels down equally (never below `5` fps) when total
load exceeds the budget, and holds the reduced scale steady until load falls
below `80%` of the budget. The encoders run on the publisher thread, which also
sends terminal output, so the default leaves half of that thread free. The
encoder parameters use the frame rate that the watchers asked for, not the rate
after the budget: a budget change does not start a new stream. A stream that
stepped down after an oversized frame retries its full target dimensions and
bitrate after `15` frames or `2` seconds (`H264_FALLBACK_RECOVERY_FRAMES` /
`H264_FALLBACK_RECOVERY_DURATION`) rather than remaining degraded for a full
`90`-frame key-frame interval. After `3` encode failures
in a row for one panel, the home stops H.264 and sends JPEG until it starts
again. The publisher then connects again one time without `device-video-v1`,
so that the hub asks for JPEG. The exporter keeps a frame schedule: a frame
that is less than one interval late keeps its scheduled time. While any watched
device stream (H.264 or JPEG) is active, `DeviceFrameExporter::next_frame_due_in`
reports when the exporter must look at the panel again so the publisher waits no
longer than the scheduled interval rather than falling back to the 25 ms
read-poll floor. That time counts from the last look: a screen that does not
change keeps the usual wait. `DeviceSessionBridge` hands live frames to the
exporter as shared `Arc<DeviceFrame>` values (avoiding redundant
full-framebuffer copies on unchanged polls and skipping allocation for
out-of-cap frames), forwards frame-arrival wakes to the publisher thread while a
watcher is active, and notifies a registered rate listener immediately when the
budget-adjusted demanded rate changes so the VNC session updates its source FPS
off the UI thread without waiting for a periodic widget tick. While one or more
away devices watch a device panel, the exporter publishes
the budget-adjusted demanded rate through `DeviceSessionBridge` as one atomic
value (`0` when no watcher is active), and clears it when the last watcher
leaves, when the publisher session ends, or when the panel closes. The device
widget applies `max(panel fps option, demanded rate)` up to `30` fps to the VNC
session (also when the panel is not drawn, when the window is hidden, and on a
headless home) without changing the stored option, and restores the panel's own
option when no watcher remains. The away-device H.264 decoder and settings
UI / CLI status controls follow in later changes.

#### Direct desktop on an away device (SYNC-217)

The Device panel on an away desktop also supports a direct connection.
It uses the same visibility and input controls as a mirror panel. A
`desktop-direct-` ID with a canonical lower-case UUID selects the direct
path. The subscriber separates these targets before it prepares a
`DeviceWatch`. It never sends their pictures, acknowledgments or input
through the hub. An ordinary Device in the same workspace keeps its
usual transport.

Start a request only after **Open here** in a visible panel with
a registered mirror. The slowest viewer sets the picture rate for all
viewers, and a picture that nobody looks at uses data. Thus a visible
panel alone sends no request. **Close here** or a hidden panel ends the
choice. A refusal, a lost grant or a missing
panel also ends it, and the panel shows **Open here** again. After
a lost Home connection, an open view starts again with a fresh grant.
This rule applies to the away desktop. It cannot stop an older version
that opens each visible panel.
Require `direct-desktop-v1` on the current connection and a live board
that lists the online publisher and the connected Device. Use the
direct desktop grant in SYNC-215.
The subscriber keeps the proof in RAM. Each request gets a new proof
and a larger request ID. The subscriber sends one renewal at a time.
Count the next deadline from the request that the publisher acknowledges.
A late reply cannot extend an expired grant. If the socket closes
before the terminal reply arrives, discard only the unsent `Close`
for that panel and request ID. This prevents a second close request.

The first accepted image supplies the image size and the control
permission to the mirror. Even a control grant starts in **View only**.
Require **Full access**, a grant for input and **Interact** on that
mirror before a command can reach the direct connection. Reject input
through the general queue. Never replay a command after a disconnect.

A hidden panel releases the grant. A disconnect, a role change that
removes control, a missing panel or a lost grant clears the image
and the interaction state. The subscriber checks the request ID again
when it stores a decoded image. This check and the removal of a grant
use the same lock. A new connection waits for a new live board and
needs a fresh grant. A failed request on the same connection needs a
new watch. Never switch to a relay.

### 10. Workspace layout presets for away devices

A home workstation publishes each workspace's active layout preset
(`Default`, `Rows`, `Columns`, or `Grid`) in `WorkspaceSummary.layout` (field
`10`, enum `WorkspaceLayoutPreset`), and republishes whenever the preset
changes (`SYNC-64`). An away device mirrors that preset in its workspace
toolbar and context menu instead of forcing manual placement. When the away
device has the **Full access** role, clicking a preset sends
`BoardAction::ArrangeWorkspace` (field `11`) and waits for the home's updated
`BoardSummary` instead of rearranging the local mirror copy (`SYNC-65`). A
**View & approve** away device disables the layout buttons and cannot send
`ArrangeWorkspaceAction`. On the home side, `MovePanelAction` into or inside an
arranged workspace swaps slots and resizes panels per the preset rules without
clearing the preset, while `Default` (manual) workspaces keep freeform
placement (`SYNC-66`). Unknown `WorkspaceLayoutPreset` values in
`WorkspaceSummary` sanitize to `Unspecified`, older peers ignore field `10`,
and older peers reject unknown `BoardAction` oneof variants cleanly
(`SYNC-67`). A home that advertises `browser-engine-v1` also publishes each
browser panel's active `engine` and cached `available_engines` in
`BrowserPanelMeta`, honors `CreatePanelAction.browser_engine` for available
local backends, and switches live local browser panels through
`SetBrowserEngineAction` (`SYNC-90`, `SYNC-91`). The hub advertises
`browser-engine-v1` in `Welcome` for its own support only and checks the target
home's capabilities at dispatch time: when a connected home did not advertise
`browser-engine-v1`, the hub refuses `CreatePanelAction` with a non-`Unspecified`
`browser_engine` (and `SetBrowserEngineAction`) with `InputOutcome::Refused`
instead of forwarding them, while `Unspecified` still reaches the home.

The home creates a local browser panel before the driver starts. For a
browser start from an away device, the home holds the result for at most
eight seconds. A ready driver gives an empty delivery detail. An early
failure gives a refusal with instructions for the home. If the driver
still starts at the deadline, delivery confirms panel creation only. The
detail tells the person to wait. The catalog publishes the browser after
the driver is ready or the wait ends. A failed launch cannot get a viewport
request from a mirror that hides the failure notice. The
original panel ID, local ID, device, input sequence and configuration
generation identify the request. Reconfiguration discards the old reply.
The [board action procedure](../testing/procedures/sync-board-actions.md)
checks success, failure and a slow start for `SYNC-90`.

A home that advertises `panel-restart-v1` restarts the program of an agent
panel, or connects an SSH panel again, for `RestartPanelAction` (`SYNC-124`).
The away device sends this action for **Restart** and **Reconnect** of a mirror
panel and starts no program of its own, because the program and its saved
conversation are on the home. It sends the action only when the hub lists
`panel-restart-v1` in `Welcome`, because an older hub closes the session of a
device on an action that it does not know. The hub checks the capability of the target home
at dispatch time in the same way and refuses the action for a home without it.

The away desktop is one sender of `SetBrowserEngineAction` (`SYNC-92`). The
toolbar of a mirrored browser panel has a view menu with three sections. The
**Browser engine** section reads `engine` and `available_engines` from the
`BrowserPanelMeta` of the panel. These fields are the sign that the home
supports the engine choice, because `Welcome` tells only what the hub supports.
The section offers the published engines to a **Full access** device and sends
one action for a choice. It shows a note in place of the choice when the home
published no engine or when the page belongs to a browser host. The **Picture
quality** section has three presets. A preset sets the `max_fps` and the
`quality` of the `BrowserWatchTarget` of that panel, which are fields that a
home applies. The protocol bound of the frame rate is 20 frames each
second. A device can request up to that bound, for example while the person
scrolls. A hub or a home from before this bound clamps the request to 10, so a
new device with an older home gets the older rate. To deliver the requested
rate, the publisher caps its socket read wait to the time until the next due
frame of a watched panel (`SYNC-109`). A frame that is at most a quarter
interval late keeps its schedule slot, so wake lateness does not lower the
rate. When a due panel has no new frame, the publisher checks each 5 ms for
50 ms and then returns to the poll interval. The presets keep their
rates. The hub sends the highest request of all watchers to the home, so
a second device with a higher preset raises the picture for both. The home
sends a picture again at once only when a request grows; a lower quality starts
with the next change of the page. The choice is not stored.

When a home cannot start the chosen engine, it puts the panel back on its
previous engine without a protocol change (`SYNC-91`, `SYNC-111`). The away
desktop records the previous engine when it sends `SetBrowserEngineAction`.
After the home publishes the target engine, the away desktop watches
`BrowserPanelMeta.engine` for 40 seconds. If the published engine returns to the
previous engine during the watch, or stays on the previous engine after the
15-second grace time of a `Delivered` switch, the away desktop shows a short red
notice in the view menu and under the toolbar for 60 seconds (or until the next
choice). The notice line height is added back to the `SYNC-96` fit size so the
page does not resize.

The capability `browser-video-v1` extends the browser frame path with an Annex B
H.264 stream format (`BrowserFrameFormat::H264`, one access unit per
`BrowserFrame`) using the same wire shape and shared hub relay as device video
(`SYNC-112`, `SYNC-115`). `BrowserFrame` adds `key_frame` (field `10`) and
`stream_id` (field `11`, non-zero for H.264 and changed on encoder restart or
size change; H.264 frames refuse `dirty_rect`). `BrowserWatchTarget` adds
`key_frame_epoch` (field `8`) and `BrowserWatchDemand` adds `key_frame_epoch`
(field `9`). The frame rate (`MAX_BROWSER_FPS = 20`), quality, and viewport
bounds do not change. A node, hub, or away device without `browser-video-v1`
keeps the existing JPEG and WebP path unchanged. In `horizon-hub`,
`crates/horizon-hub/src/browser.rs` shares `FrameCache`, `FramePacer`, and
`PanelKeyFrameState` (`crates/horizon-hub/src/frame_relay.rs`) with the device
relay: one bounded RAM-only group per panel (120 frames, 8 MiB inside the
32 MiB `MAX_BROWSER_HUB_FRAME_BYTES` cap), an 8-frame per-subscriber in-flight
window with a 3-second ACK timeout reset, immediate watcher wakeup on stored
frames and ready-frame watches, `has_outbound_pending` media-lane awareness so
`BrowserFrameAck` and `BrowserWatch` do not wait on `POLL_READ_TIMEOUT`, full
`8`-frame H.264 draining per pass, rate-limited 1-second key frame
requests with deferred flushing, cursor rewind when a group is cached, and full
cleanup on disconnect, takeover, and panel prune. On the home,
`BrowserFrameExporter` (`crates/horizon-core/src/sync/browser/exporter.rs`)
reuses the same `H264PanelStream` (with direct RGB8 input via `read_rgb8` and
no full-frame RGBA copy), the same `EncodeBudgetController` (owned by
`PublisherRuntime`, excluding one-time library load and encoder initialization
spikes from steady-state cost, and shared across device and H.264 browser panels
under `sync.device_mirror.encode_budget_percent`), and the same
`DeviceVideoLibraryManager` (`SYNC-116`). Browser quality (`30` to `85`) maps
to target bitrate through `browser_quality_to_bitrate_bps`, which uses a
text-sharp piecewise linear curve bounded at or below `quality_to_bitrate_bps`:
`30` -> `400` kbit/s, `50` -> `900` kbit/s, `75` -> `2.00` Mbit/s, and
`85` -> `3.00` Mbit/s. For the browser quality presets (`MirrorPictureQuality`),
this gives: **Data saver** `35` -> `525` kbit/s and `40` -> `650` kbit/s;
**Balanced** `55` -> `1,120` kbit/s and `75` -> `2,000` kbit/s; **Sharp**
`70` -> `1,780` kbit/s and `85` -> `3,000` kbit/s.

To keep streams smooth over congested mobile links without penalizing fast LAN,
Wi-Fi, or high-base-RTT links, `horizon-hub` runs a per-(subscriber, panel)
`AdaptiveQualityState` controller (`crates/horizon-hub/src/abr.rs`) driven by
windowed-minimum baseline-relative `BrowserFrameAck` / `DeviceFrameAck` queuing
delay and paired H.264 in-flight window saturation. Healthy links with steady
RTT (including 300 ms+ intercontinental or satellite links whose natural
bandwidth-delay product fills 6–8 in-flight H.264 frames without queuing bloat)
remain at Tier 0 (100% requested quality, dimensions, and FPS). Sustained
congestion (`queue_delay >= 120 ms`, or in-flight window `>= 6/8` paired with
`queue_delay >= healthy_limit + 30 ms` for at least `1.5 s`, or an immediate
`3 s` ACK timeout) steps down across 4 discrete tiers (`100%` -> `82%` quality ->
`65%` quality / `80%` dims / `80%` FPS -> `45%` quality / `65%` dims / `60%`
FPS) and steps back up after `6 s` of clean delivery (`queue_delay <= 30 ms +
min(min_rtt * 0.10, 30 ms)`), maintaining at least a `30 ms` hysteresis
deadband at every base RTT and allowing high-base-RTT links with deep windows
to recover cleanly after a timeout. The RTT baseline drops immediately on any lower sample. At Tier 0, it rises to
the windowed minimum across a completed 30 s non-congested window (`>= 8`
samples); while degraded (`tier > 0`), it rises only when RTT stays flat and
non-oscillating (`max - min <= 25 ms + min(min_rtt * 0.05, 15 ms)`) with zero
ACK timeouts across a 20 s stability window (`>= 8` samples) after stepping
down. That lets a handover or outlier initial sample (for example 40 ms ->
steady 115 ms or 170 ms) re-baseline and recover to Tier 0 while preventing
oscillating bufferbloat from becoming the new baseline. Limit: a completely
constant, jitter-free RTT elevation that does not fall after stepping down to
Tier 3 and causes no ACK timeouts is indistinguishable from a propagation-delay
shift and re-baselines after 20 s; if stepping back up introduces queuing delay
or timeouts, the controller steps back down again. The hub applies each subscriber's tier
before aggregating `BrowserWatchDemand` and `DeviceWatchDemand`, requiring no
wire protocol change. Frame pacing uses the existing `frame_pacing` module
with `MAX_BROWSER_FPS = 20`. The
compile-time kill switch (`BROWSER_VIDEO_ADVERTISED`) is `true` by default, so
both home and away sides negotiate `browser-video-v1` when
`browser_video_codec_allows_h264` (`sync.device_mirror.video_codec == auto`, the
default) permits H.264 and the shared library is ready; the publisher reconnects
once when the shared library state changes. Three consecutive encode failures on
one panel mark the shared library manager failed and fall back to JPEG until the
home starts again. On an away desktop, `SyncSubscriber` owns one
`DeviceVideoLibraryManager` and decodes inbound H.264 browser frames on
`horizon-sync-sub` through `OpenH264DeviceDecoder` and `H264PanelDecodeStream`
(`crates/horizon-core/src/sync/device_video/decoder.rs`) and
`SessionBrowserVideo` (`crates/horizon-core/src/sync/subscriber/browser_video.rs`)
(`SYNC-117`, `SYNC-118`). It requests the runtime library off the UI thread when
`BROWSER_VIDEO_ADVERTISED` is `true`, `browser_video_codec_allows_h264` permits
H.264, and a browser panel is watched, advertises `browser-video-v1` in `Hello`
and asks for `BrowserFrameFormat::H264` once the library is ready,
reconnects once without backoff when that capability changes, bounds decoded
dimensions to browser viewport limits before allocating one RGB8 buffer,
requests a key frame through a non-decreasing `key_frame_epoch` at most once per
second per panel on stream gaps or errors while acknowledging every frame, drops
decoder state when a panel stops being watched or the connection ends, and marks
the library failed and reconnects to JPEG after `3` consecutive decode failures
on one panel. Setting `sync.device_mirror.video_codec` to `jpeg` on either side
keeps that side on JPEG and prevents the library download there.

#### Browser scroll overlay and CSS viewport input mapping

`BrowserFrame` carries an optional `BrowserScrollOverlay` at field `12`
(`scroll_x`, `scroll_y`, `viewport_width`, `viewport_height`, `client_width`,
`client_height`, `content_width`, `content_height`) whenever the home browser's
sampled `PageScrollState` is scrollable along either axis. Backends whose
screenshots omit native scrollbar gutters (such as Firefox WebDriver) therefore
expose live root-page scroll geometry to Sync v2 clients without requiring a
separate side-channel message; older peers ignore field `12`. When a page
scrolls over visually identical pixels or becomes non-scrollable, a change in
`scroll_overlay` triggers a frame update so mirror state stays current and
clears cleanly. `SyncSubscriber` applies and clears the overlay on
`SyncBrowserMirrorHandle` (readable through `BrowserPanelState::page_scroll_state()`);
wiring desktop `horizon-ui` mirror rendering to paint it is tracked as a
separate UI follow-up. On the home, `BrowserPanelState::drain_sync_publisher_actions`
maps normalized remote pointer and wheel coordinates against the browser's
sampled CSS viewport (`page_scroll_state` viewport, falling back to
`viewport_override`, frame dimensions, or launch viewport) and clamps them
within `[0, span - 1]` so HiDPI or zoomed frames never push WebDriver
`input.performActions` outside viewport bounds.

#### Kind of the focused field on a browser page

An away device can collect text in its own entry field before it sends the
text to the page. The entry field cannot know that the page shows a password
field, so it shows the password in clear text. `BrowserFrame.field_focus`
(field `13`, `BrowserFieldFocus`, `SYNC-237`) tells the away device the kind of
the editable field that has the keyboard focus:

- `TEXT` and `PASSWORD` are the kinds of a field that the home can read, also
  in a shadow root or in a frame of the same origin.
- `EMBEDDED` tells that the focus is in a frame of another origin or in a
  custom element with a closed shadow root. The home cannot read the kind
  there, and sign-in pages often use such a frame.
- `UNSPECIFIED` tells that no editable field has the focus.

An away device hides the text for `PASSWORD` and `EMBEDDED`. The person must be
able to show the text again. The home sends only the kind. It never sends the
text, the name or the label of the field. A change of the kind triggers a frame
over identical pixels, the same as a change of `scroll_overlay`. An older away
device ignores field `13`, and an older home sends no value. Receive
sanitization changes an unknown value to `EMBEDDED`, so a new kind hides the
text until the device knows it. The field is an aid for display and not a
security boundary: a page can draw its own field that is not a password field.
The desktop has no such entry field, because it sends each key directly to the
mirrored page. It does not use field `13`.

The away device also does not know the platform of the home. The home thus
accepts Ctrl+A and Cmd+A as **Select all** and gives Chromium the editing
command, which Chromium on macOS needs. A result of this rule is that Ctrl+A
from an away device does not move to the start of the line on a macOS home.

#### Picture format status

Both sides observe which picture format each watched browser panel uses and why
it is JPEG when it is JPEG (`SYNC-126`, `SYNC-127`, `SYNC-128`, `SYNC-130`). Shared types
and plain-English reason strings live in
`crates/horizon-core/src/sync/browser/picture_status.rs` so each interface
that shows the status uses the same wording. One mapping helper converts
`DeviceVideoLibraryState` into the library reasons for both sides, after the
codec setting check.

- **What an away device knows:** `SyncBrowserMirrorHandle::picture` returns
  `Option<AwayBrowserPicture>` (`BrowserPictureFormat::H264` with no reason, or
  `BrowserPictureFormat::Jpeg` with one `AwayJpegReason`: `CodecSetting`,
  `LibraryLoading`, `LibraryFailed`, `LibraryUnsupported`, `HomeHasNoH264`, or
  `HomeSendsJpeg`). Before the first frame of a connection it reflects the
  format asked in `prepare_browser_watch`; after a decoded frame it reflects
  that frame's format. Unwatching, disconnect, or capability change clears it.
  A frame for a panel that is not watched does not set a status or record a
  decoded format.
  The away device does **not** know why the home did not offer `browser-video-v1`
  or why the home sent JPEG while the away device asked for H.264 (for example,
  another watcher asking for JPEG, or a home encoder failure).
- **What a home knows:** `BrowserFrameExporter` computes the format and
  `HomeJpegReason` (`NotAllWatchersAsked`, `CodecSetting`, `LibraryLoading`,
  `LibraryFailed`, `LibraryUnsupported`, or `EncoderFailed`) in one helper for
  every browser panel with `active_watchers > 0`. `DeviceFrameExporter` uses the
  same format enum, reason enum, and `DeviceVideoLibraryState` map in one
  decision helper for every watched device panel (`SYNC-131`). The publisher
  writes sorted `Vec<HomeBrowserPicture>` and `Vec<HomeDevicePicture>` snapshots
  (both aliases of `HomePanelPicture`, with panel ID, title, watcher count,
  format, and optional reason) to shared `PictureSlot`s only when a snapshot
  changes, exposes them through `SyncPublisher::browser_pictures`,
  `SyncPublisher::device_pictures`, `SyncHomeService::browser_pictures`, and
  `SyncHomeService::device_pictures`, and clears them on disconnect or stop.
  `horizon home devices` prints `Browser panels watched now:` and
  `Device panels watched now:` after the device table when each list is not
  empty (`SYNC-128`, `SYNC-132`). The command talks to a home that runs as
  `horizon home`; a desktop home has no control socket.
  Horizon on a desktop asks for JPEG for each mirrored device panel, so a device
  panel that only a desktop away device watches reports `JPEG` with
  `NotAllWatchersAsked`.
  On a desktop home and on `horizon home`, `HorizonApp` refreshes one shared
  `DeviceMirrorSnapshot` of `HomeDevicePicture` entries on the 500 ms host tick
  without a blocking lock and asks for a repaint only when the snapshot changes
  (the redraw surface is a change in the picture status snapshot only).
  `device_panel` (`list`, `inspect`, and each other operation that returns a
  `PanelState`) includes read-only `mirror` (`watchers`, `picture_format`, and
  optional `reason`) from that snapshot (`SYNC-133`), and omits it when no away
  device watches the panel. On a desktop home, `Connection details` of a watched
  device panel shows one selectable `Watched by` row (`<n> device(s) · H.264` or
  `<n> device(s) · JPEG (<reason>)`) built only when that panel's status changes
  and absent when no away device watches the panel (`SYNC-134`).
  The home does **not** know which away device watches which panel, only the
  aggregated watcher count and demanded format from the hub.
- **Away desktop view menu (`SYNC-129`):** While the view menu of a mirrored
  browser panel is open (`crates/horizon-ui/src/browser_widget/mirror_menu.rs`),
  the **PICTURE QUALITY** section reads `BrowserPanelState::sync_mirror_picture`
  and shows `Format: H.264` or `Format: JPEG` (plus one wrapped hint line with
  `AwayJpegReason::description` and a period for JPEG). When `picture()` is
  `None`, no format line is shown.
- **Compile-time kill switch:** `BROWSER_VIDEO_ADVERTISED` is `true` by default.
  If it is set to `false` in code, every public getter returns `None` or an
  empty list, and `horizon home devices` prints no browser panel block.

On a desktop home and on `horizon home`, the host also stamps each watched
browser panel's `HomeBrowserPicture` onto that panel's browser manifest off the
UI thread on the 500 ms host tick (`SYNC-130`). `browser_list` and
`browser_panel` show that stamp as `mirror` with `watchers`, `picture_format`,
and optional `reason`, using the same labels as `horizon home devices`. When no
away device watches a panel, the host clears `mirror` from its manifest. Only
the host that runs the panel's browser can stamp or clear the field, and the
status can be up to one tick old.

The browser H.264 bitrate map comes from one loopback measurement on a Linux
machine with a test build of `main` (`BROWSER_VIDEO_ADVERTISED` on), a home and
an away desktop on one machine through a local hub, watch asked at 20 frames
each second and quality 50, synthetic pages, libjpeg-turbo as the JPEG
baseline, 45 s for each case, one run each:

- Panel `1124x594`, page that scrolls by itself: JPEG `1,368` kB/s; H.264
  target `1.0` Mbit/s `128` kB/s; `0.75` Mbit/s `97` kB/s; `0.5` Mbit/s `65`
  kB/s; 20 frames each second in each case; no decode error.
- Panel `1124x594`, text page that changes 5 times each second: JPEG `435`
  kB/s; H.264 `21.5`, `20.5`, and `16.6` kB/s (the target does not limit this
  page).
- Panel `1904x1184`, page that scrolls by itself, while the machine also ran
  another build (frame rates of this run are not reliable): JPEG `3,258` kB/s;
  H.264 target `2.5` Mbit/s `231` kB/s at `15` frames each second; `1.5` Mbit/s
  `154` kB/s at `16`; `1.0` Mbit/s `115` kB/s at `18`; `0.75` Mbit/s `97` kB/s
  at `19.6`; `0.5` Mbit/s `90` kB/s at `20` (the encoder does not go below
  about `0.7` Mbit/s at this size and rate).
- Picture, judged by eye on side-by-side screenshots at 100 percent and at 2x
  and 3x zoom: after the page stops, all H.264 targets from `0.5` to `2.5`
  Mbit/s give the same picture, a little softer than JPEG quality 50; text
  stays readable. During motion at `1124x594`, `0.5` Mbit/s is softer than
  `1.0` Mbit/s on small low-contrast text and stays readable. No blocks or
  tearing appeared in any case.
- Limits (not measured): photo or video content, scrolling by a person, real
  network or packet loss, macOS, and the presets at their real 2 to 10 frames
  each second (each frame then gets at least twice the bits of this test).

The **Page size** section sets the size of the page on the home (`SYNC-96`).
The page has one size for all devices, because the home has one browser
session for the panel. The decision is that the device in use sets the size:
a focus of the panel that the person gives with a click, a click in the page
or a choice in the section claims it. A focus that a start or a reconnect
restores is not a use of the device, so it claims nothing. The away desktop then sends the existing `BrowserViewportResize` action
with the size of its panel content area in CSS pixels, or the fixed size of
the **Phone** or **Desktop** choice. The protocol has no field that names the
device that set a size. The away desktop does not need one: it knows the size
that it requested and reads the size on the home from `viewport_width` and
`viewport_height` of the `BrowserPanelMeta`. A size on the home that is not
the requested size is a size from another device. The away desktop then
releases its claim and waits for the next focus, click or choice, so two
devices do not send resize requests in turn. A home with a window that draws
the panel is such a device: its own panel sets the size again.

Before `SYNC-96`, a home published the viewport only together with a different
change of the catalog, so the published size was frequently an old size. The
new field `BrowserPanelMeta.viewport_control` tells the away desktop what it
can rely on. A home that sets it publishes a new catalog when the size of the
page changes. `RESIZABLE` says that the home applies a resize. `FIXED` says
that a resize changes nothing: the session has no viewport of its own, or
`browser_resize` holds a size on the home. An older home and an older hub do
not send the field. For them the away desktop does not show a size and does
not wait for an answer: it sends one resize for each use of the panel and for
each new panel size.

When the home of a mirrored browser panel goes offline or the subscriber
session disconnects, `SyncBrowserMirrorHandle` marks the mirror offline, clears
its active picture format metadata, refuses outbound `BrowserAction` commands,
and wakes the UI. The mirror disables Back, Forward, Reload, address submission,
page-size takeover, engine choices, hand-back and page input, and shows
`Connection to the home is lost. Picture and input return when the home reconnects.`
under the toolbar (or `Connection to the home is lost. Waiting for the home to reconnect…`
when no frame exists yet). The height of the offline line is added back to the
`SYNC-96` fit size so the home does not resize the page when the line appears or
clears. Each `SyncPublisher` instance generates one non-zero `run_id` for its
process lifetime and sends it in `NodePublish.run_id` (field `10`). The hub
keeps `run_id` in RAM only, clears it on disconnect or node takeover before the
pre-publish `BoardSummary`, and enriches `NodeSummary.run_id` (field `9`) only
for online active nodes. When a device holds a confirmed page-size claim on
`run_id` `R1`, it ignores pre-publish summaries (`run_id == 0`) that still
carry SQLite's old viewport, releases the claim without a request whenever the
same run `R1` publishes any different size (including **Desktop** `1280 × 800`),
and re-applies its target size once when a new run `R2 != R1` publishes its
default startup viewport (`1280 × 800`) while releasing if `R2` already has
another device's non-default size. An unclaimed device sends no request. On a
headless home,
`SyncPublisherBridge`
wakes the loop when an away `BrowserAction` arrives, and each shared-profile
Chromium panel opens in its own browser window (`newWindow: true`) so restored
panels stay visible and take scroll and reload input.

### 11. Model catalogs of the agents on a home

A home reads the models of its coding agents and publishes them, so that an
away device can show a model list at once, without a read of the agent's
screen. The home publishes a catalog only for an agent kind whose model change
the home supports: Claude Code, Codex, Agy and Pi. A worker thread runs the
agent's own command through the interactive shell of the person, as an agent
panel does, in a private pseudo-terminal: `codex debug models`, `agy models`
and `pi --mode rpc` (`get_available_models` and `get_state`, with thinking
defaults from `<pi agent dir>/settings.json`). Claude Code has no list
command. It keeps the model list of its own picker in
`cache/model-catalog/*-cc.json` under its settings folder, and the home reads
the newest of these files: the full model IDs, the names with the version, the
descriptions, which models are in the main list and which are further models,
the tags and notes, and the levels of each model with their names and tags.
When there is no such file, the home publishes the fixed model names (`opus`,
`fable`, `sonnet`, `haiku`) when `claude --version` succeeds. The worker reads
the lists when the home starts and then every six hours. After a read that
did not give a catalog for each kind, the next read comes after ten minutes,
and the wait doubles after each further read without a full result
(20, 40, 80, 160 and 320 minutes), up to six hours. A full read sets the wait
back to six hours. A command that fails each time thus runs a few times a day,
not 144 times a day. It reads the Claude Code file again within a minute
after Claude Code writes a new one. A command that fails, runs for more than 20 seconds or
writes more than 4 MiB gives no catalog for that kind. The worker never blocks
the publisher or the UI thread.

A model-list command can start helper processes. When the command hangs, a
close of its pseudo-terminal alone does not end them: the close sends a hangup
only to the command and then waits for it, and a command or a helper that
ignores the hangup stays. Each retry then added processes that accumulated.
The command leads its own process group, because its pseudo-terminal starts it
in a new session. Thus the worker ends that whole group before the terminal
closes: when the command runs past its 20 seconds, when the worker stops, and
also after the command ends on its own, for a helper that it left behind. The
worker sends `SIGTERM` to the group, and `SIGKILL` when a member is still
there after 1.5 seconds (`ProcessGroup::end`). The worker never signals the
process group of Horizon itself. The limits:

- A helper that starts its own process group or session is outside the
  group, and the worker does not end it.
- The worker signals the group only while the group has a member. The system
  does not give a group id to a new process while a member lives.
- When the Horizon process itself ends during a command, nothing ends the
  group of that command.

In Device Sync home mode, the UI and remote
`SetAgentModel` paths read the home publisher's `AgentModelCache` through its
lock-isolated `AgentModelReader` handle outside `Mutex<SyncHomeService>`, so a
contended home-service lock is never read as an absent catalog and stopping the
home service clears the reader at once.

`NodePublish.agent_models` (field `6`) carries the catalogs of the home. The
hub keeps one row for each node and agent kind and adds the catalogs to
`BoardSummary.agent_models` (field `7`). Each `AgentModelCatalog` names the
agent kind and its models. Each `AgentModelOption` has an ID, a label, a
description, the effort levels and the default level. Fields `6` to `11` are
for the picker of an away device: `more` (a further model), a tag with a
warning mark, a note, `effort_options` (the name and tag of each level) and a
level description. Protocol validation
accepts a model ID only when the agent can read it as a value and never as an
option (`SYNC-69`). An older peer ignores the new fields.

An away device with the **Full access** role changes the model of a home agent
with `BoardAction::SetAgentModel` (field `12`). The action names the panel, a
model ID and an effort level from the catalog. Both the remote action and the
local model picker use the same decision function (`decide_model_switch`) and
the same guarded PTY write path (`HorizonApp::write_composer_pty_bytes`).

Before the home writes a byte to the panel, it returns `TargetMissing` when the
panel is not on the home, and `Refused` with a detail in each of these states:

- The agent kind does not support model changes (only Claude Code, Codex, Agy
  and Pi do).
- The model ID or the effort level is not in the home catalog for that agent
  kind.
- The agent works. An action can ask the home to keep the change until the agent
  is done ([decision 49](#49-a-model-change-can-wait-until-the-agent-is-done-sync-194)).
- A permission prompt, an unrecognized prompt, an agent menu or a question is
  open in the panel.
- The agent process stopped.
- A full-screen program uses the alternate screen of the terminal.
- The agent terminal input field holds unsent text. The home reads the field in the
  live terminal
  ([decision 42](#42-the-live-input-line-decides-a-model-change-sync-195)).
- A Stop-restore clear runs on the panel.
- Another model change runs for the panel, or for another panel that shares its
  settings file.

When none of those states apply, the home types the agent's own command: Claude
Code `/model <id>` and `/effort <level>`, Codex
`/model <id> --reasoning=<level>`, Agy `/model <id>-<level>`, and Pi
`/model <provider/id>` and `/thinking <level>` (or `/thinking <level>` alone
when only the level changes on the active Pi model). The home ends each Claude
Code, Agy and Pi command with Escape, which closes the completion list, and
Enter. Claude Code clears its input field when it gets two Escape keys within
about 0.8 seconds. Thus the home waits 1 second between the confirmation
of `/model` and the `/effort` command. Without this wait, Claude Code deletes
`/effort <level>` before Enter, the level does not change, and the action
completes with `Refused`.

The home confirms each command from the visible screen, because an agent on the
alternate screen has no history. A phone can give the panel as few as 15 rows,
and an older answer can scroll out at the top when the new one arrives. Thus the
home does not compare totals. It counts only the run of matching answer lines
after the last different answer, and it takes that count immediately before the
first key of each command. Another model, another effort level, `Kept model as`
and the answer to the other Claude Code command end a run. For Codex and Agy, a
line that names another level of the model also ends it. Limit: when the same
change comes again and its earlier answers already fill the screen, the count
cannot grow and the action completes with `Refused`. This includes a level
change in Agy when its answer names only the model.

Before each delayed write step, the home examines the
live panel state again (`model_switch_step_state_allowed`). Command steps
accept only an idle panel
(`WaitingForInput`). A confirmation answer to Claude Code's `Switch model?`
question accepts only an idle panel or the parsed permission dialog. If the
panel state changes between steps, or if Stop interrupts the panel, the home
stops the switch with zero further bytes and returns `Refused`, or
`TargetMissing` when the panel closed. If the agent received a key of the
change, the home then puts saved settings back.

When Claude Code asks `Switch model?` for the requested model, the home accepts
it, and a `Kept model as` line ends the action with `Refused`. The home
completes the action with `Delivered` only when the agent prints its
confirmation line, and with `Refused` and a detail when it does not. Claude
Code names the model in its confirmation with the name from its catalog, for
example `Set model to Opus 4.6` for `claude-opus-4-6`, so the home waits for
that name. A value counts only as a whole name: `Opus 4` does not take the line
for `Opus 4.6`. Claude Code and Agy save each change as the default for new
sessions, so the home puts their settings back after the change. Pi
`/model <provider/id>` and `/thinking <level>` commands do not change saved
defaults, and a missing provider credential (`No API key for`) or unsupported
level (`Unknown thinking level`) ends the action with `Refused`. The change
applies to the current session only (`SYNC-70`).

Text and keys that an away device sends to a panel must not go into the middle
of a model command. A `SetAgentModel` action therefore holds the terminal input
of its panel in the publisher from the moment that it enters the action queue
until its outcome (`SYNC-123`). A command that the home types at a moment of
its own choice has no open action. For this case the home asks the publisher
for a hold (`SyncPublisher::hold_panel_input`) and types only while the hold
is `Active`. The rules:

- The publisher writes the input of away devices, so only the publisher knows
  when nothing is on its way. It gives the hold when the panel has no paste
  without its end or its Enter, no text that waits for its Enter, no released
  input and no other model change. Thus the home never types behind half of a
  message.
- The hold is a value (`PanelInputHold`), and its drop ends the hold. Each path
  that forgets the work in the panel (done, failed, cancelled, closed panel,
  ended agent) thus also frees the input. No path needs its own release call.
- The hold ends after 60 seconds when its owner keeps it too long. The owner
  reads `Ended` 5 seconds earlier and must stop. So a write of the home does not
  overlap with the freed input. The owner looks at the state directly before
  each write.
- The publisher gives and ends holds also while the hub is away. The inputs
  that wait stay in the publisher and arrive after the reconnect, one time and
  in order. A copy that the hub sends again is dropped.
- An input that waited gets the same checks as other input when the hold ends.
  It gets `Expired` after its deadline and `TargetMissing` when the panel
  closed or its terminal stopped.

Limits: a stopped publisher ends the hold, and the inputs that waited in it
have no result from that publisher. The hub keeps them open and sends them
to the next connection of the home, or reports them as expired. The hold does
not stop a person who types at the home, and it does not examine text that
already stands in the input field of the agent. When the program of a panel
ended and the panel stays open, the input that waited gets `TargetMissing`
(section 43).

#### The model and the context of a request

A person can see a panel before the agent writes its model on the screen.
An agent can also change the model during a session. Use the existing
`PanelSummary` fields for the last known model and effort (`agent_model`,
field `27` and `agent_effort`, field `28`). A screen label that matches
the catalog takes priority. A record for the same model can supply a
missing level. A change that waits can use these values to identify the
current model (`SYNC-194`). The records do not add a choice to the
catalog (`SYNC-77`).

The attention worker reads the request in its bounded scan of the session
log. A record from a side conversation cannot change the values. A request
above the 64 KiB line limit leaves the last known size in place. Each
program gives different fields.

| Program | Model and effort | Input size in tokens |
| --- | --- | --- |
| Claude Code | Main `api-request` with `params.model` and `params.output_config.effort` | The sum of new input, cache writes and cache reads in `assistant` usage |
| Codex | `turn_context` with `model` and `effort` | `last_token_usage.input_tokens` of a `token_count` event, also in an indexed rollout |
| Agy | A completed `PLANNER_RESPONSE` from `MODEL` with a model ID and an optional catalog level suffix | `input_tokens` plus `cache_read_tokens` |
| Pi | `model_change` with `provider` and `modelId`, then `thinking_level_change` with `thinkingLevel` | `input` plus `cacheRead` and `cacheWrite` from an assistant message with no error or abort |
| Grok | The last `assistant` record with `model_id` and optional `reasoning_effort` | `contextTokensUsed` in the indexed session, at most `contextWindowTokens` |

For Grok, read `signals.json` only beside the history that the session
index selects. Use a regular file of at most 16 KiB. Ignore a snapshot
older than the history. Check it again when the file changes, even when
the history did not grow.

Use `agent_context_tokens` (field `37`) for this size. A Claude Code
`compact_boundary` can give the new size. After a Codex `compacted`
record, an Agy system `CHECKPOINT` or a Pi `compaction`, wait for the next
request. The numbers in a summary request do not give the new size.
Only Claude Code gives the end of the prompt cache lifetime. Put this
time in `agent_cache_expires_at_ms` (field `38`) in Unix epoch milliseconds.
An away device compares the time with its clock and shows `cold` after
that time. Each unknown number is `0`. While the agent works, the home
sends a change at most once each 2 seconds. It sends a change at once
after the turn (`SYNC-151`).

### 12. Planned restart of a home with a drain

A restart of a home ends the turn of each agent that works, unless the agent
knows of the restart first. `horizon home restart --drain <duration>
[--reason <text>]` asks the running home for a planned restart over the
control socket. `--cancel` stops the request and `--status` shows it. The
shared logic is in `crates/horizon-core/src/restart_drain.rs`.

- The control socket writes a `RestartNotice` (an ID, the time of the request,
  the deadline and the reason) atomically to
  `<horizon_root>/restart-drain/notice.json` (`0600`, in a `0700` folder) and
  then starts the drain. A new request replaces the notice with a new ID. A
  drain can be at most 24 hours, and a reason is one line of at most 200
  characters.
- The work hook of each Claude Code panel reads the notice at `PostToolUse` and
  `UserPromptSubmit`. It claims an empty marker file for the notice ID and the
  session ID with `create_new`, so each session gets the text one time, as
  `hookSpecificOutput.additionalContext`: `Horizon restarts in N min (<reason>).
  Finish the current step, commit and push, do not start long jobs.` A notice
  that the hook cannot read changes nothing in the work ledger (`SYNC-76`).
- The windowless loop counts its local agent panels with the attention state
  `Working` on each pass. It stops when no agent panel works for 5 seconds or
  when the deadline passes. Then `horizon home run` removes the notice and
  replaces its process with the same program and arguments (`exec`). The
  process ID stays, so a `systemd --user` unit or a `LaunchAgent` keeps the
  home, and a new build at the same path starts. Each start of a home removes
  an earlier notice, and a stop of the home during a drain removes the notice
  too, so no agent gets it when no restart comes.
- While the drain waits, the home publishes the deadline and the reason in
  `NodePublish.pending_restart`. The hub keeps them in the row of the node and
  sends them in `NodeSummary.pending_restart`. An away device that shows the
  board of that home, while the home is online, shows `Restarts in N min` in
  its Device Sync chip and the full sentence in its Device Sync window. The
  first publish after the restart or a cancel leaves the field out, so the
  away device clears it (`SYNC-81`). An older hub or away device ignores the
  field.
- A desktop window that is a home has no control socket, so the command does
  not reach it (`SYNC-72`).
- Before the restart, the home writes the IDs of the agent panels that worked
  at some pass of the drain to `<horizon_root>/restart-drain/wake.json`. The
  next start takes the list one time. It types `Horizon restarted. Continue the
  task that you worked on before the restart notice. First check the working
  tree and each job that the restart can have stopped.` and Enter into each of
  those panels whose program ran on in its holder
  (`features.keep_agents_through_restart`), when the panel is back and its
  agent is idle or done: its hook or title state answered and it does not work
  or wait for the person. A kept panel that still worked when the deadline
  ended the drain, or that works again on its own, gets no prompt. A program that the restart ended and Horizon started
  again gets no typed prompt. A list older than 30 minutes is not used
  (`SYNC-79`). A relaunched Claude Code panel with **Continue work after
  restart** on gets the same prompt as the seed of its resumed session
  instead, under the rules of a resume brief, when no brief or question
  applies (`SYNC-80`).

### 13. Agent brief (Goal, Now, Result)

A home workstation extracts an in-memory `AgentBrief` (`goal`, `now`, `result`)
for each Claude Code, Codex, Pi, and Agy panel whose `.jsonl` transcript is
resolvable on `AttentionWorker`, and keeps it in memory next to the Git facts
without writing a new file to disk. `goal` is the first real user message from
a bounded head read (at most 64 lines and 1 MiB total, skipping any single line
above 512 KiB as well as metadata, sidechain, system wakeup, and `<…>` wrapper
blocks; for Agy, the reader takes the text inside `<USER_REQUEST>` of an
explicit user input). `now` is the newest assistant text line or tool call
(`<ToolName> <short target>`, using only a file basename or the first 40
characters of a command) from the incremental tail scan, and becomes empty when
the turn finishes. `result` is the first line of the last assistant text when
the turn finishes.

`PanelSummary` carries `brief_goal` (field `29`), `brief_now` (field `30`), and
`brief_result` (field `31`). Both the publisher and protocol validation sanitize
each string to one line with ANSI escape sequences and control characters
removed, whitespace collapsed, and length capped at `140` characters and `160`
UTF-8 bytes (cutting on a word boundary with `…`). The home always publishes
available briefs to paired devices, throttles brief-only catalog republishes to
at most once every 2 seconds per panel, and does not redact secrets that the
person typed into a prompt. Older peers ignore fields `29` to `31` (`SYNC-78`).

When a home publishes an agent panel with attention `Background`, an empty
`brief_now`, and at least `1` background job in `AttentionBoard`, the helper
`published_agent_brief` sets `brief_now` to `1 background job` or
`<N> background jobs` on the published `PanelSummary` only. It does not change
the session brief in memory, disk state, or the home desktop. An existing
`brief_now`, a zero count, or another attention state leaves `brief_now`
unchanged. In `Background`, when the current session brief has an empty `now`,
the 2-second brief throttle does not hold a previous `now`, so the count
publishes in the same pass. Both the catalog fingerprint and the published
panel summary call the same helper. Because the count stays outside the session
brief cache and inside both the catalog fingerprint and the `SyncPublisher`
republish signature, a count change (for example `3` to `2`) or a leave from
`Background` publishes the updated panel at once on both windowed and
windowless (`horizon home`) homes, with no desktop notification or push prompt.
No wire field changes (`BRIEF-02`).

### 14. Machine start time and agent activity

A home publishes two Unix epoch millisecond timestamps on each `MachineSummary`
so away devices can show uptime, estimated cost so far, and idle time
(`SYNC-87`): `started_at_ms` (field `10`, from `machines.json`
`started_at_millis`, `0` when unknown) and `last_agent_activity_ms` (field `11`,
the newest real agent activity on that machine, `0` when unknown).

The home reuses its machine watch activity tracker (`latest_agent_activity_millis`).
A first observation of an agent after start or reconnect does not count as
activity and publishes `0`. After an agent exits, the per-machine activity time
survives until the machine leaves the watch set. The home republishes the
catalog only when a timestamp or another machine field changes, so steady ticks
cause zero republishes. Both timestamps are home-side display hints: protocol
sanitization clamps values further in the future than
`MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS` (`300_000` ms) to `0`, away devices must
never compute billing from them, and older peers ignore fields `10` and `11`.

#### Panel activity for the sidebar order

Each device calculates the `By last activity` order of its sidebar. The start
time and the output time of a mirror panel on an away device are local: they
show when that device connected and what it drew. Two away devices of one home
thus showed two different orders.

A home publishes `PanelSummary.last_activity_at_ms` (field `35`, `SYNC-146`):
the activity time that its own sidebar uses for the panel
(`workspace_panel_activity_millis`), rounded up to a full minute
(`published_panel_activity_ms`), or `0` when unknown. The rounded value is in
the catalog fingerprint, so a panel that writes continuously causes one
publication each minute. The value is never older than the real activity, so a
panel that writes stays in the newest rank (`<1m`) on an away device between
publications. The age that an away device shows can be less than one minute
smaller than the age on the home.

An away device uses the published value as the activity of a mirror panel and
does not use its own session transcripts for a mirror workspace, because the
folder of that workspace is a path on the home. When the value is `0`, as from
an older home, the away device uses its own times. Protocol validation clamps a
value further in the future than `MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS` to `0`.
The value is a display and sort hint only. The order setting (`By last
activity` or `Manual`) stays a setting of each device. The home does not
publish the activity of its closed sessions.

A Linux home with `features.restart_updated_agents` enabled also publishes
`PanelSummary.agent_update_wait` (field `36`, `SYNC-150`) from
`AgentUpdateRestarts.waits`. The enum gives the reason why a panel on an older
agent program waits for its restart (`0` none, `1` working, `2` needs you, `3`
background work, `4` idle too short, `5` focused). The value is in the catalog
fingerprint and in the publisher republish signature, so a change publishes
once and steady state publishes nothing. Protocol validation maps unknown
values to `0`, and older peers ignore field `36`. A macOS home and a home with
`features.restart_updated_agents` off always publish `0`. The value is a
display hint only: an away device stores it in `RemoteMirrorState`, shows a
small `Update` mark and a tooltip reason in the sidebar row, and takes no other
action on it. A panel that the next check skips, because its agent exited or it
restarts, loses its wait, so the mark does not stay. In a narrow sidebar the
state text of the row goes away before the mark. `IdleTooShort` shows for at most about two minutes before the
restart.

### 15. Home folder listing for away devices

An away device with the **Full access** role can list one level of subfolders
under a home node's home folder through `FolderListRequest` (field `60`) and
`FolderListReply` (field `61`), gated by the `folder-list-v1` capability
(`SYNC-88`, `SYNC-89`). The hub relays requests in RAM only from connected
**Full access** away devices to connected nodes that advertise `folder-list-v1`,
refuses **View & approve** devices with `RoleDenied`, and enforces one in-flight
request per device, a rate limit, and a timeout to `Unavailable`. The home node
runs each listing on a worker thread off the UI thread and off the publisher
loop with a time limit, confines canonicalized paths and symbolic links to the
Horizon user's home folder, returns sorted directory names only (up to 500
entries with `.git` detection and opt-in hidden folders), and includes up to 12
deduplicated existing `recent` project folders inside the home folder on the
first empty-path request.

### 16. Prompt detail for waiting agents

An unseen failure and a blocked turn can both show **Needs you**. Only a
blocked turn can ask for input. A watched SSH session reports its own wait.
For a wait from a terminal title, the home still requires the screen check.
A blocked turn can lack a cause, a tool call ID and prompt detail.

On failure, the home withdraws the prompt ID and detail together, even
during the two-second limit on detail changes. The local reply bar closes.
The catalog includes prompt availability in its change check because the
two states can have the same time and attention mark.
The home also hides the update hint about an answer when the wait ends.
This does not change the restart decision.

When a local agent panel waits in `Attention::NeedsYou` with an active prompt,
the home reads an in-memory `PromptDetail` (`detail`, `tool`, `harmless`) from
its `.jsonl` transcript on `AttentionWorker`. It writes no new file to disk.
The home tracks pending tool calls by ID across parallel calls
(`tool_use`/`tool_result`, `toolCall`/`toolResult`, and Codex `call_id`). It
removes each call only on its own result and clears all pending calls at turn
end. When more than one call is pending, the home sets `prompt_harmless` to
`false` and publishes the first non-harmless call (or the first call when all
are harmless). When the work ledger names one blocked tool call ID, the home
selects that pending call and publishes nothing if it is absent. For a
transcript line over 64 KiB, the home inspects the first 4 KiB to complete a
matching result ID. If an oversized line is a tool call or has no result ID in
that prefix, the home clears pending calls and marks the state unknown. In the
unknown state, or before a scan reaches the end of the transcript, the home
publishes nothing until the next tool call or turn boundary.

The home classifies `harmless` against the raw untruncated tool call before
sanitization. It uses a fixed allow-list of read-only tools and single read,
test, or build shell commands. It rejects chaining, pipes, subshells, control
characters, non-space whitespace, redirection, environment-variable prefixes,
quoting, backslash escapes, expansion, comments, and globs (`'`, `"`, `\`, `$`,
`*`, `?`, `[`, `{`, `~`, `#`, `!`, `(`, `)`) so whitespace tokens are the real
arguments. After the command name (and subcommand, where present), a flag is
accepted only when it is in the fixed list of its command; each other flag,
unknown attached value, cluster with a disallowed letter, flag before a `git`
subcommand, or bare `--` makes the command not harmless. No command accepts a
token that starts with `@`, and `npm`, `pnpm`, `yarn`, and `make` accept no
extra arguments. For `cargo`, `go`, `dotnet`, and `pytest`, each positional and
flag value uses `[A-Za-z0-9._/-]` with no leading `/` or `..` segment (`,` only
in `--features`). A build or test tool still reads its own configuration files
and code from the repository, such as `.rsp`, `conftest.py`, `pytest.ini`, or
`Cargo.toml`. The `prompt_harmless` flag does not cover repository contents.
Questions and all other actions are `false`. An unknown flag only costs the
quick button: the person answers on the answer page.

`PanelSummary` carries `prompt_detail` (field `32`), `prompt_tool` (field `33`),
and `prompt_harmless` (field `34`). Both the publisher and protocol validation
clear all three fields when `active_prompt_id` is empty, and otherwise sanitize
`prompt_detail` (ANSI and control characters removed, at most `12` lines, `512`
characters, and `512` UTF-8 bytes) and `prompt_tool` (one line of at most `40`
characters).

For a Claude Code `AskUserQuestion` call with one single-select question and 2
to 9 options that all have non-empty labels, the home flattens the question text
to one line and appends one line per option (`1. label` through `N. label`) in
tool input order. Each option label is flattened to one line and capped at `60`
characters with `…`, and never cuts the `N. ` prefix. If the full question and
all options exceed `512` UTF-8 bytes, or if the call has more than one question,
sets `multiSelect`, has fewer than 2 or more than 9 options, or has an empty
option label, the home sends only the flattened question text with no option
lines. The home never sends a partial menu. Each question text and option label
is flattened to one line, so numbered menu lines come only from the `options`
array and cannot be forged by question text or labels. For Codex
`request_user_input`, the home sends only flattened question text. Every
question keeps `prompt_harmless` set to `false`. The home assumes that Claude
Code lists options in tool input order before its free-text items, so an away
device can send the digit `N` to select option `N`.

The home publishes prompt start and prompt end at once, throttles
detail-only updates on an active prompt to at most once every 2 seconds per
panel, and does not redact secrets in command or question text. `prompt_harmless`
is a home-side display classification only and is never trusted from the wire
for authorization or execution. Older peers ignore fields `32` to `34`, and an
older peer or separate hub that enforces the previous 4-line cap truncates a
question with more than 3 options to 4 lines (`SYNC-86`).

### 17. Away-device local network share

An away device with the **Full access** role can share the local private network
that it is on with the home so agents on the home can reach TCP services on that
network (`SYNC-97`, `SYNC-98`). The hub advertises `network-share-v1` in
`Welcome.capabilities`, and a sharing away device advertises `network-share-v1`
in `Hello.capabilities`.

The bundled `horizon-sync` skill directs an agent to discover a shared network
before it probes a LAN. When the person asks about devices or services on their
local network, the agent first runs `horizon home network` and uses the offered
ranges and proxy address from that output. It does not assume that the home or
another SSH computer is on the person's network. When no share is active, the
agent asks the person to switch on **Share this network** in **Home → Local
network** on the away device, keep the app open, and check
`horizon home network` again before it connects. Discovery uses TCP connection
probes through the SOCKS5 proxy in small batches because the proxy has no ICMP
echo or UDP and holds an unanswered stream until the 10-second connect timeout.

The wire contract adds six `SyncEnvelope` entries after field `71`:
`NetworkShareOffer` (field `80`), `NetworkStreamOpen` (field `81`),
`NetworkStreamResult` (field `82`), `NetworkStreamData` (field `83`),
`NetworkStreamWindow` (field `84`), and `NetworkStreamClose` (field `85`).
`NetworkStreamResult` goes from the device to the hub only;
`NetworkStreamOpen` goes from the hub to the device only; data, window, and
close frames go both ways. `NetworkShareOffer` goes from the device to the hub,
with one hub-to-device case: when the hub ends the active share for a reason
the sharing device did not cause (home stop, replacement by another device, hub
stop, or control overflow if the session still lives), the hub sends
`NetworkShareOffer { active: false }` with an empty label and no ranges to the
sharing device after the `NetworkStreamClose` messages of its streams. The hub
does not send `NetworkShareOffer { active: false }` when the device itself sent
`active = false`, when its session closed, or when the device was revoked (its
sessions close).

Scope is checked two times. Protocol validation and the hub accept an active
offer only when it lists 1 to 8 private CIDR ranges inside `10.0.0.0/8`,
`172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`, or `fc00::/7`, with a
prefix of at least `/16` for IPv4 and `/48` for IPv6 (`100.64.0.0/10`, loopback,
link-local IPv6, multicast, and public ranges are refused). The hub opens a
stream to an IP literal only when the address is inside the offered ranges and
forwards DNS names to the sharing device, which resolves names on its network
and acts as the final authority.

Only one away device shares at a time for one home. A new active offer replaces
the earlier share and closes its streams. The hub enforces at most 16 concurrent
streams, at most `32_768` bytes per `NetworkStreamData` frame, a `262_144`-byte
initial credit window in each direction, and a 10-second connect timeout.
Per-stream bounded buffers isolate slow local readers from the hub session loop
and from other streams. The share ends and every stream closes when the device
sends `active = false`, its session closes, the device is revoked, or the home
stops the share.

When `sync.network_proxy_port` is non-zero (default `8789`; `0` disables the
proxy), `SyncHomeService` starts a loopback-only (`127.0.0.1`) SOCKS5 proxy
together with the home hub and stops it when the home stops (`SYNC-98`). If the
port is busy, the home logs a warning and starts without the proxy. The proxy
accepts SOCKS5 with no authentication (`0x00`) and `CONNECT` (`0x01`) for IPv4,
IPv6, and domain names. Domain names go to the sharing away device unchanged so
that device resolves them on its local network. The proxy refuses `BIND` and
`UDP ASSOCIATE` with reply `0x07`, enforces a 10-second handshake timeout, and
caps concurrent connections at 16 (refusing more connections at once). Horizon
does not set `ALL_PROXY` or similar environment variables automatically for
panels; each agent selects the proxy for each command.

When a local client closes its write side (local EOF), the proxy calls
`NetworkStream::shutdown_write` and shuts down only the read half of the local
TCP socket. Buffered outbound bytes still drain to the sharing away device, and
further writes fail with `BrokenPipe`. Because the wire protocol has no
half-close message (`NetworkStreamClose` closes both directions), the hub does
not send `NetworkStreamClose` after the drain finishes while a live handle
still reads; the stream stays open for device-to-home data until the device
closes it, the local side closes fully or drops its last handle, or the share
ends. To prevent a half-closed stream whose remote peer never answers from
holding a slot indefinitely, the proxy closes a locally half-closed stream
after `120 s` without device data (`HALF_CLOSE_IDLE_TIMEOUT`). When the
device-to-home direction ends first, the proxy closes both sides immediately.

Because the loopback listener has no authentication, each local OS user and
each local process of the home computer can use the proxy while a share is
active; on a computer with more than one user, set `sync.network_proxy_port` to
`0` or stop the share (`horizon home network stop`) if that is not acceptable;
a restriction to the home user is a follow-up candidate.

SOCKS5 reply code mapping:

| Condition (`NetworkStreamOpenError` / `NetworkStreamOutcome` / protocol) | SOCKS5 reply |
|---|---|
| `NetworkStreamOutcome::Opened` | `0x00` (Succeeded) |
| `NoActiveShare`, `RefusedScope`, `Outcome(RefusedScope)` | `0x02` (Connection not allowed by ruleset) |
| `Outcome(Unreachable)` | `0x04` (Host unreachable) |
| `Outcome(Timeout)` | `0x06` (TTL expired) |
| `StreamLimit`, `ShareClosed`, `InvalidTarget`, `Outcome(Limit)`, `Outcome(Failed)`, `Outcome(Unspecified)` | `0x01` (General SOCKS server failure) |
| Unsupported command (`BIND`, `UDP ASSOCIATE`, other) | `0x07` (Command not supported) |
| Unsupported address type | `0x08` (Address type not supported) |

`horizon home network` queries the home over the private control socket and
reports whether a share is active, the device label, the network label, the
offered ranges, open streams, bytes in each direction, and the proxy address or
why the proxy is off. `horizon home network stop` stops the active share from
the home or reports that no share is active.

### 18. Conversation stream for agent panels (`conversation-v1` + `conversation-epoch-v1`)

Protocol version 2 adds capabilities `conversation-v1` and `conversation-epoch-v1`
(`SYNC-119`, `SYNC-120`, `SYNC-121`) and six `SyncEnvelope` variants (fields `90` to `95`):
`ConversationSubscribe`, `ConversationUnsubscribe`, `ConversationResync`, `ConversationFull`,
`ConversationDelta`, and `ConversationFallback`. Subscribe, resync, full, delta,
and fallback carry an optional proto3 `uint64 stream_epoch` field that identifies
each revision chain (non-zero on `ConversationFull` and `ConversationDelta` and
matched across multi-chunk headers). Because an older hub built with `conversation-v1`
only decodes and re-encodes frames without `stream_epoch`, a hub without the
`conversation-epoch-v1` token gives the terminal mirror: both the home workstation
and the away device activate conversation streaming only when `conversation_usable_on_connection`
sees local enablement plus both `conversation-v1` and `conversation-epoch-v1` in
`Welcome.capabilities`, and emit zero conversation frames otherwise. The protocol crate depends on `horizon-conversation` so every document bound
comes from `DocumentLimits`, `is_allowed_link_target`, and
`is_valid_embed_path_syntax` in one place without copied literals.

**A change of the setting makes a new connection.** A connection declares its
conversation capabilities one time, in `Hello`. The value of
`features.conversation_view` is thus a part of
`Config::sync_runtime_fingerprint`, together with the sync settings. When the
person changes the setting, an away device connects again, and a desktop in Home
mode starts its home again one time. Without this rule, the open connection kept
the old value until the next start of Horizon. The device then read each
conversation from the mirrored terminal: no picture loaded, and only the rows
that the mirror holds were available. Other settings outside the sync section
keep the connection. The limit: `horizon home run` reads the setting only when
it starts. The tests
`a_change_of_the_conversation_setting_connects_again_with_the_new_support` and
`a_change_of_the_conversation_setting_starts_the_home_again_one_time` use a real
hub. The first test also checks that an unrelated setting makes no new
connection.

**Divider mark (`SYNC-163`).** An older peer rejects an unknown block kind.
To keep the row readable on that peer, the home sends a divider as an agent
block and sets the proto3 flag `ConversationBlock.divider` (field `6`).
The protocol version and the capabilities stay the same.

- The only payload is one paragraph with one italic inline without a link.
  The nonblank label fits `DocumentLimits::MAX_STATUS_BYTES` and contains
  no control character or line or paragraph separator. The same check applies
  to a full document, a delta and an older page. An ordinary inline has a
  larger byte limit, so its limit alone cannot protect the divider model.
- A receiver that reads the flag restores `BlockBody::Divider` with the same
  ID and label before it gives the document to the view. The home still
  controls paging with `has_more_above`.
- An older client ignores the flag. An older home or a hub that decodes and
  re-encodes the block without field `6` sends no flag. In both cases the
  client shows the italic paragraph. The text and the style alone cannot
  identify a divider because an agent can write the same words.

**Pending text (`SYNC-166`).** Only the last chunk of
`ConversationFull` carries `queued_previews` (field `15`). Every
`ConversationDelta` replaces that list (field `14`). Empty or absent
clears it. A subscriber keeps the order and equal entries even if no block
changes. These lines belong to the live tail. Older pages carry no queue.
A peer that predates the fields ignores them. A hub that decodes and
re-encodes an older schema drops them. All three ends need the new fields
for a remote queue to appear. The protocol version and capabilities stay
the same. An empty list gives no evidence that a command ran.

A subscriber keeps the last reply across a connection change. A held
queue is different. Mark that tail as needing a refresh and subscribe
with a zero epoch and revision. A home without `conversation-resume-v1`
can send no frames for a resume at the same revision. With a queue, wait
for a complete current reply before showing the previews again. Other
tails keep the normal delta resume path.

**Prompt suggestion (`SYNC-171`).** Only the final chunk of `ConversationFull`
carries `prompt_suggestion` (field `16`). Each `ConversationDelta` carries
`prompt_suggestion` (field `15`) as a complete replacement, where an empty
string clears the suggestion. The home sends a sanitized suggestion only while
the agent is live, on the primary screen, has a conversation form, and waits
for input (`CONV-148`). A change or clear of `prompt_suggestion` alone advances
the published revision in the same `stream_epoch` and emits a `ConversationDelta`
so subscribed away devices update without waiting for a block change. Receive
and encode validation reject non-empty values on non-final full chunks, values
above `MAX_PROMPT_SUGGESTION_BYTES` (`1024` bytes), whitespace-only non-empty
strings, C0/DEL/C1 control characters, and deceptive display characters
(`is_deceptive_display_char`). A fallback clears the suggestion on the away
receiver, and offline cached pages withhold it. The protocol version and
capabilities do not change: an older peer that predates fields `16` and `15`
ignores them on receive and decodes to an empty string (`None`) from an older
home; an older hub that re-encodes the older schema drops them.

`ConversationFull` carries `agent_sent_files` (field `11`) on its final chunk,
and `ConversationDelta` carries an optional `ConversationAgentSentFiles`
submessage (field `10`) only when the list changed from `base_revision` (empty
`files` inside a present submessage clears the list; an absent field leaves the
receiver's list unchanged). On the away device, `agent_sent_files` are home
filesystem paths treated as untrusted display data and identifiers only and are
never opened as local files. Single conversation frames are capped at `524_288`
encoded bytes (`MAX_CONVERSATION_MESSAGE_BYTES`). A home splits a full document
into at most `16` ordered `ConversationFull` chunks of `32 KiB` or, for a larger
document, at least one sixteenth of it
([decision 35](#35-small-chunks-and-a-document-that-goes-to-its-end-sync-188)).
Oversized deltas fall back to a chunked full document.

The hub advertises both `conversation-v1` and `conversation-epoch-v1` in
`Welcome.capabilities` and relays messages in RAM only with zero SQLite writes.
Both **Full access** and **View & approve** away devices that declare both
`conversation-v1` and `conversation-epoch-v1` can subscribe to published panels,
with up to `64` subscriptions and `128` control frames per `10` s enforced per
authenticated device across all of its sessions (released on unsubscribe, catalog
prune, session close, and immediate revocation). The hub assigns each away
session's `subscriber_id` when forwarding to a home node that declares both
`conversation-v1` and `conversation-epoch-v1`, clears `subscriber_id` before
delivery to the away session, stores and replays `(stream_epoch, last_revision)`
per subscription (never comparing revisions across epochs), enforces direction
with fatal `policy_violation`, defers and retries node control frames if the
home control queue is full, and never forwards conversation messages to a home
node without both tokens (returning `ConversationFallback::Unavailable` instead).
The hub also declares `conversation-resume-v1` (`SYNC-184`). It keeps no document,
only the cursor of each away session. Each connection of an away device is a new
subscriber for the home, and the home addresses the answer to it. Thus a resume
needs no copy at the hub.
Each away session keeps per-panel outbound state (`8` deltas per panel, `512` data
frames, `8 MiB`, and `128` tracked panels per session): terminal
`ConversationFallback` states (including `PanelClosed`) replace prior panel
state and are never evicted, newer full documents replace older fulls and
deltas, a delta without room is joined with the last waiting delta of its panel
([decision 38](#38-changes-that-wait-are-joined-sync-192)), a change that cannot
be joined drops only the data of its own panel and sends one `ConversationResync`
(`stream_epoch = 0, last_revision = 0`) to the home as soon as there is room, and
round-robin draining keeps one noisy panel from starving or evicting another
panel. The hub sends `ConversationUnsubscribe` on disconnect or immediate
revocation.

On the home workstation (shared by the desktop application and headless
`horizon home`), when `features.conversation_view` is enabled, `SyncPublisher`
advertises both `conversation-v1` and `conversation-epoch-v1` in
`Hello.capabilities` and runs `ConversationPublisher` off the UI thread with one
lazily started `ConversationWorker`, sending conversation frames only when
`Welcome.capabilities` carries both tokens. Each panel revision chain gets a
random non-zero 64-bit `stream_epoch` chosen on home start or restart, source
reset, terminal or agent restart, a restart of the block line numbers (clear of
the scrollback, terminal reset, or a reflow that does not keep the coordinates),
and panel ID reuse. Subscribing away devices
share one panel source while keeping independent per-subscriber send state
(`last_sent_revision`, a resume history of `16` documents matched only within the
active `stream_epoch`, and a `10` updates per second rate limit on every send
path including resync replies where the newest state wins). A large change goes
in parts, which count as one update (`SYNC-203`). The source builds
for subscribed panels even when hidden on the home screen, when the home uses
Terminal view, or when running headless. It stops when no subscriber remains.
The home then holds the published revisions for a limited time, as described next.

**The last reader leaves and comes back (`SYNC-121`, `SYNC-156`,
`SYNC-184`).** A connection can stop for some seconds and come back. More
frequently, the screen of an away device was off for some minutes, and the
person comes back to read an answer. Without held state, the home starts a new
stream epoch and sends the complete document again, even when nothing changed.
The person also loses the older pages.

The rule: when the last subscriber of a panel leaves, the publisher holds the
state of the panel for 30 minutes (`RESUME_LIMIT`). A held panel has no worker,
so its cost is only memory, and the memory has its own limit. The time can thus
cover a usual pause. The held state has the stream epoch, the published
revisions and the row tracker. The tracker gives the same block lines to the
same rows. The worker, the history source, all subscriber state and all rights
to files and pictures go away. A subscriber that comes back names its epoch and
revision (its cursor). The answer is:

| Cursor | Answer |
|---|---|
| The last revision, and no change in the terminal | A delta with no blocks |
| A revision in the held history | A delta with only the changed blocks |
| A part of a large change in the held history (`SYNC-203`) | The parts after it, or a delta from that part to the newest document |
| A revision that left the history | A full document in the same epoch, with a higher revision |
| Zero, or another epoch | A full document in the held epoch. The history stays for a second subscriber. |
| Above the last published revision | A new epoch and a full document |

- **The source wins.** Held state is only a base for a comparison. The publisher
  sends no document before a new build of the live terminal. Another terminal,
  another agent, cleared scrollback, a tracker that lost its position or a new
  home session starts a new epoch and gives a full document. An alternate screen,
  an ended agent or an open approval at the return gives a fallback, and the next
  document has a new epoch.
- **The held rows must be the rows of the terminal.** The tracker finds its
  place again with one row, by address and hash. That is sufficient while
  snapshots follow each other in less than a second. During a pause, the
  terminal can write its complete row storage again, and then another blank row
  can have the same address and hash. At the return, the publisher therefore
  compares each cached row that the next snapshot uses with the terminal
  (`matches_terminal`). One lock hold reads no more rows than one snapshot. A
  difference starts a new epoch and gives a full document. The publisher does
  not compare when the terminal had no output. The amount of output during the
  pause causes this risk, not the time.
- **A delta always names a base that the subscriber has.** The base is the cursor
  of that subscriber, and the publisher must find it in its own history in the
  same epoch. Two subscribers with different cursors get different deltas.
- **No change is a delta with the next revision.** A delta must have a higher
  revision than its base. The publisher commits the same document one time more
  and sends a delta with no blocks. A new confirmation message was the other
  option. An older hub does not relay an unknown message, and the home cannot see
  what the away device behind the hub can read. Each receiver already accepts a
  delta with no blocks. The cost is one revision number and one history entry.
  The same rule gives an answer to a subscriber that comes back before the home
  sees the end of its earlier session. The limit of `10` updates per second also
  applies here, so repeated subscribes cannot push the history out.
- **Limits.** All held panels together use at most 16 MiB (`MAX_HELD_BYTES`),
  and the oldest panel goes first. One panel uses at most 4 MiB
  (`MAX_HELD_PANEL_BYTES`): its oldest changes go first. The last change
  stays, also when it alone is larger than 4 MiB. Only the limit for all panels
  removes it. The size is an estimate of the documents and the cached rows. An
  expired panel goes away at the next publisher step, at most about 1 second
  later. A panel that closes, a new hub session and the end of the home session
  release the held state immediately.
- **What still gives a full document.** The publisher holds no panel that ended
  on a fallback or that sent older pages with files or pictures. More output
  during the pause than one snapshot reads (`conversation_lock_row_budget`, 833
  rows at 120 columns and 500 rows at 200 columns) also starts a new epoch,
  because the block lines are then unknown. More than `16` new changes while
  the earlier session is still connected push the cursor out of the history.

**A panel leaves the screen of an away device and comes back (`SYNC-197`).** An
away device subscribes only to the panels on its screen. When the person moves
the canvas and a panel leaves the screen, its subscription ends. Without held
state on the away device, the return starts with nothing: the terminal shows
until the complete document arrives, and each older page needs one more round
trip.

The rule: the away device holds the state of a panel that leaves the screen, in
`HeldConversations`
(`crates/horizon-core/src/sync/subscriber/conversation/held.rs`). A held panel
has no subscription, so the hub and the home send nothing for it. At the return,
the panel shows the held text at once, and the subscription names the held
cursor. The home answers as in the table above. The rule needs no new message.

- **Old text is unconfirmed.** Until the home answers, the state has the same mark
  as a document after a gap (`needs_resync`). The queued previews stay hidden,
  and queued questions do not open. The person can read the text. A held panel
  gives no snapshot to a reader.
- **The answer is a new baseline.** The first answer contains all that happened
  while the panel was off the screen. A delta then gets a new `full_generation`,
  as a full document does. Thus automatic save (`SYNC-159`) does not save a file
  that arrived in that time.
- **Old text after a change of session is worse than a slow return.** The held
  state goes away when the connection ends or a new one starts. This includes a
  revoked device, a changed role and another home store. It also goes away when
  the board does not list the panel as live, or when its home is offline.
- **Limits.** A panel stays 30 minutes at most, the same time as on the home. All
  held panels together use at most 16 MiB, and at most 64 panels are held. The
  oldest panel goes first. A panel that alone is larger than 16 MiB is not held.
- **What still starts again.** A return after a reconnect gets a full document. In
  the first frame after the return, the panel shows its terminal, because the
  subscriptions follow the panels that the frame before it drew.

**Capability `conversation-resume-v1` (`SYNC-184`).** It promises that a
`ConversationSubscribe` with a cursor always gets an answer: a delta, a full
document or a fallback. A home declares it in `Hello` together with the other
conversation capabilities, and the hub declares it in `Welcome`. An away device
declares nothing. An older home sends nothing when the cursor is current. For a
connected home without the capability, the hub therefore sets the cursor to zero,
and the home answers with a full document as before. For an offline home the hub
keeps the cursor and replays it when the home comes back. A home starts new
stream epochs with each hub session, so it answers this cursor with a full
document, also without the capability. The messages and `PROTOCOL_VERSION` do
not change.

Before a home workstation publishes its first board catalog,
`handle_conversation_subscribe` holds each valid `ConversationSubscribe` in
`DeferredSubscribes`. `DeferredSubscribes` ignores a wrong `node_id` or zero
`subscriber_id` and replaces a duplicate `(subscriber_id, panel_id)` entry with
no count change. It limits held entries to
`MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER` (`64`) per subscriber and
`MAX_DEFERRED_TOTAL` (`4_096`) in total, and returns
`ConversationFallback::Unavailable` (`stream_epoch = 0`) above either limit.
`ConversationUnsubscribe` removes a held entry (also when the hub unsubscribes a
disconnected or revoked device), and `ConversationPublisher::reset` clears the
buffer. When the first catalog arrives, `flush_deferred_subscribes` drains held
entries in `(subscriber_id, panel_id)` order through `handle_subscribe`. Live
agent panels then activate, and each panel that is still absent returns
`ConversationFallback::PanelClosed`.

On an away device, `RemoteConversationState` subscribes only when local
conversation sync is enabled and `Welcome.capabilities` carries both
`conversation-v1` and `conversation-epoch-v1` (a hub without
`conversation-epoch-v1` gives the terminal mirror with zero conversation frames
and zero retries), reassembles chunked full documents where chunk `0` always
clears any prior incomplete assembly and starts a new assembly regardless of
epoch or revision, applies the stale-document rule when an assembled full
completes (accepting a valid full of any new `stream_epoch` unconditionally and
dropping stale or duplicate fulls of the same epoch without a reply), clears
partial assembly state on reassembly errors before requesting resync and on
disconnect, reconnect, fallback, or unsubscribe, drops stale deltas of the same
epoch without a reply, applies deltas in ascending block-ID order only when both
`stream_epoch` and `base_revision` match, requests `ConversationResync` once per
gap with bounded exponential backoff (`1 s` to `30 s`, max `5` attempts), and
records typed fallbacks. When all attempts of a gap had no answer and the wait
of the last one ended, the next gap starts again with the first attempt. A new
gap shows that the home still sends changes, and without this rule the panel
kept its old text until the next connection. The five attempts of a round and
their waits need 31 seconds, so a panel sends at most five requests in that time.
Without a new gap the device stays silent. Check
`sync_a_later_gap_asks_again_after_unanswered_resyncs`.

An agent that asks for permission needs a different notice from an agent
that starts (`SYNC-165`). The `conversation-v1` encoders refuse a document
with an active `permission_prompt`. The home sends `ConversationFallback`
with reason `Unavailable` and `approval_open = true` (field `6`). The flag
explains why the away device shows the terminal mirror. It carries no
prompt data and grants no access. The protocol refuses a true flag with
any other reason.

The reader can use a read-only prompt for a complete open question.
The home sends the same fallback with the flag clear for that form.
It still withholds the prompt and refuses composer submissions. A
receiver cannot tell this case from other unavailable documents.

An older peer can reject a new reason, so the home keeps the existing
reason and adds a Boolean field. An older client ignores it. An older
home omits it and an older hub can drop it. In both cases the away
desktop reads `false` and directs the person to check the terminal. The publisher compares
the reason and each flag for each subscriber so a change of a flag alone causes one
update. When the prompt closes, the home resumes with a `ConversationFull`
in the same `stream_epoch`.

A new agent that is ready for its first message has no conversation, but an
away desktop must not show its terminal (`SYNC-246`, `CONV-343`). The home
sends reason `NoConversationForm` with `start_page = true` (field `7`). A new
reason or an empty `ConversationFull` is not safe for an older peer: it can
reject the reason, and it shows an empty panel for the document. The flag
keeps the terminal mirror there. The receiver holds an empty document without
a stream epoch, so it sends no resume position and gets the first turn as a
full document. The flag gives no access, and the input rules do not change.

Composer submissions planned by
`horizon_conversation::composer::plan_submit_bytes` travel over existing
`ClientInputPayload::RawBytes` with `PROMPT_SUBMIT_ENTER_DELAY` preserved. On
the home side, while a permission prompt is open on an agent panel,
`evaluate_panel_input` checks inbound away composer submissions via
`validate_remote_raw_bytes` (`RemoteTerminalInputKind::ComposerSubmit`) and
refuses bracketed pastes (`ESC[200~`), continuation chunks of refused or
in-flight pastes, their paired follow-up Enter (`\r`) from the same
`(panel_id, device_id)` within `PASTE_ENTER_GRACE` (`1 s`, because `RawBytes`
carries no wire pairing marker; after `PASTE_ENTER_GRACE` expires a later Enter
is treated as a normal bare Enter), and `PromptDecision::ReplyText` (refused by
the total rule for `PermissionOpen`), returning `InputOutcome::Refused` with
zero PTY bytes. All other raw input (option digits, bare Enter not paired with
a refused or in-flight paste, Escape, arrow keys, and typed characters in the
terminal mirror) still reaches the panel. One key is different: the home
refuses one time an Enter that comes directly after one character without a
name (`SYNC-172`). A hook-based `PromptAction::Approve` or
`PromptAction::Reject` gets its key from the live screen, as described below.

**Keys of Deny and Allow with a permission hook (`SYNC-28`).** The home used
to write `n` and Enter for **Deny**. Claude Code ignores `n`, and Enter then
takes the marked row, **Yes**. A refused command thus ran. A hook can also
arrive late. The buttons then stay after the person answered in the terminal,
and a key goes to the input field or to a question.

Decision: the home reads the live terminal when it gets the decision.
`panel/conversation/permission_decision.rs` has the rules, and the row below a
local panel and the away devices use the same function.

- Without an open permission prompt, the home sends no key and gives the
  reason.
- **Deny** is Escape for each prompt. No Enter follows. Escape does not depend
  on the marked row.
- **Allow** is the digit of the one option that permits only this request. For
  a plan of Claude Code, it is the option that keeps the approval of each edit,
  not the option that starts auto mode.
- If the prompt does not have exactly one such option, the home sends no key
  for **Allow**. The person chooses in the terminal. An example is the form of
  agy in which the first row is a text field.
- The home sends no key for **Allow** when the prompt is for a tool of an MCP
  server or for a web search in Claude Code (`CONV-323`). The notice does not
  show the name of the tool and all its arguments, so the person does not see
  what they allow. The person chooses in the terminal or on the card of the home.
- The options of a Claude Code prompt can have no numbers (`CONV-182`). The
  home then sends no key for **Allow**, and **Deny** is Escape as usual. Only
  arrow keys and Enter answer such a prompt with **Yes**. Between the move and
  Enter, the agent can draw the prompt again and mark a different row. One key
  cannot do this, so `SYNC-28` keeps one key without Enter.
- Claude Code, Codex and agy have the buttons. The other agents do not have
  them, because their forms are not measured. The person answers in the
  terminal. The hooks of agy do not report a permission today, so its buttons
  do not show. Its rule applies when such a hook exists. A decision from an older away device gets `PromptStale`.

Limits: the agent can close the prompt between the read and the key. The keys
were measured with Claude Code 2.1.355 and 2.1.357 and Codex 0.179.0. For agy 1.6.2 they
come from the keys that its form shows. A screen permission without a hook
keeps its own check (`CONV-130`).

Verification: `permission_allow_takes_the_option_for_one_request` and
`permission_allow_never_takes_an_option_with_a_wider_grant` check the choice.
The first test also reads recorded screens with a plan, a command and a file
that are longer than the panel. The boundary is the prompt without numbers:
**Allow** sends no key and **Deny** sends Escape.
`sync_allow_of_a_tool_of_a_server_leaves_the_choice_to_the_terminal` checks the
same result for a tool of an MCP server and for a web search.
`sync_decision_answers_the_open_permission_prompt`,
`sync_decision_without_an_open_permission_prompt_sends_no_key`,
`sync_allow_without_a_plain_yes_leaves_the_choice_to_the_terminal` and
`sync_decision_for_an_unmeasured_agent_sends_no_key` check an away device.
`local_permission_buttons_answer_the_live_prompt` and
`local_permission_buttons_send_no_key_after_the_prompt_closed` check the local
row. `active_prompt_bytes_never_confirm_the_marked_row_on_a_refusal` checks
which agents have the buttons. For a check with the real programs, do
[`SYNC-UI-12`](../testing/procedures/sync-ui-v2.md) steps 5 and 6.

**Messages and own answers (`SYNC-172`).** An away device decides from a
screen that can be old, and a message and its Enter can be separate inputs.
Before this decision the home accepted each message while a question was open.
The Enter then chose the option under the cursor. The home also accepted a
late Enter of a message after a permission prompt or a question opened.

Decision: the home reads the live terminal before each part of a message and
before its Enter. `panel_input/message_guard.rs` has the rules. A message is a
bracketed paste, text of two or more characters without control characters, or
a reply to a hook prompt.

- While a question is open, the home accepts text only for the own-answer row.
  The number of that row can be in the same write as the paste. It can also
  arrive directly before the text, or the cursor can be on the row. The number
  of a different option before a paste causes a refusal of the full write.
- The home keeps the message open for its Enter for 60 seconds, for each panel
  and device. An input can wait for 30 seconds on its way, so an Enter can
  arrive later than 30 seconds after its text. An earlier limit of 30 seconds
  let such an Enter pass without a look at the terminal. The next other input
  ends this time. The Enter of an ordinary
  message is refused when a question, a permission prompt or an overlay is
  open. The Enter of an own answer is refused when that question closed or the
  cursor is on an option. The screen can show the row late, so for 1 second
  the same question is sufficient.
- On the own-answer row of Claude Code and Codex the cursor is in the text.
  The row of Agy is only a button, so its number must come before the text.
  Without the number, a digit in the text would tick an option.
- A device that does not know the cursor row submits a multi-select question of
  Claude Code as arrows, text without paste marks, Tab and Enter. If the text
  is refused, its Tab and its Enter are refused too. The ticks alone would be
  only half of the answer. After an accepted text, Tab must find the same
  question. The Enter then needs the cursor on the `Submit` row, or on the
  own-answer row for 1 second after the Tab. One letter on an option row can be
  a key, so it passes, but a Tab directly after it is refused with its Enter.
- A reply to a hook prompt can also be the number of an option when the form
  has only one question. The home then writes only this digit, and the result
  comes at once. The digit alone answers the question of Claude Code, the
  question form and the plan form of Codex, and the question of Agy. An Enter
  after it would go to what the agent opens next. When Codex asks two questions
  one after the other, that Enter would choose the first option of the second
  question. White space around the number does not count. On an own-answer row
  that takes text and in the message field, a number is text and keeps its
  Enter. A multi-select question, a form with more tabs and a review need more
  than one key, so the home refuses the reply there. Agy gives the home no
  prompt ID now, so a device answers its question with a key.
- The start of an ordinary message is refused when the input field of the
  agent already has text. The away device cannot see that text. Without this
  rule, the agent read the text and the message as one message. A grey
  suggestion is not text. For 1 second after the Enter of the last message,
  the screen can still show that message, so the home does not apply the rule.
  A device can send one line in more than one input, so its own text in the
  field is permitted until the Enter.
- After a refused text, its Enter is refused too. A slow network can hold the
  Enter back. The home therefore compares the times of the sender also: an
  Enter that the device made less than 1 second after the text belongs to it,
  for up to 60 seconds. Otherwise a late Enter would answer the prompt that
  caused the refusal.
- Shift+Tab from the conversation goes to the agent only in a state where the
  key table of the composer sends it (`composer_keys.rs`). The home reads the
  live terminal for this. In a file prompt, Claude Code reads the key as a yes
  to the file and to all later edits. An away device cannot show that prompt
  in the conversation, so a person would approve a file that they did not see.
  The home refuses the key also while an unknown prompt, a menu or a
  full-screen program is open. Terminal-view input passes, because the person
  sees the prompt there.
- A refusal writes no byte and gives the reason. The text that arrived before
  a refused Enter stays in the terminal, and the reason tells the person to
  look there. A refused Enter ends its message. The next key of the device is
  not a part of that message, so the home does not refuse the key with it.

One character without a name (`SYNC-190`) can be a key or a complete message.
The home cannot see the difference. An older device sends the message `1` as this
digit and an Enter, in two inputs without paste marks. Before this rule, the digit
answered the open question of the agent. The Enter then chose the first option of
the next question, or it approved a command that nobody saw. Two taps of a person
look the same, because a slow link can deliver them together. So the character
always goes to the terminal, as before. The home then decides about the next key of
this device for this panel (`panel_input/message_guard/one_character.rs`):

- When the home accepts a message at the time of the character, an Enter has the
  rules of that message. The home looks at the terminal again. The same is true for
  a character on an own-answer row that takes text.
- The home refuses the Enter one time when a question, a permission prompt or a menu
  was open at the character. The start of the agent and other text in the input
  field have the same result. The reason says that the Enter was not sent and that a
  second press sends it.
- In a question with more than one answer, a digit ticks an option and the Enter is
  a second key. The Enter passes when it submits the ticks of the same question. In
  Agy it does this from each option, in Claude Code only on the `Submit` row. On an
  option of Claude Code the Enter removes the tick, so the home refuses it there.
- Each other key ends the pair, for example Tab or an arrow. The pair also ends
  after 60 seconds. When the home cannot read the screen of the agent, the Enter
  passes as before.
- An older away desktop sends the keys of its Terminal view one by one, without the
  mark of `SYNC-167`. The second key of a line then finds the first one in the input
  field. The home knows for 60 seconds that this text came from the device, so the
  line keeps its Enter.
- The home applies these rules when it writes an input, not when the input arrives.
  An input that waits behind a model change does not end a pair before its write.

Limits: after **Stop**, an agent can put the stopped message back in its
field. Then the next message from an away device is refused until a person
clears the field in the Terminal view. One digit as an own answer from such a
device is the same input as a tick, so the home cannot refuse its Tab. A message
that arrives directly after the number of an option can find the old question on
the screen. It is then refused, and the person can send it again. One character
without a paste mark has no check before its write. A digit without a name can
still answer a question or a permission prompt that the person did not see. It can
also change the ticks of a question with more than one answer, and its Enter submits
them. Only a digit that names its question has a check (`SYNC-190`, decision 30). A
person who presses a character and then Enter as two keys, while a prompt is open,
gets the refusal one time. An older Terminal view without the mark gets it for a
line in a field that already had other text. A pause of more than 60 seconds in a
line has the same result. Escape, arrows, Tab (not Shift+Tab), Enter without a
message and Terminal-view input with the mark (`SYNC-167`) stay direct input. The home cannot see a
prompt that the agent did not paint yet. The waiting Codex notice is not an
open question, so messages continue to pass there. A peer that does not mark
its Terminal-view input gets the refusal of Shift+Tab there too. It can use
the number of the option.

Verification: the tests in `panel_input/message_guard/tests.rs` use the
recorded screens of the three agents. For example,
`sync_ordinary_message_never_reaches_an_open_question` and
`sync_enter_of_an_earlier_message_never_answers_a_new_prompt` show the
refusals. `sync_refused_enter_does_not_refuse_the_next_key` sends a digit, an
arrow or a second Enter directly after a refused Enter, and the key passes.
`sync_own_answer_in_separate_inputs_keeps_its_enter` shows the
normal case. `sync_shift_tab_from_the_conversation_never_approves_an_edit` and
`sync_shift_tab_without_a_prompt_changes_the_mode` show the rule for Shift+Tab.
`sync_multi_select_without_its_own_answer_is_never_submitted`
sends the keys of a released device to an old cursor row: no Enter goes out.
`sync_multi_select_with_its_own_answer_is_submitted` and
`sync_multi_select_of_ticks_alone_is_submitted` show the complete answers.
The tests for one character are in `message_guard/tests/one_character.rs`.
`sync_message_of_one_character_keeps_its_enter` is the normal case.
`sync_enter_behind_a_digit_never_answers_the_next_question` and
`sync_enter_behind_one_character_never_approves_a_command` send an Enter directly
after the character. The home refuses it, and the second Enter passes.
`sync_enter_submits_the_ticks_of_agy` and
`sync_enter_behind_a_tick_of_claude_submits_only_on_the_submit_row` show the ticks.
`sync_line_typed_key_by_key_keeps_its_enter` shows an older Terminal view, and
`sync_held_character_and_its_enter_are_judged_at_their_write` holds the two inputs
behind a model change.
`sync_conversation_permission_prompt_falls_back_and_refuses_only_composer_submit`
sends the two inputs from a device to a home while a permission prompt is open.
`sync_message_never_joins_the_text_of_the_home_field` shows the
refusal for a used field and the send after a person cleared it. In
`message_guard/tests/reply.rs`, one test for each kind of question shows that a
number is one key without an Enter, for example
`sync_reply_with_a_number_is_one_key_in_a_codex_question_form`.
`sync_reply_with_a_number_keeps_its_enter_where_the_agent_reads_text` and
`sync_reply_with_a_number_goes_to_no_other_form` are the limits.
[CONVO-SYNC-10](../testing/procedures/sync-conversation.md) is the procedure.

**Terminal-view input (`SYNC-167`).** The home cannot tell from the bytes
alone whether a bracketed paste comes from the composer or from the
Terminal view of a mirror. Without a mark, it applied the composer
guard to both. A person who pasted the sign-in code of `/login` into the
Terminal view on an away desktop got a refusal, because the agent screen
was `OverlayOpen`. A paste on the home itself was not affected.

Decision: `ClientInput.direct_terminal_input` (field `12`) marks
`raw_bytes` that the person typed or pasted in the Terminal view. The away
desktop sets it on each chunk of such input through
`Terminal::write_terminal_input`. Composer writes and all other callers of
`Terminal::write_input` leave it clear. The home skips the composer guard
for marked raw bytes and writes them as direct terminal input, as it does
for typed characters. A marked paste does not pair a later Enter with a
composer paste, and a marked Enter passes. The one exception is a marked
paste into the detailed transcript view of an agent (`SYNC-220`). The protocol clears the mark on other payloads. The mark
gives no authority: role checks, the outbox lifetime and the other input
checks stay the same. An older client, an older hub or the phone app sends
no mark, so the home keeps the byte classification for their input. An
older home ignores the field. The protocol version and capabilities stay
the same.

Verification: `sync_terminal_view_paste_and_enter_reach_an_agent_overlay_that_refuses_a_composer_paste`
shows that the home refuses an unmarked paste and its Enter on a Claude
`/status` screen and writes a marked paste and its Enter.
`sync_terminal_view_paste_chunks_stay_direct_after_the_first_chunk` covers
a paste in more than one chunk.
`terminal_view_input_marks_every_raw_chunk_direct_and_classified_input_stays_unmarked`
and `sync_terminal_view_paste_and_enter_forward_as_direct_terminal_input`
cover the away desktop. `direct_terminal_input_v2` covers the wire, the
cleared mark on other payloads and older peers.
[CV-147](../testing/procedures/conversation-view.md#67-away-devices) is the
procedure on two desktops.

**The Enter without a mark behind a marked paste (`SYNC-172`).** An away device
can send a text with the mark and then its Enter without the mark, as two inputs.
On a slow link the Enter comes seconds after the text. In that time the agent can
open a permission prompt. The Enter then selected the marked option and approved a
command that no person saw. The Enter of an unmarked message had a check for this
condition, but a marked paste started no message.

Decision: the mark is for one input. It says that a person sees the terminal. An
Enter without it says only that the text before it must go. The home remembers a
marked paste for its panel and device, with the question that was open at that
time. When the next input of this device in this panel is an unmarked Enter less
than 60 seconds later, the home reads the live screen directly before the write.
`panel_input/message_guard/marked_text.rs` has these rules:

- The home refuses the Enter when a permission prompt is open, also a prompt that
  it cannot read or that was open before the text. No text is the answer to a
  permission prompt.
- The home refuses the Enter when a question is open that was not open at the
  text. The same question passes, because the text can be its own answer. The text
  field of Agy hides its question, so it is the same question when one was open at
  the text.
- Claude Code shows `dialog waiting` in its detailed view when a dialog is open
  below it. The home refuses the Enter there.
- The detailed view without these words, and the view of Codex, have the rule of
  `SYNC-220`: the home refuses the Enter there too.
- All other screens pass: no prompt, an overlay, another full-screen program and a
  screen that the home cannot read. A sign-in code goes into an overlay.
- A refused Enter ends the pair and writes no byte. The next Enter is a key.
- Each other input of the device in the panel ends the pair. Input of another
  device or of the home does not end it: it does not make the late Enter an answer.
- An Enter with the mark is a key that a person pressed at the terminal. It passes.

The refusal has the outcome `Refused` and the reasons that a message already gets.
There is no new field and no capability. The check runs on the publisher worker
thread. It reads the screen one time at the start of a marked paste and one time at
its Enter. This rule causes no read for other keys and for panels without an agent.

Limits: the text itself goes to the terminal without a check, so an open prompt can
receive it. The home cannot see a prompt that the agent did not paint yet. A menu
that is only in the scrollback counts as an overlay, and the Enter passes there. A
menu of Claude Code or Codex that the reader does not know counts as a new question,
and the Enter is refused one time. When a person leaves a marked paste unsent and
then sends an Enter without the mark as a key, the home checks it too.

Verification: the tests are in `message_guard/tests/marked_text.rs` and use synthetic
screens of the three agents.
`sync_late_enter_of_marked_text_never_answers_a_permission`,
`sync_late_enter_of_marked_text_never_answers_a_question_that_opened_after_it` and
`sync_late_enter_of_marked_text_stops_at_a_view_above_a_dialog` show the refusals.
`sync_late_enter_of_marked_text_passes_where_it_answers_no_new_prompt` and
`sync_marked_enter_behind_marked_text_answers_the_prompt` show the inputs that pass.
`sync_late_enter_of_marked_text_in_more_than_one_input` sends the paste in parts.
`sync_second_enter_behind_a_refused_one_is_a_key`,
`sync_enter_of_marked_text_is_checked_for_sixty_seconds`,
`sync_other_input_of_the_device_ends_the_pair_of_marked_text_and_enter` and
`sync_two_devices_on_one_panel_keep_their_own_marked_text` are the boundaries.
Step 16 of [CONVO-SYNC-10](../testing/procedures/sync-conversation.md) is the
procedure.

**No text goes into the detailed transcript view (`SYNC-220`).** Codex opens this
view with `Ctrl+T` and Claude Code with `Ctrl+O`. The view covers the input field and
reads only its own keys. An away device sent a message while the view was open at the
home. The home gave `SubmitUnavailable` for the message in one input, so the device
sent the text and the Enter as two inputs. The home wrote both, because it lets a text
pass on a screen without a readable input field. The view dropped them. The result was
`Delivered`, the text was in no place, and the person got no notice.

Decision: the home refuses a text only when the live screen is certainly this view.
`panel/conversation/transcript_view.rs` finds it from the rows that the program draws:

- Codex, the title: the first row of the live screen is `/ T R A N S C R I P T`, and
  slashes fill the row to its last column. On the alternate screen this is sufficient.
- Codex, the cursor: with `--no-alt-screen`, Codex draws the view on the ordinary
  screen. The default presets of Horizon use this option. The title can stay on this
  screen after the view closed, so the title alone is not sufficient there. The program
  must also hide the cursor. Codex hides it before it draws the view, and shows it again
  in its input field. There is one exception: during a search in the view, the cursor
  is behind the search text. This is the fourth row from the bottom, and it starts at
  the edge of the screen. The input field can also start in this row, but it has a mark
  or spaces at the edge.
- Claude Code: the row directly below the last horizontal line starts with
  `Showing detailed`, also after `working` or `dialog waiting`. No other text is below
  that row.

The words of the footer of Codex are not in the rule. An earlier form of the rule
compared them, and it did not know two footers. While the person goes through the prompts
in a wide panel, the last row starts with `Browsing transcript`. The text then passed,
and its Enter took the conversation back to an earlier prompt. After a copy in the view,
a notice takes the place of the footer, and the text passed there too. A list of words lets the
text pass on each footer that it does not have, and the user then loses a part of the
conversation. A cursor that is hidden for another reason is rare, and it costs only a
refused text. An input field that the home can read is also not in the rule. The view
shows the earlier prompts with the same mark as the input field, so the home could read
a prompt as the field.

An unreadable input field or the alternate screen alone is not a reason. A sign-in
screen, an editor and an agent that always uses the alternate screen must get their
text. The words in a reply, in a file or in the scrollback are not at these places.
`message_guard/detailed_view.rs` and `message_guard/marked_text.rs` have these rules:

- The home refuses the start of a text, all its other parts and its Enter. It writes
  no byte. The outcome is `Refused`, so the device gives the text back to the person.
  `detail` says that nothing was typed and that the person must close the view.
- The rule is also for a paste with the mark of `SYNC-167`, because the view loses it
  in the same way. A device sends a long text with this mark.
- The Enter of a refused text stays out also when the view closed before it came. The
  pair of the two is the pair of each refused text: 1 second, on the clock of the home
  or of the device. After a marked paste, another key ends the pair.
- When the text went out before the view opened, an Enter without the mark is refused.
  `detail` then says that the person must check the input field. The other parts of an
  open paste pass, because without its end mark the agent reads the next keys as text.
- One character passes, because it can be a key of the view. The home refuses the
  unmarked Enter behind it one time.
- Each other key and each other marked input passes. A person must be able to scroll
  and to close the view. The next decision has the one exception.

The other paths keep their results. A message with `submit` gets `SubmitUnavailable`,
and a device of each version then sends two inputs, which the home refuses with the
reason. An own answer, a `ReplyText`, a digit with a name and a decision have their
own checks. A reason of those checks comes before the reason of this rule.

A reply to a question in plain text (`SYNC-239`) goes only into an input field that the
home can read. While the view is open, the home reads no input field, also when the
text of the view has a message box in it. So it types nothing, and the
result is `PromptStale`, or `SubmitUnavailable` when the rows above such a box still
show the question. When the view opens after the text, no Enter goes out, and
the result is `NotSubmitted`.

The home reads the exact rows of the live screen for Codex, and for Claude Code when the
alternate screen is open. The scrollback is not in these rows. When the view closes on
the ordinary screen, Codex clears the screen and draws its input field again, so a text
passes. If the title stays in the first row after the view closed, the cursor decides:

| Below the old title | Cursor shown | Cursor hidden |
| --- | --- | --- |
| Input field, agent ready or at work | The text and its Enter pass. | `Refused`, "nothing was typed; close the view". |
| Permission menu | `Refused`, "choose a permission option above or press Esc to cancel". | The same reason. |
| Question form | `Refused`, "this question card does not accept typed text". | The same reason. |
| Shell or notice after Codex ended | The text and its Enter pass. | `Refused`, "nothing was typed; close the view". |

A paste with the mark of `SYNC-167` has no reason of a menu. It passes with a cursor and
gets the reason of the view without one. Keys pass in each case. The refusal has no
timer: it ends when Codex shows the cursor or when the title leaves the first row. Codex
shows the cursor in its input field also while it works. `SYNC-221` has the exception for
`Escape` and `Ctrl+C`. The read is one more short lock of the terminal, on a worker thread, with the
limit of cells of the conversation reader. There is no new field and no capability.

Limits:

- Codex in a panel of less than 22 columns cuts its title. The home does not know the
  view there, and the text passes as before.
- When the width of the panel changes, the title does not fill the first row until Codex
  draws the view at the new size. A text that comes in this time passes as before, for a
  smaller and for a larger width. The time depends on Codex and on the load of the home,
  so there is no upper limit. In one live run with 50 changes of the width, 17 of 1500
  pastes passed, at most one for each change. They came 1 to 102 ms before Codex had the
  new size. In the same run, 0 of 1320 pastes passed with Claude Code.
- When another version of Codex shows the cursor in another row of the view, the text
  passes as before on the ordinary screen.
- When Codex stops while its view is open and does not show the cursor again, the home
  refuses a text until the title is gone. Keys pass, with the exception of `SYNC-221`.
- Claude Code cuts its row in a narrow panel. When less than `Showing detailed` is
  left and no dialog waits, the text passes as before.
- Other full-screen views of these agents, for example the diff view of Codex, are not
  in this rule.
- The home does not know the view when its screen has hidden or ambiguous characters.
- The home refuses a paste into the search field of the view. Typed characters pass.
- An Enter that comes more than 1 second after a refused text, on both clocks, is a
  key.

Verification: `message_guard/tests/transcript_view.rs` uses a terminal with synthetic
screens of the two agents. `sync_view_gets_no_text_and_no_enter`,
`sync_enter_of_a_refused_text_stays_out_after_the_view_closed`,
`sync_view_gets_no_part_of_a_text_in_more_than_one_input` and
`sync_enter_stays_out_when_the_view_opened_after_the_text` show the refusals, and that
the same text goes out after the view closed. `sync_keys_always_reach_the_view`,
`sync_text_passes_on_a_screen_that_is_not_the_view` and
`sync_two_devices_do_not_share_a_refusal_in_the_view` are the boundaries.
`sync_view_of_codex_on_the_ordinary_screen_follows_the_size_of_the_panel` shows the
view at 32 to 200 columns.
`sync_text_passes_after_the_view_of_codex_closed_on_the_ordinary_screen` shows a clear
screen, a view that is only in the scrollback, and a title that stays above the input
field or above a shell.
`sync_old_title_of_codex_holds_a_text_back_only_without_a_cursor` and
`sync_menu_below_an_old_title_of_codex_keeps_its_own_reason` show the table for an old
title. `sync_box_in_the_view_is_not_the_input_field` shows a message box
in the text of the view. `sync_view_gets_no_own_answer` and `sync_submitted_message_in_the_view_goes_back_untyped`
show the other paths. The tests in `panel/conversation/transcript_view.rs` cover the
rows of Codex at different widths with known and unknown footers, and the cursor in each
row. Step 17 of
[CONVO-SYNC-10](../testing/procedures/sync-conversation.md) is the procedure.

**No Stop goes into the detailed transcript view (`SYNC-221`).** Stop from an away
device is the byte of `Escape`, or `Ctrl+C` for some agents and states. The view reads
these keys as its own. In Codex, `Escape` only starts and stops the choice of an earlier
prompt. In five of five live tries, the agent worked on after each Stop. In Claude Code,
the first Stop only closed the view. The home gave `Delivered` for each of them, so the
person saw no reason. The phone also clears the input field after a Stop that the home
wrote, and in Claude Code this removed a draft while the agent worked on.

Decision: while the live screen is the view, the home refuses an `Escape` and a `Ctrl+C`
without the mark of `SYNC-167`. It writes no byte. The outcome is `Refused`, and `detail`
says that the agent was not stopped and that the person must close the view and stop
again. A device that gets this result does not clear the input field.
`message_guard/detailed_view.rs` has the rule. The check for a context that the agent
clears comes first and keeps its reason.

A Stop has no name in the protocol, so the home cannot tell it from the same key of a
person. These limits keep the keys of a person usable:

- When the published attention of the panel is `Idle`, `Done` or `Exited`, the agent has
  no work to stop, and the key goes to the view. In each other state the home refuses the key,
  because a lost Stop costs more than a key that did not go.
- A key with the mark of `SYNC-167`, from the Terminal view of an away desktop, always
  goes to the view.
- `q`, `Ctrl+T` and `Ctrl+O` pass in each state, so a person on a phone can still close
  the view.

The home does not close the view itself. In Codex an `Enter` or a wrong key in the choice
of an earlier prompt can take the conversation back. A new field for Stop was not used,
because the devices that are in use now would not send it.

Limits:

- The published attention can be older than the screen. When an agent starts to work
  while the view is open, a Stop in this short time goes to the view as before.
- When Codex stops while its view is open and its title stays without a cursor, the home
  also refuses a Stop until the published attention changes or the title is gone.
- The limits of `SYNC-220` for the view itself, for example a very narrow panel, are also
  limits of this rule.

Verification: `sync_stop_stays_out_of_the_view` shows the refusal for both agents, for
each state with possible work and for each form of the key, and that the same key goes
out after the view closed. `sync_person_can_close_the_view_while_the_agent_works`,
`sync_keys_always_reach_the_view` and `sync_stop_passes_on_a_screen_that_is_not_the_view`
are the boundaries. Step 18 of
[CONVO-SYNC-10](../testing/procedures/sync-conversation.md) is the procedure.

#### Decisions on a live screen (`SYNC-28`, `CONV-130`)

A waiting terminal title sets **Needs you**. Without hooks, the home
publishes no prompt ID until its own reader recognizes the one-time
confirmation and final refusal in the current command or edit menu.
The existing permission label and an opaque `screen:` ID use the same
`PanelSummary` fields as other prompts. No request text or keys travel
in this ID. Full and View & approve may answer it with `PromptAction`.
Only Full may send direct terminal input, including a question opener.

The desktop binds the click to the live board, connection, panel and
prompt. It refuses to pass earlier pending input for that panel and uses
the ordered, single-dispatch outbox with a 500 ms lifetime. Losing the
connection before dispatch discards the decision. The home looks at the
live screen again and checks the current prompt ID, the number of counted
inputs and a shared single-use claim immediately before it writes one
digit. A blink of the title does not refuse the decision. Neither a reply nor a
persistent choice can use this path. No delayed Enter follows.

Older clients can still send a decision with their normal 30 s lifetime.
The home independently limits its age to 500 ms, including any
`SYNC-123` hold. A shorter sender deadline still applies. The hub's
existing timestamp rules replace a missing or future time with the hub
time. The home rejects a missing timestamp or one still in its future.
Clock differences can therefore cause a refusal. A timestamp never
identifies or authorizes a prompt. A first, undelivered legacy action
could cross a sub-500 ms interruption while the same ID remains current
and unused. The wire message has no connection ID. An older home keeps
its former prompt rules. Upgrade the home to distinguish title-only
waits and use Terminal on a Full device if the screen is ambiguous.

**Older messages (`SYNC-156`).** The away device records the line named in each
history request. A reply must match that line, the request ID and the stream
epoch. This keeps a reply for another line from ending the request or starting
a new one. The live tail can move while the request is open. An empty reply
for an earlier line gives no information about the intervening lines. The
receiver keeps the extent of the current tail so the view can ask for them.
The home still decides whether it has older history. A `/clear` does not end
the history (`SYNC-206`): the home says that rows remain above the line and
serves them, and the away device keeps the pages that it has. An older home
says that no history remains at a `/clear`, and the away device follows it.
`sync_conversation_history_above_a_clear_loads_to_the_first_turn` examines the
new home, and `away_history_clear_of_an_older_home_releases_the_page` the older
one.

**Read the painted document during a network break (`SYNC-156`, `SYNC-198`).** The subscriber
keeps the live tail and complete pages in memory when it closes the connection. The terminal
mirror can contain only the latest rows. Reading those rows again can put
a different reply on screen until the home reconnects.

The view records the live board session and a weak reference to the document
it painted. This is the live tail, or the tail with its loaded older pages.
Until reconnection, the subscriber may supply that exact document
for the same role, node and panel. It must still belong to the subscription.
The last board must list the source and the panel. It can list the source as
offline, because a home that stops reports this first (`CONV-322`). A board
without the source or the panel ends this display. So does a stop, a refusal,
an ended panel, a new board session or a different document. A retry that gets
no answer is not a refusal and does not end it (`CONV-302`). A retry cannot restore a rejected session. The view
does not restore a permission prompt or a download from the document. An open question
stays with its card, and the card takes no answer (decision 46).
The rule changes no capabilities and sends no input. Text selection and
local code copying remain available. Removing a device ends use of the
older page. The terminal mirror has its own copy of rows it already
received. Those rows can still appear in the fallback view.

The reader can put earlier and later commands in the same block when
it reads more rows. The home keeps the source lines of the commands with
the page. It sends only the calls that start before the requested line.
The line numbers stay on the home. The live document does not change.

A page can hold a file sent before the first subscription. The home keeps
a bounded list of positions from the pages it prepared for each subscriber.
This list changes neither the live document nor its revision. Loading a page
starts no file transfer.

The same list records picture positions in person blocks. A picture
request from either role can use a position that still matches the
subscriber, author, block, index, image kind and exact asset on the
loaded page. The home applies the same revision and continuity checks
as for sent files, then restricts the picture resolver to the current
attachments and the panel's own uploads. A working directory, a sent
file elsewhere in the document or a cached preview cannot grant access.
A position in a person block gives no file download.

### 19. Conversation sent-file transfer (`conversation-files-v1`)

`horizon-sync-protocol` defines `CAPABILITY_CONVERSATION_FILES_V1`
(`"conversation-files-v1"`), `ConversationFileOutcome`, and four envelope
messages at fields `107` to `110`: `ConversationFileRequest`,
`ConversationFileChunk`, `ConversationFileChunkAck`, and
`ConversationFileCancel`. All four carry `subscriber_id` with the same routing
rules as `conversation-pictures-v1`, and `ConversationFileRequest` carries
document identity (`stream_epoch`, `revision`, `block_id`, `embed_index`,
`max_bytes`) with no file path or file name. The protocol limits live in
`crates/horizon-sync-protocol/src/conversation/files.rs`:
`MAX_CONVERSATION_FILE_BYTES` (`256 MiB`), `MAX_CONVERSATION_FILE_CHUNK_BYTES`
(`256 KiB`), `MAX_CONVERSATION_FILE_CHUNKS` (`1_024`),
`CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES` (`25 MiB`), and
`MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES` (`256 MiB + 1`). An empty file
is one `Ok` chunk with `seq == 0`, `last == true`, no `data`, and
`total_size == 0`.

On the home workstation, `SyncPublisher` declares `conversation-files-v1`
whenever `conversation-v1` is enabled and handles inbound requests in
`ConversationPublisher` (`crates/horizon-core/src/sync/conversation/publisher/files.rs`
and `crates/horizon-core/src/sync/conversation/files/`). Each request is checked
against subscription, `stream_epoch`, active or retained revision, block and
embed index, and exact membership of `embed.asset` in `doc.agent_sent_files`.
For a block strictly before the live tail, file and picture requests use
a retained revision sent to this subscriber with earlier history available.
A revision that the home built and skipped between sends does not qualify.
The home requires a matching position from a successful page for that
subscription and checks
the loaded agent block, exact asset, kind and sent-file list again for
a sent file. Picture previews from person blocks use the narrower rule
in section 18. The home keeps
at most `DocumentLimits::MAX_EMBEDS_PER_DOCUMENT` such positions across the
subscribers of one panel. A missing, changed or evicted position returns
`NotFound`. A position in the tail never falls through to an older page.
Opening, canonical-path checking against the shared `panel_file_refuse` list,
`fstat` regular-file/owner/size verification on the opened handle, and the first
chunk read (`seq = 0`) run on a bounded `horizon-convo-file` worker thread (at
most `4` concurrent opens, `15 s` open timeout). Later chunks (at most
`256 KiB` each) are read on `horizon-sync-pub` only after the matching
`ConversationFileChunkAck`, and the size rule below gives their size. At most
`8` transfers run at a time across all subscribers (`30 s` idle timeout,
`30 min` total limit), and cancel, unsubscribe, panel close, epoch rotation, or session reset closes open handles.

The refuse list names the state folders of Horizon, and the private folders
of a panel are below `.cache/horizon`. The resolver marks a file that it
opened through one of these folders for the requesting panel
(`OpenedAsset::own_private_file`): its own upload folder, matched by the
identity of the opened folder, or its folder with
[copies of sent pictures](sent-picture-copies.md). A copy is only for a sent
path that has no file. The transfer does not apply the refuse list to these
files only. This gives
no new access: a **Full access** away device can already read the same
upload through the panel file path (`PanelFileRequest`), and the agent sent
the picture of the copy to the person. The upload of
another panel and each other file below `.cache/horizon` stay `Refused`.

The home gives each chunk a size that agrees with the link (`SYNC-191`).
A chunk is one message at the hub, so a new text of the conversation waits
until the chunk before it is on the away device. A chunk of `256 KiB` holds a
link of 200 kbit/s for more than 10 seconds. The rule is `PartSize` in
`crates/horizon-core/src/sync/conversation/files/part_size.rs`. It has no
clock: the times come in as arguments.

- The first chunk of a file up to `2 MiB` has `64 KiB`, and the first chunk of a
  larger file has `32 KiB`. This is also the smallest size. A person waits for a
  picture, and smaller chunks make it arrive much later. While no chunk is slow,
  each chunk is two times as large as the one before, up to `256 KiB`.
- A chunk is slow when its acknowledgement needs more than `0.5 s` above the
  quickest chunk of the same file. The next chunk then has half the size, but
  not less than the smallest size. The quickest chunk contains the delay of the
  link. Thus a constant delay alone does not make a chunk slow.
- After 8 good chunks in a row, the home tries the next larger size one time.
  One lost packet thus does not keep a large file at a small size. When a try
  fails, the next try needs two times as many good chunks, at most 64. When a
  try holds for 8 chunks, the number is 8 again.
- The home does not use a time that other messages can change. When the documents,
  changes, history pages and pictures of one step have together `16 KiB` or more
  for the same subscriber, the rule ignores the chunk in flight and the chunk after
  it. The sum is necessary because a large change goes in small parts (`SYNC-203`).
- A file has at most `1_024` chunks. No chunk is smaller than an equal part of
  the bytes that remain, also on a slow link.
- Small chunks use more of a slow link for waiting. After one minute, the home
  calculates the time of the complete transfer from its pace. When this time is
  more than 24 minutes (80 % of the total limit of `30 min`), the next chunk has
  `256 KiB`. A complete file is worth more than a quick text beside a file that
  fails. The aim is a fixed time. A share of the time that remains is not a
  correct aim, because the transfer then ends at the limit itself.

Limits: the home sees only the time to the acknowledgement, which includes the
work of the away device. Terminal, browser and device frames name no subscriber,
and the hub sends a terminal history from its own store. The home does not know
that this data uses the same link, so such data can make a chunk slow. A large
file needs more time on a slow or lossy link, because each chunk waits for its
acknowledgement. A long link that loses packets counts as slow, also when it has
no rate limit. While a transfer is late, a new text waits for a chunk of
`256 KiB`. A subscriber that finds the type of a file from its first chunk now
gets `64 KiB` or `32 KiB` in place of `256 KiB`. An animated PNG with more
metadata than that before its animation mark can thus look like a still picture
to it. A file just above `2 MiB` needs about 20 % to 35 % more time on a lossy
link than a file of `2 MiB`. The hub, the away device and the wire format do not
change.

In `horizon-hub` (`crates/horizon-hub/src/conversation/files.rs`), the hub
names `conversation-files-v1` in `Welcome` only when the peer declares it with
`conversation-v1` and `conversation-epoch-v1`. The hub relays the bytes in RAM
only, with zero disk or SQLite writes, and runs five ordered `begin` checks:
away session with `DeviceRole::Full` (`NotAllowed`), away capability
(`Unavailable`), active panel conversation subscription (`NotAllowed`), one
transfer for each device and `20` requests in `60 s` on counters of their own
(`RateLimited`), and a connected home with the capability (`Unavailable`). The
hub holds at most one chunk for each transfer, and the last chunk keeps the
slot of its session until the hub sends it (`RateLimited` for a new request
before that). The hub checks the sequence, the chunk size, a stable
`total_size <= min(max_bytes, 256 MiB)`, the exact place of `last`, the one
frame of an empty file, and the pacing of one chunk in flight. A home that
breaks a rule loses its session, and the away device gets `Refused`. The hub
ends a transfer after `30 s` idle or `30 min` in total (`TimedOut`) and on
disconnect, revoke, unsubscribe, or a removed panel.

On the away workstation, `SyncSubscriber` declares `conversation-files-v1` with
`conversation-v1` and exposes `supports_conversation_files` and
`request_conversation_file` (`crates/horizon-core/src/sync/subscriber/conversation_file_client.rs`,
`crates/horizon-core/src/sync/subscriber/conversation_files.rs`). The engine
never trusts the home or hub, keeps at most two chunks in memory by sending
`ConversationFileChunkAck` only after the consumer takes each chunk, queues up
to `8` waiting requests (`Busy` above `8`), enforces `45 s` idle and `30 min`
total timeouts, sends `ConversationFileCancel` on `cancel()` or `Drop`, and
never blocks the UI thread or writes to disk.

The away-side save engine and automatic-save decision live in
`crates/horizon-core/src/sync/conversation_file_save/`. `conversation_files_folder`
resolves `Downloads/Horizon` from the shared `downloads_folder` helper in
`horizon-core`. `start_conversation_file_save` takes an existing
`ConversationFileFetchHandle` (so the 1-active plus 8-queued engine limit bounds
live `sync-file-save` threads to 9), sanitizes the untrusted embed asset text
to at most 120 UTF-8 bytes, streams chunks into a private `0600`
`.horizon-<uuid>.part` file in a non-symlink target folder (`0700` when
created), calls `sync_all`, checks that the on-disk byte count matches
`total_size`, reserves the first free final name (`name.ext`, `name (2).ext`,
up to 1000 tries, `create_new`, `0600`), and renames the part file over that
reservation. On macOS it sets the download mark (`com.apple.quarantine`) on the
part file before the first byte and continues without the mark on a file system
that refuses it. It never replaces an existing entry, never sets an execute bit,
never opens or runs the file, never logs a file name or path, cleans up part
files on failure, cancel, or drop, and removes stale regular part files older
than one day (at most 64 entries) on start. `ConversationFileAutoSaveState`
decides `SaveAutomatically`, `OfferDownload`, or `NoSupport` with no I/O,
enforcing per-epoch `(asset, size)` deduplication and per-panel run limits of
20 files and 256 MiB across at most 256 tracked panels.

In `horizon-ui`, `crates/horizon-ui/src/conversation_view/embed_download.rs`
renders the downloadable sent-file row and
`crates/horizon-ui/src/app/sync/file_download/` owns the away-side row state
map keyed by `(panel_id, stream_epoch, asset_text, size_text)` (bounded to 64
rows per panel and 512 total, dropping the oldest non-running row when full;
panel close, stream epoch change, and unsubscribe cancel running saves and drop
the panel's rows). A non-picture sent-file row shows **Download** only on a
mirrored panel when the home declares `conversation-files-v1` and the away
device holds `DeviceRole::Full`; older homes, lower roles, and local panels
render the base row unchanged. Clicking **Download** requests up to
`MAX_CONVERSATION_FILE_BYTES` (`256 MiB`) and saves into `Downloads/Horizon`.
Row state lives in memory for the current run of the app and resets to Ready
after a restart. Clicking **Open** or **Show in folder** checks existence and
invokes `horizon_core::open_url` on a worker thread off the UI thread.

When `features.conversation_auto_save_files` (default `true`, toggled in
**Settings > Agents** as **Save sent files automatically**) is on, a mirrored
Conversation panel also saves newly arrived non-picture agent-sent files up to
`CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES` (`25 MiB`) automatically while the view
is open. `RemoteConversationState` tracks `full_generation` and
`unobserved_since`. The generation comes from a process-wide counter, so a
panel that leaves the subscription set and comes back gets a new value for
its next full document, also when the home keeps the stream epoch.
`AutoSaveTracker` (`file_download/auto.rs`) baselines
each full document (older rows keep **Download**), returns immediately on
unchanged revisions, and promotes unseen tail-block sent-file rows only when
painted within `AUTO_SAVE_LIVE_WINDOW` (`2 s`). Each candidate passes through
`ConversationFileAutoSaveState::decide` (`20` files and `256 MiB` per panel in
a run, with `record_auto_save_bytes` called at `Saved`), uses the shared
request builder with `max_bytes = 25 MiB`, fails quietly back to Ready with
**Download** (updating the Ready size label when `TooLarge` reports the real
size), and never opens or runs a file automatically.

### 20. Browser handoff on every device that can steer the page

A person on a headless home uses the toolbar of the away device. Each new
control that ends a block on agent input needs a state and a return action
on that device. Review both paths when a local control changes.

For [browser handoff](browser-handoff.md), the home publishes the pending
request in the panel catalog. A change of request, failure or completion must
change the catalog even if the page and its pixels stay the same. The mirror
uses the current request token and **Full access** for the return action.
Only the home driver or an explicit `browser_handoff` call with `cancel: true`
when `mirror` has 0 watchers and `user_active` is `false` can clear the request.
A timeout ends a wait and leaves the person in control, and `cancel: true` is
refused with `handoff_active` while any mirror watches or a person controls the
panel. See `SYNC-160` in [the contract](sync-contract.md).

### 21. Settings of one home (`home-settings-v1`)

See [the settings ADR](home-settings.md) for the access matrix, trust limits
and required tests in each direction. The [rules for several paired homes](home-settings.md#several-paired-homes)
also apply when two homes are online. A switch clears the old form.
The user opens Settings again to edit the new home.

The settings of each computer stay separate. **This device** edits the local
configuration. On an away device, **Home** shows the name of the selected home.
Its pages use a separate request and reply on the direct connection to that home.
A separate hub has no local settings handler.

The embedded hub accepts one request at a time from each subscriber with
**Full access** and the capability. It checks the current credential and the
internal publisher. A bounded channel takes the request to the home process.
The settings worker reads the local store and the metadata of named secrets.
The allowed changes are three agent options, the video codec, the frame rate
limit, browser network routes and individual named secrets.
The optional `default_route` of `HomeBrowserRoutes` selects the route for new local browser panels on that home.
Use one revision for the selection and the list.
Keep the selection on a write from an older client or refuse the write if the selected name is missing.
See [HS-03](../testing/procedures/home-settings.md#63-hs-03--check-home-options).
When the home supports test connections,
the same channel can grant or withdraw test access and check a plan.
Access lasts until restart by default. A home advertising `can_remember`
can keep approval for a selected pair already in that home's vault.
Only that home reads the stored references at startup. See
[HS-13](../testing/procedures/home-settings.md#613-hs-13--keep-access-after-restart).
One further capability permits a decision on an existing app test. The
reply must match its current ticket. The project and account stay under
the control of the home. No request accepts a configuration file.

A reply gives the options, a revision, the public key of this process, and the
name and presence of each secret. For a new value, the subscriber seals the
revision, operation, name and value together before the WebSocket write.
Only the home process has the private key. The key comes from the same
connection. Use a trusted direct connection. The box does not authenticate
the home or replace the transport.

The home compares the current revision before a change. It checks the stored
configuration again in the write transaction. A secret update checks the row
version at the write. A failure to write a value causes a conditional restore
of the name list. A crash can interrupt the two separate database operations.
After an unknown result, reload the list. A reconnect drops the draft and
requests a new snapshot. The input queue never retries a settings change.

On the home, the same worker processes home writes and local saves in order.
A local save can start before the window receives the reply to a home write.
The save and the window both keep the fields that the earlier write changed.
An explicit later change to the same field takes precedence. The local editor
opens after the window applies the reply, so it uses the new name list.

### 22. Why and plan of an agent panel (`SYNC-169`, `SYNC-238`)

The why strip of the home desktop shows why an agent session runs and its
plan. An away device that lists agent panels needs the same facts, but it
does not open the conversation stream of each panel. So the home sends a short
form of the same value in the catalog.

**Decision.** `PanelSummary` carries an optional `AgentWhy` in field `39`:

- `newest_ask` is the newest ask of the person that is not a short answer to a
  question of the agent. `first_ask` is the oldest ask of the summary.
  It is empty when it is the same as `newest_ask`. `ask_count` is the number of
  asks, at most `9`.
- `lane` is the newest lane plan that the agent wrote (`[lane <slug>] <state>`).
  It has the slug, the state, the title, the plan steps with their marks and
  notes, and the `next` and `waits` text. When a new `plan:` line has no
  `title:`, the summary keeps the earlier title of the same slug inside the
  same session limits. Old marks, `next`, and `waits` stay clear
  (`CONV-71`, `CONV-291`). `stale` is true when the person wrote
  after the newest lane line. An away device then shows only the step marks,
  the same as the why strip.
- `question` (field `5`, `AgentQuestion`, `SYNC-238`) carries the plain-text
  question when the newest lane is fresh and in `NeedsYou`. It uses the
  question sentence directly above the lane row in the same block, else the
  `waits` text, else none. A lane that only `KeptLanes` has gives no question:
  the home checks a reply against the rows that the terminal still has. The ID
  is 16 lowercase hex characters from SHA-256 over the slug, one zero byte, and
  the question without white space (`plain_question_id`), so the same words
  keep the same ID across restarts and terminal widths.
- One shared rule (`published_plain_question` and `plain_question_is_live`)
  controls when the home publishes `question`. The home keeps `question` only
  while the program runs, the turn of the agent ended (`Idle`, `Done` or
  `Background`), and no prompt is active in the summary. `Background` counts
  because an agent often asks while its own tasks still run, and it takes a
  message in that state. Because the cached document can be up to 10 seconds
  old, the rule reads the live catalog state, not the document. A question that
  appears or clears changes the catalog hash at once. `summary_from_agent_why`
  ignores `question`, so the away desktop strip does not change.

The home makes the value from the `WhySummary` of the conversation worker.
The why strip of the home shows the same summary. The summary keeps the asks and the plan when one turn is longer than the
reader input (`CONV-291`). A
conversation document exists only when a view or the attention reader asked
for it. So at most once in `250` ms, before a catalog plan, the home asks the
conversation worker for the document of one visible agent panel. The panel
with the oldest parse goes first.
A panel gets `1` parse in `10` seconds. A panel whose rows go past so fast that
a parse can miss some gets the next parse sooner, at most `1` each second
(`CONV-306`). The home starts a parse
only when the terminal changed after the last document. The parse runs on the
conversation worker, never on the UI thread. The home keeps the converted
value of each panel and converts again only when the worker gives a new
summary. The catalog fingerprint includes a hash of the value, so an
unchanged why causes no republish.

The terminal is not a complete source for a plan. It loses the rows of the plan
after a resize, a terminal reset, or a restart of the home in a long turn. Some
agents, such as Pi, have no reader for their rows. The session log of the agent
keeps each message. So the scan that already reads the log of Claude Code,
Codex, Pi, and Agy for `AgentBrief` also gives each message of the agent to
`LaneLog`. A lane line counts only as the last line of a message, and a message
of a subagent or a canceled planner step does not count. `agent_why_from_sources`
uses the lane of the log when the summary has no lane, or has the same lane
without its title or steps. A lane of the terminal with another slug stays,
because it can be newer than the last scan. The lane of the log has no
`question`, because the home checks an answer against the rows of the terminal.
The scan keeps at most `4` lanes for each session and gives a lane only when it
is at the end of the log.

The publisher and protocol validation sanitize the value with
`sanitize_agent_why`. See
[the protocol boundary](../review/trust-boundaries/sync-protocol.md#agent-why-and-plan)
for the limits. The text is not new to the away device: the conversation
stream already sends the full asks, and `brief_goal` sends the first ask.

**Limits.** An older home sends no field `39`. An older away device ignores it.
The desktop away view shows the value only when its conversation document has
no message of the person, has older rows above it and has no divider of a
`/clear` (`CONV-314`). A home that publishes a
catalog keeps the conversation document of each visible agent panel in memory.
A lane line is agent text, so its state and plan can be wrong. A panel whose
document needs more than `10` seconds to change again shows an older why until
the next parse. A panel that writes more rows between two reads than one read can
copy loses its asks until the next ask (`CONV-306` gives the rates). An agent
without a session log that the home reads, such as Grok, also loses its plan
until the next `plan:` line. The why strip of the home desktop does not read the
log. After `/clear`, the plan of the earlier session can stay until the home
knows the log of the new session.

### 23. Open waiting questions from an away device (`SYNC-170`)

Codex can hold several questions while its input field stays open. After a
redraw the terminal can show only their count (CONV-127). The conversation
then ends with a divider that tells the person to press `Shift+Left` in the
terminal. A Device Sync client without a terminal keyboard cannot do that, so
the person could not answer.

**Decision.** The divider block carries its count, and a device can ask the
home to open the form:

- `ConversationBlock.waiting_questions` (field `7`) holds the count on the
  divider block. The label stays, so a peer that does not know the field shows
  the divider. A count on another block or above `64` is invalid.
- `OpenWaitingQuestions` (field `13` of `ClientInput`) holds the count that the
  person saw. It holds no key bytes. Only a **Full access** device can send it.
- The home, not the device, checks the queue. The document on a device can be
  old, and a key that arrives late could act on a different prompt. The home
  reads the live terminal when the request arrives. It writes the fixed
  `Shift+Left` bytes only when the request is at most 5 seconds old, the panel
  is a Codex panel, no paste or delayed submit is in progress and the
  conversation ends with the notice for the same count.
- The key opens the question form. In the Codex input field the same key moves
  the cursor, and in an open form it selects the next question. It never
  selects an answer. The open form then arrives as a question block with its
  options (CONV-128). The person reads the question before an answer.
- The capability `conversation-waiting-questions-v1` is in the `Hello` of a home
  that publishes conversations and in the `Welcome` of the hub. A device shows
  the action only when the block has the count and `Welcome` has the
  capability. The hub refuses the request for a home without the capability.

**Limits.** The age check uses the clock of the device, as for a screen
decision. The hub replaces a future timestamp, and the home refuses one. The
program can change its screen between the check and the write. The fixed key
cannot answer a question in that case. The desktops keep the divider without
an action, because they have the terminal.

### 24. Pull request list of a home (`SYNC-173`..`SYNC-175`, `SYNC-236`, `SYNC-240`)

A person on an away device wants to see their open pull requests and the
pull requests that merged or closed recently. The away device has no GitHub
sign-in. The home has one, in `gh`.

**Decision.** The away device asks the home, as it does for a repository
search:

- Capability `pull-requests-v1` adds `PullRequestListRequest` (field `119`) and
  `PullRequestListReply` (field `120`). The protocol version does not change.
- A row has the repository, the number, the title, the head branch, the state,
  the check state, the review decision, the update time, the finish time and a
  summary. It has no author and no address. A client makes the address from the
  repository and the number.
- The summary is one plain sentence from the description, so that a person sees
  what a pull request did without opening it. The home picks the sentence and
  does not send the description. Thus each client shows the same text, and the
  reply stays small. The home looks first below a heading with the words
  "people see", then below "Purpose" or "Summary", and then in the remaining
  text. It uses the first sentence that has at least three plain words and in
  which at least half of the words are plain. Thus `Part of #12.` and a list of
  file names do not count. It reads prose only: not code, tables, quotes, HTML
  or pictures. It does not write a summary with a model, because a list must not
  cost tokens or invent a result.
- One reply has the open rows and the finished rows. The client separates them
  by state, so two views need one request.
- The hub uses the admission checks, the relay IDs, the time limit and the rate
  window of repository clone. A second set of limits would let a device send
  twice as many requests that start `gh` on a home.
- The home makes one `gh api graphql` call for both parts, on a worker thread. It
  keeps the result for 60 seconds and makes one call at a time, so that more
  devices do not make more GitHub requests. The call takes some seconds, so the
  home answers `LOADING` and the device asks again.
- The query asks for the pull requests of the signed-in person, and not for a
  search. A search has its own, lower rate limit on GitHub.
- A row also says if the pull request can merge now: `READY`, `CONFLICT` or
  `NONE`. A person must not start a merge that GitHub refuses, and a conflict
  does not show in the check state. `READY` needs an open row and the GitHub
  merge state `CLEAN` or `HAS_HOOKS`. `CONFLICT` needs an open or draft row that
  GitHub calls `CONFLICTING`. All else is `NONE`: for example a block by a rule
  of the repository, or a value that GitHub did not calculate yet. The home
  does not guess, because a wrong "ready" is worse than no answer. It asks for
  the two GitHub fields on open rows only.
- The home gets finished rows by update time and shows them by finish time for
  the last 14 days. GitHub cannot sort them by finish time.
- Only a **Full access** device can ask, because the rows can include private
  repositories.
- `PullRequestRow` carries `panel_id` in field `13` (`SYNC-236`). It names the
  open agent panel on this home that linked the pull request first. The value
  is empty when no open panel matches, when the transcript is not read yet, on
  `GithubReferenceReply`, or from an older home.
- The attention worker reads links during its one incremental JSONL scan.
  This keeps file I/O off the UI thread. Each open agent panel keeps at
  most 64 `(repository, number, linked_at_ms)` entries in memory. A shorter or
  replaced transcript resets from its start, a new session starts an empty set,
  and a closed panel drops its set.
- Claude Code gives a `pr-link` record. A valid GitHub address can supply
  a missing `prRepository`. An invalid
  `prRepository`, or one that differs from the address, makes the home ignore
  the record. When the address and `prNumber` differ, the home also ignores
  the record.
- For a terminal call, a link in a message can refer to a review or an example.
  Use only a successful `gh pr create` call with one GitHub pull request
  address on a line of its own. The home checks the command and its result
  in `crates/horizon-core/src/agent_work/pr_links/created.rs`. It does not
  run the command. A simple `&&` sequence can include a push before the call.
  Skip the text of a preceding here-document with a literal end marker.
  A pipeline or a fallback command can hide a failure, so skip these forms.
  Keep at most 16 pending call IDs or step numbers for each transcript.
  - For Agy, match `run_command` to the `GENERIC` result at the planner step
    plus the position of the tool in the list. The first position is 1.
    Check `DONE`, exit code 0 and the command output header. Use `created_at`.
    A `RUNNING` step can give a background task ID. Keep that ID in place
    of the step number. Another planner response can arrive before the
    result. Wait for a complete `SYSTEM_MESSAGE` from `SYSTEM` with this
    exact sender, exit code 0 and one address in the command output.
  - For Codex, read `exec_command_end` with its command, exit code and output.
    Also accept an `exec_command` call and its successful result with the same
    call ID. A tool can run a command without either of these records.
    In this case, read the `CommandExecution` item of an `item_completed`
    event. Require the source `unified_exec_startup`, status `completed` and
    exit code 0. Read the shell command and `aggregated_output` from that
    same item. A hint that repeats the address in a command is not another
    address on its own line. Do not read the text of the outer tool call.
  - For Pi, match the `bash` call ID to the `toolResult` with `isError` false.
  - For Grok, match `run_terminal_command` to the `tool_result` with the same
    ID and `exit: 0`. Use the same session index and unique folder as resume.
    A known link time takes priority over an absent time.
- On each `PullRequestListReply`, the publisher joins rows by repository
  (without ASCII case) and number across the agent panels that the catalog
  publishes to away devices. When two panels match, the oldest record wins.
  Protocol sanitization clears a bad `panel_id` and keeps the row.
- `PullRequestRow` carries `reach` in field `14` and `test_build` in field `15`
  (`SYNC-240`). A merged change is not ready to try at once: another repository
  can deliver test builds later, and a Horizon change works on a home only
  after the home updates.
- In the same GraphQL call, the home asks for `mergeCommit` (`oid`,
  `committedDate` and the `internal-beta` commit status), the base branch and
  the default branch of the repository on finished rows.
  When a checked repository and hex build commit exist, the query also asks
  for the history of this Horizon build: its commit and the ones before it
  (`oid` and `committedDate`), at most 100.
- A repository with at least one `internal-beta` status on a merged row
  reports test builds. A `SUCCESS` status whose description starts with
  `Delivered` and ends with a valid build number (1 to 32 ASCII characters in
  `0-9`, `A-Z`, `a-z`, `.` or `-`) counts as delivered.
- The list has only the pull requests of one person. A test build is often
  delivered on the commit of another person, or on a direct push. Thus the home
  sends a second GraphQL call when a repository in the list reports test
  builds. This call reads the newest commits of the default branch, with their
  `internal-beta` status. It reads at most 10 repositories and 100 commits of
  each, and no commit that is older than the merged rows of that repository.
- A merged row gets `IN_TEST_BUILD` with the first delivered build that the
  home knows on its own merge commit or a newer commit. That build always has
  the change. An earlier build can exist when the second answer does not go
  back to the merge commit, or when the second call fails. A person can still
  try the change, so the row keeps the value.
- A merged row gets `WAITS_FOR_TEST_BUILD` only when the second answer is
  complete and has the merge commit, and no commit from there on delivered a
  build. Else it gets `UNSPECIFIED`, because the home does not know. A second
  call that fails does not change the list.
- A row that merged into another branch than the default branch stays
  `UNSPECIFIED`, and its status does not count for other rows. This is also
  the rule for Horizon's own repository, because a home updates from the
  default branch.
- For Horizon's own repository (from `CARGO_PKG_REPOSITORY`, without ASCII
  case), the home looks for the merge commit in that history. It sends
  `ON_HOME` when the history has the merge commit. It sends `WAITS_FOR_HOME`
  when the history does not have it and the merge commit is newer than the
  last commit of the history. In all other conditions it sends `UNSPECIFIED`,
  also when the build commit is absent or GitHub does not know it. The two
  dates alone are not sufficient: a home that was built from another branch
  can be newer than a change that it does not have. Horizon's own repository
  does not read test builds.
- Non-merged rows, rows without a merge commit or readable date, repositories
  without the status, and `GithubReferenceReply` stay `UNSPECIFIED` with an
  empty `test_build`. Receive sanitization cleans invalid values and keeps the
  row.

**Limits.** A reply has at most 50 open and 100 finished rows. `truncated` tells
that GitHub has more rows, or withheld some. An away device sees only the
capabilities of the hub. When the hub has the capability and the home does not,
the hub answers `UNAVAILABLE`. A summary has at most 240 characters. It is
empty when the description has no usable sentence, and from an older home. The
merge state is unspecified from an older home. The receiver also reads a value
that it does not know as unspecified, so a newer home does not make the list
fail. `READY` can be up to 60 seconds old, and it does not say that a person
approved the merge. A sentence of a summary can be technical or can describe the
problem and not the result. The 64 newest links in file order stay for a
session. A panel that is not published in the catalog never appears in
`panel_id`. Drawn desktop frames, undrawn window passes and windowless home
ticks push changed links through `HorizonApp::sync_linked_pull_requests`. A
repository without the `internal-beta` status shows nothing (`UNSPECIFIED`).
The first test build with a change is found by commit date. This needs a linear
default branch, as squash merges give. Two different commits in the same second
do not claim each other's test build. A change that is not in the 100 newest
commits of its default branch never gets `WAITS_FOR_TEST_BUILD`. A change of
Horizon that is older than the 100 commits of the history gets no value. When
GitHub is slow, the second call can hold the list for 10 more seconds. Withheld
GraphQL parts (`errors`, null `home`) keep the rows.
Titles, branch names, summaries and status descriptions are untrusted text.
Read [the trust boundary](../review/trust-boundaries/sync-pull-requests.md).

### 25. Picture of a pull request (`SYNC-176`..`SYNC-178`)

A picture shows a visible change faster than a title does. Authors put it in the
description of the pull request. The away device has no GitHub sign-in, and
GitHub does not serve these pictures without one.

**Decision.** The away device asks the home for one picture at a time:

- Capability `pull-request-pictures-v1` adds `PullRequestPictureRequest` (field
  `121`) and `PullRequestPictureReply` (field `122`). A list row has the new field
  `has_picture`. Thus a device asks only for a picture that exists. The pictures
  are not in the list, because 150 of them do not fit in one frame.
- The picture is the first one in the description that a person uploaded to
  GitHub. A picture on a different host does not count, because the home must not
  connect to a host that the text of a pull request selects.
- The home asks GitHub for the rendered description of that pull request. GitHub
  writes a signed address in it, which is valid for some minutes. Thus the
  download needs no token, and Horizon does not read the token of `gh`.
- The home makes a JPEG copy of at most 960 pixels a side and 256 KiB. The device
  gets a small file of one known format, and the home does the decoding with
  limits. An animation gives its first frame.
- The home keeps the copies in memory while the pull request is in the list and
  has the same update time. It writes no file.
- A job takes some seconds. The home answers `LOADING`, and the device asks
  again, as for the list. At most three jobs run at a time.
- The hub uses the relay of the list with a second table, so that an open picture
  request does not replace an open list request.

**Limits.** A video has no picture. The first picture is not always the best one.
A copy is lost when the home stops. When GitHub changes the host of its uploads,
the reply is `NONE` until Horizon knows the new host. When no quality gives a
file within the limit, the reply is `FAILED`.

### 26. Back pressure in a session of the hub (`SYNC-179`)

Each session of the hub has one thread that writes and reads. Before this
decision, a write waited for the peer. During that time the hub read nothing
from the peer. When the link stood still for some seconds, the write failed and
the session ended, although the link came back. A new session costs a new
handshake and a new catch-up, on the link that is already slow.

**Decision.** The session thread never waits for the peer in a write:

- After the handshake the socket does not block. `SessionWriter`
  (`crates/horizon-hub/src/session/writer.rs`) holds the frames that the socket
  did not accept yet. A socket that accepts no more bytes is not an error. The
  session tries again on each turn of its loop, and it reads between the tries.
- The session takes the next output from its queues only when the writer is
  empty. The order of the frames stays the same. The latest screen replaces an
  older one in the queue until the last moment.
- A peer from which no byte arrives for the silence limit (25 seconds) loses its
  session. Each byte that arrives is a sign of life, also when its frame is not
  complete. On a slow link, a frame of 256 KiB can take longer than the limit.
  Before this decision only a complete frame counted, and the hub ended an
  upload that still moved.
- A dead link ends by the silence limit, because each client sends a `Ping`
  every 10 seconds. The away desktop and the node connection of a home send it
  on their own timer. They do not wait for a frame of the hub, and they send it
  also while they receive a long frame.
- A peer that still sends loses its session only when the socket accepts no
  byte for 10 minutes while bytes wait. The limit counts bytes and not frames,
  because a large frame can take a long time on a slow link that works.
- A `Ping` that is due during a blocked write goes out one time after it.
- A session that ends drops the frames that did not start. It then has
  250 milliseconds to complete the frame that started, to send the last frame
  and to close. A peer that does not read cannot delay a revoke or a stop.

The second time limit is much longer than the first, because the hub cannot see
that a slow peer reads. When a peer reads more slowly than the data arrives, its
receive queue becomes full. Its operating system then accepts new bytes only
after the peer has read a large part of the queue. During that time the socket
of the hub accepts nothing, although the peer reads without a pause. This table
gives the longest such time in tests with full buffers:

| The peer reads | Linux | macOS |
|---|---|---|
| 100 KiB/s | 2.8 s | 5.1 s |
| 25 KiB/s | 5.3 s | 22.7 s |
| 3 KiB/s | 48 s | 174 s |

With a limit of 25 seconds for the two rules, a peer that reads 3 KiB/s loses a
session that works. This occurs with a home on Linux and with a home on macOS. A
slow network that confirms the data in large bursts gives the same effect, also
when the peer reads immediately. On a link of 24 kbit/s, a home on Linux ended
such sessions after 78 and 80 seconds. With small, steady confirmations at the
same speed, the longest pause was 0.5 seconds.

A second thread for the writes would also keep the reads free. It would need a
lock around the WebSocket, because an answer to a WebSocket ping is a write of
the read side.

**Limits.** The writer holds one collected step. The socket buffer of the
session holds at most 2 MiB. Output that waits stays in the queues of the
session with their own limits. A full control queue (512 entries) drops more
replies and keeps the session. A second request for the settings of a home gets
a busy reply while the reply to the first one waits, and it keeps the session
too. As before, a full queue of a network share (256 entries) ends the session.
A peer that sends and does not read keeps one of the 64 session places for 10
minutes. An authenticated peer that sends one byte in each 25 seconds keeps its
session. This is not new, because a `Ping` has the same effect. The two clients
follow the same rule for their limit of 25 seconds
([decision 40](#40-each-byte-from-the-hub-counts-for-the-silence-limit-sync-193)). A peer
that reads less than about 1 KiB/s can still lose its session when its receive
queue is full. The bytes that the operating system accepted before a revoke can
still arrive. During the handshake the socket blocks, with the handshake time
limit. The wire format does not change.

### 27. One waiting board for each session (`SYNC-180`)

A `BoardSummary` is always the complete board of the home. The hub sends one
after each publish that changes the board. Before this decision, each summary
got its own place in the control queue of a session. A client that did not read
for some time then got all old boards before the text of its terminals. In
addition, each client that connected caused a new board for all sessions,
although the board did not change.

**Decision.** A session holds at most one board that waits:

- A newer board takes the place of the board that still waits in the control
  queue. It keeps the position of the older one. A message that came between the
  two boards goes out after the newer board. This is safe, because a peer reads
  a board as the complete state, and no control message needs an older board. A
  message about a panel that the new board does not have changes nothing.
- A full control queue takes the newer board when an older one waits in it.
- A client that connects gets the board only in its own session. A home that
  connects or disconnects, and a revoke, change the board. The hub still sends
  those boards to all sessions.

The hub does not compare the stores or the roles of the two boards. The queue
belongs to one session, and a session has one store and one role until it ends.

**Limits.** The hub collects a step only when the writer is empty (`SYNC-179`).
A step that is already in the writer can hold one older board. After a stop of
the link, a client thus gets at most that board and the newest one. A peer does
not see each state that the board had. The clients of Horizon read only the
newest state. The wire format does not change.

### 28. Urgent messages before bulk data (`SYNC-181`)

The hub sends all data of one client on one connection. Before this decision, one
step of a session could take lines of many panels, 4 document chunks, pictures,
files and media frames together. An answer to a key that came just after such a
step waited until all of it was on the link. With a document of 1 MiB and the
histories of four terminals, one step could hold up to 1.3 MB. At 200 kbit/s,
this takes more than 50 seconds.

**Decision.** A step (`crates/horizon-hub/src/session/outbound.rs`) has an urgent
part and a bulk part:

- The urgent part goes first: the settings reply, the push state, at most 8
  messages of the control queue, the input statuses, the live screens of the
  visible panels, and then the stored screens that a visible panel misses. A
  stored screen comes with the next lines of its panel.
- The bulk part fills the step up to 64 KiB (`STEP_BYTES`). A step that holds
  64 KiB takes no more bulk frames, so the bulk part makes it at most one frame
  larger. A step always has at least one frame when something waits.
- The size limit does not divide two groups of urgent messages: the input
  statuses with their `Ping`, and the live screens of the visible panels. A panel
  has at most one live screen that waits, and a client has at most 64 visible
  panels. A stored screen also stays with the last lines of its panel.
- The bulk part has nine lanes: logs, conversation text, conversation pictures,
  conversation files, clone events, browser frames, device frames, panel files
  and the network share. Each lane sends one frame in its turn. The next step
  starts with the lane after the last one. In the log lane, in a media lane and
  in the network share, the panels or streams also take turns.
- Large control replies count as bytes of the step. When urgent messages fill a
  step, the bulk lanes wait for that step only. The next step has a bulk frame.
- The session collects the next step only when the writer is empty (`SYNC-179`).
  Thus an urgent message waits for at most one step in the hub.
- On Linux, `TCP_NOTSENT_LOWAT` is 32 KiB on the connection of a client. The
  operating system then accepts new bytes only when little of the old data is
  unsent. Without this limit, the send buffer can hold some MiB, and an
  urgent message waits behind all of it. The limit does not count bytes that are
  on the way, so it does not make the TCP window smaller. If the call fails, the
  hub writes a log line and continues.

Small frames make the wait short. [Decision 35](#35-small-chunks-and-a-document-that-goes-to-its-end-sync-188)
gives the size of a document chunk, and
[decision 36](#36-small-batches-of-a-catch-up-and-each-line-one-time-sync-189)
the size of a log batch. The wire format does not change, so old and new versions
work together.

**Order.** The order in a lane stays as it was, because the clients need it:

- The chunks of a document go out in order and before each later change of the
  same panel (decision 35).
- A delta is bulk data, also a small one. A client that comes back with a cursor
  (`SYNC-184`) gets its delta in the turn of that panel, after the urgent
  messages. The delta does not wait for the whole document of another panel. It
  passes no chunk of its own panel. When its base is not the end of what waits
  for that panel, the hub drops the delta and asks for a new document. If a
  document began, the hub first sends it to its end.
- The log batches of a panel go out in line order (decision 36).
- A live screen can pass the older lines of its panel, as before this decision.
  The client accepts this: it keeps the screen and adds the lines when they
  arrive. When the live screen starts a new epoch, the cursor of the session
  moves to that epoch, and no line of the old epoch follows.
- The control queue is first in, first out. The input statuses go out before the
  `Ping` that asks the client for a receipt.
- The frames of an H.264 stream go out from the key frame, with no gap. File
  chunks, picture chunks and clone events go out in the order in which they came.
- A close of a share stream goes out after its last data.

Messages of different lanes, and of different panels in one lane, can pass each
other. No client connects them.

**Limits.** The wait of an urgent message is the time for the bytes on the way
and for one step. The step is about 64 to 96 KiB with a document of up to
512 KiB, and up to 112 KiB with a log batch. It is larger with a chunk of a
larger document, a large block, a media frame of up to 512 KiB, or a home that
has an older version and sends chunks of up to 512 KiB. macOS has no
`TCP_NOTSENT_LOWAT` in the interface that the hub uses. A hub on macOS thus
sends in the same order, but its send buffer still holds data in front of an
urgent message. The connection of a home to the hub does not get the socket
limit.

The bytes do not change, so the time for all of the data together stays the same.
One kind of bulk data can end later than before when other kinds wait with it,
because the lanes take turns.

### 30. A message and its Enter in one input (`SYNC-183`, `SYNC-239`)

An away device sends a message as two inputs. The first one is the text as a
bracketed paste. The second one is the Enter, after a settle time. The link can
go down between them. The text then stands in the input field of the agent
without its Enter, and the agent never gets the message.

**Decision.** A device can send the text in one input and let the home write the
Enter:

- `ClientInput.submit` (field `14`) marks a `raw_bytes` input. The bytes are one
  complete bracketed paste. The home refuses each other form before it types.
  Validation clears the mark on a different payload.
- A text that is a command of the agent is not provable, with one exception: the
  command that clears the context (`CONV-335`). The home types it only when the agent
  waits for a message, the field is empty and the terminal got no other input in the
  second before. A busy agent can keep a command for later, so its Enter also goes out
  only while the agent waits. An Enter runs the marked row of the command menu. So the
  menu must be open, and its one marked row must have exactly this command as its name.
  This command would join the next message, so it does not stay in the field without its
  Enter. The home sends one `Ctrl+U` when the field shows exactly this command and the
  terminal got no other input. `Refused` tells the device that the field is empty again.
  In each other case, `NotSubmitted` tells it that the command can still stand there. A
  text of a person always stays in the field.
- After the Enter of this command, Claude Code can wait some seconds for its
  `SessionEnd` hook. An `Escape` or a `Ctrl+C` in that time does not stop the clear, and
  it puts the command back into the field. So the home refuses these keys for one second
  after the Enter and while the status names that hook. A key that waited behind the
  command gets the same check when it is free. A key that answers a prompt, and direct
  terminal input, go to the terminal.
- The home types the text and looks at the live terminal until the input field
  shows it. Then the home writes the Enter, at the earliest after the settle time
  of 250 ms (`PROMPT_SUBMIT_ENTER_DELAY`).
- A wrong Enter can approve an action of the agent. The home writes the Enter
  only when it knows these four facts directly before the write:
  1. The input field shows exactly the text of this input, or the one placeholder
     that stands for it. A message with nothing but pictures has one placeholder
     for each picture. Only the white space of a text can be different, because
     the agent wraps it.
  2. No prompt, question or overlay opened after the text.
  3. The same program runs in the same terminal.
  4. No other input went to the terminal after the text. The terminal counts the
     inputs of its own keyboard and of all devices together. The check of the
     count and the write are one step.
- When a fact stays unknown for 5 seconds, the home ends the wait without an
  Enter. It also writes no Enter in the last 2 seconds of the life of the input,
  because the hub then reports `Expired`.
- Each input gets exactly one result, after the Enter or after the decision to
  write none. A repeat of an input that waits types nothing. A repeat after the
  result gets the same result.

| Result | Meaning |
|---|---|
| `Delivered` | The text and the Enter went to the agent. |
| `NotSubmitted` (`7`) | The text can stand in the input field without its Enter. `detail` gives the reason. |
| `SubmitUnavailable` (`8`) | The home typed nothing, because it cannot prove the field for this text or at this moment. The device sends the text and the Enter of this message as two inputs. |
| `SubmitUnsupported` (`9`) | The home typed nothing, because it can never prove the field of this panel. The device sends two inputs for each message of the panel. It asks again only after its next connection. |
| `Refused`, `Expired`, `TargetMissing` | Nothing was typed, as for each other input. For the command that clears the context, `Refused` can also mean that the home removed it from the field again. |

- The Enter of a message and the Enter of a prompt reply wait in one list of at
  most 64 entries (`panel_input/delayed_enter.rs`). A full list refuses the next
  text before the home types it. Before this decision, the list dropped its
  oldest entry without a sign, and a prompt reply was `Delivered` before its
  Enter. Now a prompt reply also gets its result after its Enter. That Enter goes
  out only while the same prompt is active and no other input went to the terminal
  after the reply. In a panel with an agent, the live screen must also take it by
  the rule for the Enter of a message (`SYNC-172`). A hook can report a new prompt
  later than the agent shows it, and then the ID of the old prompt is still
  active. In each other case the result is `PromptStale`, and `detail` tells the
  reason and that the reply can stand in the input field. A reply that is the
  number of an option has no Enter, so its result comes at once (`SYNC-172`).
- The next inputs of the panel wait behind a text until its Enter is decided.
  Input from the Terminal view passes. The text then stays without its Enter,
  because a person types in the same field. Terminal-view input waits only during
  a model change and behind an earlier input of its own device.
- `input-submit-v1` is in the `Hello` of a home and in the `Welcome` of the hub.
  An older home does not know the mark. It would type the text and report it as
  delivered. The hub gives such a home no marked input, and the device gets
  `SubmitUnsupported`. A device without the mark keeps its two inputs.
- **Shared home message queue while an agent works (`SYNC-247`).**
  `home-message-queue-v1` is advertised in `Hello` by the home and away
  subscriber and negotiated in `Welcome` by the hub when the peer supports
  the extended `Welcome` capability list. When an away device sends a
  `ClientInput` with `submit = true` to any of the five agent kinds while
  the live screen is `Working` (or `WaitingForInput` behind earlier queued
  entries), no non-input prompt or detailed transcript view is open, and the
  terminal input line is empty, `text_submit.rs` places the message in the
  panel's `PanelMessageQueueHandle` (up to 16 FIFO entries), writes zero
  bytes to the PTY, and returns `Delivered`. Slash commands return `Refused`
  (`CommandWhileWorking`), and an interrupt that stops the agent (`Escape` or
  `Ctrl+C`) keeps the entries until the person sends them (`CONV-355`). The
  home then types nothing for 1 second, because the device can clear a prompt
  that the agent put back into its field. `ConversationPublisher`
  merges the home queue previews into `doc.queued_previews` and publishes a
  new document revision on each queue change. Both windowed and headless
  homes send the waiting entries as one text once the settled live screen
  reaches `WaitingForInput`. When idle and no entry waits, agents without a
  readable terminal field (`Pi`, `Grok`) keep returning `SubmitUnsupported` as before.
- **The hooks give the turn of an agent on the full screen (`SYNC-252`).** Grok
  and Pi draw their own full screen. Horizon does not read their state from that
  screen: the two programs draw it in different ways, a new version can change
  it, and a wrong reading sends a message into a running turn. Their hooks
  already report each turn to the attention board (`SYNC-82`, `SYNC-251`), so
  the same report decides about a message. A turn is open, the agent asks, or
  the agent rests. The report counts only while the program draws on the full
  screen. A panel without a report, for example with a start command of its own
  or a Grok in a folder that the person does not trust, has no queue, and a
  message goes directly to the agent as before.
  A report comes up to 1 second after the change. An Enter that goes to the
  agent therefore counts as the start of a turn until the next report, but for
  3 seconds at most. Without this, a second message in that second goes into the
  turn of the first one. The limit of 3 seconds is for an Enter that starts no
  turn, for example the Enter of a command.
  While the agent asks, its keys choose an answer. The home then refuses a
  message with the reason, and sends nothing by itself.
  The person can also type in the field of the agent. The home cannot read that
  field, so it counts the characters that went there since the last Enter. With
  text in the field, the waiting messages stay, because one Enter would send
  both texts. Limits: text that the agent puts into its field itself, for example
  with Arrow Up, does not count. A key that removes a word counts as an empty
  field.
  Ctrl+C is the Stop key of Grok, and Escape is the Stop key of Pi. Escape does
  not stop Grok, so it does not count as a Stop there. While subagents run, the
  first Ctrl+C only opens a question in Grok. The home then sends a second
  Ctrl+C after 1.5 seconds, only when the turn is still open and no other input
  came after the first. Two Ctrl+C without an open turn end Grok, so without a
  report the home sends one.
  The home publishes the same turn to each device (`PanelSummary.agent_turn`,
  `SYNC-253`). An away computer shows its message field below the terminal only
  when the home reports a turn, because only such a home keeps a message back
  while the agent works or asks. The other values of the summary do not say
  this: an agent without a report also shows no state.
- **An agent takes its messages between two steps (`SYNC-255`).** With the queue
  of `SYNC-247` alone, an agent reads a message only at the end of its turn. A
  turn can take an hour, and **Send now** stops the work. The work hooks of all
  five agents run between two steps, and the agent waits for them.
  The hook chooses only the time. It does not give the message as hook context:
  in a test with the real programs, Claude Code and Agy read such a text as an
  instruction of a stranger and did not follow it. The message goes through the
  input that the agent reads as the words of its person. The home types it into
  Claude Code, Codex, Pi and Grok while the hook waits. Agy keeps a typed message
  until its turn ends, but its hook can add a user message.
  Grok has the same behavior as Agy by default. `GROK_FOLLOW_UP_BEHAVIOR=steer`
  changes that. A message that a person types in the terminal of Grok then also
  goes into the running turn, as with Claude Code, Codex and Pi.
  A file cannot carry the messages, because the app thread must not wait for a
  disk, and **Edit** and the hook could then have the same message. The hook
  therefore asks the running Horizon on a socket in `<home>/pickup/`
  (`message_pickup`). The queue in memory decides who has the message. The app
  thread never waits for a hook.
  The hook of a new prompt also uses the socket: it says that the agent asks for
  messages later. The line below the messages is then correct in the first step.
  Limits: a Stop in the same second in which Pi gets its messages puts them in
  the field of Pi, because Pi gives back what it did not read. An agent that only
  thinks or writes has no step, so its messages wait for the end of the turn.
  The hook waits 400 ms after the Enter, so that the agent can read it. An agent
  on a busy computer can need more time. It then reads the messages at the step
  after this one. A Grok that started before this function keeps the
  rule of `SYNC-252`. An agent without the hooks of Horizon does the same. A home
  with a path that is too long for a socket has no pickup.
- **A device reads and changes the waiting messages (`SYNC-250`).** A preview
  is one short line of the conversation document, so a device could not edit a
  message, and it could not say which message to remove. `PanelSummary.message_queue`
  has the full text and an ID for each message. It is in the board summary and
  not in the conversation document, because the **Terminal** view and the board
  also show that a message waits. The IDs start from the clock, so a late action
  cannot name a message from before a restart of the home.
  **Edit** is not an action of its own. The device deletes the message, and it
  puts its own copy of the text into its field only after `Delivered`. The home
  thus never sends a message that a person edits at the same time. **Send now**
  names the newest message that the person saw. If that message already went
  out, the request is late, and a Stop would stop the wrong work. No capability
  is necessary: a device can name a message only after it read one, and an older
  home publishes none. The hub stores the field with the panel summary, as it
  stores each input and each screen of the panel.
- **A reply to a plain-text agent question (`SYNC-239`).**
  `ClientInputPayload::QuestionReply` (field `16` of `ClientInput`) carries
  `question_id` and `text` as its own payload, not as a mark on `raw_bytes`. An
  older hub or home skips field `16`, decodes an empty payload, and types
  nothing. Only a **Full access** device can send it, and the hub forwards it
  only to a home with `input-submit-v1` (`SubmitUnsupported` otherwise). The
  home holds it as a terminal input during a model switch (`try_hold_at`).
  Before it types, `panel_input/plain_question.rs` uses the shared `start` path
  of `text_submit.rs` on one copy of the live screen and under the same input
  count. It types only while the agent waits for input (`WaitingForInput`), no
  non-input prompt is active, and the live document yields `question_id`.
  Otherwise it returns `PromptStale` and types nothing. For an unfolded reply
  whose last word starts with `@`, `/`, `$`, or `#`, the home adds one space at
  the end of the paste so the cursor does not keep a completion list open. A
  reply that starts with `/`, `!`, `#`, or `&`, is `?`, or ends with `\` stays
  `SubmitUnavailable`, and an agent without a readable field returns
  `SubmitUnsupported`. After the paste goes out, the Enter follows the exact
  rules of `SYNC-183`.

**A long text as a placeholder.** An agent shows a long paste as one placeholder,
for example `[Pasted text #1 +7 lines]` in Claude Code and
`[Pasted Content 1100 chars]` in Codex. For Codex a long text has more than 1000
characters. For Claude Code it has more than 800 characters or more than two line
breaks. The field then does not show the text, so a comparison with the text
proves nothing. The home accepts the placeholder as this text only when these
conditions are true (`panel_input/placeholder.rs`):

- The field was empty directly before the paste. The terminal got no other input
  in the second before it. An agent needs time to draw an input, and until then
  its field can look empty. The start of the home counts as an input, because an
  agent can be older than the home.
- No other input went to the terminal after the paste. This is the fourth fact
  above.
- The field shows one placeholder and nothing else. The number in it is the count
  of the text: the line breaks for Claude Code, the characters for Codex.

The first two conditions show that the placeholder is this paste. The number
shows that the agent got the full text. When the home cannot know the first
condition, or when the placeholder has no number, the home does not type the text.

**Pictures without words.** An away device writes a message with files as the
quoted paths of the files. For a message with nothing but pictures, an agent shows
one placeholder for each path, for example `[Image #1] [Image #2]`. The home accepts
the exact text, or as many placeholders as the message has paths and nothing else.
An agent reads a picture before it shows it. So the terminal must get no other input
in the 10 seconds before this paste. The home then waits up to 10 seconds for the
placeholders. The two programs with this function read the paths in different ways:

- Claude Code makes a picture of each path in one paste. The number in its
  placeholder counts the pictures of the session. It shows nothing about the
  picture, so the home accepts each number.
- Codex makes a picture of a paste only when the full paste is one path. It keeps a
  paste with two paths as text, and the model then gets no picture. So the home gives
  Codex one paste for each path, all in one write (`placeholder::one_paste_each`).
  The size limits of a text apply to each path and not to the message.
- Codex counts the pictures of each message from 1. Its field must show `[Image #1]`
  to `[Image #n]` in this order. A different number means that the message has a
  picture of somebody else.
- When Codex makes a picture of only some of the paths, the home writes no Enter and
  gives `NotSubmitted`. It does not paste a path again.
- The home also divides such a message for Codex when it has no `submit`. The device
  sends the Enter as the next input, and that Enter keeps its rule. The home does not
  change a paste of the Terminal view or a message with words.

**Programs and texts without a proof.** The home answers before it types. The
device waits for each such answer. So the home tells the device when the
answer is the same for each message of a panel.

`SubmitUnsupported` is the answer for these panels in each state:

- Pi and Grok. The home cannot read a text in their input field.
- A panel without an agent.

`SubmitUnavailable` is the answer for one message in these cases:

- A long text whose placeholder has no number. In Claude Code this is one line of
  more than 800 characters. For Agy the home uses the same answer for a text of
  more than 200 characters or with a line break.
- A long text less than one second after an earlier input of the terminal, or
  pictures without words less than 10 seconds after it.
- A long text with white space at its start or end, or with a control character.
- A text with a meaning of its own: a command, a `!` or `#` mode, or an open name
  after `@`. The command that clears the context is the exception (`CONV-335`).
- A text with the path of a picture. Codex and Claude Code have two exceptions.
  The first one is quoted paths at the start, with words behind them on the same
  line. The two programs keep this form as text. The second one is pictures
  without words.
- A shorter text with a character that the terminal can join with its neighbor or
  change.
- A shorter text that needs more than one third of the rows of the terminal. For
  pictures without words in Codex, the home measures each path alone.
- A text with a line break for a program that did not ask for bracketed paste.
- A hook prompt that waits for an answer.
- An input field that the home cannot read at this moment.

The values and the placeholders for Codex and Claude Code come from the real
programs, versions 0.180.0 and 2.1.357. The value for Agy is a careful one without
such a test.

**The digit of a question card (`SYNC-190`).** A question of an agent takes a digit
without an Enter. The person taps a row of the card, and the digit arrives at the
home later. The question can close in that time. The agent then reads the digit as
the answer to the next question or as a yes to a permission prompt. Without a prompt,
the digit is a character in the input field, and the next message is refused. The home
cannot refuse each late digit, because a person can press the same key for another
purpose. So the digit of a card names its question:

- `ClientInput.question_answer` (field `15`) has the `title` and the `active_tab` of
  the question and the `option_label` of the row. The own-answer row has no label.
  The device copies these values from the card. Validation keeps the name only on a
  `raw_bytes` input without `submit` and without `direct_terminal_input`.
- The home uses the name for one digit from `1` to `9`, also with the up arrow key
  before it. A name on other bytes changes nothing.
- The home writes the digit only when it knows these three facts
  (`panel_input/question_digit.rs`):
  1. The live screen shows a question with this title and this tab. The digit chooses
     the row with this label or the empty own-answer row. White space does not count,
     because a terminal with another width can break a word.
  2. No other input went to the terminal after the digit arrived. The check of the
     count and the write are one step.
  3. The agent had 1 second to draw after the last input of the terminal.
- Until the third fact is true, the digit waits in the list of the Enters. The next
  inputs of the panel wait behind it, except direct terminal input. The home does not
  refuse the digit, because a person can answer directly after another key. The next
  tick of a question with more than one answer does not wait when only such a digit
  came directly before it. That digit does not close its question.
- When the screen does not show the question, or when somebody typed during the wait,
  the result is `PromptStale`, and the digit was not typed. A full list, an open paste
  and the rest of a refused text give `Refused` with a reason.
- A device sends the text and the last key of an own answer directly after the digit.
  When the home did not write the digit, it refuses these parts too. Without their row
  the agent would read the text as a message.
- The card of an away desktop names its question (`SyncSubscriber::answer_question`).
  The desktop sends the digit only when the card that it painted last shows the newest
  question from the home. Another question can arrive between the paint and the key. The
  desktop then sends nothing, because the person did not see that question.
- The home can read its terminal while an agent still writes a question. The row with
  the keys comes last. Without that row, the home sends a question without options, or
  no question. The away desktop then sends no digit as an answer. The next update has
  the options.
- An older hub or an older home drops the name. The digit is then an ordinary key, as
  before. So the field has no capability.

**Limits.** A prompt can open after the last look of the home and before the agent
reads the Enter. An agent can end its turn between the text and the Enter. The new
notice of the idle agent then looks like a new prompt, and the home writes no Enter.
When the home stops between the text and the Enter, the text stays in the field.
The repeat of the input finds the text there and gives `NotSubmitted`. For a long
text it finds a placeholder that can also be a paste of a person. The home then
types nothing and gives `Refused`. When the home stops after the Enter and before
the result, the repeat types the message a second time, as before this decision.

An agent that does not draw for more than one second can hide a paste of a person
from the home. If that paste has the same count as the long text of the device, the
home can take one placeholder for the other. The Enter then sends the two texts.
The same is possible for a picture that the agent reads for more than 10 seconds.
The mirror of a desktop still sends two inputs.

Claude Code and Codex show a sent picture as `[Image #1]`, without its path. An older
home thus gave no picture card. The home now takes the path from the session log of the
agent ([Pictures of sent messages](conversation-view.md#pictures-of-sent-messages)). An
older reader also made a Codex message of only pictures a part of the reply above it.
The reader now gives it to the person (`CONV-73`).

With a model that takes no pictures, Codex keeps the paths as text in its input field.
This is the exact text, so the message goes out with its Enter. The model then gets the
paths and no picture.

The home knows the question of a named digit only from the screen. When the agent asks
the same question again, the new form takes the digit. A review has the same title for
each set of answers, so the home does not see an answer that changed after the tap. An
agent that does not draw for more than one second can show an old question. The home
examines each digit alone, so it can refuse one tick of a question and write the next
one. After an own-answer digit that was not typed, the home refuses the next text of
this device for this panel for 1 second. That text can be a message that is not a part
of the answer. The hub can report `Expired` for a digit that went out in the last moment
of its life. A digit without a name, a digit with a text in the same input, and Tab,
Enter and Escape have the rules of `SYNC-172`. An away desktop sends an own answer as a
digit with its text in one input, so an own answer has these rules too. The conversation
stream carries no permission prompt. An away desktop can show the card of such a prompt
only with an older hub, and the digit of that card has no name.

### 32. Dead and silent links on command (`SYNC-185`)

A link can stop without a close: no packet arrives, and neither side gets an
error. After a change of the network path, the old connection stays silent, but
a new connection works. The simulator could only close a connection. It also
accepted some megabytes from a sender before that sender had to wait, so a slow
link looked fast to the sender.

**Decision.** `horizon-netsim` can change a running link. The library and the
standard input of the program have the same commands: `freeze`, `unfreeze`,
`strand`, `sever`, `stats` and `profile`.

- A freeze passes no byte and closes nothing. A new connection waits. After
  the freeze, the sender tries again and all held bytes arrive in order.
- A strand makes the present connections silent until the proxy stops. The proxy
  never passes data on them again, because a stream with a hole is worse than a
  silent one. New connections work.
- The proxy does not read from the sender of a silent connection. Thus the
  buffers of that sender become full, as on a real dead path. A proxy that reads
  and discards the bytes would hide a blocked write.
- Each direction holds at most the bytes of one round trip at its rate and
  64 KiB more. Without a rate, the limit is 4 MiB. The limit of 256 pieces stays.
- The proxy sets the socket buffers, because the kernel would hold megabytes on
  loopback. A link with a rate has small buffers, and thus the sender gets room
  in small steps. A link without a rate has larger buffers for its throughput.
- On a link with a rate, the receive buffer on macOS is 32 KiB and not 4 KiB. One
  segment on loopback has about 16 KiB there. With less room than one segment, the
  sender waits for a timer of 5 seconds, and the link carries only a small part of
  its rate.
- The connect to the target runs in the thread of the connection. A failure of
  the accept call makes a pause of 10 ms. Neither can stop the other connections.
- The end of standard input does not stop the program, because a service starts
  without an input.

**Limits.**

- The kernel of the proxy acknowledges bytes until the buffers are full. It also
  answers keepalive probes. A program that reads the TCP state sees a live link.
- The connect to the proxy always succeeds. A target gets no connection from a
  client that ended during a freeze before its connection was open. Decision 33
  has the full rule.
- `sever` sends a normal close, and not a reset.
- One piece that is on its way to the socket can still arrive after a freeze or
  a strand.
- The metrics do not count a freeze as a blackout.
- On macOS a sender puts more bytes into buffers than on Linux at the same
  profile. macOS announces a receive window of 326,640 bytes on loopback before
  the proxy can size the socket. When that window is full, the sender gets almost
  no room until the receiver has read most of it. At 120 kbit/s that is more than
  8 seconds. The send buffer of the sender comes in addition, usually 146,988 bytes. Thus a home on macOS shows a longer delay than a home
  on Linux. Use Linux to measure back pressure.
- Small socket buffers limit a peer that has a long delay to the proxy. Put the
  proxy near its two peers.

### 33. The link model is a TCP sender on virtual time (`SYNC-186`)

The proxy carries bytes over TCP, so it cannot lose a packet. The first model
delayed each piece of bytes and added a stall for a loss. It was too fast in
three cases. Data that waited in a gap left at the end of the gap, but a real
sender waits for its next try. A stall with other data behind it cost almost
nothing. Nothing limited the data on the way, but at 4 % loss and 300 ms a real
sender gets 30 to 45 kB/s on a link of 3000 kbit/s.

**Decision.** Each direction of a connection has one TCP sender on virtual time.
It cuts the stream into segments of 1448 bytes and gives each segment to the
path. The path takes a segment, or gives it a time of arrival. This is the only
model, because an option would make two results with one profile name.

- The rate passes one packet at a time, with 66 bytes of headers. There is no
  burst.
- A lost segment holds all data behind it. The sender sends it again when three
  later segments arrive, or at its timer. The timer is the round trip time and
  the larger of 200 ms and four times the jitter. It doubles after each timeout,
  to a maximum of 120 s.
- An outage takes each packet that is on its way. After a gap or a freeze, the
  data leaves at the next try of the sender. A packet after a freeze does not
  wait for the packets that the freeze took.
- A new connection starts with ten segments, and its window doubles in each
  round trip. A loss makes the window 0.7 times as large. Growth after a loss is
  linear. A timeout starts again from one segment. An idle connection goes back
  to ten segments.
- The setup of a connection takes one and a half round trips before the proxy
  connects to the target. A lost setup packet costs 1 s.
- The end of a stream goes through the same path as its data.
- A client is gone in two cases only, and then the target never gets its
  connection. It ends while the link is frozen on command, or it resets the
  connection. In both cases, the connection is not open yet: its setup has no
  answer.
- Each other half-close waits for the next try of the setup. The target gets the
  connection, the data and then the end. A client that sends a request and then a
  half-close is a normal client, and a planned gap must not lose its request.
- The seed and the number of a connection start its random sequence. Thus one
  connection does not change the losses of another one.
- To compare two versions of a program on a profile with random loss, use at least
  8 seeds, and the same seeds for each version. The median of 3 seeds can be
  wrong by a factor of 2.
- `MODEL_VERSION` changes when the same profile and seed give other times. The
  first line of the program and each `stats` answer have `model=<version>`. Do not
  compare results of two versions.

**Limits.** The model does not contain these parts:

- a comparison with `tc netem`. The tests compare the model with calculated
  times and with the known rate of TCP at a given loss.
- a queue that discards packets when it is full. The byte limit of `SYNC-185`
  bounds the queue.
- a random loss or a jitter of an acknowledgement, and its share of the rate.
- a probe for a lost last segment, a cubic window, a receive window and a second
  stream.
- the round trips of TLS or of a VPN.
- a sender that stops after too many tries.
- a reset after the setup. The proxy sends it as a close behind the data.
- a difference between a complete close and a half-close of a client. The proxy
  reads the same end of the stream for both. Thus a client that calls `close()`
  in a planned gap can give the target one short, late connection after the gap.

The segments and their timers also have a cost for tests. A gap that comes often
can meet each try of a sender, as on a real link. In a test with a short cycle,
keep the gap and one round trip together below a third of the cycle.

### 34. A new connection replaces the older one of the same run (`SYNC-187`)

When a link dies without a close, the hub sees it only after the silence limit
(25 seconds). A client connects again earlier than that. During this time the
device had two sessions, and this had three effects:

- The old session kept the one transfer place of the device. An upload, a
  download or a file of a conversation got `RateLimited` for up to 30 seconds.
- Input that waited in the old connection could arrive after the `Welcome` of
  the new one. The `Welcome` said that this input did not arrive, so a person
  could send it a second time.
- The hub continued to prepare boards, conversations and pictures for a
  connection that nobody read.

**Decision.** A client tells the hub which connections belong together:

- `Hello.client_instance` (field `11`) has 16 random bytes. A client makes a new
  value for each run of the program, and for each kind of connection in one run.
  `Hello.connect_number` (field `12`) goes up by one for each connection that
  this instance starts, also when the connection fails. The first number is 1.
- The hub releases each session of the same authenticated device with the same
  instance and a lower number. It does this before it reads
  `acked_input_seq` for the `Welcome`, under the same lock. The transfer places,
  the conversation subscriptions, the picture streams and the queues of the old
  session are free when the `Welcome` goes out.
- After that, no frame of the old connection has an effect. A frame that waited
  for the lock finds no session, and the thread of the old connection ends.
  Thus `acked_input_seq` is final for the run of the client.
- A `Hello` with a number that is not higher than the number of a registered
  session of its instance comes from a try that the client gave up. The hub ends
  this new connection without a `Welcome`, and the registered session stays.
- A client that sends no instance, an instance with a different length, or no
  number is an older client. All its sessions stay side by side, as before.
- The away desktop makes one instance for each home that it connects to, and it
  sends the two fields. A home sends none of them, because the
  hub already replaces the connection of a home by its node ID. The hub ignores
  the fields in a `Hello` with a node ID.

The reason for an instance and not a rule for the device: a device can have two
sessions that work, for example two programs or two windows, and `SYNC-120`
permits it. The reason for the number and not the time of arrival: on a link
with gaps, an old try can reach the hub after a newer one.

A shorter silence limit was the alternative. It would end sessions on a slow
link that works ([decision 26](#26-back-pressure-in-a-session-of-the-hub-sync-179)),
and it would still leave a time with two sessions.

**Limits.** The fields are a claim of the client. They can end only a session of
the same authenticated device, which this device can also end in other ways. The
hub does not write the instance into a log or into its store. A home finishes the
clone of a repository that runs, and this clone keeps its place, as after each
disconnect. The rate limits of a device do not start again. A new run of the
program has a new instance, so the session of the earlier run stays until the
silence limit.

### 35. Small chunks, and a document that goes to its end (`SYNC-188`)

A home sent a full document in chunks of up to 512 KiB. One step of a session at
the hub took at most 4 frames of conversation text, and the next step starts
only when the writer is empty (`SYNC-179`). A document of 1 MiB thus filled one
step. An answer to a key that came just after this step waited until the whole
document was on the link. At 200 kbit/s, 1 MiB takes 42 seconds.

**Decision.** The home makes small chunks, and the hub completes a document that
it started to send:

- The home fills a chunk with blocks up to 32 KiB (`CONVERSATION_FULL_CHUNK_BYTES`).
  A document has at most 16 chunks, so a document larger than 512 KiB has chunks
  of at least one sixteenth of its size. When the blocks do not fit in 16 chunks
  of that size, the home adds one eighth to the size until they fit. A larger
  increase, for example two times the size, gives an urgent message a longer wait.
- A chunk can be larger than this size in two cases. A block that is larger gets a
  chunk of its own. The last chunk also holds the list of sent files, the queued
  previews and the prompt suggestion, and these do not count. They are usually
  small, but their limits permit about 290 KiB.
- The limit for a received frame stays 512 KiB, and the wire format does not
  change. A receiver accepts each size up to this limit, as before.
- The chunks of a document go out in order and before each later change of the
  same panel.
- A document that began goes out to its end. Changes can be lost in the meantime,
  because at most 8 of them wait for one panel and not each one can be joined
  ([decision 38](#38-changes-that-wait-are-joined-sync-192)). The hub then asks the
  home for a new document after the last chunk. Before this decision, it dropped
  the rest of the document and asked at once. With small chunks, a busy panel could then lose
  each document before its end.
- A document that did not begin gives way to a new one at once, as before. A
  newer document, a fallback and the end of a subscription also replace a
  document that began, as before.
- A session can hold 512 conversation frames in place of 32, because the same
  document now has more chunks. The limit of 8 MiB does not change. It is the
  limit of the memory, and chunks of 32 KiB reach it before 512 frames.

**Limits.** The chunks of a document share a step with the other bulk data
([decision 28](#28-urgent-messages-before-bulk-data-sync-181)). An answer can wait
for one chunk. For a document of 1 MiB a chunk has about 75 KiB, and for the
largest document of 8 MiB it has 512 KiB.

The bytes of a document do not change, but it takes more steps. When a client gets
a document and other bulk data at the same time, the document can end later than
before, by at most the time of the other data.

At 24 kbit/s, a chunk of a document larger than about 1 MB takes more than 25
seconds. An away device of an older version ends its session after 25 seconds
without a complete message
([decision 40](#40-each-byte-from-the-hub-counts-for-the-silence-limit-sync-193)).

A hub of an older version keeps its limit of 32 frames, and it drops the rest of
a document when more than 8 changes wait. With a home of this version, two
documents larger than 512 KiB fill it, and a busy panel on a slow link can need
more tries before a document is complete. Thus update a separate hub before the
homes that use it. A new hub with an older home gets chunks of up to 512 KiB and
works as before.

### 36. Small batches of a catch-up, and each line one time (`SYNC-189`)

An away device counted only a complete message as a sign of life. It ended its
session after 25 seconds without one. The hub sent the lines that a device
missed in batches of up to 256 KiB. At 24 kbit/s, one such batch takes 87
seconds. The device thus ended the session before the batch was complete,
connected again, and asked for the same lines. It never got them.

**Decision.** The hub divides the lines of a catch-up into small batches, and it
sends each line one time:

- A read of the store gives one batch of one panel: at most 512 lines and 48 KiB
  of text (`CATCH_UP_BATCH_BYTES`). A line is never divided. At 24 kbit/s, 48 KiB
  take 16 seconds. In a private network with encryption, the packet headers add
  up to 9 percent. A batch of 64 KiB would take 22 to 24 seconds, and one short
  stop of the link then passes the limit.
- The panels take turns with one batch each
  ([decision 28](#28-urgent-messages-before-bulk-data-sync-181)). When the size
  limit cuts the last lines of a panel, the stored screen waits for the batch that
  has the last line. A client thus does not get a screen with missing lines above
  it for that reason.
- The session keeps two positions for each panel
  (`crates/horizon-hub/src/session/panel_cursor.rs`): the end of what it sent,
  and the last position that the client asked from. A client that sees a screen
  with a later last line asks for the missing lines after each batch. When the
  new position is after the last one and not after the end, the request only
  confirms lines, and the session continues. Before this decision, the session
  went back to that position and sent the batches that were on their way again.
- Each other request sets the position, as before: the same or an earlier
  position, a position after the end, and a new subscription. A client drops the
  lines of a panel that is not on its board. When the hub sends such a board, the
  next request for that panel also sets the position.
- A request from line 0 with a window confirms only when no more than that window
  is left to send. When more is left, it sets the position. A terminal starts a new
  epoch when its size changes, and then sends its complete history. The live screen
  of the new epoch goes out before the lines. A client that is near sees the screen
  and asks for its window before the lines went out. The session does not know the
  window before that request. If the request only confirmed, the client would get
  all lines that the hub keeps, up to 256 KiB, and not only the last ones.

The limits for a received frame and the wire format do not change. A client of an
older version accepts the small batches, because a batch could always be small.

**Limits.** These messages can still take longer than 25 seconds at 24 kbit/s: a
page of older lines that the client asks for (up to 256 KiB), a large chunk of a
document (`SYNC-188`), and a large media frame. A client that waits for the
receipt of an input ends the session earlier (`SYNC-113`): it sends a `Ping` after
at most 6 seconds, and it ends the session when no message arrives in 6 seconds
more. Below about 70 kbit/s, a batch of 48 KiB takes longer than 6 seconds. An
input during a long history can thus still end the session. With batches of 256
KiB, this was the case below about 350 kbit/s. After it connects, the client
sends terminal input again that did not expire.
During such a message, a client of an older version ends its session after 25
seconds ([decision 40](#40-each-byte-from-the-hub-counts-for-the-silence-limit-sync-193)).

When a client misses more than 512 lines, the stored screen can come before the
last lines, as before. The client then asks for the lines, and it gets them.

The rule for a request depends on the client. A client that drops the lines of a
panel that stays on its board must send a new subscription, or ask two times from
the same position. The clients of Horizon do not drop lines in this way.

### 38. Changes that wait are joined (`SYNC-192`)

A home sends at most 10 changes per second for a panel. At most 8 of them wait at
the hub for one receiver. When a link stood still for about one second, or was
slower than the agent wrote, the next change did not fit. The hub dropped the
waiting changes and asked the home for a complete document. For a long
conversation, that is some hundred kilobytes in place of a few. On a slow link,
the next changes then waited behind the document, and the hub asked again.

**Decision.** When a change has no room, the hub joins it with the last change
that waits for the same panel (`join_conversation_deltas` in
`crates/horizon-sync-protocol/src/conversation/join.rs`):

- The joined change goes from the base of the older change to the revision of the
  newer one. The receiver gets the same document as from the two changes.
- A receiver removes blocks first and stores blocks after that. Thus the newest
  statement about a block counts: a block that the newer change stores or removes
  replaces what the older change said. No block is in both lists.
- The status, the queued previews, the prompt suggestion and the history extent
  are complete in each change, so they come from the newer one. The list of sent
  files comes from the older change when the newer one has none.
- The hub takes only complete messages from the queue. A change that waits did not
  begin to go out, so it is safe to replace it.
- The first 7 changes that wait stay as they are. When the link moves again, the
  receiver gets them, and then one change with all the others.

The hub still asks for a new document when a change does not follow the last one,
when the joined change is larger than one message can be (512 KiB), when it
removes more than 4,096 blocks, or when the session has no room for it (512 frames
and 8 MiB). A new stream epoch starts with a document, as before.

The alternative was a larger queue. It only moves the limit: 10 changes per second
fill each queue when the link stands still for long enough, and the receiver then
gets each state of a block that grew.

**Limits.** A receiver does not see the states between two joined changes. That is
not new: the home already joins the changes that occur in the time between two
messages.

A joined change is one message, and a document goes out in chunks of 32 KiB. An
urgent message waits until the change is complete. At 24 kbit/s, a message of more
than about 75 KB takes longer than 25 seconds. An away device of an older version
then ends its session
([decision 40](#40-each-byte-from-the-hub-counts-for-the-silence-limit-sync-193)). A joined
change is that large only when the agent wrote that much new text while the link
stood still.

Changes are joined only when there is no room for one more. A link that is always
slower than the home still gets up to 7 changes that a newer one replaces in part.

### 40. Each byte from the hub counts for the silence limit (`SYNC-193`)

The hub counts each byte of a client as a sign of life
([decision 26](#26-back-pressure-in-a-session-of-the-hub-sync-179)). An away
device and the node connection of a home counted only complete messages of the
hub. One message can have 512 KiB. At 24 kbit/s, it takes about three minutes, and
the silence limit is 25 seconds. The client ended a session that worked and
connected again. The home then answered its cursor (`SYNC-184`) with the same
change as one message, which started again from its first byte. In the link
simulator `horizon-netsim` (model 2, 24 kbit/s, 8 runs for each size), a change of
96 KiB or more did not arrive within 10 minutes in any run. With this decision and
without an input, it arrived in each run: 96 KiB after 35 seconds and 512 KiB after
185 seconds.

**Decision.** For an away device and for a home, each byte from the hub starts the
25 seconds of the silence limit again, also when its message is not complete.
`WsPoll::read` (`crates/horizon-core/src/sync/ws_poll.rs`) is the only place that
reads the socket of the two loops:

- The stream of the WebSocket (`SyncStream`) counts the bytes that a read took from
  the socket. `WsPoll::read` compares the count before and after the read. When the
  count is larger and no message is complete, a part arrived.
- The read never waits: the socket does not block, so its time limit does not
  apply. The outbound side of the loop has no new delay.
- It reads also when the socket is empty. The WebSocket can hold a complete
  message in its own buffer, because one read of the socket can bring two
  messages.
- A byte counts one time, in the read that took it. A byte that arrives during the
  read also counts. A loop that does not read counts nothing, so a byte that stays
  in the socket does not keep a session.
- Bytes that the client writes, an empty socket, an error and the end of the
  connection are no sign of life. The read reports an error and the end of the
  connection, and the session ends in the same turn of the loop as before.

The first version looked for a byte in the socket (`peek`) immediately before the
read. A byte could arrive between the two steps. The read then took that byte, but
the loop did not count it, and no later read could find it. When the hub then sent
no more bytes, the session ended too early: one limit after the last sign of life
before that byte. The count in the stream has no such interval.

A link that brings no byte for 25 seconds ends the session as before.

**The dead link rule does not change.** While an input waits for its receipt, an
away device still needs a complete message as the answer to its probe
(`SYNC-113`). The receipt waits at the hub behind the message that is on its way.
When the session ends, the hub sends the receipt in the new session before the
large message starts again. A person thus sees sooner that the input arrived. Two
wider rules were built and measured on the same link. The change arrived in 8 of 8
runs with each rule:

- A byte also answers the probe. With a change of 512 KiB and 12 keys, the median
  time to a receipt became 30 seconds in place of 8 seconds. Of the 96 keys, 28
  showed first that they expired, although the home had typed them. The change was
  complete later (265 seconds in place of 249 seconds).
- The probe waits while a message arrives, for at most 25 seconds after the last
  complete message. With a change of 48 KiB and 12 keys, the change was complete
  after 17 seconds in place of 79 seconds. With 512 KiB and one key, the receipt
  came after 26 seconds in place of 8 seconds. The client also finds a link that
  stops in the middle of a message later. This rule changes `SYNC-113`, so it
  needs its own decision.

A longer silence limit was the other alternative. A person would then see a dead
link later. Smaller messages ([decision 35](#35-small-chunks-and-a-document-that-goes-to-its-end-sync-188)
and [decision 36](#36-small-batches-of-a-catch-up-and-each-line-one-time-sync-189))
stay useful, because urgent messages go out between them. One change of a
conversation is still one message.

**Limits.** The numbers come from the link simulator with 8 seeds, not from a real
network. The home was a stand-in. It advertises `conversation-resume-v1` and
answers a cursor with one message, as the publisher of a home does while it has the
base revision
(`sync_resume_gives_each_client_the_difference_from_its_own_cursor`).

The decision helps with a message that takes longer than 25 seconds, which is more
than about 70 KiB at 24 kbit/s, while no input waits. Without an input, a change of
64 KiB arrived in 8 of 8 runs before and after. Changes of 72 KiB and 80 KiB arrived
in 5 of 8 runs before, and in 8 of 8 runs now. A change of 48 KiB has no gain: with
12 keys it was complete after 78 seconds before, and after 82 seconds now.

With an input that waits, the session can still end during a large message, and the
message starts again. A change of 512 KiB was complete about 190 seconds after the
last key. A person who types without a pause thus still stops a large change. With
one key each second, changes of 128 KiB and 512 KiB arrived in 8 of 8 runs, but only
because the device refused keys: 64 confirmed keys without a result fill its queue.
The hub caused that wait. Each new session first offered the results that the device
already confirmed. In an experiment without these old results, the device refused no
key, and no change of 48, 128 or 512 KiB arrived within 10 minutes, with or without
this decision. A change was one message then. Now
[decision 44](#44-new-results-before-the-confirmed-results-sync-200) changes the order
of the results, and a large change goes in parts
([decision 50](#50-a-large-change-goes-in-parts-sync-203)). It thus also arrives while
a person types.

All other messages wait behind a large message, because it is one frame. The dead
link rule watches an input only until the hub confirms it. When the result of the
home then waits behind the large message, the session stays, and the result comes
after the message. In the simulator, that occurred for 3 of 192 keys, which waited
for about 3 minutes. Before, the session ended after 25 seconds, and the result
came in the next one.

A hub that sends one byte in each 25 seconds keeps the session of a client, as a
client does at the hub. This is not new, because a `Pong` has the same effect. A
link that stands still for longer than the limit in the middle of a message ends
the session, and the message starts again. Each read has one more system call. The
wire format does not change.

### 41. A slow older page keeps its request (`SYNC-199`)

An away device asks the home for one older page of a conversation
(`SYNC-156`). It waited 15 seconds for the complete answer and then sent a new
request. The hub keeps one request for each panel, so it dropped the rest of the
first answer. The new request started the same page from its first byte. A page that
needs more than 15 seconds thus never arrived, and the row that loads stayed on the
screen. The copies that already waited at the hub still used the link.

**Decision.** `ConversationHistorySubState`
(`crates/horizon-core/src/sync/subscriber/conversation_history.rs`) has these rules:

- Each accepted part of a page starts the answer time again.
- When the answer time ends, the subscriber waits for the backoff of `SYNC-156`
  (1 second, doubled for each attempt to at most 30 seconds). Then it sends a new
  request. A late answer still counts until then.
- After a request without an answer, the answer time doubles: 15, 30 and then 60
  seconds. The connection keeps this time for the next pages of all panels. Without
  this rule, a link that needs 25 seconds for each page would load each page two
  times. A new connection starts with 15 seconds again.
- Only the subscriber sends a request again. The view asks only for a panel that has
  no request, so it cannot stop an answer that is on its way.
- A part counts one time, in order, and only for the request that waits. A part of an
  old request changes nothing.

**A dead request.** A page has at most 16 parts. A request without an answer ends at
most 90 seconds after its last accepted part: 60 seconds and a backoff of 30 seconds.
It does not stop the live tail or the requests of other panels.

A fixed answer time of 60 seconds was the alternative. It needs less code, and no page
loads two times. But the home can lose a request, because the hub forgets the request
when the connection of the home ends. A person would then wait 61 seconds in place of
16 seconds, also on a fast link.

**Numbers.** The link simulator had a real hub, a real away device and a stand-in home
that answers at once. Each run asked for 6 pages for each panel, one after the other,
for at most 10 minutes. Each row has 8 runs (seeds 1 through 8).

| Link | Panels | Page | Pages, before | Requests, before | Pages, after | Requests, after | Time, after (median, worst) |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `weak-cell` | 1 | 200 KiB | 48 of 48 | 48 | 48 of 48 | 48 | 60 s, 67 s |
| `weak-cell` | 1 | 400 KiB | 0 of 48 | 320 | 48 of 48 | 56 | 140 s, 145 s |
| `weak-cell` | 1 | 800 KiB | 0 of 48 | 320 | 48 of 48 | 64 | 316 s, 329 s |
| `weak-cell` | 3 | 200 KiB | 8 of 144 | 968 | 144 of 144 | 187 | 229 s, 245 s |
| `lossy-mobile` | 1 | 400 KiB | 41 of 48 | 201 | 48 of 48 | 54 | 92 s, 109 s |
| `lossy-mobile` | 1 | 1600 KiB | 0 of 48 | 320 | 43 of 48 | 75 | 600 s, 600 s |
| `lossy-mobile` | 3 | 800 KiB | 3 of 144 | 963 | 7 of 144 | 223 | 600 s, 600 s |

**Limits.** The numbers come from the link simulator, not from a real network. When the
first part of an answer needs more than about 60 seconds, the page can still fail to
arrive. The hub sends one part of at most 512 KiB as one message, and the parts of other
panels go out between them. The parts of an old request that wait at the hub also use
the link. The last two rows of the table show this limit. The first page on a slow
link can still go out two times, because the answer time grows only after a request
without an answer. The answer time does not become shorter in the same connection. After
a slow answer, a lost request is thus sent again later than on a new connection.

### 42. The live input line decides a model change (`SYNC-195`)

The model command starts with Ctrl-U, which removes the text in the input line of
the agent. The home must not send it when a person wrote a draft there. The check
used the line of the last background read of the conversation. Without an open
Conversation view, the home reads a panel that waits only once in about 10
seconds. The stored line was thus old, with two faults:

- An old "empty" hid a draft that came later. The home sent Ctrl-U and removed it.
- An old text refused the change, although the line was empty. A message or a
  command of an away device is in the line for a fraction of a second. A read in
  that time blocked each model change until the next read.

**Decision.** For each model change, the home reads the live terminal directly
before the first key (`panel/conversation/live_line.rs` in `horizon-core`,
`sync/actions/model_switch/live_line.rs` in `horizon-ui`). The change can come from an
away device or from the model picker on the desktop of the home (`CONV-313`):

- One read gives the input line, the state of the agent and an open card. It runs on
  a worker thread, because it copies and parses the terminal.
- The command goes out only when the agent waits, no card is open and the line is
  empty. The last input of the terminal must be at least 250 milliseconds old, so
  that the agent had time to show it.
- A read counts only while it is current: the panel has the same terminal, and that
  terminal received no input and no output since the read started. The home checks
  this in the same pass of its frame loop that writes the first key. If it is not
  current, the home reads again. An age limit alone would refuse without a reason on
  a home that draws slowly, and it would not see a key that came directly after the
  read.
- If the line has text, the agent works or a card is open, the home reads again
  after 50 milliseconds, for at most 1 second. A message of another device is gone
  by then. A draft stays, and the change ends with `Refused`, the reason and zero
  bytes. For the model picker on the desktop, the composer shows the reason. The home
  does not put saved settings back, because nothing changed them.
- The change is in the list of running changes from its start. A second change for
  the panel gets `Refused` at once and starts no read.

**Limits.** Three gaps stay. Output that the operating system holds and that the
terminal of the home did not read yet is not in the read. The same is true for a key
that the agent received, but shows later than 250 milliseconds after it. And the
home checks the line before the first key of the change only: a text that a person
types between two commands of one change is not found.

When the agent waits but the reader does not find its input line, the home reads for
1 second and then sends the command, as before. A refusal would stop each model
change in an agent version that the reader does not know.

The model picker on the desktop used the stored line until `CONV-313`. An open
Conversation view reads the terminal again after each output, so its line was old only
for a part of a second. But a key in that time was enough to lose a draft. A second
rule for the picker thus had no use, and `decide_model_switch` does not get the stored
line now.

The two sides of a model change have their own files. The home side, with the read
and the keys, is in `sync/actions/model_switch.rs` and its modules `live_line.rs` and
`settings.rs`. The away side, which sends the action and settles its answer, is in
`model_switch/away.rs`. A change of the rules of the home thus does not touch the code
of the away device.

### 43. No input to a program that ended (`SYNC-196`)

A panel can stay open after its program ended. The home examined only if Horizon
had stopped the terminal. The event loop of the terminal ends with the program,
but its queue still accepts input. Thus the home answered `Delivered` for text
that no program read.

**Decision.** The home answers `TargetMissing` and types nothing when the program
of the panel ended.

- The event loop reports the end of the program, of a program in a holder, and of
  a lost link to a holder. The listener of the terminal stores this end at once
  (`OutputWakeState::note_program_end`). It does not wait for a window that reads
  the events.
- `SyncTerminalHandle::is_live` is false after the end. All checks that use it get
  the new answer: input, the Enter behind a text, the digit of a question, and an
  approval. When a text was typed and the agent ended before its Enter, the result
  stays `NotSubmitted`.
- The home examines the end again directly before the write, in the step that
  counts the input.
- The program of a panel is the process that Horizon started. When that process is
  a shell, and an agent ended in it, the shell still takes input.
- A restart makes a new terminal, which takes input.

A client already shows `TargetMissing` as not delivered. A new value would tell an
older client nothing.

**Limits.**

- The program can end after the write and before it reads the input. The result is
  then `Delivered`. The home cannot know if the program read the text.
- There is a short time between the end of the process and the report of the event
  loop. An input in this time is also `Delivered`.
- When the event loop stops because of a read or write error, it reports no end.
  The window of the home then also shows no end.
- An away desktop shows `remote panel closed` for `TargetMissing`, also when the
  panel is still open.

### 44. New results before the confirmed results (`SYNC-200`)

The hub keeps the last 256 results of a device and sends them in batches of at most
64. The next batch goes out only after the device confirmed the batch before it. A new
connection got all these results again, from the oldest one. A new result thus waited
behind up to four batches of results that the device already had. When a large message
stood between two batches, the new result waited behind that message too. When the
session then ended, the next session started again with the oldest result.

A device holds at most 64 inputs without a result (`MAX_PENDING_INPUTS_PER_DEVICE`) and
then refuses each new key.

Each write to a terminal is one input, and a typed key is usually one write. The input
number continues over all connections of a device. After some minutes of typing in total,
a device thus has about 256 confirmed results at each new connection. That is the normal
state of a device in use. Only a device that sent fewer than 256 inputs since its pairing
has fewer.

**Decision.** After a connect, the hub sends the results without a receipt first, in
sequence order. The results that had their receipt before this connection go again
after them. `InputStatusDelivery` (`crates/horizon-hub/src/session/input_status.rs`)
has the rule:

- The confirmed results go one time for each connection, in sequence order, up to the
  last one with a receipt at the start of the connection. They go again because the
  device can have lost its copy after it sent the receipt.
- The hub sends a batch of confirmed results only while no other result waits. It looks
  again before each batch. A new result thus waits behind at most one such batch.
- One batch is on its way at a time, as before. A batch without its receipt goes again
  after the silence limit of the hub. When a new result came in that time, the new
  result goes first and the confirmed batch after it.
- The receipt, the history of 256 results, the query for a pruned result
  (`input-status-reconcile-v1`) and the wire format do not change. The rule is only in
  the hub and helps each version of a device.

**Measurements.** The link simulator `horizon-netsim` (model 2) ran with the real
publisher, the real hub and the real away device, 8 runs for each case. The device had
256 confirmed results. The two programs differed only in the hub. Each time is a median
of the runs.

After a cut, the device came back and typed one key. The result of this key arrived after
4.8 seconds before and 2.2 seconds now on `weak-cell`, 3.5 and 1.6 seconds on
`lossy-mobile`, and 7.2 and 3.0 seconds at 24 kbit/s.

A person typed while one change of 512 KiB went to the device in parts
([decision 50](#50-a-large-change-goes-in-parts-sync-203)). The table gives the refused
keys of all runs, and the medians of the slowest result and of the complete change:

| Link and keys | Refused keys, before | Now | Slowest result, before | Now | Change complete, before | Now |
| --- | --- | --- | --- | --- | --- | --- |
| `lossy-mobile`, one key each second | 0 | 0 | 19 s | 12 s | 20 s | 19 s |
| `weak-cell`, one key each second | 0 | 0 | 40 s | 14 s | 41 s | 36 s |
| `weak-cell`, 10 keys, then 3 s of silence | 86 of 590 | 0 of 588 | 37 s | 15 s | 38 s | 40 s |
| 24 kbit/s, one key each second | 1000 of 1806 | 0 of 2309 | 218 s | 58 s | 229 s | 298 s |
| 24 kbit/s, 10 keys, then 3 s of silence | 2499 of 3221 | 148 of 4416 | 207 s | 52 s | 211 s | 288 s |
| 24 kbit/s, 10 keys, then 10 s of silence | 855 of 1550 | 0 of 1833 | 229 s | 55 s | 235 s | 264 s |

The change arrived in each run, before and now. On `weak-cell`, the refused keys were
fewer in 5 of 8 runs and zero before and now in the other 3 (p = 0.06). This does not
prove a difference in refused keys on that link.

The gain needs a device with many confirmed results. On `weak-cell` and `lossy-mobile`, a
change of 48 or 128 KiB gave no clear difference. The same is true for a return with 0 or
64 confirmed results, and for a person who types when the device has no confirmed results.

An alternative was to never send a confirmed result again. A device that lost its copy
then keeps the input as pending, because the hub answers its query only for a pruned
result
(`sync_same_store_reconciles_legacy_results_and_archives_only_pruned_sequences`).

**Limits.** The numbers come from the link simulator with 8 seeds and a stand-in home,
not from a real network.

At 24 kbit/s, a large change arrives later while a person types. For 512 KiB, the median
of the differences was 24 to 77 seconds. Before, the device refused keys, and a refused key
starts no dead link probe. Now each key goes to the hub. While a key waits for its receipt,
a message that takes too long ends the session (`SYNC-113`). The next session continues
after the last part that arrived. A change that is one message starts again from its first
byte. In an earlier test at 24 kbit/s with one key each second, one message of 24 KiB
arrived in 7 of 8 runs within 10 minutes, and one of 32 KiB in 6 of 8. With the order
before this decision, both arrived in 8 of 8 runs. This applies to one block that the home
does not divide, for example one long call of a tool.

At 24 kbit/s with 10 keys and then 3 seconds of silence, the link is too slow for the keys
and the change together. The device still refuses some keys.

A device that has lost its copy waits longer for a confirmed result while new results
come. A result that gets its receipt during the connection and has a lower number than
the last confirmed one can go one more time in that connection. The device stores the
same result again, which changes nothing.

### 46. The live tail stays during a network break (`SYNC-198`)

A weak link can break many times in a minute. Without this decision, each
break makes the panel build the conversation again from the terminal mirror.
That text can differ from the text of the home. When it gives no conversation,
the terminal replaces it. The live tail now uses the rule
of a loaded page (`SYNC-156`): the subscriber supplies the exact document that
the view painted last, read only. The panel shows `Home offline` for the whole
break, because the kept conversation can look live. In the Conversation view,
this sign also replaces the reason for a raw terminal, such as an open approval
or a full-screen program. The sign and the refusal of
input use the same condition. Thus the sign also shows when the hub stays
connected and only the home of this panel is offline.

A home that stops is also a break (`CONV-322`). It first reports itself as
offline, and then its hub closes the connection. The kept document stays
through both steps. An earlier rule ended the document when the last board
listed the home as offline. Then each normal stop of a home moved the reader
to a different place, but a cut of the link did not. The offline state is not
a removal: the node and its panels stay on the board. The document ends when
the node or the panel is not on the last board, or when the home refuses this
device. After a revoke of the home, the hub also lists that home as offline.
Then the text that the device already showed can stay, read only, until the
panel goes or the document is replaced.

An open question is a part of the kept document, so its card stays at its place
during the break. Without this rule, the terminal replaced the card for one
frame. The field below then took the keyboard back from that terminal
(`CONV-251`), became taller and moved the card. The card takes no answer. The
Conversation view also sends no Stop and no model choice, and it queues none.
The agent can show a different screen when the link returns, and an old digit
would then answer a question that the person did not see. The draft stays.
The card takes an answer again after the return if the home still shows the
same question. If the question closed during the break, the card goes.
Input in the Terminal view keeps its replay after a break.

A retry during the break can connect and then get no answer (`CONV-302`). A
dead link does this when a part of the path still accepts connections. The
device waits for the answer for the time limit of the handshake (5 seconds). It
then reports `websocket handshake timed out`, which has the same meaning as a
refused connection: the device cannot reach the home. The kept document stays.
An answer that is not a handshake ends the kept document: `401`, `403`, each
other HTTP status and text of a different protocol. The reason is that an
answer comes from a server, and that server can be a different one or can have
removed this device.

The error has the same meaning in the first pairing: the device shows that it
cannot reach the home, and the subscriber keeps its code. The Device Sync
window and `horizon home join` end the attempt after its first failure, as for a
refused connection. The person then enters the same code again. Limit: when the
home got the request and only its answer was lost, the home has used the code.
The person then needs a new code.

A failed try changes nothing in the kept document and starts no time limit
again. The document on screen has no time limit. It stays until the link
returns, and it keeps the limit for the number of loaded pages. The limit of 30
minutes (`SYNC-197`) is for a panel off the screen on a live connection. The
break ends that state at once. A panel that leaves the screen during the break
keeps no document.

Limit: the away device needs some time to see a lost link. An answer that the
person gives before that time is an accepted input. The outbox keeps it and
sends it after the return. The home refuses it if a different question is
open at that time. The kept card says **Waiting for network** (`CONV-305`)
until the link returns or the input lifetime of 30 seconds ends. After the
return, and when this input has a result or is expired, the same card takes a
new answer.

The panel builds the conversation from the terminal mirror in these cases:

- The subscriber waits for a new full document after a lost change.
- The last change arrived after the last painted frame.
- The document showed queued messages. The subscriber then asks for a new
  full document.
- A new break comes before the home answers the new subscription.

### 48. A picture ends after silence, not after a fixed short time (`SYNC-201`)

An away device ended each picture request 20 seconds after it sent the request,
and the hub ended its relay after 15 seconds. The parts that arrived in that time
did not change the limits. A conversation picture has up to 1.5 MiB in six parts,
so a link below about 840 kbit/s cannot send the largest one in 15 seconds. The
away device then showed the placeholder, asked again and received the same first
parts again. The picture did not arrive, and each new request used the link.

**Decision.** Each side has two limits. The constants are in
`crates/horizon-sync-protocol/src/conversation/pictures.rs`:

| Limit | Away device | Hub |
|---|---|---|
| Idle limit: the time without an accepted part | 100 seconds | 120 seconds |
| Total limit: the time from the request | 20 minutes | 21 minutes |

- **The idle limit** starts again at each accepted part. One part has up to 256
  KiB. At 24 kbit/s, it takes about 88 seconds.
- **The parts of all pictures share one connection** and arrive one after the
  other. A request can thus wait behind the parts of another picture. On the away
  device, an accepted part starts the idle limit again for each request that
  waits. At the hub, it does so for each relay of the same home.
- **Only an accepted part counts.** A part for an unknown request, for a different
  panel or with a wrong number does not start the idle limit again. An error answer
  ends its own request and does not change the others.
- **The total limit** is fixed. A peer that sends small parts can keep the idle
  limit away, but it cannot keep one of the four places of a device for longer
  than the total limit.
- **The hub does not end first.** Its two limits are longer than those of the away
  device. A compile-time assertion compares them.

The wire format does not change. An away device of an older version ends its
request after 20 seconds and sends a cancel, as before. A hub of an older version
ends the relay after 15 seconds with `Busy`, as before.

**Limits.** When no answer comes and the connection stays open, the away device
now tries again after 100 seconds in place of 15 seconds. A connection that ends,
an error answer and a full queue still end the request immediately. A part that
waits behind other large data for longer than the idle limit can still end the
request.

**A panel that leaves the screen (`SYNC-197`).** Its waiting picture requests end at
once with a cancel. The held state has no picture request and no received parts.
After the return, the view asks again: the new request goes out behind the
subscription, starts at the first part and has new limits.

**Two idle rules.** An older page has the rule of `SYNC-199`, and a picture has the
rule of this section. An older page has its own time for each request, and the
subscriber sends the request again. The pictures share their idle limit, and the
subscriber sends no request again. A part of a page does not extend a picture, and a
part of a picture does not extend a page.

### 49. A model change can wait until the agent is done (`SYNC-194`)

A home refused the model change of an agent that works. The person had to watch the
agent and choose the model again at the correct moment. On an away device this moment
is easy to miss.

**Decision.** An away device can ask the home to keep the change
(`SetAgentModelAction.wait` = `SET_AGENT_MODEL_WAIT_WHEN_DONE`). The home answers with
the outcome `Waiting`, which ends the action, and does the change later. The home owns
the change, because the away device can be closed or offline when the agent is done. The
rule of the waiting change is in `panel/conversation/model_switch_wait.rs` in
`horizon-core`. `sync/actions/model_switch/waiting.rs` in `horizon-ui` applies it.

- **One change for each agent.** The newest choice replaces the earlier one. A choice of
  the model in use removes the change, and so does `SET_AGENT_MODEL_WAIT_KEEP_CURRENT`.
  Until the first key of its command, a try types nothing and can be taken back. After
  that key, the change cannot be removed.
- **When the agent is done.** The agent waits for a request, no card or menu is open and
  no input is on its way to it, for 2 seconds without a break. An agent looks idle for a
  moment between two tools, and its known state can be older than its screen. The home
  thus also examines the terminal before it accepts that the agent is idle. When the
  state is old, the change of an agent that seems idle can start at once and then find
  an agent at work in its live input line. If it typed nothing, it waits too, and its
  action completes with `Waiting` in place of a refusal.
- **No mixed input.** Before each try, the home asks the publisher for a hold of the
  input of away devices (`SYNC-123`). It types only while the hold is active. The live
  input line decides as in
  [decision 42](#42-the-live-input-line-decides-a-model-change-sync-195), so a draft of a
  person at the home stays.
- **Tries.** A try that typed nothing, or that a state of the agent or a text in its
  input line stopped, starts again after 10 seconds. After 30 tries at an agent that
  is done, the change fails. A person at the home thus has about 5 minutes to send or
  remove a text. The change does not come into effect a long time after the person
  forgot it. A try that finds an agent at work, or an open card, typed nothing and
  does not count: the person asked to wait for that work, and long work must not use
  up the tries. If the agent got the command and did not confirm it, the change fails
  at once. The same command would give the same result, or it would change the model
  two times. It also fails at once when the program of the agent ended or the agent
  does not have the model any more.
- **What a device sees.** `PanelSummary.agent_model_wait` gives each away device the
  model, the level and the state of the change. A failure has a reason. Each change has
  a different ID, also after a restart of the home, so a device can show the end of one
  change one time. The state is `CHANGING` only from the first key of the command, so a try
  that types nothing does not make the state change to and fro. The home removes a
  completed change when the model in use says the same, or after the next full turn that
  it sees, because an agent can give its model another name. In each case it shows the
  change for 10 seconds or more. After a short turn the home can still know the earlier
  model only, and a device must not show that model again.
- **Stop.** A change that waits stays after a Stop. A person often stops an agent so that
  the next request goes to another model. A Stop after the first key of the command ends
  the change with a failure.
- **Restart.** The home holds the change in memory only. After a restart nobody knows if
  the person still wants it, so it is gone and the field is absent.
- **Older peers.** An older home ignores `wait` and refuses a working agent as before.
  Without `wait`, a new home does the same. Only an action with
  `SET_AGENT_MODEL_WAIT_WHEN_DONE` gets the outcome `Waiting`, so an older device never
  sees it. A device offers to keep the model in use only while the field says that a
  change waits.

A model change that ends before its first key does not write the settings of the agent.
The home puts back only what a command could have changed. Before, such a change also
wrote the file, and a setting that a person changed in that moment was lost.

**Limits.** An agent whose end of the turn does not reach the home stays at work for the
home, and its change continues to wait. A home without a running publisher gives no
hold, so its changes wait too. When a device loses its access, a change that it already
sent stays. A Stop in the short time in which the home puts the settings back after a
confirmed command gives a failure, although the agent has the new model. Directly after
a change without `wait`, the home knows the new model only after the next request, so a
choice of the earlier model in that time can count as the model in use. The model picker
on the desktop of the home does not wait. It refuses a working agent as before.

### 50. A large change goes in parts (`SYNC-203`)

A change of a conversation was one message of at most 512 KiB. The hub sends a
complete message before the next one of the same session. At 24 kbit/s, a change of
512 KiB needs about 3 minutes, and each other message waits behind it: the receipt of
a key, the echo of a shell, the state of another panel. When the away device sends a
key in that time, it hears no complete message and ends the session (`SYNC-113`). The
change then starts again from its first byte.

**Decision.** The home divides a change that is larger than 8 KiB (`PART_BYTES` in
`crates/horizon-core/src/sync/conversation/publisher/parts.rs`):

- A part is an ordinary `ConversationDelta` with a revision of its own. The parts
  follow each other, and the last one gives the new document. The home sends them
  directly one after the other, as it sends the chunks of a document.
- The wire format, the hub and the away device do not change. An older away device
  sees some changes one after the other. An older hub relays them, and it joins them
  when more than 8 wait (`SYNC-192`).
- A device that comes back names the last part that it has. It gets only the next
  parts, with the same revisions. This is also true after a pause of the panel
  (`SYNC-184`) and for a panel that was off the screen (`SYNC-197`). A change that
  occurs in the meantime starts from that part.
- A change of 8 KiB or less keeps its one message with the same bytes. A change of
  more than 512 KiB is still a full document.

**The document between two parts.** It is the new document before a line, the cut, and
the old document from that line on. A person sees it, and a reader of the conversation
uses it. The home divides only at a line where that document is correct:

- The old document has a block that starts at the cut. Else a row of the terminal
  would be there two times or not at all. After the end of the old document, a cut is
  possible when the new blocks are at least as large as the block that they replace.
- The document does not end in a question, because the last block is an open question.
  An answered question thus does not open again, and a new one opens with the last part.
- All files that the agent sent for the first time are in the first part. An away
  desktop compares with the first change after a return (`SYNC-159`).
- The document is not above the limits for blocks and files.

When no line is safe, the change goes in one message. The fields that are not blocks
follow these rules:

- The status of a working agent goes with the first part. The end of the work goes
  with the last part.
- The prompt suggestion goes with the last part.
- A queued message leaves the queue in the part that shows it in the conversation.
- A permission prompt is not in a delta. It is a fallback, as before.

**The history of revisions.** One entry is one change, not one part. It has the new
document, the old document and the cuts. The home makes the document between two parts
again when a cursor or a picture request names its revision. The old document is usually
the new document of the entry before it, and then it counts one time. The limit of `10`
updates per second counts changes.

**The memory of the history.** The history of one live panel has at most `16` documents
(`MAX_CONVERSATION_REVISION_HISTORY`), as before, and now also at most 16 MiB
(`MAX_REVISION_HISTORY_BYTES`). The oldest entries go first. The newest change stays with
its old document, also when these two alone are larger. The sizes are estimates of the
heap data, as for the held panels (`SYNC-184`).

The old document of a change counts as a document. Thus, a history with parts can have
fewer than `16` changes. When each change starts at the new document of the change before
it, the history has 15 changes. When each change starts at a state between two parts, no
document is there two times, and the history has 8 changes. A device whose revision is not
in the history gets the full document, as before.

| History in memory | Before | Now |
| --- | --- | --- |
| One panel with a document of 0.5 MiB | 8 MiB | 8 MiB |
| One panel with the largest document (8 MiB) | 128 MiB | 16 MiB |
| One home, 64 live panels of 0.5 MiB | 512 MiB | 512 MiB |
| One home, 256 live panels (`MAX_SYNC_TOTAL_PANELS`), largest documents | 32 GiB | 4 GiB |

The numbers are limits and not the normal use. A panel with a smaller document or with
fewer changes uses less. The number of documents did not increase, so no home keeps more
than before. The table has the sizes on the wire. A panel without a device is not in the
table: all of them together keep at most 16 MiB (`MAX_HELD_BYTES`).

**A file beside a large change.** The size rule for file chunks (`SYNC-191`) counts the
messages of one step to one subscriber together, because each part alone is smaller than
its limit of `16 KiB`.

These alternatives were examined:

- *The chunks of a document for each large change.* A document can be much larger than
  the change, and a device drops an incomplete document when its session ends.
- *A delta with a part number.* The change would show at one time, and one block could
  go in parts. It needs a new capability in the home, the hub and each away device.
- *Another part size.* With parts of 4 KiB, a change of 128 KiB with small blocks
  (1,000 characters) arrived after 61 seconds in place of 85 seconds at 24 kbit/s.
  On `weak-cell` (200 kbit/s to the away device), 480 KiB arrived after 42 seconds in place of 37 seconds.
  With blocks of 8 KB and on a good link, the two sizes were equal. The larger size
  makes half as many messages, and each one repeats the status and the queue.
  In an earlier test with 2 runs for each case, parts of 16 KiB and 32 KiB were slower
  at 24 kbit/s.

**Measurements.** The link simulator `horizon-netsim` (model 2) ran with the real
publisher, the real hub and the real away device, 8 runs for each case, with a limit
of 10 minutes. A person typed in a terminal at the same time. Each time is a median.

- At 24 kbit/s, a change of 512 KiB arrived in 5 of 24 runs as one message, and in 24
  of 24 runs in parts, after about 270 seconds. A change of 128 KiB arrived in each
  run. It needed 149 to 280 seconds as one message and 82 to 87 seconds in parts. The
  first text showed after 3 seconds. Before, nothing showed until the end.
- With one key each second and 128 KiB, the away device refused 26 % of the keys
  before and none now.
- On `weak-cell`, 512 KiB needed 94 to 123 seconds as one message and 37 to 39 seconds
  in parts.
- On the good link `long-haul`, the times differed by at most 0.2 seconds.
- An older page of 1,600 KiB on `lossy-mobile`, with a change of 128 KiB each minute,
  did not become slower.

**The cost.** Some keys wait longer beside a file transfer. The test had a file of
5 MiB, a change of 128 KiB each 30 seconds and one key each second on `lossy-mobile`,
with 16 pairs of runs. In each run, 90 % of the keys got their receipt within a
certain time. This time was about 0.3 seconds longer in parts (median of the pairs;
longer in 13 of 16 pairs, 5.5 to 5.7 seconds in the medians). 9.5 % of the keys
needed more than 6 seconds, and 7.8 % before. The median key and the longest key show
no clear change. The cause is not known. In the same runs, the slowest change arrived
3.7 seconds earlier (15 of 16 pairs). With only one change in the run, no clear
difference of the keys shows (24 pairs).

A part of the gain comes from the history. A return makes a new revision, and the home
keeps 4 MiB for a panel without a device. With one complete document for each revision,
a few returns removed the revision that the away device had. The home then sent the full
document again in each session.

**Limits.** One block is not divided. A long tool run is some blocks (decision 52). No
other kind of block was above 8 KiB in the examined conversations.
A person on a slow link sees a large change arrive in steps, from the top to the bottom.
When the link breaks between two parts, an away desktop keeps the document of the last
part if its view painted it (`SYNC-198`). The rest of the change comes after the return.
The numbers come from the link simulator, not from a real network.

### 51. An away desktop sends a message and its Enter as one input (`SYNC-204`)

An away desktop sent the text of a message, waited, and then sent the Enter as a
second input. A break of the connection between the two inputs left the text in
the input field of the agent without its Enter. The person could not see this.

**Decision.** The composer of a mirrored panel uses the one input of `SYNC-183`
when the hub has `input-submit-v1`. The home types the text, writes the Enter
itself and gives one result. The away desktop does one thing for each result:

| Result | Proof | Action |
|---|---|---|
| `Delivered` | The home wrote the text and the Enter. | Show **Sent to terminal**. |
| `Refused`, `TargetMissing`, `RoleDenied` | Nothing of the message stands in the field. | Give the draft back with the reason. |
| `SubmitUnavailable`, `SubmitUnsupported` | Nothing was typed. | Send this message one time as two inputs. |
| `NotSubmitted` | The text can stand in the input field. | Show the reason. Give no draft back. |
| `Expired`, a lost result, a changed store, each other result | None. | Tell the person to look at the terminal. Give no draft back. |

- **A device sends a message again only with proof.** Without it, a second message
  could reach the agent. Only the person sends a draft that came back.
- **`RoleDenied` is proof.** The hub compares the input with the role before it
  relays the input. It stores the result in the same step, and it relays only inputs
  without a result. When the device sends the same number again after a break, the
  hub gives the stored result, also after a change of the role. A home does not give
  this result for a message.
- **`Expired` is not proof.** The hub gives it also for an input that it relayed,
  when no result came back from the home.
- **Two inputs stay for the other cases:** an older hub or home, an answer to a
  question, a message above the size of one input, and a program that does not take a
  bracketed paste.
- **The connection decides, not the window.** A result can come at the start of a new
  connection. The window reads the state of the homes some times each second, so it can
  still show the home as offline at that moment. The hub sends the state of the homes
  before it sends a stored result. The device thus reads this state from the connection
  when a result asks for two inputs. If the home is offline there, the draft comes back
  with a notice. If the device cannot put the text into its outbox, the draft comes
  back with that reason.
- **A message is sent when its result says so.** A view that the person scrolled up
  goes to the end (`CONV-299`) when the result is `Delivered`, or when the text goes
  out as two inputs. It does not move at the Send, because a refused message must keep
  the reading position. When the person moves the view between the Send and the result,
  the result does not move it again. With two inputs from the start, the view moves at
  the Send, as before.

- **The clear of a context has no second way.** **Clear context** (`CONV-335`) sends
  its command as this one input. After `SubmitUnavailable` or `SubmitUnsupported`, and
  for an older hub or home, the device shows a notice and types nothing. The Enter of a
  second input could go to a different text. Until the result comes, **Stop** and its
  keys send nothing.
- **Working agents use the home queue across all five kinds (`SYNC-247`).**
  When `Welcome.capabilities` includes `home-message-queue-v1`, an away
  desktop enables **Send** and `Enter` while working for all five agent
  kinds and calls `SyncSubscriber::submit_message_while_working` so even
  panels whose idle terminal field is unreadable send one marked input into
  the home queue. Against an older home without `home-message-queue-v1`,
  `Pi` and `Grok` stay disabled while working with **Not queued · Support unknown**.

The wire format does not change.

**Limits.** On a slow link, the view of a person who scrolled up moves only after the
round trip to the home. The composer shows **Sending** in that time. A view that
follows the end stays at the end and has no such wait. When no result comes, the
unknown state shows after 30 seconds. The hub can need some time to see that a home is
gone. A text that goes out in that time waits at the hub, as the text of each other
Send.

### 52. A long tool run goes in pieces (`SYNC-205`)

The tool calls of an agent that come directly one after the other are one tool run, and
a tool run was one block. A change of one call sent all calls of the block again. A run
of 40 commands has 20 KiB, and it went 40 times. Decision 50 did not help, because it
does not divide a block. When a run is some smaller blocks, only the last one goes
again. But then a person sees some runs in place of one.

**Decision.** The home sends a tool run above 8 KiB in pieces, and the away device shows
one run.

- A piece is an ordinary `ConversationBlock` with some calls of the run. The first
  piece has the line of the run. Each later piece has the line of the first piece in the
  field `run` (`8`). The first piece has no number, as each run that is one block.
- The away device joins the pieces by the number, not by their position. A picture block
  can be between two pieces, because the picture of a call has a line of its own.
- The joined run has the line of the first piece. A person thus sees the same run as
  without pieces: the same calls, open or closed as before, at the same place.
- Only the view gets the joined runs. The document that deltas apply to keeps the pieces
  as they came, because the next delta names them.
- An older page has no numbers. A run that starts on an older page is two runs, as before.

**A number that does not fit.** The number comes from the wire. A piece joins only a tool
run that is before it, that has no number, and that has room for all calls of the piece
(256 calls in a run). In each other case, the piece stays a run of its own. After a piece
without room, the next pieces of that run also stay apart, so the calls keep their order.
The away device reads the blocks one time from the first to the last, so no number can
start a loop. No number can remove a call or change a text.

**Older peers.** An older away device ignores the field and shows some runs one after the
other, with all calls. An older hub removes the field, and each away device then shows
the same.

**How the home divides a run.**

- A piece has calls up to the size of one part (`PART_BYTES`, 8 KiB), from the start of
  the run on. The home does not divide a call.
- A run of 8 KiB or less stays one block, and its messages have the same bytes as before.
- The start of each piece stays the same while the run grows. Thus a new call sends only
  the last piece again.
- The line of a piece is the line of the run plus the number of calls before the piece.
  Each call has one row or more, so this line is always before the next block. It is an
  identity. It is not always the row of the first call of the piece.
- The pictures of a run are in one block after it, at the line of a call. No piece can
  start at that line, so the piece before it gets one more call.
- A run stays one block when the document would have more than 4,096 blocks. A run at the
  line `0` also stays one block, because the number `0` means no number.

**The published document has the pieces.** The home makes the pieces and their numbers one
time for each revision (`PublishedDocument`). The changes, the parts of decision 50 and the
answer to a return use this document. Thus they name the same blocks as the document of the
away device. A piece with the same calls goes again when its number changes. The number
counts in the size of a message, so each message stays in its limit.

**A part of a large change.** A part can end between two pieces of a run. It does not end
at a line from which the old document and the new document continue a run with different
pieces. If it did, the away device could show calls of the old run in the new run.

**The first call of a run.** The line of a piece counts from the first call that the home
holds in the live document. While that call stays, each call keeps its piece. The live
document starts at most 2,000 lines above the end. When the first call of a run goes above
that start, the run gets the line of its new first call. All its pieces then get new lines,
and the change removes each old line or replaces its block. The run went again at each such
step before this decision too. A device that comes back gets the pieces of the same published
documents.

**Older pages.** The first block of the live document is never a later piece, because the
home divides a run from the first call that it holds. The away device asks for the page
before that block, so it sends the line of a true call. A device that does not know the
number sends the same line. The home cuts the page from the history without pieces, thus
no call is missing and no call comes two times. The line of a later piece is in the live
document, and a request with this line gets `Unavailable`.

An away device keeps two documents for a panel with a joined run, and the limit for panels
off the screen counts both (`SYNC-197`). Each change of this panel makes the joined
document again. A panel without a number has no second document.

These alternatives were examined:

- *Send only the new calls of a run.* It sends less, but it needs a new message in the
  home, the hub and each away device. An older device needs the full block, so the home
  must keep the two methods.
- *Join tool runs that are neighbours, without a number.* Two different runs can be
  neighbours, for example after 256 calls, and a picture can be between two pieces.

### 53. Home health publication and RAM-only hub relay (`SYNC-208`)

Agents, builds and browser sessions run on the home workstation. High CPU load,
full physical memory or low disk space on the home filesystem slows or fails
commands while an away device sees only slow output. A collector that scanned
every process ID or wrote periodic rows to SQLite would add steady CPU and disk
load of its own.

**Decision.** A home samples host-wide resource numbers every 5 seconds on
`horizon-sync-pub` and publishes them in additive protobuf v2 submessages. The
hub and away devices keep home health in memory only.

- **Additive wire fields with no capability slot.** `HomeHealth` carries
  numeric fields only (`cpu_percent`, `cpu_cores`, `load_avg_1m_x100`,
  `memory_used_bytes`, `memory_total_bytes`, `disk_avail_bytes`,
  `disk_total_bytes`, `uptime_secs`, `sampled_at_ms`). It carries no paths,
  host names, process names or secrets. `NodeHealth` pairs `node_id` with
  `HomeHealth`. `Ping.node_health` (`3`), `Pong.node_health` (`3`),
  `NodeSummary.health` (`7`) and `NodePublish.health` (`8`) are additive under
  `PROTOCOL_VERSION` (`2`). They add no `SyncEnvelope` tag and take no `Hello`
  or `Welcome` capability slot (`MAX_CAPABILITIES = 32` is unchanged).
- **Protocol bounds and empty-snapshot removal.** `sanitize_home_health` drops
  an all-zero snapshot when `memory_total_bytes`, `disk_total_bytes`,
  `cpu_cores`, and `uptime_secs` are all `0`. It clamps `cpu_percent` to
  `0..=100`, `cpu_cores` to `0..=MAX_HOME_CPU_CORES` (`4_096`), and
  `load_avg_1m_x100` to `0..=MAX_HOME_LOAD_AVG_X100` (`1_000_000`). It clamps
  `memory_used_bytes` to `memory_total_bytes`, `disk_avail_bytes` to
  `disk_total_bytes`, and `sampled_at_ms` with `clamp_machine_timestamp_ms`.
  `BoardSummary` clears `NodeSummary.health` when `!online`. `Pong.node_health`
  drops invalid node IDs and empty snapshots, deduplicates by `node_id`, and
  keeps at most `MAX_SYNC_NODES` (`32`) entries.
- **Hub RAM-only relay and sender ownership.** `HubState` holds
  `node_health: HashMap<String, HomeHealth>` in RAM (`<= MAX_SYNC_NODES`) with
  zero SQLite schema changes and zero SQLite health writes. Only the active
  authenticated node session (`owned == Some(nid)`) updates `st.node_health`
  through `NodePublish.health` (and sends one `BoardSummary` when a node
  session publishes its first health snapshot even if the persisted catalog did
  not change) and `Ping.node_health`. The hub ignores `Ping.node_health` from an
  away subscriber (`owned.is_none()`). The hub sets `NodeSummary.health` on
  `BoardSummary` for online nodes only and sets sorted `Pong.node_health` only
  on `Pong` replies to away subscribers (`Full` and `ViewAndApprove`). Node
  `Pong` replies keep `Pong.node_health` empty, and `end_node_work`, takeover,
  and revocation remove `nid` at once.
- **Zero-PID host sampler on the publisher thread.** `HomeHealthSampler` runs
  on `horizon-sync-pub` at startup, after one CPU warm-up step, and every
  `HOME_HEALTH_SAMPLE_INTERVAL` (`5` s) while online and during offline
  backoff. It spawns zero threads and never calls `sysinfo::System::new_all` or
  `refresh_all`. It reads host CPU, memory, load average, uptime, active finite
  Linux `cgroup_limits` when lower than host memory, and `rustix::fs::statvfs`
  on the Horizon home folder. It stores the latest snapshot in `HomeHealthSlot`
  (`SyncPublisher::home_health`, `SyncHomeService::home_health`). Outgoing
  `NodePublish.health` and `Ping.node_health` carry that snapshot, while
  `PublishSignature` omits `health`.
- **Shared severity evaluation and away cache isolation.**
  `evaluate_home_health` classifies CPU, memory and disk pressure into
  `HomeHealthLevel` (`Healthy`, `Busy`, `Overloaded`), a short badge (`<= 14`
  characters) and a headline. `SyncSubscriber` keeps live health in
  `SubscriberMem`, clears `node.health` on the copy saved to
  `SyncSubscriberCache` SQLite, and clears live health on disconnect or store
  change. Its level-change wake fires only when the evaluated level or badge
  changes unless a live health listener is set.

**Limits.** Home health values are display hints only and never control access,
quotas or billing. An older home or an older separate hub omits the additive
fields, and away devices then report `None` with no error.

### 54. Home health in Device Sync and `horizon home status` (`SYNC-209`)

A person on a desktop home, on an away device, or in an SSH session to a
headless home needs to see CPU load, memory pressure, free disk space and
uptime before host exhaustion slows builds or stops writes. Polling host files
on the UI thread or redrawing idle windows on every heartbeat would waste frames,
and running bare `horizon home` over SSH to check status mints a new pairing code
that cancels any active pairing code.

**Decision.** Horizon shows live in-memory home health in the **Device Sync**
popover, surfaces a toolbar badge only when resources are strained, and adds a
read-only `horizon home status` command over `ctl.sock`.

- **Zero UI-thread I/O (`crates/horizon-ui/src/app/sync/ui/health.rs`).** The UI
  thread reads `HomeStatusView.health` (refreshed on `horizon-sync-ctrl` from
  `SyncHomeService::home_health`), `SyncPublisher::home_health` on a
  publish-only separate-hub node, and `SyncSubscriber::node_health` on an away
  device. It performs no file, socket or process call on the UI thread.
- **`HOME HEALTH` card and pinned Home footer.** The Home popover (`H2` and
  `H3`), the Connected Away popover (`A3`, directly above **CONNECTION TO
  `<HOME>`**), and the **Advanced setup** popover render **HOME HEALTH** with a
  state dot pill (**Healthy**, **High load**, **Memory high**, **Disk low**,
  **Overloaded**, or **Disk full**), uptime (`Up <duration>`), and three rows
  (**CPU**, **Memory**, **Disk**) above 4 pt progress bars. Pill text darkens
  toward `FG` in the light theme so every state meets at least 4.5:1 contrast.
  The Home popover scrolls its body above a pinned **Stop being home** footer so
  short windows never clip the stop control. When `health` is `None` (while
  connecting, while offline, or with an older home), Horizon omits **HOME
  HEALTH** with no placeholder.
- **Calm toolbar `SyncChip` and wake gating.** When `HomeHealthLevel` is
  `Healthy` or `health` is `None`, `SyncChip` keeps its normal text and builds
  its one-line health tooltip only while hovered. When `Busy` or `Overloaded`
  (and no pending restart or missed or disconnected heartbeat takes precedence),
  `SyncChip` shows the warning dot or alert mark and `HomeHealthEvaluation.badge`
  within `MAX_TOOLBAR_SYNC_WIDTH` (`220` pt). `SyncSubscriber::sync_health_wakes`
  keeps `level_wake` armed while the popover is closed and sets `live_wake` only
  while the popover is open, so steady `Healthy` heartbeats cause zero idle
  repaints.
- **Read-only `horizon home status` CLI.** `HomeStatusView` adds optional
  `health`, `listen_addrs`, and `pending_restart` fields that `encode_status`
  omits when absent and `decode_status` sanitizes with `sanitize_home_health`,
  keeping older and newer CLIs and daemons compatible. `horizon home status`
  sends `ControlRequest::Status` and prints the home name, listen addresses,
  Tailscale state, paired and online device counts, any pending restart, and the
  four-line home health block without issuing or canceling a pairing code.
  `horizon home devices` output stays unchanged (`SYNC-128`).

**Limits.** `horizon home status` queries `ctl.sock` of a `horizon home` daemon
only; a desktop window in Home mode has no control socket and shows home health
in **Device Sync**.

### 55. One item on GitHub that a text names (`SYNC-211`..`SYNC-213`)

An agent writes links to GitHub in its text: pull requests, issues, commits and
workflow runs. A device wants to show what a link is before the person leaves
the conversation. The list of section 24 cannot give this. It has only the pull
requests of one person, and at most 100 finished ones. A person who merges many
pull requests each day fills these 100 rows in about two days.

**Decision.** `github-references-v1` lets a **Full access** device ask a home
about one item: a repository and a number, a commit ID or a workflow run.

- The home asks GitHub only when a device asks, thus when a person opens a link.
  A longer list would cost more for each refresh, and would still not have the
  issues, the commits, the runs and the pull requests of other people.
- One number names a pull request or an issue, because GitHub uses one series
  for the two. The home finds out which one it is. A device cannot know it from
  a text such as `parking-web#7`.
- A pull request comes as the row of the list, so a device shows it in the same
  way. `has_picture` is always false in it, because the home makes pictures only
  for the rows of its list.
- An issue, a commit and a run come as one `GithubItem` with a title, one
  sentence, a state and a time. An unknown state is unspecified and does not
  make the reply invalid.
- `NOT_FOUND` is not a failure. GitHub gives the same answer for an item that
  does not exist and for one that the person cannot see.
- The home keeps at most 64 answers in memory for 60 seconds, and a failure for
  15 seconds. At most three calls run at a time. While one is necessary, the
  answer is `LOADING`, and the device asks again.
- The hub uses the relay of the list with a third table, so that a lookup does
  not replace an open list or picture request.
- The hub names `github-references-v1` in its `Welcome` only to a device that
  named it in its `Hello`, and only while the list has room: 64 names
  (`MAX_WELCOME_CAPABILITIES`) for a device that names `paired-devices-v1`, and 32
  names (`MAX_CAPABILITIES`) for each other device. A device refuses a longer list
  and cannot connect. A device works without a lookup, so this name gives way.

**Limits.** The home reads GitHub with the account of `gh`. An address of a
file, a release or a settings page has no lookup. A device shows its address.
Horizon desktop does not use this capability yet.

### 56. Allowed desktops of a home (`SYNC-243`)

A person at an away device can open a computer that the home can reach, but the
device cannot know which computers exist. A list that the person writes on each
device is not correct for long.

**Decision.** The home publishes its allowed targets with its catalog, and an
away device opens one with `BoardAction.open_desktop`.
[Managed desktop from an away device](native-desktop.md#managed-desktop-from-an-away-device)
gives the rules for access and sessions.

- `NodePublish.desktops` and `NodeSummary.desktops` are additive and need no
  capability. An older hub or home gives an empty list, and a device shows
  nothing and sends no action.
- The hub keeps the list in RAM, as it does home health, because the reach is
  true only while the home is online. A change gives one `BoardSummary`.
- The list is a part of the catalog fingerprint. An unchanged list sends no
  catalog.

**Limits.** The reach is up to one minute old. It is a display hint and does
not stop an attempt.

### 57. The end of a conversation comes first (`SYNC-244`)

The first message of a conversation is the complete live document: up to 2,000 lines, and
often more than 100 KiB. On a slow link, a person waits for text that is far above the
screen. A device that shows some conversations at the same time waits for all of them.

**Decision.** An away device can name a size in `ConversationSubscribe.tail`. The home then
sends the newest blocks up to that size, and the device loads older blocks as history pages
when the person scrolls to them.

- The device selects the size, because only the device knows its screen and its link.
- The home always sends at least the last block, also when that block is larger. A document
  without a block would look like an empty conversation.
- The first line of that document is the start for this device. Each later message leaves
  out the blocks above it. If the start moved with the text, each change would remove blocks
  that the person can see.
- The revisions, the history of the panel and the parts of a large change are the same for
  all devices. The home cuts a change into parts first and then leaves out the blocks. Thus a
  device with a tail adds no document to the history, and a message can be empty.
- The left out rows count as older rows, so the device shows and loads them as it does rows
  above the live document (decision 18).
- The home makes these pages from the published document. It has the blocks already, and a
  history worker would read the terminal again. The answer comes at once. A page has blocks up
  to the same size, and at least one block.
- A tool run in pieces (decision 52) is one block on a page, because a page has no numbers. So
  the start is never in such a run. The device starts below the run. When no block is below the
  run, it gets all of the run.

**When the start changes.** A lost message keeps the start, because the device can hold pages
directly above it. The start is new in these cases:

- The device comes back with a cursor that the home cannot use. If the start stayed, the device
  would wait for all text that came in the meantime.
- The stream epoch is new.
- The document has no block after the start.

A device that holds pages above an old start can then have a gap between the pages and the
document. It shows this gap, as it does after a long absence without a tail.

**Hub.** The hub relays the field and keeps it with the subscription in RAM. A cursor of a tail
is correct only with its first line, and the hub does not read that line from the document. So
the hub sends a returned home the size and a cursor of zero.

**Pictures and files.** A block above the start did not go to the device in a document. A
request for its picture or file gets an answer only after a page with that block went to this
device, and only while the block still has the same file. A change of a block above the start
does not go to the device.

**Older peers.** The field is additive and needs no capability. An older hub removes it, and an
older home ignores it. In the two cases the device gets the complete live document, which is a
correct answer. Such a home or hub never gets a cursor of a tail with a valid stream epoch,
because each connection of a home to a hub starts new epochs.

**Limits.**

- A tool run that is the last block goes in full, and can be larger than the size.
- A page above the live document has its usual size.
- The size counts the blocks, not the fields around them.
- The away desktop of this repository does not send the field. It shows the complete document.

These alternatives were examined:

- *Send the end first and the remaining blocks after it, without a request.* The person sees the
  end as soon, but the link still carries each document, and a second conversation waits.
- *A fixed size in the home.* An older device would get less than it can show, and a wide screen
  needs more than a small one.

### 58. The log says why a session ended (`SYNC-248`)

The home wrote a log line when a device connected, and no line when the session ended. When a
person reported a break, the log did not show how long the session was open. It did not show
if the device left, the link died or the home ended the session.

**Decision.** The hub writes one line, `sync session ended`, for each `sync session connected`.
The line has the same fields as the connect line, and `reason` and `duration_ms`.

| `reason` | The session ended because |
| --- | --- |
| `closed_by_peer` | the device sent a WebSocket close |
| `connection_lost` | the connection failed, or ended without a close |
| `silent` | no byte of the device arrived in the silence limit |
| `write_stalled` | the device accepted no byte in the write limit although bytes waited |
| `refused` | the hub refused a frame of the device |
| `replaced` | a newer connection of the same client run, or of the same node, took its place |
| `access_ended` | the device was revoked, or a pairing code replaced its token |
| `queue_full` | the queue for the device was full |
| `internal_error` | the hub could not make a frame for the device |
| `hub_stopped` | the hub stopped |

- The first cause stays. When the hub ends a session, the socket also fails a moment later, and
  that later error says nothing about the cause.
- The hub writes the line where it removes the session, because each way out goes through that
  place one time.
- Each reason is a fixed word of the hub. The line has no text of the device apart from the
  client name and version, which the boundary examined (`SYNC-149`).
- The reason is for the log only. No decision of the hub reads it.

**Limits.** A connection that the hub refuses before the `Welcome` has no connect line and gets
no end line. When the process stops, the last lines can be missing: the hub waits only a short
time for its sessions. `connection_lost` does not say which side of the link failed.

**Verification.** `hub_logs_one_end_line_with_its_reason_for_each_connected_session` compares
the connect lines and the end lines of sessions that a newer connection replaced, the device
closed, a revoke ended and a stop of the hub ended.
`each_way_out_of_the_loop_has_its_own_cause` covers a close, a lost connection, a refused frame,
silence and a blocked write. `the_first_cause_of_an_end_stays` covers a second cause. The
procedure is [`PFILE-10`](../testing/procedures/sync-panel-file-fetch.md).

## Consequences

- Every change to Device Sync must keep each contract requirement that has the
  status `Pass` in [the sync contract](sync-contract.md).
- Trust boundaries stay documented and routed in `docs/review/trust-boundaries/`
  (`sync-protocol.md`, `sync-hub.md`, `sync-publisher.md`,
  `sync-subscriber.md`, `sync-device.md`, `sync-folder-list.md`,
  `sync-pull-requests.md`).
- Horizon does not move a home to another computer. The recovery of a home on
  a rented VM is in [the home recovery ADR](home-recovery.md).
- Automated tests alone are not sufficient when transport, discovery, terminal
  rendering, UI screens, or OS user services change; isolated desktop and
  cross-machine checks below are mandatory.

## Verification

For SYNC-210, run [DESK-04](../testing/procedures/native-desktop.md).
The desktop stays read-only if the live grant is absent.
The [attended host](native-desktop.md) accepts no Home listener options.
Run its tests in the [host procedure](../testing/procedures/attended-desktop.md).
In HOST-04, a restored GNOME grant must not change viewer roles.
A lock must remove the picture and control from a connected viewer.
Run `cargo nextest run -p horizon-core -p horizon-ui -- synced_desktop_`.
Revocation must clear the decoded image, the visible texture and control.
A late frame must not restore the picture while the source is offline.
Repeat [DESK-05](../testing/procedures/native-desktop.md) with the viewer open.

For SYNC-215, run [DESK-06](../testing/procedures/native-desktop.md).
A live viewer gets a private connection grant. A second viewer,
an expired grant and an old publisher cannot use that grant.
A revoke removes a queued reply before the write starts. No input
for a direct panel reaches the hub store.

For SYNC-218, run [DESK-08](../testing/procedures/native-desktop.md).
An older peer can still watch the foreground source. Its retired
conversation share must stay offline. No queued action can reach it.

### The painted document during a network break

Run `cargo nextest run -p horizon-core -p horizon-ui -- sync_offline_reader_`.
A loaded page stays visible when the test link drops with the home still
running. A final board that marks the source offline must block reuse.
A different panel, a revoked device or an old home cannot reuse it. Check the visible lines in
[CV-60a](../testing/procedures/conversation-view.md) while the link is down.

For `SYNC-198`, run `cargo nextest run -p horizon-ui -- sync_away_short_break_`.
The live tail stays at its place with the offline sign and goes on after the
link returns. `sync_offline_reader_requires_the_same_board_session_and_a_confirmed_document`
is the failure case: after a lost change the subscriber supplies no document.
For a retry without an answer, `sync_offline_reader_survives_a_retry_that_gets_no_answer`
makes three tries against a home that accepts the connection and is silent. The
document stays the same one, and nothing is held for a panel that then leaves
the screen. `sync_offline_reader_ends_when_the_home_answers_with_an_error` is the
failure case, with `401`, `403`, `500` and text of a different protocol. For the first
pairing, run
`cargo nextest run -p horizon-core -- sync_first_pairing_without_an_answer`.
For an open question, run
`cargo nextest run -p horizon-ui -- sync_offline_card_`. The device sends no
answer during the break or after the return. A new answer after the return
reaches the home. The tests use a choice, an answer in the person's own
words and a late permission answer. They cut the full link or only the home.
`sync_offline_card_keeps_its_place_and_the_focus_in_each_frame` examines each
frame: the card does not move, and the field does not take the keyboard.
`sync_offline_card_goes_when_its_question_closed_during_the_break` is the
boundary case.
`sync_returned_card_takes_an_answer_before_the_home_confirms_the_text`
examines the other boundary: a panel comes back on screen, and the home is
online but has not answered yet. The panel shows no offline sign, and the card
takes an answer.

### Input modes after a home restart

| Case | Expected result | Command |
| --- | --- | --- |
| Normal case: Shift+Enter in the Terminal view at the same moment | The program at the home gets `ESC [ 13 ; 2 u`. Without the rule it gets a carriage return. | `cargo nextest run -p horizon-ui -- sync_shift_enter_in_the_terminal_view` |
| Normal case: the lines of a new epoch arrive before its screen | The mirror keeps the four kinds of modes, and shows no old text. A message of two lines goes as one input with paste marks, and the program at the home gets the same text. | `cargo nextest run -p horizon-core -- mirror_keeps_the_input_modes` and `cargo nextest run -p horizon-ui -- one_input::home_restart` |
| Boundary case: the first screen of the new epoch has the paste mode off | The mirror turns it off, and the message goes without paste marks. | `cargo nextest run -p horizon-core -- mirror_keeps_the_input_modes` and `cargo nextest run -p horizon-ui -- one_input::home_restart` |
| Boundary case: another panel, or a state without a home terminal | The mirror has no modes. | `cargo nextest run -p horizon-core -- mirror_keeps_the_input_modes` |

### Direct desktop activation (SYNC-216)

Run [DESK-07](../testing/procedures/native-desktop.md) and the
`sync_direct_desktop_` tests in `horizon-core` and `horizon-ui`.
A new share must stay idle until a viewer opens it. A second viewer
must get a grant of its own while the first one continues. After a publisher reconnect,
an old reply must not start or renew a connection. A hub without the
capability must receive no direct registration or desktop bytes.

For several viewers (SYNC-215), each device must get the names of the other
devices, and the end of one grant must not touch another grant. Refer to
`sync_direct_desktop_several_devices_view_at_the_same_time_and_see_who_is_connected`
and
`sync_direct_desktop_several_devices_hold_a_grant_for_one_panel_and_the_home_knows_their_names`.
A viewer without the capability gets no name, and a ninth viewer gets
`Unavailable`. Refer to
`sync_direct_desktop_an_older_device_gets_no_names_and_the_number_of_viewers_has_a_limit`.
Each renewal must replace the names. Refer to
`sync_direct_desktop_names_the_other_viewers_and_each_renewal_replaces_them`.

### Classified mirror input

Follow [the input receipt and reconnect checks](../testing/procedures/sync-subscriber-v2.md#check-a-mirror-write-receipt).
A multi-chunk paste waits for its last chunk. Its separate Enter can still be
pending. A receipt survives a reconnect to the same store and cannot identify
a reused sequence after a store change.

### A decision on the selected home

Follow [HS-11](../testing/procedures/home-settings.md#611-hs-11--check-app-test-decisions).
An active Full subscriber can answer the current test request. The
home rejects a stale ticket. A client cannot submit a decision to an
older home that has not advertised support. SYNC-161 and SYNC-162 cover
the access and response boundaries.

### A hold that the home starts itself

Run `cargo nextest run -p horizon-core -- home_input_hold home_hold`. The tests
use a real hub, a real publisher and a shell in a pseudo-terminal. Normal case:
the home types one line in two parts, and two lines of an away device arrive
after it, one time and in order. The same test without a hold shows that the
line of the away device breaks the line of the home. Failure and boundary
cases: the link goes down during the hold, the panel closes, its terminal stops,
the input expires, the publisher stops, a paste is open, and the owner keeps the
hold longer than its limit.

### Two Claude Code commands in one model change

Run `cargo nextest run -p horizon-core -- claude_never_gets_two_escapes`.
A plan with a model and an effort level has more than 0.8 seconds of pauses
between its two Escape keys. A plan without an effort level has one Escape key
and no added wait. With a real Claude Code, do MODEL-02 step 8 of
[the procedure](../testing/procedures/sync-agent-models.md).

### Model confirmations on a short screen

Run `cargo nextest run -p horizon-core -- short_screen a_screen_that_older_changes`
and `cargo nextest run -p horizon-ui -- waits_for_a_new_answer_to_each_command`.
A new answer counts when an older one scrolls out, also when the number of rows
changes between the two reads. A command echo and an older answer do not count.
With a real Claude Code and a real Codex, do MODEL-02 step 8 of
[the procedure](../testing/procedures/sync-agent-models.md) on a panel with 15
rows.

### The own upload as a sent file

Run `cargo nextest run -p horizon-core -- sync_conversation_file_serves_the_own_upload`.
An agent marks the own upload of the panel, the upload of another panel and
a file in `.cache/horizon/other` as sent files. The home serves the own
upload with `Ok` and its bytes. The other two are `Refused` with no data.

### The size of a file chunk agrees with the link (`SYNC-191`)

Run `cargo nextest run -p horizon-core -- sync_file_part`.

- Normal cases on a model of a link:
  `sync_file_part_size_stays_small_on_a_steady_slow_link` and
  `sync_file_part_size_reaches_the_largest_size_on_a_fast_link_with_a_long_delay`.
- The two smallest sizes, with files of 2 MiB and 2 MiB plus one byte:
  `sync_file_part_size_is_larger_for_a_small_file`.
- One slow chunk: `sync_file_part_size_comes_back_after_one_slow_part`. The size
  goes down one time and comes back after 8 good chunks.
- Boundary cases: `sync_file_part_size_waits_longer_after_each_failed_try` and
  `sync_file_part_size_never_needs_more_parts_than_the_protocol_allows`, with
  files from 40 MiB to 256 MiB on a link where each chunk is slow.
- Time limit: `sync_file_part_size_grows_when_a_file_would_reach_its_time_limit`.
  A file of 10 MiB gets no late chunk, and files from 20 MiB to 28 MiB end at
  least 2 minutes before the limit.
- Other messages: `sync_file_part_size_does_not_use_the_time_of_a_disturbed_part`
  and `sync_file_part_size_counts_only_large_conversation_messages_with_a_subscriber`.
- The rule in the publisher, with real file reads:
  `sync_file_parts_follow_the_time_of_their_acknowledgements`,
  `sync_file_parts_do_not_use_the_time_beside_a_large_document_of_the_same_subscriber`,
  `sync_file_parts_do_not_use_the_time_beside_a_large_change_in_parts` and
  `sync_file_parts_ignore_a_large_document_of_another_subscriber`.
- For the delay of a text on a slow link, do CONVO-FILE-08 of
  [the procedure](../testing/procedures/sync-conversation-files.md#58-convo-file-08-text-while-a-large-file-arrives).

### A home that sends a file chunk too early (`SYNC-155`)

Run `cargo nextest run -p horizon-core --test sync -- hostile_home_pacing`.
A home sends the chunks 0 and 1 and does not wait for the acknowledgement
of chunk 0. The hub closes the session of that home, and the away device
gets `Refused`. The test reads the transfer only after the home session
ended. If the away device takes chunk 0 earlier, it acknowledges that
chunk, and chunk 1 can then be correct.

### A new agent panel from an away device

Run step 8 of the [board action procedure](../testing/procedures/sync-board-actions.md)
on Linux and macOS. In `fresh_panel_starts_on_the_main_screen`, the stand-in
gets the screen option once and the terminal stays on the main screen.
A command in the request gets no additional screen option. A preset with
an empty list of arguments keeps that list.

### Recover a group of homes

Follow [trusted recovery](../testing/procedures/trusted-recovery.md).
The `sync_recovery` tests check that each role survives replacement, the
old session closes, a fresh identity can connect and the sibling stays
active. A changed group, publisher, stale proof or revoked pairing must
leave all other credentials unchanged.

### End of a session after a revoke

Run `cargo nextest run -p horizon-hub --test auth_and_inputs`.

- Normal case: `pairing_code_binds_requested_node_id_and_allows_dual_sessions_with_isolation`
  revokes a device that has a publisher session and a subscriber session. The hub
  closes the two sessions.
- Boundary case: pings that the hub sent before the revoke can wait in the socket of
  the test. The test must not answer them. The session is closed, and the second
  answer gives a broken pipe.

A test that expects the end of a session reads until the hub closes it. If the hub
does not close the session in 10 seconds, the test fails. The silence limit of the
hub is 25 seconds in these tests. Thus a session that ends only because the test is
silent does not pass.

The tests of the hub use the normal `Hello` limit of 5 seconds, or 3 seconds. A
shorter limit makes a test fail when the computer stops for a short time between
the upgrade and the `Hello`. A test that needs a shorter limit must set its own value.

### Pairing links and the selected board

Run [AWAY-LINK](../testing/procedures/sync-away-screens.md#68-away-link--confirm-a-link-and-open-the-correct-board)
on an isolated Linux or macOS desktop with two test homes. Run
`cargo nextest run -p horizon-ui -- terminal_links` for the controller checks.

| Rule | Expected result | Regression test |
|---|---|---|
| Confirm the destination (`SYNC-47`) | A local or mirrored link shows the address without the code. The home sees no device until confirmation. Escape cancels the invitation. | `terminal_click_confirms_before_pairing_from_idle_or_a_mirror`, `paste_replaces_partial_input_and_escape_discards_the_invitation` |
| Keep the address (`SYNC-47`) | A discovery refresh cannot change the home in a pasted link. An invalid link makes no request. | `pasted_link_keeps_its_endpoint_when_discovery_refreshes`, `invalid_paste_consumes_neither_the_old_code_nor_a_new_one` |
| Name of the home (`SYNC-47`) | On a link where an answer takes 400 ms, the name of the home replaces the address after the pairing. The address stays if the home gives no name or if the board names two other computers. A chosen name stays. The name is plain text of at most 128 characters. | `join_over_a_weak_link_saves_the_name_that_the_home_board_gives`, `join_keeps_the_address_when_the_home_never_gives_a_name`, `a_late_name_changes_neither_a_chosen_name_nor_the_settings_of_an_open_window`, `pairing_over_a_weak_link_replaces_the_address_with_the_name_of_the_home`, `late_home_name` and `a_second_pairing_never_replaces_a_name_with_the_address` in `horizon-core` |
| Select the live board (`SYNC-49`) | The new board opens even if it has no workspaces. A refused code leaves the previous home available. | `pasted_link_selects_its_live_empty_board_and_hides_local_work`, [AWAY-LINK](../testing/procedures/sync-away-screens.md#68-away-link--confirm-a-link-and-open-the-correct-board) |
| Report success (`SYNC-50`) | The green message names the connected home for five seconds. It clears on a switch. It does not appear if the token write fails. | `pasted_link_selects_its_live_empty_board_and_hides_local_work`, `pairing_again_uses_the_new_role_once_and_leaving_the_board_clears_the_message`, `no_green_confirmation_when_the_home_token_cannot_be_saved` |
| Keep feedback visible (`SYNC-50`) | A previous notice cannot hide the new message. A name of 128 characters and **Dismiss** fit next to the sidebar at 800 × 600. | `pasted_link_selects_its_live_empty_board_and_hides_local_work`, `pairing_feedback_fits_beside_the_sidebar_with_a_long_home_name` |

### Model-list commands that hang (SYNC-69)

Run `cargo nextest run -p horizon-core -- agent_models process_group` on Linux
and macOS. In `a_command_past_its_timeout_leaves_no_process_of_its_group`, a
script and its background child ignore the hangup and `SIGTERM`. After the
timeout, the run fails within its bound, and the child ended.
`a_command_that_ends_leaves_no_helper_of_its_group` checks the same for a
command that ends with success and leaves the child behind.
`a_stop_ends_the_command_before_its_timeout` checks a stop of the worker.
`failed_reads_back_off_by_doubling_up_to_the_full_refresh_and_a_complete_read_resets`
checks the waits 10, 20, 40, 80, 160, 320 and 360 minutes and the reset after
a full read. `the_group_of_this_process_and_init_are_never_a_target` checks
that the group of Horizon and process 1 are never a target.

### The model and the context of the last request (`SYNC-77`, `SYNC-151`)

Run `cargo nextest run -p horizon-core -p horizon-ui -- session_usage agy_session_context model_in_use context_use`.
Check the model and size for each program in the table above. A helper,
a failed request and a value above the size limit must give no new size.
A change to the Grok snapshot alone must update the size. An older
snapshot, a link and a file above the size limit must give no size.
Use [MODEL-03](../testing/procedures/sync-agent-models.md) and
[PTB-09 and PTB-10](../testing/procedures/panel-title-bar.md) for the display.

### Pi model catalog, session switch and transcript model (SYNC-69, SYNC-70, SYNC-77)

Run `cargo nextest run -p horizon-conversation -p horizon-core -p horizon-ui -- pi_rpc_catalog pi_changes_model pi_model_and_thinking pi_screen_confirmations pi_ruled_composer`
and follow [`MODEL-01` and `MODEL-02`](../testing/procedures/sync-agent-models.md)
on Linux or macOS:

- Normal case: `pi_rpc_catalog_sorts_models_maps_thinking_levels_clamps_defaults_and_disambiguates_labels`
  reads `get_available_models` and `get_state` from `pi --mode rpc`, keeps
  `provider/<id>` identifiers, maps `thinkingLevelMap` to offered levels
  (`off` through `max`), and clamps default thinking levels.
  `pi_changes_model_then_thinking_and_resets_in_place_status_lines` types
  `/model <provider/id>` and `/thinking <level>` (or `/thinking <level>` alone
  for a level change on the active model) and accepts `Model: <id>` and
  `Thinking level: <level>`.
  `pi_model_and_thinking_change_records_track_provider_model_and_level` reads
  Pi `model_change` and `thinking_level_change` transcript records.
- Boundary and failure cases: `pi_rpc_catalog_rejects_malformed_or_failed_output_and_sanitizes_labels`
  drops invalid JSON, failed RPC answers and option-like model IDs.
  `pi_changes_model_then_thinking_and_resets_in_place_status_lines` refuses on
  `No API key for` and `Unknown thinking level`, and matches the whole value
  after `Model:` and `Thinking level:` so an in-place change from `xhigh` to
  `high` or from `sample-mini` to `mini` grows the confirmation count from `0`
  to `1`.
  `pi_ruled_composer_distinguishes_empty_and_non_empty_drafts` and
  `pi_screen_confirmations_and_footers_resolve_against_provider_qualified_catalog`
  protect unsent text in Pi's ruled input box and drop truncated provider
  prefixes or ambiguous bare model IDs across providers.

### Picture preview (SYNC-94)

Run [FOPEN-06](../testing/procedures/sync-mirror-file-open.md#fopen-06).
Run `cargo nextest run -p horizon-ui -- file_open:: attachment_thumbnails`.
A portrait picture in a wide window keeps its proportions on the first
frame of a resize. The pan stops at the picture edges. A double click
restores **Fit**. The texture stays the same and the wheel transition stops.

### PDF preview (SYNC-94)

Run [FOPEN-07](../testing/procedures/sync-mirror-file-open.md#fopen-07)
and `cargo nextest run -p horizon-ui -- file_open:: sync_pdf_page`.
The tests named `sync_pdf_page_*` exercise both page orientations,
the child entry point, the raster limit, invalid responses, replacement
of the visible page, panel closure during rendering and cancellation
when the preview closes. Run the child test on Linux and macOS.
A valid document must render both pages with the limits active.
Check that the private copy and the download have the same bytes as the
PDF on the home.

### Files in the composer tray of a mirrored panel

Run [FDROP-07](../testing/procedures/sync-mirror-file-drop.md#67-fdrop-07---attach-a-file-in-the-composer-of-a-mirrored-agent-panel)
with a home and an away desktop. Run
`cargo nextest run -p horizon-ui -- sync_composer sync_drop_on_a_mirror` for the automated checks.

The home can refuse an upload in the same frame that adds the tile.
In **Conversation**, process the drop and the file size result before the next sync step.
Make sure that the tray has one image tile with the correct file name and size.
Run complete frames until the away window shows the refusal. The tray must then be empty.

Repeat the drop in complete frames in both views. In **Terminal**, the tile count must stay at zero.
Both views must show the refusal with no tile left and no new input for the panel.

| Rule | Expected result | Regression test |
|---|---|---|
| Let the view decide the place of a drop (`SYNC-93`) | A file dropped on a mirrored panel in the Conversation view becomes one tile in the composer tray. The same drop in the Terminal view stages no tile and uses the upload that types the saved paths. | `sync_drop_on_a_mirror_in_conversation_view_stages_a_tile`, `sync_drop_on_a_mirror_in_terminal_view_stages_no_tile` |
| Send the path on the home (`SYNC-93`) | A **Send** with a tile that the home saved writes the saved path and the text. It writes no path of the away desktop and records no file for local reads. | `sync_composer_send_on_a_mirror_writes_the_path_that_the_home_saved` |
| Refuse a tile without a path on the home (`SYNC-93`) | A **Send** before the home saved the file writes nothing, keeps the draft and shows the upload message. | `sync_composer_send_on_a_mirror_never_writes_a_path_of_the_away_desktop` |
| Upload each new tile (`SYNC-93`) | A new tile on a mirrored panel starts one upload and shows its progress. A tile on a local panel starts no upload. | `sync_composer_tile_uploads_to_a_live_home_and_reports_its_refusal`, `sync_composer_tile_on_a_local_panel_starts_no_upload` |
| Remove a tile that cannot go to the home (`SYNC-93`) | An offline home, a home with panel files off or a saved path that the composer cannot send removes the tile, and the card gives the cause. | `sync_composer_tile_on_a_mirror_with_an_offline_home_is_removed_with_the_cause`, `sync_composer_tile_uploads_to_a_live_home_and_reports_its_refusal`, `sync_composer_tile_refuses_a_home_path_that_the_composer_cannot_send` |

### Divider on a mirrored panel

Run `cargo nextest run -p horizon-sync-protocol -p horizon-core -p horizon-ui -- sync_conversation_divider`
for the automated checks and
[CV-122](../testing/procedures/conversation-view.md) with a home and an away desktop.

| Rule | Expected result | Regression test |
|---|---|---|
| Read a terminal clear (`SYNC-163`) | The reader and the mirror have the same divider, person message and agent answer at each test width, including 120 columns by 41 rows. | `sync_conversation_divider_survives_a_terminal_clear_at_each_width` |
| Keep the divider kind (`SYNC-163`) | A divider of the home is a divider block in the document of a mirrored panel, from a full document and from a delta. The why strip of the mirror reads the same session as the home. | `sync_conversation_divider_arrives_as_a_divider_in_a_full_and_in_a_delta`, `sync_conversation_divider_keeps_its_kind_and_ends_the_session_on_a_mirror` |
| Keep the row on an older away device (`SYNC-163`) | An away device that decodes the block without field `6` gets an agent block with the label in one italic paragraph. | `sync_conversation_divider_from_a_new_home_is_an_italic_paragraph_on_an_older_client` |
| Do not guess with an older home (`SYNC-163`) | An italic paragraph without the mark stays agent text, also when it has the words of a divider. | `sync_conversation_divider_from_an_older_home_stays_an_italic_paragraph_on_a_new_client` |
| Check the shape (`SYNC-163`) | The protocol refuses a flag on a different kind, an extra node or inline, a link, a different style, a blank label or a line break. | `sync_conversation_divider_mark_is_refused_on_a_block_that_cannot_be_a_divider` |
| Check the label size (`SYNC-163`) | A label at the byte limit survives a page. One more byte fails on full, delta and page input. A bad delta leaves the prior document intact and sets the resync flag. | `sync_conversation_divider_checks_label_bytes_in_full_delta_and_history`, `sync_conversation_divider_oversized_delta_leaves_the_last_good_document_in_place` |
| Keep the history rule (`SYNC-163`) | The home can end paging even if the flag is absent. A divider alone cannot end paging. | `sync_conversation_divider_flag_is_independent_of_history_extent` |
| Draw the row (`SYNC-163`) | The mirror centers the marked label and shows an unmarked answer at the left of the reading column. The row grows to fit a long label without truncation. | `sync_conversation_divider_renders_on_a_mirrored_panel`, `sync_conversation_divider_wraps_the_whole_label_at_the_byte_limit` |

### Failed turn with an attention mark

Run [PROMPT-02](../testing/procedures/sync-prompt-detail.md#62-prompt-02--failed-turn-and-next-question)
for `SYNC-86` and `SYNC-150`. After a failure, the home and the mirror keep
**Needs you** until the person looks. Neither shows a reply bar or a wait
for an answer. The next question has its own ID and detail.
At the same timestamp, a blocked turn without a cause still has a reply bar.

### Open permission prompt on a mirror

Run [CV-136](../testing/procedures/conversation-view.md#67-away-devices)
with a headless home and an away desktop. The automated checks for
`SYNC-165` run on Linux and macOS.

| Rule | Expected result | Regression test |
|---|---|---|
| Send the reason once | An open permission request causes one flagged fallback. The next full document clears the notice and keeps the epoch. | `permission_prompt_emits_unavailable_fallback_without_loop_and_resumes_full_with_same_epoch` |
| Open a question | A complete open form clears the flag. A subsequent approval sets it for both subscribers. | `sync_question_fallback_keeps_the_epoch_and_only_flags_the_approval` |
| Change the flag | Each subscriber gets one update after the rate limit, even when the reason stays `Unavailable`. | `approval_flag_changes_reach_each_subscriber_even_when_the_reason_stays_unavailable` |
| Relay the notice | The flag reaches the away device through the hub, also when the prompt opens before the first catalog. The home still refuses composer input. | `sync_conversation_permission_prompt_falls_back_and_refuses_only_composer_submit`, `sync_conversation_deferred_subscribe_while_permission_prompt_open_emits_unavailable` |
| Check the flag | A different reason with the flag fails validation. An older client reads `Unavailable`. An older home gives no approval notice. | `approval_flag_is_refused_with_another_reason`, `older_client_reads_the_fallback_of_a_new_home_as_unavailable`, `new_client_reads_the_fallback_of_an_older_home_without_the_flag` |

### Paste in the Terminal view of a mirror

Run `cargo nextest run -p horizon-sync-protocol -p horizon-core -p horizon-ui -- terminal_view direct_terminal_input`
and [CV-147](../testing/procedures/conversation-view.md#67-away-devices).

| Rule | Expected result | Regression test |
|---|---|---|
| Mark Terminal-view input | Each chunk of a paste from the Terminal view has the mark. Composer input has no mark. | `terminal_view_input_marks_every_raw_chunk_direct_and_classified_input_stays_unmarked`, `sync_terminal_view_paste_and_enter_forward_as_direct_terminal_input` |
| Write marked input | On a Claude agent screen, the home writes a marked paste and its Enter. It refuses an unmarked paste and its paired Enter with zero bytes. | `sync_terminal_view_paste_and_enter_reach_an_agent_overlay_that_refuses_a_composer_paste`, `sync_terminal_view_paste_chunks_stay_direct_after_the_first_chunk` |
| Keep older peers | The mark survives the wire on raw bytes only. An older peer skips it, and input without it keeps the byte classification. | `direct_terminal_input_v2` |

### Older messages after a restart

Run `cargo nextest run -p horizon-core -- sync_history_` and
[CV-116](../testing/procedures/conversation-view.md). The receiver loads a
message above the new tail even if the answer for the previous tail arrived
late. A reply that names a different line from the request changes neither
the document nor the pending request.

Run `cargo nextest run -p horizon-core -- sync_history_reconnect_`.
The first delta after a return to an unchanged terminal keeps a loaded page,
including after a reply extended the warm tail before the disconnect. A
closed panel, ended agent, replacement terminal, clear, reset, unknown
revision or older file page cannot resume that history.

### Resume of a conversation after a pause (`SYNC-121`, `SYNC-184`)

Run `cargo nextest run -p horizon-core -p horizon-hub -- sync_resume held_rows` and
[CONVO-SYNC-04](../testing/procedures/sync-conversation.md).

| Rule | Expected result | Regression test |
|---|---|---|
| No change | After 3 seconds, 20 minutes and 29 minutes, a document of 200 KB gives one delta below 1 KB with no blocks. After 30 minutes it gives a full document in a new epoch. | `sync_resume_costs_less_than_one_kilobyte_for_an_unchanged_document`, `sync_resume_of_an_unchanged_terminal_is_one_empty_delta` |
| Changed blocks | The delta has only the changed or new blocks. | `sync_resume_sends_three_changed_blocks_and_no_other`, `sync_resume_sends_only_the_new_blocks_of_a_terminal_that_went_on` |
| A pause with new turns | The terminal gets five turns, and the subscriber comes back after 20 minutes. One delta has only the new and changed blocks, and there is no full document. | `sync_resume_after_twenty_minutes_sends_only_the_turns_of_that_time` |
| Through the hub | The last away device loses its connection and comes back. It keeps the epoch and gets no second full document. | `sync_resume_through_the_hub_gives_the_last_client_a_delta_and_no_full` |
| Two subscribers | Each one gets the difference from its own cursor. | `sync_resume_gives_each_client_the_difference_from_its_own_cursor`, `sync_resume_with_another_epoch_keeps_the_history_for_the_next_client` |
| Unknown cursor | A revision that left the history gives a full document in the same epoch. A revision that the home never sent gives a new epoch. | `sync_resume_with_a_cursor_that_left_the_history_gets_a_full_in_the_same_epoch`, `sync_resume_with_a_cursor_that_the_home_never_sent_gets_a_new_epoch` |
| Earlier session still connected | One delta with no blocks. Repeated subscribes keep the history. | `sync_resume_answers_a_current_cursor_on_a_live_panel_one_time`, `sync_resume_repeated_subscribes_keep_the_revision_history` |
| The source wins | A clear, a replaced terminal, an ended agent or an alternate screen gives no delta from the held state. | `sync_resume_after_a_cleared_conversation_never_uses_the_old_base`, `sync_resume_on_the_alternate_screen_gives_up_the_held_epoch`, `sync_history_reconnect_rejects_a_changed_terminal_or_resume_base` |
| The held rows | Other text of the same size, or a complete turn of the row storage, gives a new epoch and a full document. | `sync_resume_after_other_text_of_the_same_size_never_uses_the_held_rows`, `held_rows_are_refused_in_each_place_where_a_snapshot_would_show_old_text`, `held_rows_are_refused_when_other_text_has_the_same_size_and_the_window_grows` |
| Memory limit | 50 panels stay below 16 MiB, and the oldest go first. One large panel keeps its last revision. | `sync_resume_memory_stays_below_its_limit_with_fifty_panels`, `sync_resume_keeps_the_newest_revisions_of_a_large_panel` |
| Older home | The hub sends the cursor only to a connected home with the capability. Other homes get zero and send a full document. | `sync_resume_cursor_reaches_only_a_home_that_answers_each_cursor` |

The hub keeps the cursor of zero in the subscription of an away session until it sends a
document to that session. A new home gets each subscription that the hub still has, also
one of a session that closed a moment before. So the test for the older home waits until
that home gets the unsubscribe. Then it connects the new home.

### Return of a panel to the screen of an away device (`SYNC-197`)

Run `cargo nextest run -p horizon-core -p horizon-ui -- off_screen back_on_screen` and
[CONVO-SYNC-04](../testing/procedures/sync-conversation.md).

| Rule | Expected result | Regression test |
|---|---|---|
| Place and text | The second frame after the return shows the same rows, with the older pages. On a link with 300 ms in each direction, this is before the home can answer. | `sync_away_a_pan_away_and_back_keeps_the_conversation_and_the_place`, `sync_away_a_pan_over_a_slow_link_shows_the_text_before_the_home_answers` |
| Through the hub | The panel comes back with its epoch and gets the reply that it missed. | `sync_a_panel_back_on_screen_shows_its_text_at_once_and_gets_what_it_missed` |
| Cursor and page | The subscription names the held epoch and revision, and the older page stays. The state is unconfirmed until the answer. A held queue asks for a full document. | `sync_a_panel_back_on_screen_resumes_its_stream_and_keeps_its_page`, `sync_a_held_queue_asks_for_a_full_document` |
| No subscription | Off the screen, the panel has no subscription and no snapshot, and takes no message. A return before the unsubscribe went out subscribes again. | `sync_a_panel_off_screen_has_no_subscription_and_takes_no_message`, `sync_a_panel_back_before_its_unsubscribe_went_out_subscribes_again` |
| Older page | A page request that was open when the panel left can be sent again. | `sync_a_page_request_that_was_open_can_be_asked_again` |
| Baseline | The first delta after the return has a new `full_generation`, and the next delta does not. | `sync_the_answer_to_a_return_is_a_new_baseline_and_the_next_delta_is_not` |
| Limits | A panel stays after 29 minutes and is gone after 30 minutes. The count and the bytes stay below their limits, and the oldest panel goes first. | `sync_a_held_conversation_ends_after_its_time`, `sync_held_conversations_stay_below_their_limits` |
| End of a session | A new connection, another home store, a lost connection, a removed device, and a closed, ended or offline panel leave no held state. | `sync_a_new_connection_ends_each_held_conversation`, `sync_only_a_live_panel_of_the_board_stays_held`, `sync_a_removed_device_holds_no_conversation` |

### Why and plan of an agent panel (`SYNC-169`, `SYNC-238`)

Run `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- agent_why`,
`cargo nextest run -p horizon-conversation -- lane`,
`cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- plain_question`,
and [WHY-01, WHY-02, and WHY-03](../testing/procedures/sync-agent-why.md).

- Normal case:
  `the_catalog_of_a_home_carries_the_why_and_plan_of_an_agent_panel` starts a
  synthetic agent with one ask and one lane line. The catalog carries the ask,
  the lane state and the step marks, and a second plan with no change makes no
  catalog. `the_log_of_each_agent_gives_its_newest_lane` and
  `agy_transcript_extracts_goal_tools_result_and_merges_lanes_without_system_wakeups`
  prove that the session logs of Claude Code, Codex, Pi, and Agy keep the plan
  title, steps, and marks after older rows scroll out. `hub_relays_panel_summary_agent_why`
  shows that the hub relays the value unchanged. `horizon_conversation::lane::tests::title` and
  `horizon_conversation::lane::kept::tests` show that a new `plan:` line without
  a `title:` keeps the earlier title of the same slug in both the document and
  `KeptLanes`. Old marks, `next`, and `waits` stay clear.
  `horizon_conversation::lane::question_tests`,
  `plain_question_id_ignores_whitespace_and_changes_with_word_or_slug`, and
  `catalog_publishes_plain_question_only_after_the_turn_without_prompt_and_running`
  prove question extraction, stable IDs, and live catalog gating, also with a
  task in the background.
- Failure and boundary cases: the `sanitize_agent_why` tests drop a lane with
  an invalid slug or an unknown state, map an unknown mark to no mark, cut long
  text, and remove notes and then the last steps above `4096` bytes while
  keeping `question`. `bad_question_id_or_empty_text_removes_only_the_question_and_keeps_limits`
  and `sync_agent_question_wire_compat_old_and_new` prove field `5` bounds and
  older-peer compatibility.
  `panel_summary_agent_why_roundtrips_sanitized_and_old_peer_ignores_field_39`
  shows that an older peer decodes the summary without the field. The title
  tests cover `Conversation cleared`, `session_start`, `LANE_MAX_SCAN_BLOCKS`,
  and the single-pass stop when a title is already known.
  `find_session_transcript_in_home_resolves_agy_brain_log_and_rejects_traversal`
  and `agy_transcript_extracts_goal_tools_result_and_merges_lanes_without_system_wakeups`
  reject path traversal, system wakeup inputs, and canceled planner steps.

### Background job count in published `brief_now` (`SYNC-78`)

Run `cargo nextest run -p horizon-core -- background_brief`,
`cargo nextest run -p horizon-core -- background_tasks_keep_panel_in_background_attention`,
`cargo nextest run -p horizon-core -- summaries_preserve_sort_order_and_layout_and_detect_mutations`,
`cargo nextest run -p horizon-ui -- app::sync::tests::brief`,
`cargo nextest run -p horizon-ui -- background_job_count_change_gives_no_desktop_notification_or_push_prompt`,
and [BRIEF-02](../testing/procedures/sync-agent-brief.md).

- Normal case: `background_with_zero_one_and_three_jobs`,
  `home_catalog_publishes_background_job_count_in_brief_now_and_republishes_on_change`,
  and `entering_background_within_brief_throttle_publishes_job_count_in_same_pass`
  show that `Background` with an empty `brief_now` publishes `1 background job`,
  `2 background jobs`, and `3 background jobs` in the same pass even inside the
  2-second brief throttle. The desktop brief stays unchanged. The home
  republishes at once when the count drops from `3` to `2` or when attention
  leaves `Background`.
- Failure and boundary cases: `non_background_attention_leaves_brief_unchanged`
  and `existing_brief_now_stays_unchanged` show that `0` jobs, other attention
  states, and a non-empty `brief_now` stay unchanged.
  `summaries_preserve_sort_order_and_layout_and_detect_mutations` shows that a
  `brief_now` count change alters the `SyncPublisher` republish signature.
  `background_job_count_change_gives_no_desktop_notification_or_push_prompt`
  shows that a changed count through `apply_attention_values` sends no desktop
  notification and queues no push prompt.

### Open waiting questions from an away device (`SYNC-170`)

Run `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -- waiting_questions`
and [CV-132](../testing/procedures/conversation-view.md).

- Normal case:
  `sync_open_waiting_questions_presses_the_key_when_the_terminal_shows_that_count`
  feeds a recorded Codex screen with one waiting question to a terminal. A
  request for the count `1` returns `Delivered`, and the program gets only the
  bytes `1b 5b 31 3b 32 44`.
  `sync_waiting_questions_notice_keeps_its_count_on_the_wire` shows that the
  block keeps its count through encode, validation and decode.
- Failure and boundary cases:
  `sync_open_waiting_questions_writes_nothing_when_the_terminal_does_not_prove_the_request`
  shows that a different count, an old or future request, a pending submit, a
  screen without a queue and a panel of another agent write
  nothing. `sync_open_waiting_questions_is_refused_during_a_paste_and_held_during_a_model_change`
  covers the two input holds of the panel.
  `sync_hub_refuses_open_waiting_questions_when_node_lacks_capability_and_forwards_it_otherwise`
  shows the refusal for an older home. The protocol tests refuse a count on a
  block that is not a divider, a count of `0` or above `64`, and a device
  without **Full access**.

### Pull request list of a home (`SYNC-173`..`SYNC-175`, `SYNC-236`, `SYNC-240`)

Run `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -- pull_requests pr_link`
and [the procedure](../testing/procedures/sync-pull-requests.md).

- Normal case: `sync_pull_requests_hub_relays_per_device_without_store_writes`
  shows that two devices with the same request ID each get their own answer.
  `sync_pull_requests_v1_wire_bytes_are_fixed` fixes the wire format.
  `sync_pull_requests_v1_panel_id_compat_and_sanitization` proves forward and
  backward compatibility for `panel_id` (field `13`).
  `sync_pull_requests_hub_relays_panel_id_and_clears_invalid_panel_id` proves
  that the hub relays a valid `panel_id`.
  `sync_pull_requests_node_serves_many_requests_from_one_gh_call` shows that
  several requests start `gh` one time.
  `sync_pull_requests_node_panel_join_matches_case_insensitively_and_picks_oldest_panel`
  shows case-insensitive join and oldest-record selection across two panels.
  `sync_pull_requests_node_summary_prefers_what_people_see` shows the order of
  the sections.
  `sync_pull_requests_node_says_ready_or_conflict_only_when_github_does` shows
  the two merge states.
  `sync_pull_requests_v1_reach_compat_and_sanitization` proves forward and
  backward compatibility for `reach` (field `14`) and `test_build` (field `15`).
  `sync_pull_requests_hub_relays_reach_and_cleans_bad_values` proves that the
  hub relays valid reach fields.
  `sync_pull_requests_node_reach_delivered_on_self_newer_and_first_of_two`,
  `sync_pull_requests_node_reach_reads_a_build_on_the_commit_of_another_person`,
  `sync_pull_requests_node_reach_own_repository_needs_the_merge_commit_in_this_build`
  and `sync_pull_requests_node_fetch_list_returns_reach_from_gh` prove test
  build delivery matching, also for a build on a commit that is not in the
  list. They also prove the search in the history of the home build, also for a
  build from another branch.
- Failure and boundary cases:
  The same test shows `NONE` for a blocked, unstable, unknown or absent GitHub
  value, and for a draft that has no conflict.
  `sync_pull_requests_v1_reads_an_unknown_merge_state_as_not_said` shows that a
  new value does not make the reply invalid.
  `sync_pull_requests_v1_panel_id_compat_and_sanitization` and
  `sync_pull_requests_hub_relays_panel_id_and_clears_invalid_panel_id` show
  that an invalid `panel_id` becomes empty and keeps the row.
  `sync_pull_requests_v1_reach_compat_and_sanitization` and
  `sync_pull_requests_hub_relays_reach_and_cleans_bad_values` show that
  unknown reach, non-merged reach, stray `test_build` and bad build numbers
  clean safely while the row stays.
  `sync_pull_requests_node_reach_non_delivered_statuses_wait_and_absent_status_is_unspecified`,
  `sync_pull_requests_node_reach_isolates_repositories_and_same_second_commits`,
  `sync_pull_requests_node_reach_skips_non_merged_missing_commit_and_keeps_rows_on_errors`
  `sync_pull_requests_node_reach_waits_only_when_the_newest_commits_have_the_change`,
  `sync_pull_requests_node_reach_ignores_a_merge_into_another_branch`,
  `sync_pull_requests_node_reach_asks_for_the_default_branches_with_test_builds`
  and `sync_pull_requests_node_reach_query_checks_repo_and_hex_commit` prove
  the answers that do not permit `WAITS_FOR_TEST_BUILD`, another base branch,
  the limits of the second query,
  skipped, pending, failed and malformed descriptions, absent statuses,
  repository isolation, same-second commits, missing home or merge commits,
  non-merged rows, withheld errors and checked query parts.
  `agy_pr_link_matches_the_right_parallel_step_across_polls` checks two
  parallel calls and a result that arrives in two parts.
  `agy_pr_link_waits_for_the_matching_background_task_across_planner_responses`
  checks a later result from the correct task.
  `agy_pr_link_rejects_unconfirmed_background_results` checks failed
  commands, a different sender and a message that copies a tool result.
  `agy_store_keeps_the_goal_and_pr_from_one_session_without_a_hook_path`
  checks the goal and the link after the home finds the log.
  `sync_codex_completed_commands_link_open_and_merged_rows_to_one_panel`
  checks three calls in one log. The open and merged rows have the same
  panel ID. A fourth row has no ID. A new scan gives the same links.
  `codex_completed_command_rejects_unconfirmed_or_unrelated_results` checks
  a command that still runs, a failed command, a different source, a
  duplicate and a message that copies a result.
  `codex_completed_command_keeps_a_pending_shell_call_separate` checks
  two results that arrive in the opposite order to the calls.
  `sync_pull_requests_node_panel_join_accepts_all_published_agents` checks
  the same field for all five agents.
  `agy_skips_prose_previews_and_commands_with_ambiguous_success` and
  `a_new_transcript_cannot_complete_a_previous_call` keep the field empty
  for a preview, a failed call, two possible addresses and a replaced log.
  `parse_pr_link_record_handles_valid_invalid_and_mismatched_records`,
  `linked_pull_requests_caps_at_64_and_keeps_oldest_timestamp_for_repeats`,
  `incremental_scan_handles_partial_last_line_shorter_file_and_sidechain`,
  `new_session_in_panel_starts_an_empty_set_and_closed_panel_drops_its_set`,
  `sync_pull_requests_node_panel_join_excludes_closed_hidden_and_invalid_panels`,
  `sync_pull_requests_node_panel_join_uses_catalog_visibility_rules`,
  `session_facts_cache_uses_observed_session_when_work_record_ledger_session_differs`,
  `sync_pull_requests_session_attaches_panel_id_only_for_published_linked_panels`,
  `replacing_standalone_publisher_pushes_existing_pr_links_to_new_publisher`,
  and `undrawn_logic_pass_pushes_changed_pr_links_to_home_and_standalone_publisher`
  prove the parser rejections, the 64-entry cap, partial lines, shorter or
  replaced files, new and observed sessions, closed panels, catalog visibility
  rules, publisher session wiring, standalone publisher replacement and undrawn
  pass updates.
  `sync_pull_requests_node_summary_reads_prose_only` shows that hidden comments,
  code and labels do not become a summary,
  `sync_pull_requests_node_summary_skips_a_text_without_plain_words` shows that
  a reference or a list of names does not, and
  `sync_pull_requests_node_summary_shortens_a_long_sentence_at_a_word` shows the
  limit.
  `sync_pull_requests_hub_refuses_role_capability_and_absent_home` shows that
  the home gets no request from a device that must not ask.
  `sync_pull_requests_node_reports_failures_and_waits_before_the_next_call`
  shows the statuses for a missing, signed-out and failed `gh`.
  `sync_pull_requests_v1_largest_reply_fits_one_frame` encodes 150 rows with
  the longest text.

### Picture of a pull request (`SYNC-176`..`SYNC-178`)

Run `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -- pull_requests`
and [the procedure](../testing/procedures/sync-pull-requests.md).

- Normal case: `sync_pull_requests_hub_relays_a_picture_beside_an_open_list_request`
  shows that both requests of one device get their answers.
  `sync_pull_requests_picture_v1_wire_bytes_are_fixed` fixes the wire format.
  `sync_pull_requests_node_picture_is_kept_until_the_pull_request_changes` shows
  one GitHub call for one version of a pull request.
- Failure and boundary cases:
  `sync_pull_requests_node_picture_address_must_be_at_the_github_origin` refuses
  each other host and scheme.
  `sync_pull_requests_node_picture_needs_a_listed_pull_request_with_a_picture`
  shows that a request for another pull request starts nothing.
  `sync_pull_requests_node_picture_failure_waits_before_the_next_try` shows that
  the home does not follow a redirect and does not repeat a failure at once.
  `sync_pull_requests_node_picture_errors_do_not_contain_the_signed_address`
  examines the text of a failure.
  `sync_pull_requests_node_picture_copy_is_small_and_opaque` shows the size limit.

### One item on GitHub that a text names (`SYNC-211`..`SYNC-213`)

Run `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -- github_references longest_welcome`
and [the procedure](../testing/procedures/sync-pull-requests.md).

- Normal case: `sync_github_references_v1_wire_bytes_are_fixed` fixes the wire
  format. `sync_github_references_hub_relays_per_device_beside_an_open_list_request`
  shows that two devices with the same request ID each get their own answer.
  `sync_github_references_node_finds_a_pull_request_outside_the_list` shows the
  row and the arguments of `gh`. One test for each of the other kinds shows the
  states of an issue, a commit and a run.
- Failure and boundary cases:
  `sync_github_references_v1_rejects_invalid_requests` refuses a number, a commit
  ID or a repository that could select a different address.
  `sync_github_references_v1_has_an_item_only_with_ok_and_bounds_its_text` shows
  the text limits and an unknown state.
  `sync_github_references_hub_refuses_by_role_capability_and_direction` shows that
  the home gets no request from a device that must not ask.
  `sync_longest_welcome_stays_within_the_capability_limit` shows that a full
  `Welcome` leaves the name out and that a device that did not name it does not get it.
  `sync_github_references_node_tells_a_missing_item_from_a_failure` shows the
  statuses. `sync_github_references_node_keeps_an_answer_for_its_time` and
  `sync_github_references_node_limits_the_calls_and_the_kept_answers` show the
  limits.

### Back pressure in a session of the hub (`SYNC-179`)

Run `cargo nextest run -p horizon-hub -E 'test(back_pressure::) + test(session::writer::) + test(session::connection::) + test(home_settings::)'`.
The tests in `back_pressure` use a proxy that stops or delays the bytes. The
tests with a slow frame send its pieces directly to the hub. For a real link
with gaps, do
[CONVO-LINK-05](../testing/procedures/sync-conversation-poor-link.md#55-convo-link-05-keep-one-session-through-short-gaps).

- Normal case: `a_stalled_link_keeps_the_session_and_each_frame` stops the link
  for 5 seconds. The session stays, and each page arrives one time and in order.
  `the_hub_reads_input_and_pings_while_its_write_waits` shows that input gets to
  the home within 1 second during a blocked write.
  `a_slow_reader_keeps_its_session` has a frame that takes longer than the
  silence limit. `a_full_receive_queue_does_not_end_a_session_whose_peer_sends`
  stops the bytes to the peer for two silence limits, and then each page arrives.
  `a_frame_that_arrives_slowly_keeps_the_session` sends one frame for longer than
  two silence limits, and then the frame is in the store of the home.
- Failure and boundary cases:
  `a_silent_client_ends_after_the_silence_limit_while_output_waits` and
  `a_client_that_stops_in_a_frame_ends_after_the_silence_limit` show the end one
  silence limit after the last byte.
  `a_client_that_never_reads_ends_after_the_write_stall_limit` shows the limit for
  a peer that sends pings and does not read.
  `revoke_ends_a_session_whose_write_waits`,
  `stop_ends_a_session_whose_write_waits` and
  `a_refused_frame_ends_a_session_whose_write_waits` show the short end.
  `a_full_control_queue_drops_a_reply_and_keeps_the_session` fills the queue
  during a blocked write. The writer holds all pages first, because an empty writer
  takes messages out of the queue. The session stays, and the reply to the first
  query does not arrive. A query for a different input gets its reply after the peer
  reads again. `sync_home_settings_busy_reply_never_ends_the_session`
  shows the same for the busy reply to a settings request, and that a late reply
  keeps the ID of its own request.
  `a_session_with_a_blocked_write_waits_in_the_poll` counts the turns of the
  loop, so that a blocked write does not use the processor.
  `a_websocket_keeps_a_frame_that_the_socket_did_not_accept` and
  `a_websocket_does_not_keep_a_frame_above_its_buffer_limit` fix the rules of
  the WebSocket library that the writer needs.

### One waiting board for each session (`SYNC-180`)

Run `cargo nextest run -p horizon-hub -E 'test(board_delivery::) + test(a_newer_board)'`.

- Normal case: `a_blocked_client_gets_only_the_newest_board` stops the link to a
  client and publishes 50 boards. After the stop, the client gets one board, and
  it is the newest. The test prints the number of boards and bytes.
  `a_client_that_connects_gets_the_board_alone` shows that a second client gets
  the board and that the other sessions get none.
- Failure and boundary cases: the same test connects a second home and shows
  that all sessions get the new board.
  `a_newer_board_takes_the_place_of_the_one_that_waits` shows the position in
  the queue, and that a full queue takes the newer board.

### Urgent messages before bulk data (`SYNC-181`)

Run `cargo nextest run -p horizon-hub -E 'test(session::outbound::) + test(urgent_first::) + test(conversation::outbound::) + test(queue::) + test(frame_relay::) + test(network_share::) + test(repo_clone::outbound::)'`.
The tests in `urgent_first` need the socket limit, so they run on Linux only.

- Normal case: `urgent_messages_pass_a_large_document_at_200_kbit`,
  `urgent_messages_pass_a_large_document_at_500_kbit` and
  `urgent_messages_pass_a_large_document_at_3000_kbit` load four documents
  through a slow link. During the load, each test sends a key and a `Ping` and
  publishes a new screen. The three answers must arrive after less than 192 KiB
  of document data. Each test prints the time and the bytes.
  `a_step_holds_the_urgent_messages_and_then_one_frame_of_each_lane` shows one
  step with all lanes full, and `an_urgent_message_waits_for_one_step_at_most`
  shows the limit of a step.
- Turns: `each_lane_gets_its_turn_when_others_have_much_to_send`,
  `panels_with_long_histories_take_turns`,
  `large_replies_count_and_leave_bulk_a_frame_in_each_second_step`,
  `watched_panels_take_turns_when_one_frame_goes_at_a_time` and
  `sync_network_share_streams_take_turns_and_close_after_their_last_data`.
- Order: `a_delta_waits_for_all_chunks_of_its_document`,
  `lines_come_in_order_and_the_stored_screen_after_them`,
  `lines_of_an_old_epoch_never_follow_a_screen_of_a_newer_one`,
  `control_messages_leave_in_the_order_they_came` and
  `events_leave_in_the_order_they_came`. Each of them fails when the code
  reverses its order.
- A client that comes back with a cursor:
  `a_delta_from_a_held_cursor_takes_a_bulk_turn_and_never_passes_its_document`
  loads the document of one panel and sends the delta of another panel in its
  turn. In the failure case, the delta belongs to a panel whose document began
  with another revision. All chunks go out, the delta does not, and the panel
  then needs a new document.
- For the time on a link with a delay and with losses, do
  [CONVO-LINK-07](../testing/procedures/sync-conversation-poor-link.md#57-convo-link-07-send-urgent-messages-before-a-large-document).

### A message and its Enter in one input (`SYNC-183`, `SYNC-239`)

Run `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -- submit enter placeholder longest_welcome`
and the scenario for one input in
[the publisher procedure](../testing/procedures/sync-publisher-v2.md).

- Normal case: `sync_link_cut_behind_a_text_costs_the_enter_of_two_inputs_and_not_of_one`
  cuts the link of a device after its text arrived. With two inputs the agent
  gets the text without its Enter. With one input the agent gets both, and the
  repeat after the reconnect gives `Delivered` and types nothing.
  `sync_submitted_message_gets_its_enter_on_recorded_screens` uses the recorded
  screens of Claude Code, Codex and Agy.
- Long text: `sync_long_message_gets_its_enter_behind_the_placeholder_with_its_count`
  uses the recorded placeholders of Claude Code and Codex.
  `sync_long_message_gets_its_enter_above_a_wrapped_status_line` puts the placeholder
  of Codex on a recorded screen that is 60 columns wide. With another number, a
  second placeholder or a word beside it,
  `sync_long_message_stays_without_its_enter_behind_another_placeholder` shows no
  Enter. `sync_long_message_goes_only_into_an_empty_input_field` and
  `sync_long_message_waits_until_an_earlier_input_is_on_the_screen` cover the time
  before the paste. `sync_long_message_loses_its_enter_to_a_change_after_the_text`
  covers the time after it.
- The command that clears the context:
  `sync_clear_command_gets_its_enter_one_time_when_the_field_shows_it` uses the
  recorded command list of Claude Code.
  `sync_clear_command_is_not_typed_unless_the_agent_waits_with_an_empty_field`,
  `sync_clear_command_keeps_its_enter_back_when_the_state_changed` and
  `sync_clear_command_in_the_field_of_a_working_agent_gets_no_enter` cover the
  failure cases.
- Pictures without words:
  `sync_pictures_without_words_get_their_enter_behind_one_placeholder_each`,
  `sync_pictures_without_words_stay_without_their_enter_behind_another_field` and
  `sync_pictures_without_words_wait_until_an_earlier_picture_is_on_the_screen`
  use the recorded placeholders of the same two programs.
  `sync_pictures_without_words_wait_after_the_start_of_the_terminal` shows that the
  start of the home counts as an input.
- Two or more pictures in Codex:
  `sync_codex_gets_one_paste_for_each_picture_of_a_message_without_words` compares
  the bytes. `sync_ten_pictures_of_codex_get_their_enter_in_a_low_terminal` and
  `sync_pictures_of_codex_are_provable_in_any_number_when_each_path_is` show that the
  size limits apply to each path.
  `sync_pictures_of_codex_stay_without_their_enter_behind_other_placeholders` shows no
  Enter when a picture is absent, when a path stayed text or when a number is
  different. `sync_pictures_of_codex_with_an_enter_of_its_own_are_one_paste_each_too`
  covers the message as two inputs.
  `sync_other_pastes_with_pictures_go_to_codex_as_they_are` covers the pastes that the
  home does not change. `codex_sent_pictures` has the sent messages in the conversation.
- No wrong Enter: `sync_submitted_enter_never_reaches_a_prompt_that_opened_after_the_text`,
  `sync_submitted_enter_waits_for_no_prompt_that_only_the_hook_knows`,
  `sync_submitted_enter_stays_out_after_an_input_of_somebody_else`,
  `sync_submitted_enter_stays_out_after_the_agent_ended` and
  `sync_submitted_enter_stays_out_while_the_field_shows_another_text` break one
  fact each. No Enter goes out, and the result is `NotSubmitted`.
- One result: `sync_full_enter_list_refuses_the_next_text_and_loses_no_result`
  fills the list with 64 texts.
  `sync_prompt_reply_reports_delivered_only_after_its_enter` and
  `pending_prompt_submit_drops_when_prompt_resolves_before_due` cover the prompt
  reply.
- The Enter of a prompt reply:
  `sync_reply_gets_its_enter_when_the_last_key_came_before_its_text` is the normal
  case. `sync_reply_gets_no_enter_after_a_key_at_the_home` and
  `sync_reply_gets_no_enter_after_a_key_of_another_device` press Esc between the
  reply and its Enter.
  `sync_message_does_not_join_a_reply_without_its_enter` shows that the home
  refuses the next message while the reply stands in the field.
  `sync_reply_gets_no_enter_in_a_prompt_that_opened_after_its_text` and
  `sync_own_answer_gets_no_enter_after_its_question_closed` change the screen
  between the reply and its Enter.
  `sync_reply_keeps_its_enter_on_each_recorded_screen_without_a_prompt` reads the
  recorded screens of all agents: the Enter stays out only in a question, a
  permission prompt or a menu.
- No proof: `sync_program_without_a_readable_field_gets_no_submitted_message`,
  `sync_text_that_the_field_would_not_show_as_it_is_goes_back_before_it_is_typed`
  and `sync_long_message_without_a_count_goes_back_before_it_is_typed` show that
  the home types nothing.
- Repeats: `sync_repeat_of_a_text_that_waits_for_its_enter_is_not_typed_again` and
  `sync_submitted_message_is_not_typed_a_second_time_into_a_field_that_shows_it`.
- Older peers: `sync_hub_sends_a_message_with_its_enter_only_to_a_home_that_submits_it`.
  `sync_longest_welcome_stays_within_the_capability_limit` shows that a device can
  still read the longest `Welcome` of the hub.
- Plain-text question reply (`SYNC-239`): run
  `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -- question_reply plain_question`
  and [WHY-03](../testing/procedures/sync-agent-why.md).
  `sync_plain_question_reply_types_text_and_enter_when_question_matches` and
  `sync_plain_question_reply_trailing_list_word_adds_space_and_arrives` cover
  the normal case and a trailing `#218` word on Claude Code and Codex.
  `sync_plain_question_reply_types_text_while_background_work_runs` covers the
  two rows that Claude Code shows after a turn whose own tasks still run.
  `sync_plain_question_reply_returns_stale_when_screen_moved_on`,
  `sync_plain_question_reply_refuses_non_empty_input_field`,
  `sync_plain_question_reply_rejects_commands_and_unsupported_agents`,
  `sync_plain_question_reply_types_nothing_when_input_count_changes`,
  `sync_plain_question_reply_is_not_typed_into_the_detailed_view`,
  `sync_question_reply_decodes_empty_in_older_peer_and_types_nothing`, and
  `hub_relays_plain_question_and_reply_and_enforces_role_and_capability` cover
  the failure, role, and compatibility cases.

The digit of a question card (`SYNC-190`): run
`cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- question`
and steps 13 and 14 of [CONVO-SYNC-10](../testing/procedures/sync-conversation.md). The
tests of the home are in `message_guard/tests/question_digit.rs` and use the recorded
screens of Claude Code, Codex and Agy.

- Normal case: `sync_named_digit_answers_its_question_at_once_when_nobody_typed`.
  `sync_named_digit_answers_each_recorded_question_and_no_other` taps each row of each
  recorded question. It also taps the old card after the next recorded screen came.
- A question that closed: `sync_named_digit_never_reaches_what_opened_after_its_question`
  answers at the home 30 ms before the digit arrives. Then an empty input field, a
  permission prompt, the next question or the next tab opens. The home types nothing.
  `sync_second_tap_on_an_answered_question_is_not_typed` does the same with two taps.
- The wait: `sync_named_digit_waits_until_the_agent_had_time_to_draw`,
  `sync_ticks_of_one_question_go_out_without_a_wait` and
  `sync_named_digit_gives_way_to_somebody_who_types_while_it_waits`.
- Own answer: `sync_own_answer_goes_in_after_its_named_digit` is the normal case.
  `sync_text_of_an_own_answer_stays_out_when_its_digit_was_not_typed` shows that no part
  of the answer becomes a message.
- Limits: `sync_digit_without_a_name_stays_an_ordinary_key`,
  `sync_named_digit_leaves_the_other_checks_as_they_are` and
  `sync_named_digit_answers_the_same_question_in_a_new_form`.
- Away desktop: `sync_card_answer_names_its_question_and_its_option` reads the name from
  the recorded screens of the three agents.
  `sync_answer_of_each_open_card_of_an_away_device_is_delivered` answers two questions
  and their review page from the cards of an away window. The home takes each digit.
- A late answer of an away desktop:
  `sync_late_answer_of_an_away_card_answers_neither_the_next_question_nor_a_permission`
  uses a link with a delay. The home types nothing, and the away device gets the reason.
  `sync_answer_of_an_away_card_is_not_sent_for_a_question_that_the_card_does_not_show`
  changes the question between the paint and the key.
- An incomplete screen:
  `sync_card_of_a_question_without_its_last_row_has_no_answer_until_the_screen_is_complete`
  writes two questions, each first without the row with the keys. The key `1` sends
  nothing. The complete screen gives the options.
- Queue of an away desktop:
  `sync_answer_keeps_its_name_in_the_cache_and_when_it_is_sent_again` reads the name
  from the cache and from a repeat after a new connection.
  `sync_card_answer_is_not_queued_without_a_name_or_a_right_to_write` is the limit.
- Older peers: `sync_digit_stays_an_ordinary_key_at_an_older_peer`.
  `sync_hub_sends_a_digit_with_the_question_that_it_names` shows that the hub keeps the
  name.

### Dead and silent links on command (`SYNC-185`)

Run `cargo nextest run -p horizon-netsim` and `NETSIM-05` of
[the procedure](../testing/procedures/sync-link-simulator.md).

- Normal case: `a_freeze_of_five_seconds_keeps_all_bytes_in_order` compares all
  bytes after a freeze. `a_strand_silences_the_old_connection_and_serves_a_new_one`
  shows silence on the old connection and data on a new one.
  `each_command_has_one_answer_and_the_end_of_input_stops_nothing` sends each command to the
  program and closes its input.
- Back pressure: `a_sender_on_a_dead_path_blocks_at_the_byte_limit` offers 8 MiB.
  `a_sender_on_a_slow_link_gets_room_in_small_steps` measures the bytes before
  the first wait and the longest pause between two accepted writes. On macOS
  the limit for the bytes is 512 KiB and not 256 KiB, and no test limits the
  pause. The limits of decision 32 give the reason.
  `small_buffers_do_not_make_a_link_slower_than_its_rate` sends 1 MB in each
  direction and compares the time with the rate.
- Failure and boundary cases: `a_client_that_gave_up_in_a_freeze_never_reaches_the_target`,
  `a_sever_closes_a_connection_whose_receiver_does_not_read` and
  `a_target_that_does_not_answer_holds_no_other_client`.
- `sync_dead_link_probe_reconnects_on_blackhole_without_losing_or_repeating_input`
  uses a strand below a real hub, home and away device.
- No test makes a failure of the accept call that lasts.

### Time of data on a simulated link (`SYNC-186`)

Run `cargo nextest run -p horizon-netsim` and `NETSIM-06` of
[the procedure](../testing/procedures/sync-link-simulator.md).

- Normal case: `a_new_connection_needs_the_round_trips_of_slow_start` and
  `a_rate_limit_spaces_the_segments_of_a_message` compare the arrival with
  calculated times.
- Loss: `random_loss_limits_the_rate_as_in_the_square_root_rule` permits a
  difference of 20 % at 0.5 %, 1 % and 2 % loss.
  `a_lost_segment_without_followers_waits_for_the_timer_that_doubles` and
  `a_lost_segment_with_followers_costs_one_round_trip` examine one loss.
- Outage: `data_waits_after_an_outage_for_the_next_retry`,
  `an_outage_takes_the_data_that_is_on_its_way` and
  `a_connection_setup_in_an_outage_tries_again_after_one_second`.
  `a_packet_after_a_freeze_does_not_wait_for_packets_that_the_freeze_took` fills
  the link, freezes it and compares the next arrival with that of an empty link.
- End of a client, normal case:
  `a_half_close_in_a_planned_gap_reaches_the_target_after_the_gap` and
  `a_half_close_outside_a_freeze_reaches_the_target_after_the_freeze` get the
  connection, the request and the end at the calculated time of the next try. The
  second test ends the client before the freeze and after it.
  `a_request_with_a_half_close_after_a_freeze_reaches_the_target` uses sockets.
  The target reads the full request and its end, and the client gets the answer.
- End of a client, boundary cases:
  `a_client_that_leaves_in_a_freeze_never_opened_its_connection` shows that the
  client is gone. Without the freeze, its request arrives.
  `a_reset_before_the_connection_is_open_never_reaches_the_target` resets before,
  in and after a planned gap, and the client is gone each time. After the answer
  to the setup, a reset does not make the client gone.
- Boundary cases: `the_receiver_gets_each_byte_in_order_and_then_the_end` uses
  random sizes, losses and gaps. `the_seed_decides_the_arrivals` compares two runs.
- `pty_typing_converges_over_long_haul_satellite_and_lossy_mobile_profiles` sends
  input through a real hub during gaps.

### A new connection replaces the older one of the same run (`SYNC-187`)

Run `cargo nextest run -p horizon-hub -E 'test(replace::) + test(an_input_in_the_old_connection)'` and
`cargo nextest run -p horizon-core --test sync -E 'test(session_replace::)'`.
The procedure is
[PFILE-11](../testing/procedures/sync-panel-file-fetch.md#511-pfile-11-start-an-upload-again-after-a-dead-link).

- Normal case: `sync_an_upload_starts_at_the_first_try_after_a_reconnect` leaves
  the old connection open in the middle of an upload. The new connection starts
  an upload at the first try, and the home has the complete file.
  `sync_a_conversation_file_starts_at_the_first_try_after_a_reconnect` shows the
  same for a file of a conversation.
  This test first waits until the hub shows the panel of the home. A `Welcome` does
  not say that the hub has read the panels, and the hub refuses a subscribe and a file
  request for a panel that it does not know.
  `sync_a_conversation_continues_with_a_delta_after_a_reconnect` replaces the
  last reader of a conversation while its socket is open. The new connection gets
  a delta from its cursor (`SYNC-184`), and no complete document.
  `an_input_in_the_old_connection_has_no_effect_after_the_new_welcome` puts an
  input into the old connection that the hub reads only after the new `Welcome`.
  The home never gets it, and an input of the new connection arrives one time.
  `sync_a_subscriber_numbers_the_connections_of_its_run` reads the two fields of
  the away desktop.
- Failure and boundary cases:
  `a_connection_that_the_client_gave_up_gets_no_welcome` and
  `sync_a_late_connection_does_not_disturb_a_running_upload` send a number that
  is not higher. `a_new_connection_ends_only_the_older_one_of_its_run` keeps a
  second run of the device, a second device with the same bytes, two older
  clients and a client with an instance that is too short.
  `a_run_has_at_most_one_session_after_each_welcome` starts many connections of
  four runs at the same time. `only_a_complete_claim_of_an_away_client_counts`
  has the lengths, the number 0 and the node ID.

### Small chunks, and a document that goes to its end (`SYNC-188`)

Run `cargo nextest run -p horizon-sync-protocol --test conversation_v1` and
`cargo nextest run -p horizon-hub -E 'test(conversation::outbound::)'`.

- Normal case: `conversation_full_uses_small_chunks_until_the_chunk_limit` makes
  documents from 10 KB to 8 MB. Each one has at most 16 chunks, no chunk is
  larger than the size for its document, and the receiver gets the same document.
  `a_delta_goes_after_the_last_chunk_when_it_comes_between_two_chunks` sends two
  changes while the document is on its way.
- Lost changes: `a_document_that_began_is_complete_before_the_panel_asks_for_a_new_one`
  sends 12 changes after the second of 16 chunks, and one of them is missing. All
  chunks go out in order, no change goes out, and the hub then asks one time for a
  new document.
- Failure and boundary cases:
  `a_document_that_did_not_begin_gives_way_to_a_new_one_at_once`,
  `full_restart_never_delivers_old_assembly_chunk_after_new_chunk_zero`,
  `conversation_full_gives_a_large_block_a_chunk_of_its_own` and
  `conversation_full_chunk_boundaries_exact_at_size_limit`, which also rejects a
  document that needs 17 chunks.
- For the time on a slow link, do
  [CONVO-LINK-06](../testing/procedures/sync-conversation-poor-link.md#56-convo-link-06-type-while-a-large-document-loads).

### Small batches of a catch-up, and each line one time (`SYNC-189`)

Run `cargo nextest run -p horizon-hub -E 'test(session::outbound::) + test(queue::) + test(a_long_history) + test(new_epoch)'`.

- Normal case: `a_long_history_has_no_message_above_the_silence_limit_of_a_slow_link`
  subscribes to a panel with a history of 250 KiB in a real hub. Each line arrives
  one time and in order. The largest message is smaller than three quarters of the
  bytes that a link of 24 kbit/s brings in 25 seconds.
  `a_catch_up_batch_holds_48_kib_of_text_and_the_screen_waits_for_the_last_line`
  shows the size of each batch and the place of the screen.
- One time: `a_client_that_asks_during_a_catch_up_gets_each_line_once` asks after
  each batch and counts the lines.
- A window: `a_new_epoch_with_a_long_history_keeps_the_window_of_the_client` asks
  before the first line of the new epoch goes out, and after the first lines.
  `a_request_for_a_window_that_is_on_its_way_sends_no_line_again` is the opposite
  case. In a real hub,
  `a_new_epoch_sends_only_the_window_to_a_client_that_answers_at_once` and
  `a_new_epoch_sends_only_the_window_to_a_client_that_answers_after_50_ms` give the
  last 256 of 2,900 lines.
  `a_new_epoch_sends_no_line_twice_to_a_client_that_answers_after_200_ms` answers
  after the lines went out.
- Failure and boundary cases: `a_client_that_lost_lines_gets_them_again` asks from
  the same, an earlier and a later position, and across an epoch.
  `a_panel_that_comes_back_to_the_board_gets_its_lines_again`,
  `lines_of_an_old_epoch_never_follow_a_screen_of_a_newer_one` and
  `a_line_above_the_batch_limit_is_a_batch_of_its_own` cover the other limits.

### Changes that wait are joined (`SYNC-192`)

Run `cargo nextest run -p horizon-sync-protocol -E 'test(join::)'`,
`cargo nextest run -p horizon-core -E 'test(joined_changes)'` and
`cargo nextest run -p horizon-hub -E 'test(conversation::outbound::) + binary(conversation_relay)'`.

- Same result: `sync_conversation_joined_changes_give_the_state_of_each_change_alone`
  makes random chains of changes with a fixed seed. One receiver gets each change,
  and another one gets one joined change. The two documents must be equal, with the
  code of an away device. The test counts its cases: a block in the middle, a block
  that is removed and comes back, a block that comes and is removed again, a change
  of the status alone, and chains of three and more changes.
  `the_newest_statement_about_a_block_counts` and
  `a_field_that_a_change_replaces_as_a_whole_is_the_newer_one` show each rule with
  fixed values.
- At the hub: `a_delta_without_room_is_joined_with_the_last_waiting_one` and
  `a_full_session_joins_the_delta_of_a_panel_that_waits` examine the queue and its
  totals. `each_change_goes_out_after_a_document_that_takes_a_long_time` sends the
  changes while a document goes out.
- In a real hub: `a_slow_receiver_gets_joined_changes_and_no_new_document` stops a
  receiver with a document of 300 KB two times while the agent writes. The receiver
  gets 8 changes each time and the text of the home, and the home gets no request
  for a document. A new stream epoch then replaces the changes that wait.
- Failure and boundary cases:
  `a_change_that_does_not_follow_the_older_one_is_not_joined`,
  `a_joined_change_fits_in_one_message` and
  `a_joined_delta_that_is_too_large_for_a_message_asks_for_a_document`.
  `noisy_panel_overflow_preserves_idle_panel_delta_and_panel_closed` and
  `hub_overflow_preserves_idle_panel_and_panel_closed_and_emits_one_resync` lose a
  change and expect one request.
- For a link that stands still while an agent writes, do
  [CONVO-LINK-08](../testing/procedures/sync-conversation-poor-link.md#58-convo-link-08-stop-the-link-while-an-agent-writes).

### Each byte from the hub counts for the silence limit (`SYNC-193`)

Run `cargo nextest run -p horizon-core -E 'test(ws_poll::) + test(sync_part_of_a_message) + test(slow_message::)'`.

- The read: `sync_part_of_a_message_counts_one_time` reads a part, and then reads
  again without new bytes.
  `sync_part_of_a_message_that_arrives_during_a_read_counts_one_time` puts the bytes
  into the socket at a fixed point: after `WsPoll::read` starts and before its first
  read of the socket. `sync_bytes_that_a_read_writes_are_no_sign_of_life` lets a
  read write the answer to a WebSocket ping.
  `sync_message_in_the_buffer_is_read_while_the_socket_is_empty` sends two messages
  in one write. The second read finds an empty socket and gives the second message.
  `sync_read_without_bytes_does_not_wait` uses a socket with a time limit.
- The two loops: `sync_part_of_a_message_ends_the_silence_one_time` and
  `sync_part_of_a_message_is_a_sign_of_life_of_the_hub_one_time` examine the time
  that a part renews, and that a read without bytes does not renew it. The first
  one also shows that a part does not answer the probe of a dead link.
  `sync_part_of_a_message_that_arrives_during_a_read_ends_the_silence` and
  `sync_part_of_a_message_that_arrives_during_a_read_is_a_sign_of_life_of_the_hub`
  use the same fixed point as the test of the read.
- Normal case with a stand-in hub: `sync_slow_message_keeps_the_session_of_an_away_device`
  and `sync_slow_message_keeps_the_session_of_a_home` send one message for longer
  than two silence limits. The client then answers it in the same session.
- Failure and boundary cases: `sync_message_that_stops_ends_the_session_of_an_away_device`
  and `sync_message_that_stops_ends_the_session_of_a_home` stop in the middle of a
  message. The session ends one limit after the last byte, and not earlier. The
  tests measure from the time before the last write, without a tolerance.
  `sync_slow_message_is_no_answer_to_a_key` sends the bytes of a message while a key
  waits. The dead link rule ends the session.
  `sync_end_of_a_connection_is_no_sign_of_life` closes and resets the connection.
- For a slow link, do
  [CONVO-LINK-09](../testing/procedures/sync-conversation-poor-link.md#59-convo-link-09-keep-one-session-while-a-large-message-arrives).

### A slower link keeps its connection (`SYNC-113`)

Run `cargo nextest run -p horizon-core -- dead_link`.

- Normal cases over a simulated link, where the hub first answers quickly:
  `sync_slow_new_connection_stays_and_applies_a_repeated_input_once` connects again
  while an answer needs 3.2 seconds, and the input goes out again.
  `sync_input_directly_after_a_heartbeat_waits_for_a_slower_answer` sends an input
  while the periodic `Ping` is in flight. The connection stays, and the shell of the
  home gets each line one time and in order.
- Boundary cases, a link that dies:
  `sync_fast_link_that_dies_directly_after_a_connect_ends_within_three_seconds`,
  `sync_slow_link_that_dies_directly_after_a_connect_ends_within_six_seconds` and
  `sync_link_that_dies_before_a_heartbeat_ends_within_three_seconds_of_an_input`.
  The next connection then brings the line one time.
- The times of the rule:
  `answers_within_three_seconds_keep_the_connection_at_each_place_of_the_heartbeat`
  and `dead_link_ends_within_three_seconds_at_each_place_of_the_heartbeat` move an
  input in steps through the time between two `Ping` frames.
  `ping_in_flight_ends_a_dead_link_after_the_longest_of_its_waits` examines each of
  the three times.
- The hub RTT of the rule: `sync_dead_link_rtt_follows_the_newest_answer_of_this_connection`,
  `sync_dead_link_rtt_uses_the_time_of_the_welcome_until_the_next_answer`,
  `sync_dead_link_rtt_ignores_late_and_doubled_answers` and
  `sync_dead_link_rtt_needs_an_answer_in_the_history`.

### The live input line decides a model change (`SYNC-195`)

Run `cargo nextest run -p horizon-core -p horizon-ui -- live_line`. The away
side has `away_panel_model_switch_refuses_offline_and_reconciles_outcomes` and
`away_panel_uses_home_catalog_and_retains_last_known_model`.

- Normal case: `sync_remote_model_switch_goes_out_when_only_the_stored_line_shows_text`
  and `sync_remote_model_switch_waits_for_a_line_that_empties_within_the_limit`.
- Failure cases with zero bytes:
  `sync_remote_model_switch_never_erases_a_draft_that_the_stored_line_does_not_show`,
  `sync_remote_model_switch_refuses_an_agent_that_started_to_work_after_the_stored_read`
  and `sync_remote_model_switch_ends_without_a_key_when_stop_or_close_comes_during_the_read`.
- Boundary cases: `sync_remote_model_switch_reads_again_when_the_screen_changed_after_the_read`
  and `sync_remote_model_switch_takes_one_change_per_panel_while_the_line_is_read`.
- The read alone: `live_line_is_empty_only_after_the_agent_had_time_to_show_the_last_key`,
  `live_line_names_why_no_command_may_go_out`,
  `live_line_is_not_found_on_a_screen_that_the_reader_does_not_know` and
  `live_line_is_current_until_its_terminal_shows_something_or_is_another_one`.
- The model picker on the desktop of the home (`CONV-313`):
  `a_choice_never_erases_a_terminal_draft_that_the_last_read_does_not_show`,
  `a_choice_goes_out_when_only_the_last_read_shows_text`,
  `a_draft_that_comes_while_the_settings_are_read_stays`,
  `a_choice_ends_with_the_reason_when_the_agent_starts_to_work`,
  `a_choice_ends_with_the_reason_when_the_terminal_never_stands_still` and
  `a_choice_waits_until_the_terminal_stands_still`.
- With a real Claude Code, do MODEL-06 of
  [the procedure](../testing/procedures/sync-agent-models.md).

### A model change waits until the agent is done (`SYNC-194`)

Run `cargo nextest run -p horizon-core -p horizon-ui -p horizon-sync-protocol -- model_`.

- Normal case: `model_change_waits_for_a_working_agent_and_goes_out_when_it_is_done`
  answers `Waiting`, types nothing while the agent works, and then types the command one
  time. `model_change_of_an_idle_agent_goes_out_at_once` does not wait.
- An old state: `model_change_waits_when_its_job_finds_an_agent_at_work` answers `Waiting`
  and types nothing. `model_change_for_now_does_not_wait_when_its_job_finds_an_agent_at_work`
  and `model_change_of_an_idle_agent_is_refused_at_a_text_in_the_input_line` get a refusal.
- Zero bytes: `model_change_that_waits_types_nothing_in_a_short_pause_or_at_an_open_card`,
  `model_change_that_waits_reads_the_live_screen_of_an_agent_that_seems_idle` and
  `model_change_that_waits_needs_the_hold_of_the_away_input`.
- The choice of the person: `model_change_that_waits_is_replaced_by_the_newest_choice`,
  `model_change_that_waits_ends_when_a_person_keeps_the_model_in_use`,
  `model_change_can_be_kept_back_until_its_first_key`,
  `model_change_that_waits_is_replaced_during_a_try_that_typed_nothing`,
  `model_change_cannot_be_kept_back_after_its_command_started` and
  `model_change_refuses_the_choice_of_the_model_in_use_after_its_command_started`.
- A Stop: `model_change_that_waits_stays_after_a_stop_before_its_first_key`,
  `model_change_of_an_idle_agent_waits_after_a_stop_before_its_first_key` and
  `model_change_that_waits_stays_after_a_stop_and_a_try_ends_with_it`.
- The end: `model_change_that_is_done_goes_away_when_the_agent_names_the_new_model` and
  `model_wait_is_used_when_the_agent_names_the_new_model`.
- Failures: `model_change_that_waits_tries_again_after_a_text_in_the_input_line`,
  `model_change_that_waits_fails_one_time_when_the_agent_does_not_confirm` and
  `model_change_that_waits_ends_with_its_agent_or_its_panel`.
- The times and the limit of the tries: `model_wait_starts_after_the_agent_is_idle_without_a_break`,
  `model_wait_tries_again_with_a_limit` and
  `model_wait_has_no_limit_while_the_agent_is_not_done`.
- The settings of the agent:
  `sync_remote_model_switch_leaves_the_settings_alone_when_the_agent_received_nothing`.
- With a real Claude Code, do MODEL-07 of
  [the procedure](../testing/procedures/sync-agent-models.md).

### A slow older page keeps its request (`SYNC-199`)

Run `cargo nextest run -p horizon-core --lib -E 'test(slow_history::) + test(away_history_)'`.

- Normal case: `sync_page_whose_parts_still_arrive_is_not_requested_again` gets the last
  part 42 seconds after the request, with one request.
  `sync_steady_slow_answer_loads_each_next_page_with_one_request` has answers that need
  25 seconds. The first page needs two requests and each next page needs one. A new
  connection starts with 15 seconds again.
- `sync_late_page_still_counts_until_the_next_request` gives the answer during the
  backoff. The page loads, and the view cannot send a request before that.
- `sync_new_document_does_not_repeat_a_page_whose_parts_arrive` gives a new document
  between two parts.
- Failure and boundary cases: `sync_part_of_an_old_request_does_not_change_the_new_page`
  mixes the parts of two requests. The old parts change neither the page nor the wait.
  `sync_request_without_an_answer_ends_after_a_bounded_time` examines each wait up to 90
  seconds, and a request that stops after one part.
- For a slow link, do
  [CONVO-LINK-10](../testing/procedures/sync-conversation-poor-link.md#510-convo-link-10-load-older-pages-on-a-slow-link).

### No input to a program that ended (`SYNC-196`)

Run `cargo nextest run -p horizon-core -E 'test(ended_program_input::) + test(ansi_export::) + test(panel_holder::) + test(home_input_hold::)'`.

- Normal case: `a_shell_that_runs_on_after_the_agent_ended_still_takes_input` ends
  a program in a shell of a real terminal. The next line of the away device is
  `Delivered`, and the shell runs it.
- Failure case:
  `input_for_a_panel_whose_program_ended_is_not_delivered_until_a_restart` ends the
  program of the panel. No window reads the events of the terminal. The next lines
  get `TargetMissing`. A new terminal in the same panel takes input again.
- Boundary case: `input_that_waits_while_the_program_ends_does_not_go_out` lets the
  program end between the first check and the write.
- With a hold of the home:
  `input_that_waits_while_the_program_of_the_panel_ends_is_answered_as_not_delivered`
  ends the program while an input waits. The input gets `TargetMissing`.
- With a holder: `the_end_of_the_program_of_a_holder_reaches_the_terminal_with_its_status`
  and `the_end_of_a_holder_with_no_exit_frame_ends_the_terminal_without_spinning`
  send an input after the end. The terminal refuses it.

### New results before the confirmed results (`SYNC-200`)

Run `cargo nextest run -p horizon-hub -E 'test(input_status::) + test(outbound::tests::results::) + binary(input_results)'`.

- Normal case with a real hub: `a_new_result_passes_the_results_that_the_device_has_confirmed`
  stores 200 confirmed results and one without a receipt. The new connection gets that
  one first and then the confirmed ones in batches of 64. A new input that the hub
  refuses gets its result before the next confirmed batch. After the last batch, nothing
  goes out. A second connection gets all results again.
- Two returns with a real hub:
  `each_result_keeps_its_number_when_old_and_new_results_change_place_over_two_returns`
  gives each result its own outcome and detail. The first cut comes before the receipt of
  the new results, and the second one in the confirmed results while a new input arrives.
  After the last return, the device has each result one time and under its own number, the
  new one first.
- A full control queue:
  `sync_each_result_keeps_its_number_and_none_is_lost_behind_a_full_control_queue` keeps
  512 messages in the queue. While the queue has no room, no result goes out. Then small
  batches go out in the correct order, and a late result of an old input goes before the
  next confirmed batch. No result is lost, and each one has its own content.
- Failure and boundary cases:
  `sync_confirmed_results_go_again_after_a_lost_receipt_and_behind_a_new_result` loses
  the receipt of a confirmed batch. The batch goes again, and a new result passes it.
  `sync_status_retries_after_control_space_opens_and_confirms_only_its_batch` examines
  the receipt.
- A device that never stored a confirmed result:
  `sync_same_store_reconciles_legacy_results_and_archives_only_pruned_sequences` in
  `cargo nextest run -p horizon-core -- input_status` recovers it.
- For the steps, see
  [Recover input results after a connection cut](../testing/procedures/sync-subscriber-v2.md#recover-input-results-after-a-connection-cut).

### A picture ends after silence, not after a fixed short time (`SYNC-201`)

Run `cargo nextest run -p horizon-core -p horizon-hub -- picture`.

- Normal case: `a_picture_whose_parts_still_arrive_is_not_dropped_at_the_timeout`
  and `a_relay_whose_parts_still_arrive_is_not_ended_at_the_timeout` send the six
  parts of a picture of 1.5 MiB, one each 88 seconds. The picture is complete.
- The idle limit: `an_accepted_part_starts_the_idle_limit_again_and_silence_ends_the_request`
  and `silence_after_a_part_ends_the_relay_at_the_idle_limit` examine the time
  immediately before the limit and at the limit.
  `a_relay_without_parts_ends_at_the_idle_limit_with_busy` also examines the cancel
  to the home and the `Busy` answer.
- Two pictures on one connection: `a_part_of_another_picture_starts_the_idle_limit_again`
  and `a_part_of_another_relay_of_the_home_starts_the_idle_limit_again`.
- Failure and boundary cases: `a_part_that_is_not_accepted_does_not_move_the_idle_limit`
  and `a_part_that_is_not_accepted_does_not_move_the_idle_limit_of_the_relay` send
  parts that are not accepted. `small_parts_do_not_hold_a_request_after_the_total_limit`
  and `small_parts_do_not_hold_a_relay_after_the_total_limit` send small parts until
  the total limit ends the request.
- A panel that leaves the screen and comes back:
  `sync_a_picture_that_waited_can_be_asked_again_after_the_return` examines the end of
  the old request, the order of the new messages and a late part of the old request.
- For a slow link, do
  [CONVO-PIC-10](../testing/procedures/sync-conversation-pictures.md#610-convo-pic-10-large-picture-on-a-slow-link).

### A large change goes in parts (`SYNC-203`)

Run `cargo nextest run -p horizon-core --lib -E 'test(conversation::tests::parts::) + test(revisions::tests::)'`.
The tests use the real publisher and the real state of an away device.

- Normal case: `sync_a_large_change_goes_in_parts_and_each_part_gives_a_correct_document`
  examines the document after each part. Each part is at most 8 KiB.
  `sync_random_changes_in_parts_give_correct_documents` does this for random changes, also
  with returns between two parts.
- Small change: `sync_a_change_of_one_part_or_less_keeps_its_message` compares the bytes
  with the message without parts.
- Return: `sync_a_return_between_two_parts_gets_the_next_part` returns after each part, with
  a live and with a held panel, and without a cursor.
  `sync_two_devices_share_the_parts_of_one_change` has two devices.
- A new change while parts wait:
  `sync_a_block_that_grows_while_its_older_form_waits_ends_in_its_last_form`.
- A block goes away in the middle while a later block grows:
  `sync_a_removed_block_stays_until_the_part_that_passes_it_while_a_later_block_grows`.
- States between two parts: `sync_the_end_of_the_work_comes_with_the_last_part`,
  `sync_a_suggestion_for_the_next_message_comes_with_the_last_part`,
  `sync_no_part_ends_at_a_question`,
  `sync_a_queued_message_leaves_the_queue_with_the_part_that_shows_it`,
  `sync_new_files_come_with_the_first_part_and_each_block_keeps_its_files`,
  `sync_the_text_at_the_end_does_not_go_away_between_two_parts` and
  `sync_each_part_around_a_clear_divider_keeps_the_history_extent`.
- Boundary cases: `sync_a_document_between_two_parts_keeps_the_limits_of_a_document`,
  `sync_a_long_queue_does_not_repeat_in_each_part` and
  `sync_a_change_goes_whole_when_the_revisions_run_out` give one message.
- Memory: `sync_the_history_counts_changes_and_not_parts` sends 15 large changes and then
  answers the oldest cursor with a delta.
  `sync_the_history_keeps_as_many_documents_with_parts_as_without` examines the limit of
  `16` documents, and `sync_the_history_keeps_changes_up_to_its_byte_limit` the limit of
  16 MiB.
- For a slow link, do
  [CONVO-LINK-11](../testing/procedures/sync-conversation-poor-link.md#511-convo-link-11-a-large-change-on-a-slow-link).

### An away desktop sends a message and its Enter as one input (`SYNC-204`)

Run `cargo nextest run -p horizon-hub -p horizon-core -p horizon-ui -- sync_`.

- Normal case: `sync_message_goes_as_one_input_and_the_home_writes_its_enter` sends a
  message from an away device to a home. There is one input, and the composer shows
  **Sent to terminal**.
- Each result: `sync_each_result_of_a_message_says_what_the_sender_can_do` examines the
  proof of each result.
  `sync_refused_message_with_its_enter_comes_back_with_the_reason_of_the_home` and
  `sync_message_that_can_stand_in_the_terminal_never_comes_back_and_is_never_sent_again`
  examine the draft and the number of inputs.
- The role: `sync_hub_never_gives_a_home_the_message_that_it_denied_for_the_role` sends
  the same number two times. The result is `RoleDenied` each time. Neither the
  connected home nor a home that connects later gets the message.
- Two inputs: `sync_message_that_the_home_cannot_submit_goes_one_time_as_two_inputs`
  and `sync_message_goes_one_time_as_two_inputs_when_its_result_comes_after_a_cut`
  count the inputs.
- The clear of a context:
  `sync_clear_context_goes_as_one_input_with_its_enter_and_the_draft_stays` counts one
  input. `sync_clear_context_for_a_home_that_takes_two_inputs_sends_nothing` and
  `sync_clear_context_without_a_result_ends_as_unknown_and_is_not_sent_again` show that
  no second input goes out.
- A new connection:
  `sync_message_goes_as_two_inputs_when_its_result_comes_before_the_window_reads_the_new_board`
  keeps the offline state in the window while the result comes. The message goes one time.
- No connection, or a different target:
  `sync_message_comes_back_when_its_connection_ended_and_the_window_still_says_online` and
  `sync_message_never_goes_as_two_inputs_to_another_home_or_panel`. The draft comes back,
  and the device sends nothing.
- A full outbox:
  `sync_message_that_this_device_cannot_send_again_comes_back_with_the_reason`.
- A break between the two inputs:
  `sync_message_arrives_one_time_when_the_connection_ends_between_its_two_inputs`.
- The view: `sync_only_a_message_that_went_out_moves_the_view_of_a_scrolled_up_away_device`
  examines each result.
  `sync_a_late_result_does_not_move_a_view_that_the_person_moved_after_the_send`
  scrolls and goes to the top before the result.
- With agents, do
  [ONE-INPUT-03](../testing/procedures/sync-publisher-v2.md#one-input-03-messages-from-an-away-desktop).

### A long tool run goes in pieces (`SYNC-205`)

For the home, run
`cargo nextest run -p horizon-core --lib -E 'test(parts::tool_runs::) + test(publisher::pieces::tests::) + test(pages_above_a_tool_run_)'`.
The tests use the real publisher and the real state of an away device.

- Normal case: `sync_a_tool_run_that_grows_sends_only_its_last_piece_again` lets a run grow
  to 60 calls. Each step sends one piece of about 8 KiB at most, and the view has one run.
- Small run: `sync_a_tool_run_of_one_piece_keeps_its_messages` compares the bytes with the
  messages without pieces. `sync_a_run_is_divided_above_the_size_of_one_part` examines the
  boundary, and `sync_the_size_of_a_call_is_its_size_in_the_message` examines the size.
- With parts: `sync_a_part_can_end_between_two_pieces_of_a_tool_run`,
  `sync_no_part_ends_where_a_tool_run_goes_on_with_other_pieces` and
  `sync_no_part_ends_at_a_block_that_was_a_piece_of_a_tool_run_before`.
- Pictures: `sync_pictures_of_a_tool_run_stay_after_it_while_later_pieces_come` and
  `sync_each_piece_stays_between_its_run_and_the_next_block`.
- A run that changes: `sync_a_tool_run_that_is_replaced_leaves_no_piece`,
  `sync_a_piece_that_goes_to_another_run_is_sent_again` and
  `sync_a_tool_run_that_loses_its_first_calls_leaves_no_old_piece`. The last one examines
  the line of each call in its piece while the run grows and loses calls at its start, with
  a return after each part, and with a device that does not know the number.
- Older pages: `sync_history_pages_above_a_tool_run_in_pieces_have_each_call_once` has a real
  terminal, and a live document that starts in the middle of a run. It loads all pages to
  the start of the session, lets the run grow until the loaded pages end above the live
  document, and loads them again. Each call is there one time.
  `sync_history_pages_above_a_tool_run_have_each_call_once_without_its_number` does the same
  for a device that does not know the number.
- Limits: `sync_each_message_of_a_long_document_keeps_its_limit_and_its_numbers` and
  `sync_a_document_that_cannot_have_more_blocks_keeps_its_runs`.
- Random case: `sync_random_sessions_with_long_tool_runs_show_each_call_one_time` changes
  runs, texts and pictures at random, with returns. After each message, the document of the
  away device is correct, and at the end each call is in the view one time. The first line
  of the document is always the line of its first call.

For the away device, run `cargo nextest run -p horizon-core --lib -E 'test(conversation::tests::run_pieces::)'` and
`cargo nextest run -p horizon-sync-protocol --test conversation_tool_run_pieces`.

- Normal case: `sync_a_tool_run_in_pieces_is_one_run_in_the_view` has three pieces, a
  picture between two of them and a different run. The view gets the same document as
  without pieces. `sync_each_change_of_a_tool_run_in_pieces_shows_one_run` lets a run
  grow, become shorter, get a picture, lose its first piece and become a text. In one step,
  the first piece goes away and the later pieces keep its number.
- Older pages: `sync_a_tool_run_in_pieces_joins_the_older_pages_as_one_run`.
- Older peers: `sync_an_older_peer_shows_a_tool_run_in_pieces_as_several_runs` decodes
  and encodes a piece without the field. All calls stay.
- A hub that joins changes: `sync_the_number_of_a_tool_run_stays_in_each_message`.
- Failure cases: `sync_a_run_number_that_does_not_fit_leaves_the_block_as_a_run` has a
  number of no block, a later block, the block itself, a text and a block with a number.
  `sync_no_run_number_hides_a_call_or_moves_text` makes 2,100 documents with random
  numbers. Each call and each text is in the view one time, and the view is a valid
  document.
- Boundary case: `sync_a_joined_run_has_at_most_the_calls_of_one_run` has 256 and
  257 calls, in two pieces and in one piece for each call.
- Incomplete data: `sync_run_numbers_of_an_incomplete_document_have_no_effect` stops
  after one message of a document.
- A panel that leaves the screen or gets no document:
  `sync_a_panel_without_a_document_forgets_its_run_numbers`.

### Kind of the focused field on a browser page

Run `cargo nextest run -p horizon-sync-protocol -p horizon-core -- field_focus select_all_from_the_wire`.

- Normal case: `browser_exporter_sends_the_field_focus_when_it_changes_over_identical_pixels`
  sends each kind one time and sends no frame while the kind stays the same.
- Boundary case: `browser_frame_field_focus_keeps_known_kinds_and_hides_unknown_kinds`
  changes an unknown kind to `EMBEDDED`.
- Keys: `select_all_from_the_wire_names_the_edit_command` accepts Ctrl+A and
  Cmd+A, and refuses the other combinations.
- Real browsers: do [VIEW-12](../testing/procedures/sync-mirror-browser-view.md#612-view-12--kind-of-the-focused-field).

### Browser scroll overlay and CSS viewport input mapping

Run `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -- scroll_overlay`
and `cargo nextest run -p horizon-core -- sync_input_viewport wheel_and_pointer_coords`.

- Normal case: `browser_frame_scroll_overlay_roundtrip_and_validation`,
  `browser_exporter_emits_scroll_overlay_and_updates_when_scroll_moves`, and
  `subscriber_applies_and_clears_browser_scroll_overlay_on_mirror_slot` verify
  protobuf roundtrip, scroll-driven export over identical pixels, and mirror
  `PageScrollState` publish and clear.
- Failure and boundary cases: `browser_frame_scroll_overlay_roundtrip_and_validation`
  rejects negative offsets, zero viewport spans, values above
  `MAX_COORDINATE_MAGNITUDE`, and `NaN` values;
  `scroll_overlay_maps_scrollable_pages_and_skips_non_scrollable` verifies
  over-limit spans and non-finite offsets are dropped and oversized offsets
  clamp to `MAX_COORDINATE_MAGNITUDE` before export;
  `wheel_and_pointer_coords_stay_within_viewport_bounds` and
  `sync_input_viewport_prefers_css_scroll_viewport_over_raw_frame_pixels`
  verify edge clamping at `norm = 1.0` and CSS viewport precedence over raw
  pixel dimensions.

### Adaptive H.264 quality, bilinear downscaling, and hub ABR

Use [BRENC-01](../testing/procedures/sync-browser-h264-encoder.md)
for the shared scaler. `scaling_matches_bilinear_reference_across_layouts`
requires identical RGB and RGBA bytes for small and odd sizes.
`invalid_source_cannot_return_a_previous_frame` rejects a short buffer
after a valid frame. `benchmark_h264_scaling` compares the same inputs
at sizes up to 3840 × 2160.

Run `cargo nextest run -p horizon-core -p horizon-hub -- browser_quality_to_bitrate scale_rgb_for_h264 abr::`.

- Normal case: `scale_rgb_for_h264_borrows_unchanged_and_scales_when_needed`
  verifies zero-copy unchanged borrow, solid-color invariance, and bilinear
  blending of 1-pixel stripes during 2:1 downscaling;
  `browser_quality_to_bitrate_maps_presets_clamps_and_stays_bounded` verifies
  the sharper curve stays monotonic and bounded by `quality_to_bitrate_bps`;
  `healthy_acks_stay_at_tier_zero_and_preserve_target`,
  `steady_high_base_rtt_link_stays_at_tier_zero`, and
  `steady_high_base_rtt_with_full_window_stays_at_tier_zero` verify zero
  degradation on low-RTT LAN links, steady 200 ms links, and 300–600 ms
  high-BDP links with 6–8 frames in flight.
- Failure and boundary cases:
  `sustained_queuing_delay_steps_down_and_recovers_with_hysteresis` verifies a
  single RTT spike does not trigger a step-down, sustained queuing bloat above
  the baseline steps down cleanly, and brief recovery does not oscillate;
  `sustained_congestion_past_baseline_window_never_steps_up` verifies sustained
  oscillating bufferbloat around 300 ms EWMA held past the 30 s Tier-0 and 20 s
  degraded windows stays at Tier 3 without raising the baseline and recovers
  once queuing clears;
  `low_first_sample_then_steady_higher_rtt_recovers_after_timeout` verifies a
  40 ms initial sample followed by steady 115 ms RTT and an ACK timeout (both
  after and before the 30 s Tier-0 window) re-baselines and recovers to Tier 0;
  `low_first_sample_then_steady_high_rtt_rebaselines_off_tier_three` verifies a
  40 ms initial sample followed by steady 170 ms (or 170 +/- 12 ms mobile) RTT
  re-baselines after the rate drop and recovers to Tier 0 instead of sticking
  at Tier 3;
  `window_saturation_with_moderate_queuing_delay_steps_down` verifies paired
  in-flight saturation and moderate queuing delay steps down;
  `steady_moderate_rtt_recovers_after_ack_timeout` and
  `steady_high_base_rtt_with_full_window_recovers_after_ack_timeout` verify
  clean recovery to Tier 0 after an ACK timeout across steady moderate and
  high-BDP links;
  `ack_timeout_steps_down_immediately_and_clamps_within_protocol_bounds`
  verifies immediate timeout backoff and even dimension clamping.

### One foreground desktop share (SYNC-207)

Run `cargo nextest run -p horizon-ui -- sync_desktop_share` and the
[native desktop procedure](../testing/procedures/native-desktop.md).
A paired device must see one read-only Device in the same workspace after
a change of focus. The local board must have no new panel. An existing
panel with the same ID must prevent the share. A restart must remove the
option and preserve the other arguments.

The Linux test `sync_desktop_share_from_foreground_sway` needs a disposable
Sway session. It uses a private home and a loopback hub. A device with
**Full access** must receive a 640 × 360 JPEG from a 1920 × 1080 output.
The mirror must refuse **Interact**. After a stop, the saved board must
contain only the original command panel.

### Home health telemetry, Device Sync UI and `horizon home status` (`SYNC-208`, `SYNC-209`)

Run `cargo nextest run -p horizon-sync-protocol --test home_health_v2`,
`cargo nextest run -p horizon-hub --test home_health_relay`,
`cargo nextest run -p horizon-core --lib home_health node_health`, and
`cargo nextest run -p horizon-ui home_health home_cli`, and follow
[the home health procedure](../testing/procedures/sync-home-health.md)
(`HHEALTH-01` through `HHEALTH-04`).

- Normal cases:
  `home_health_roundtrips_across_ping_pong_node_publish_and_board_summary`
  checks additive wire roundtrip across `Ping`, `Pong`, `NodePublish`, and
  `BoardSummary`.
  `hub_relays_home_health_in_ram_only_blocks_away_spoofing_and_clears_on_disconnect`
  checks initial `BoardSummary` and `Pong` delivery to `Full` and
  `ViewAndApprove` away devices with zero SQLite health writes.
  `evaluate_home_health_healthy_baseline`,
  `formatting_helpers_produce_clean_deterministic_strings`,
  `real_home_health_sampler_reports_live_host_memory_disk_and_cores`, and
  `end_to_end_home_service_publishes_and_subscriber_receives_and_clears_live_health`
  check live host reads, threshold rules, format helpers, and end-to-end
  `SyncHomeService` to `SyncSubscriber` delivery.
  `home_health_card_renders_all_rows_without_clipping_in_dark_and_light_themes`,
  `healthy_home_health_stays_calm_on_home_and_away_chips`,
  `strained_home_health_surfaces_warning_and_yields_to_restart_or_missed_ping`,
  `home_popover_shows_home_health_omits_when_absent_and_pins_stop_footer_on_short_windows`,
  `away_and_advanced_popovers_display_live_home_health_and_omit_when_older_or_offline`,
  `sync_health_wakes_allocates_only_on_closed_and_open_transitions`,
  `home_status_formats_health_and_omits_optional_fields_when_absent`, and
  `home_status_read_only_ipc_reports_health_and_preserves_active_pairing_code`
  check dark and light contrast, 364 pt card fit, short-window Home footer
  pinning, calm versus strained toolbar chips, popover wake toggling, and
  read-only `horizon home status` CLI output.
- Boundary and failure cases:
  `sanitize_home_health_clamps_bounds_future_timestamps_and_drops_empty_snapshots`,
  `pong_node_health_drops_invalid_ids_deduplicates_and_caps_at_max_sync_nodes`,
  and `additive_health_fields_are_backward_and_forward_compatible_with_legacy_peers`
  check metric and timestamp bounds, empty-snapshot and offline-node clearing,
  32-node `Pong` caps, and legacy peer compatibility.
  `sync_longest_welcome_stays_within_the_capability_limit` checks that
  `MAX_CAPABILITIES` headroom stays unchanged.
  `evaluate_home_health_cpu_thresholds_and_load_average_rules`,
  `evaluate_home_health_memory_thresholds_and_precedence`,
  `evaluate_home_health_disk_thresholds_and_precedence`,
  `cgroup_memory_and_float_clamping_handle_edge_values`,
  `unchanged_catalog_republish_after_reconnect_broadcasts_initial_node_health`,
  `pong_ignores_unknown_nodes_and_never_exceeds_max_sync_nodes`,
  `level_wake_ignores_steady_healthy_ticks_and_fires_on_transitions_while_sqlite_strips_health`,
  and `status_response_round_trips_optional_health_and_preserves_legacy_compatibility`
  check overload precedence, spoof refusal, reconnect initial broadcast,
  subscriber node-count bounds, disconnect clearing, SQLite cache clearing, zero
  idle wakeups on steady `Healthy` heartbeats, graceful UI omission when `health`
  is `None`, legacy `ctl.sock` status compatibility, and active pairing-code
  preservation across `horizon home status`.

### Direct desktop on the away desktop (SYNC-217)

Run the [direct viewer procedure](../testing/procedures/direct-desktop-viewer.md).
A visible test Device gets a direct image. The ordinary Device in the
same test keeps its watch on the hub. With **Full access**, only the
mirror with **Interact** on accepts input. A late picture after a
disconnect cannot replace the empty view. A new grant starts with
control off.

Run `cargo nextest run --locked -p horizon-core -- sync_direct_desktop`.
The loopback tests use a new certificate for each connection. A wrong
fingerprint must stop the connection before the viewer sends its proof.
For a matching fingerprint, the viewer must show the test picture and
send button presses and releases in order, even during fast motion.

A visible panel must send no request before **Open here**. A hidden
panel must not open again by itself. Refer to
`sync_direct_desktop_visible_panel_opens_only_after_a_request` and
`synced_direct_desktop_offers_open_here_before_it_takes_the_viewer_slot`.
A refusal must end the choice, and a lost Home connection must keep it.
Refer to `sync_direct_desktop_view_ends_on_a_refusal_and_survives_only_a_lost_home`.

### Device relay wakeups, shared framebuffer dims, JPEG pacing, and VNC input translation

Run `cargo nextest run -p horizon-hub -p horizon-core -p horizon-ui -- sync`,
`cargo nextest run -p horizon-hub`,
`cargo nextest run -p horizon-core -- device`, and
`cargo nextest run -p horizon-ui -- device`.

- Normal cases:
  `device_and_browser_frame_ingest_wakes_watching_subscribers_when_ready`,
  `has_outbound_pending_is_true_immediately_after_device_and_browser_frame_acks`,
  and `media_lanes_drain_without_starvation_alongside_active_input_control_traffic`
  verify ready-watcher wakeups on frame ingest, immediate pending delivery after
  `DeviceFrameAck` and `BrowserFrameAck`, and non-starvation of device and
  browser frames alongside active `InputAck`, `InputStatus`, and `Pong` traffic.
  `session_bridge_shares_cached_dims_updates_on_frame_read_and_clears_on_detach`
  and `cached_dims_survive_catalog_sync_handle_rebuilds_for_non_1080p_inputs`
  verify that `DeviceSessionBridge` preserves non-1080p framebuffer dimensions
  across `SyncDeviceHandle` catalog rebuilds for accurate pointer and scroll
  mapping. `exporter_jpeg_paces_next_frame_due_in_and_stays_quiet_on_static_screen`
  verifies JPEG device pacing via `next_frame_due_in` without busy-spinning on
  static frames. `bridge_hooks_reuses_cached_arc_on_unchanged_frame_and_updates_cached_dims`,
  `scroll_preserves_held_pointer_buttons_and_releases_when_cleared`, and
  `text_command_translates_newlines_tabs_backspaces_and_unicode_in_order` verify
  zero-copy unchanged-frame reuse, held button preservation during scroll
  notches, and `\r`/`\n`/`\r\n`/`\t`/`\x08` keysym translation in sequence with
  printable UTF-8 text.
- Failure and boundary cases: paused, unwatched, or window-full subscribers do
  not receive spurious wakeups; zero dimensions do not overwrite known cached
  dimensions and detaching a live session clears stale dimensions; unwatching a
  JPEG device panel clears `next_frame_due_in` to `None`; unsupported control
  characters in `DeviceInputCommand::Text` are skipped while `\r\n` collapses to
  a single Return keysym.

### Allowed desktops of a home (`SYNC-243`)

Run `cargo nextest run -p horizon-sync-protocol --test desktop_targets_v2`,
`cargo nextest run -p horizon-hub --test home_health_relay`,
`cargo nextest run -p horizon-core -- allowed` and
`cargo nextest run -p horizon-ui -- sync_open_desktop sync_desktop_list`. Follow
[the desktop list procedure](../testing/procedures/sync-desktop-list.md).

- Normal case: `hub_relays_a_changed_desktop_list_from_ram_and_drops_it_with_the_home`
  sends a list and a changed list to an away device.
  `sync_open_desktop_opens_an_allowed_computer_once_and_keeps_the_focus` gets
  one panel for two equal requests.
- Failure and boundary cases: an invalid ID, a second equal ID, a list that is
  too long, a target that is not in the list, a live session and an offline
  home.

### The end of a conversation comes first (`SYNC-244`)

Run `cargo nextest run -p horizon-core --lib -- sync_tail_`,
`cargo nextest run -p horizon-hub --test conversation_relay -- sync_tail_` and
`cargo nextest run -p horizon-sync-protocol --test conversation_v1 -- sync_subscribe_with_a_tail`. Then
follow [`CONVO-SYNC-11`](../testing/procedures/sync-conversation.md).

- Normal case: `sync_tail_first_visit_gets_the_newest_blocks_and_the_same_end` gets 4 KiB of a
  document of 100 KiB, with the same end as the complete document.
- Changes: `sync_tail_follows_each_change_like_the_end_of_the_complete_document` changes texts and
  tool runs at random, in parts and without parts. After each message, the device has the blocks
  of a device with the complete document from the start on.
- Older blocks: `sync_tail_pages_give_all_older_blocks_one_time` has a real terminal. It loads each
  page up to the start of the session, and each row is there one time.
  `sync_tail_page_has_a_long_run_as_one_block` loads a run that is in pieces.
  `sync_tail_of_each_size_has_all_or_nothing_of_a_run_with_a_picture` does this for each size, with a
  picture between two pieces.
- Return: `sync_tail_continues_from_its_cursor_and_first_line` gets one small change.
  `sync_tail_starts_at_a_new_line_after_a_return_without_a_base_and_keeps_it_after_a_lost_message`
  and `sync_tail_gets_a_new_document_when_no_block_is_left_or_the_epoch_ends` examine each start.
- Boundary cases: `sync_tail_that_fits_is_the_complete_document`,
  `sync_tail_has_at_least_one_block_and_never_a_part_of_a_run` and
  `sync_tail_refuses_a_page_that_has_blocks_of_the_tail`.
- Access: `sync_tail_opens_a_left_out_picture_only_after_its_page` refuses a picture before its page
  and opens it after the page.
- Hub: `sync_tail_request_reaches_the_home_and_a_returned_home_without_a_cursor`.

### OpenH264 quality, encode budget idle expiration, and away mirror ergonomics

Run `cargo nextest run -p horizon-core -- device_video`,
`cargo nextest run -p horizon-core -- device`,
`cargo nextest run -p horizon-ui -- device`, and
`cargo nextest run -p horizon-ui -- app::sync`.

- Normal cases: `qp_bounds_stay_within_h264_range_and_avoid_extremes` verifies
  OpenH264 quantizer bounds (`18..=38`);
  `oversized_retry_ladder_steps_bitrate_smoothly_before_halving_dimensions` and
  `degraded_stream_recovers_after_recovery_duration_or_frame_count` verify the
  graduated oversized-frame ladder and `15`-frame / `2` s recovery back to
  target dimensions and bitrate;
  `cached_verification_hits_on_unchanged_file_and_invalidates_on_change_or_symlink`
  verifies cached SHA-256 verification and resident API pinning on unchanged
  binaries; `idle_panel_stops_reserving_budget_after_activity_window_and_recovers_when_resumed`,
  `jpeg_device_panel_is_excluded_from_h264_encode_budget`, and
  `static_h264_device_panel_stops_throttling_active_panel_after_idle_window`
  verify JPEG exclusion and `2` s idle reservation expiration in
  `EncodeBudgetController`;
  `mirror_pointer_coalesces_moves_per_frame_and_dedups_sub_half_pixel_jitter`,
  `mirror_finish_frame_releases_held_keys_and_buttons_when_hidden`,
  `quantized_watch_size_scales_by_pixels_per_point_and_clamps_to_bounds`,
  `fullscreen_render_updates_panel_screen_rects_and_hidpi_device_watch_resolution`,
  and `escape_does_not_exit_fullscreen_when_device_panel_captures_keyboard`
  verify per-frame pointer move coalescing (`0.5` px dedup), input release on
  hide, HiDPI fullscreen watch scaling, and fullscreen `Escape` keyboard
  capture.
- Failure and boundary cases: modified library bytes, changed metadata, or a
  symlink invalidate the verification cache and delete mismatched files;
  recording encode cost against an unregistered JPEG panel is ignored; frames
  smaller than `0.5` logical pixels from the last sent pointer position are
  deduplicated while clicks still flush the latest cursor position; uncaptured
  fullscreen `Escape` and explicit fullscreen toggle shortcuts still exit
  fullscreen.

### Away-device local network discovery skill

Run `python3 -B scripts/check-horizon-mcp-skills.py` and follow
[NETSHARE-09](../testing/procedures/network-share.md#69-netshare-09--agent-discovery-of-the-shared-network-manual).
The `horizon-sync` skill tells an agent to run `horizon home network` before it
probes a local network, to ask the person to enable sharing when the share is
inactive, and to probe TCP ports through the printed SOCKS5 proxy in batches of
at most 16 streams. NETSHARE-09 checks both the inactive-share request and the
active-share TCP probing rule, and NETSHARE-09 step 3 checks that both bundled
copies keep the same files, references, and embedded assets.

### Mandatory verification for changes

Select the required verification rows from the files that a pull request
changes. Every row that matches must pass on the candidate head before merge.

| Changed area | Required automated checks | Required live or visual checks |
|---|---|---|
| Any Device Sync code or config | `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- sync`, blocking + strict Clippy, `./scripts/check-maintainability.sh` | Confirm that each requirement with the status `Pass` in [the sync contract](sync-contract.md) stays `Pass` and update the status commit when requirements change. |
| Browser handoff, browser metadata or the return action | Run the `sync_handoff`, `sync_browser_handoff`, `mirrored_browser_panel_recovers_picture_and_input_after_home_restart_and_reports_offline_during_outage`, `unwatched_handoff_cancellation_clears_published_handoff_and_keeps_panel_session_alive`, `sync_mirror_offline_notice_shows_and_disables_remote_actions_until_home_reconnects` and `browser_v2` tests. Check a replacement with the same reason, a stale click, a failed acknowledgement, unwatched `cancel: true`, home restart recovery and both roles. | Run [VIEW-11](../testing/procedures/sync-mirror-browser-view.md#view-11) on local and mirrored panels. Include a headless home, a home restart while watched, an active call, a stopped waiter and unwatched `cancel: true`. |
| Sync UI (`crates/horizon-ui/src/app/sync/ui/**`, `away_ctrl.rs`, `home_ctrl.rs`) | `cargo nextest run -p horizon-ui -- sync` (including `home_screens`, `away_screens`, `control_states`, `popover_route`) | Isolated desktop smoke and PR GIF from [device-sync-setup](../testing/procedures/device-sync-setup.md), [sync-home-screens](../testing/procedures/sync-home-screens.md), [sync-away-screens](../testing/procedures/sync-away-screens.md), or [sync-control-states](../testing/procedures/sync-control-states.md), covering default `guided_setup = true`, `H1`/`H2`/`H3`, `A1`/`A2`/`A3`, `A4` states, and **Dismissed Mirrors** reopen. |
| Terminal export or mirror (`ansi_export.rs`, `mirror.rs`, `reconcile.rs`) | `cargo nextest run -p horizon-sync-protocol -p horizon-core -p horizon-ui -- sync` (`RIG-01`–`RIG-18`) | Check OSC 8 links, SGR attributes, 16/256/24-bit RGB colors, Unicode, box drawing, full-screen programs, scrollback and **Fit to this device**. See [the sync contract procedure](../testing/procedures/sync-contract.md). |
| Tailnet discovery, pairing, listener binding, or transport (`discover*`, `home*`, `subscriber.rs`, `publisher.rs`, `crates/horizon-hub/**`) | `cargo nextest run --locked -p horizon-core --test sync -E 'test(discovery::) \| test(home_service::) \| test(subscriber_e2e::)'` and `cargo test --locked -p horizon-hub` | Cross-machine Tailscale smoke on Linux and macOS per [device-sync-setup](../testing/procedures/device-sync-setup.md) and [sync-home-discovery](../testing/procedures/sync-home-discovery.md): verify loopback + tailnet-only listeners (`SYNC-52`), real `tailscale status --json` discovery, code pairing, live mirrored terminal color/input, immediate **Revoke**, and separate-hub continuity (`SYNC-53`). |
| Headless loop or `horizon home` CLI/services (`headless*`, `home_cli/**`) | `cargo nextest run -p horizon-ui -- headless` and `cargo test --locked -p horizon-ui --test home_cli --test home_isolation` | Live Linux `systemd --user` and macOS `LaunchAgent` start, SSH-disconnect survival, restart token persistence, `code`, `devices`, `revoke`, and clean `stop` unit removal per [headless-home-loop](../testing/procedures/headless-home-loop.md) and [device-sync-setup](../testing/procedures/device-sync-setup.md). |
| Bundled `horizon-sync` / `horizon-machines` skills (`assets/plugins/*/skills/horizon-sync/**`, `plugin_install/**`) | `python3 -B scripts/check-horizon-mcp-skills.py` and `cargo test --locked -p horizon-ui --bin horizon plugin_install::` | Keep both `claude-code` and `codex` bundles byte-identical, keep `build.rs` and `plugin_install` embeddings aligned, and follow [horizon-mcp-skills](../testing/procedures/horizon-mcp-skills.md). |

Keep private host names, tailnet names, IP addresses, credentials, and local
paths out of public issues, pull requests, screenshots, and GIFs.
