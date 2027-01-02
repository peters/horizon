---
applyTo: "crates/horizon-hub/**,crates/horizon-core/src/sync/home.rs,crates/horizon-core/src/sync/home/**,crates/horizon-ui/src/home_cli/**,crates/horizon-ui/src/recovery_cli.rs,deploy/horizon-hub/**"
---

# Trust boundary of the sync hub

The `horizon-hub` crate runs the multi-node binary WebSocket server and the
private SQLite store for Horizon Sync v2, and `deploy/horizon-hub` ships its
production service, TLS proxy, and provisioning bundle. The files live in
`crates/horizon-hub/src/lib.rs`, `crates/horizon-hub/src/main.rs`,
`crates/horizon-hub/src/auth.rs`, `crates/horizon-hub/src/auth/upgrade.rs`,
`crates/horizon-hub/src/browser.rs`, `crates/horizon-hub/src/device.rs`, `crates/horizon-hub/src/frame_relay.rs`, `crates/horizon-hub/src/network_share/mod.rs`,
`crates/horizon-hub/src/network_share/stream.rs`, `crates/horizon-hub/src/node_health.rs`, `crates/horizon-hub/src/panel_file.rs`,
`crates/horizon-hub/src/probe.rs`,
`crates/horizon-hub/src/repo_clone/mod.rs`,
`crates/horizon-hub/src/repo_clone/outbound.rs`,
`crates/horizon-hub/src/repo_clone/pull_requests.rs`,
`crates/horizon-hub/src/store.rs`, `crates/horizon-hub/src/queue.rs`,
`crates/horizon-hub/src/self_revoke.rs`, `crates/horizon-hub/src/paired_devices.rs`,
`crates/horizon-hub/src/server.rs`, `crates/horizon-hub/src/session.rs`,
`crates/horizon-hub/src/session/connection.rs`,
`crates/horizon-hub/src/session/input_status.rs`,
`crates/horizon-hub/src/session/replace.rs`,
`crates/horizon-hub/src/session/writer.rs`,
`deploy/horizon-hub/horizon-hub.service`,
`deploy/horizon-hub/Caddyfile`, `deploy/horizon-hub/install-hub.sh`, and
`deploy/horizon-hub/provision-hetzner.sh`. In `crates/horizon-core/src/sync/home.rs`,
`crates/horizon-core/src/sync/home/network_proxy.rs`, and
`crates/horizon-core/src/sync/home/tailnet.rs`, `SyncHomeService` embeds this
hub, the loopback SOCKS5 network-share proxy, and a local publisher inside
Horizon. The module boundary notes are in
`docs/architecture/maintainability.md`.

## Untrusted: HTTP upgrade requests, tokens, pairing codes, and peer sockets

Every TCP socket, HTTP upgrade header, bearer token candidate, pairing code
candidate, and WebSocket frame from a network peer is untrusted input.

- **Unauthenticated `GET /sync/probe` checks return bounded home identity with zero auth penalty.**
  `try_serve_probe` peeks at initial TCP bytes within `hello_timeout` before
  `UpgradeCallback` runs. Non-probe requests keep all bytes in the socket buffer
  for `tungstenite::accept_hdr_with_config`. A `GET /sync/probe` request reads at
  most `4_096` header bytes, never touches `AuthRateLimiter` or `pairing_codes`,
  and closes the socket after HTTP `200`. The JSON body sends only
  `horizon_sync_probe` (`1`), `protocol_version` (`2`), cleaned `home_name`
  (`MAX_LABEL_CHARS`), and a valid online `node_id` (or empty). It never sends
  `store_id`, `device_id`, workspace names, panel titles, tokens, or pairing
  codes.
- **Pre-upgrade checks gate every WebSocket session.** `UpgradeCallback` runs
  before the HTTP `101` upgrade completes. It refuses missing or ambiguous
  authentication headers with HTTP `401`, and answers non-auth store or I/O
  errors during upgrade verification with HTTP `503` so paired clients retry
  with backoff instead of treating transient store errors as revocation. On each accepted HTTP `101` upgrade,
  it sets `X-Horizon-Device-Role` (`DEVICE_ROLE_HEADER`) to `full` or
  `view_and_approve` from the device record. If the device record holds
  `DeviceRole::Unspecified`, `UpgradeCallback` refuses the upgrade with HTTP
  `401`. Valid bearer tokens and active pairing
  codes always verify first; `AuthRateLimiter` tracks failed upgrade attempts per
  peer IP (`MAX_TRACKED_AUTH_IPS` = `256`) and answers failures above
  `MAX_AUTH_FAILURES_PER_WINDOW` (`20`) in each `AUTH_RATE_WINDOW_MS`
  (`10_000` ms) window with HTTP `429`. `start_hub` binds each unique address
  in `HubConfig::bind_addrs` (or `HubConfig::bind` when `bind_addrs` is empty)
  in non-blocking mode and shares `MAX_CONCURRENT_SESSIONS` (`64`) across all
  listeners, while `ws_transport_config` refuses unmasked client frames and
  frames above `MAX_FRAME_BYTES + 4_096`.
- **SQLite stores only SHA-256 digests, never plaintext tokens or codes.**
  `HubStore::issue_device` and `HubStore::create_pairing_code` store only the
  32-byte `sha256_digest` in `devices.token_sha256` and
  `pairing_codes.code_sha256`. `HubStore::create_pairing_code` reads 5 random
  bytes from the OS CSPRNG, formats the `XXXX-XXXX` short code, and hashes only
  the normalized 8-character code. `HubStore::authenticate_bearer` and
  `HubStore::redeem_pairing_code_with_node` compare digests in constant time
  with `digest_matches`. `HubStore::redeem_pairing_code_with_node` normalizes
  the input with `normalize_pairing_code` so lowercase and hyphenless short
  codes match the stored digest. `HubStore::open` adds
  `failed_attempts INTEGER NOT NULL DEFAULT 0` to `pairing_codes` when a legacy
  store does not have that column. Each failed pairing upgrade or redemption
  increments `failed_attempts` on active unredeemed codes and expires any code
  at `MAX_PAIRING_CODE_FAILED_ATTEMPTS` (`20`). Active devices cap at
  `MAX_REGISTERED_DEVICES` (`128`),
  and active pairing codes cap at `MAX_ACTIVE_PAIRING_CODES` (`32`) with TTL
  bounds `DEFAULT_PAIRING_TTL_MS` (`600_000` ms) and `MAX_PAIRING_TTL_MS`
  (`3_600_000` ms). Each pairing code is single-use. `HubStore::issue_device`
  refuses a `device_id` that `devices` holds, and a pairing code replaces the
  token of a held `device_id` only as the next rule states. During pairing
  redemption, `verify_request` accepts
  an optional `X-Horizon-Node-Id` header (`NODE_ID_HEADER`) and validates it
  with `validate_sync_id`. If the pairing code has `DeviceRole::Full` and an
  empty `node_id`, redemption binds `devices.node_id` to `X-Horizon-Node-Id`
  only if no other active device in `devices` and no other owner in `nodes` owns
  that `node_id`. If the pairing code already specifies a non-empty `node_id`,
  redemption enforces it and rejects any mismatched `X-Horizon-Node-Id`.
  `DeviceRole::ViewAndApprove` pairing codes reject any non-empty
  `X-Horizon-Node-Id`. A failed `X-Horizon-Node-Id` check rolls back device
  insertion, keeps the code unredeemed below 20 attempts, and records one failed
  attempt. Outbound token headers set `set_sensitive(true)`, and
  `recordable_log_target` filters `tungstenite` log targets. When
  `cancel_existing_active` is `true`, `HubHandle::create_pairing_code` sets
  `expires_at_ms = now_ms` on unredeemed codes in the same transaction.
  `HubStore::open` adds `last_seen_ms` to `devices` on older stores,
  `session.rs` updates it on connect, heartbeat, and disconnect, and
  `HubHandle::devices` reports active `HubDeviceStatus` rows.
- **Recovery replaces one active away pairing under the hub lock.**
  Treat all recovery headers, keys, references, times and device handles as
  untrusted. A single bearer and one bounded `X-Horizon-Recovery` on
  `/sync` are necessary. Refuse mixed credentials, publisher grants and
  the internal home publisher. An active away bearer can pin one computer
  key for itself. Verify a fresh Ed25519 setup signature and refuse a
  different key. The same bearer can check its receipt without a change.
  Revoke and ordinary pairing end the pin for that credential.
  A replacement needs the pinned key's signature for the exact group
  and a fresh bearer whose digest is in that group for this active
  handle. Each handle is a public identifier of one credential generation.
  Other group entries contain only digests. The hub checks the time,
  count, unique entries and the local entry, and can authorize only its
  own pairing. A successful transaction retires the old identity, creates
  a fresh away identity with the original role, and moves the pin to the
  new handle. Run the normal revoke hooks before releasing the lock.
  A check or retry never authorizes a retired credential. The hub sends
  no bearer in a recovery response. Apply the existing upgrade failure
  limit. See [the wire format](../../testing/procedures/trusted-recovery.md).
- **A valid pairing code pairs a held away device again and ends its earlier token.**
  When `HubStore::redeem_pairing_code_with_node` gets a `device_id` that
  `devices` holds, active or revoked, `replace_device_credential_tx` updates
  that row in the transaction that uses the code. The row gets a new
  `token_sha256`, the role of the code, the cleaned name, a new
  `created_at_ms`, and `revoked_at_ms = NULL`. The row keeps its `device_id`
  and its `input_queue` rows, so the input sequence of the device continues.
  A revoked row that becomes active counts toward `MAX_REGISTERED_DEVICES`.
  A pairing code never moves the right to publish a node: the redemption
  refuses a held row with a non-empty `node_id`, and a redemption that grants
  a node for a held `device_id`. Thus a pairing code cannot replace
  `HOME_LOCAL_DEVICE_ID` or another publisher. Such a refusal, and a wrong,
  expired, used, or cancelled code, change no device row, record one failed
  attempt, and get the same HTTP `401` reply as a wrong code with an unknown
  `device_id`.
  After a redemption, `UpgradeCallback` calls `disconnect_device_sessions`
  while it holds the hub lock, which closes each open session of that
  `device_id`. A session keeps the token digest of its upgrade
  (`AuthenticatedDevice::token_sha256`). `register_session` and each inbound
  frame compare that digest with the store through
  `HubStore::holds_credential`. A connection that completed its upgrade with
  the earlier token, or before a revoke, and sent no `Hello` gets no session.
  The hub writes one `tracing` line at the `info` level with the `device_id`,
  the role and `was_revoked` for each such pairing, and never the token or
  the code.
- **Revocation disconnects only the revoked device.** `HubStore::revoke_device`
  and `HubHandle::revoke_device` set `revoked_at_ms`, mark owned nodes offline,
  disconnect live sockets of that `device_id` (both publisher and subscriber
  sessions when present), and keep sibling devices open. Every inbound frame
  rechecks `HubStore::holds_credential` for the token of its session.
- **Self-revoke affects only the authenticated away device and never a publisher.**
  `DeviceSelfRevoke` (field `70`) is untrusted input from a paired device and
  carries no `device_id`. `register_session` advertises
  `CAPABILITY_DEVICE_SELF_REVOKE_V1` (`"device-self-revoke-v1"`) in
  `Welcome.capabilities`. `handle_device_self_revoke` in
  `crates/horizon-hub/src/self_revoke.rs` reads `device_id`, `has_node_grant`,
  and `node_id` only from the authenticated `SessionSlot`. It allows both
  `DeviceRole::Full` and `DeviceRole::ViewAndApprove` away devices, and refuses
  any node publisher session, any device with a node publish grant, or
  `HOME_LOCAL_DEVICE_ID` (shared with `SyncHomeService::revoke` through
  `is_internal_home_publisher`) with fatal `policy_violation` and zero store
  changes. On acceptance, it calls `revoke_device_locked` (the same path as
  `HubHandle::revoke_device`), sends `DeviceSelfRevokeResult` (field `71`), and
  closes every session of that `device_id`. A second request or a request after
  a home revoke closes cleanly with no side effect.
- **Only a Full access away device lists or removes other away devices.**
  `PairedDevicesRequest` (field `127`) is untrusted input. `dispatch` in
  `crates/horizon-hub/src/paired_devices.rs` reads the caller only from the
  authenticated `SessionSlot`. It ends the session when the role is not
  `DeviceRole::Full`, the session has a node, the device has a node publish
  grant, the session did not negotiate `paired-devices-v1`, or the request ID is
  not higher than the last one. The list leaves out each device with a node
  grant and `HOME_LOCAL_DEVICE_ID`, and it holds no token, digest or address. A
  removal needs a listed device ID and the pairing time from the list, checked
  under the hub lock that also covers `revoke_device_locked`. The caller cannot
  name itself. A session gets 8 answers in one second, then `BUSY` without a
  list.
- **A peer that does not read cannot hold a session or fill the memory.** The
  peer decides when it reads, so each write of a session can wait
  ([decision 26](../../architecture/device-sync.md#26-back-pressure-in-a-session-of-the-hub-sync-179)).
  When the socket accepts no byte for `write_stall_timeout` (10 minutes) while
  bytes wait, the session ends, also when the peer continues to send. A peer from
  which no byte arrives ends after `silence_timeout`. The bytes of an incomplete
  frame count, so an authenticated peer that sends one byte in each 25 seconds
  keeps its session. This is not new, because a `Ping` has the same effect. The
  size limit of a WebSocket frame (`MAX_FRAME_BYTES` and 4 KiB) also applies to a
  frame that is not complete. `SessionWriter` holds one
  collected step, and the WebSocket buffer holds at most 2 MiB, with the answers
  to the WebSocket pings of the peer. The queues of the `SessionSlot` keep their
  limits. A session that ends after a revoke, a stop or a refused frame drops the
  frames that did not start, and it closes within 250 ms. This does not remove
  the bytes that the operating system accepted before the revoke: they can still
  arrive. A paired peer that sends and does not read keeps one of the
  `MAX_CONCURRENT_SESSIONS` places for 10 minutes. This is not more than an active
  peer can keep, and a revoke ends it immediately.
- **The run of a client is a claim, and it ends only sessions of its own device (`SYNC-187`).**
  `end_older_sessions` compares `Hello.client_instance` and
  `Hello.connect_number` only with sessions of the same authenticated
  `device_id`. A device that sends the instance of another device changes
  nothing there. A device can end its own older sessions with the fields. This is
  no new power: it holds the bearer token of these sessions, and it can revoke
  itself. A `Hello` with a number that is not higher gets no `Welcome` and leaves
  the registered session alone. The check runs after `holds_credential`, so a
  revoked device cannot end a session. `ClientRun` has no `Debug`, and the hub
  does not write the instance into a log, a reply or its store.

- **No peer can stop the other traffic of a session.** A step that holds 64 KiB
  takes no more bulk frames
  ([decision 28](../../architecture/device-sync.md#28-urgent-messages-before-bulk-data-sync-181)).
  A home that publishes much bulk data cannot hold back an answer of the hub for
  longer than one step, and the bulk lanes take turns. Urgent messages that fill
  each step leave one bulk frame in each second step. The size limits for a
  received frame stay, so a frame of a peer can still be as large as before.

## Direct desktop signalling

The [connection grant](../../architecture/device-sync.md#direct-desktop-connection-grant-sync-215)
uses envelope fields 125 and 126. Require the negotiated capability
on both connections. Derive the viewer role from the authenticated
session. Never trust a request to give itself control. The publisher
must own the live node and must publish a connected Device.
Require a unique grant ID for each attempt. Match both connection IDs,
the node, the panel and the grant ID before delivery.

A request can end only a grant of its own connection. Permit at most
eight grants per panel. Tell the names of the connected viewers only to
a peer that can open the same panel and negotiated the capability.
Never use a name from a viewer or a publisher. Take it from the pairing.

Keep the grant, endpoint and digests out of logs, the board and SQLite.
Rate limit attempts per device. Discard queued grants and renewals
on cancellation, timeout, role loss, disconnect or replacement.
Check again before a blocked writer starts the next frame.
A write that started can finish. Each peer must stop on timeout.
Reject direct input before the hub writes an input row.
Do not pass media through the hub or the network share.

## Retired desktop relay (SYNC-218)

Reserve `desktop-stream-<uuid>` and `desktop-direct-<uuid>` for Devices.
Require a canonical lower-case UUID. A retired panel stays offline
even if an older publisher claims a live control grant. Only a direct
panel can get a grant. Filter both ID formats from Device and browser
watches. Keep other valid targets. Reject demand, pictures, frame
acknowledgments and `ClientInput` for either ID. Refuse an unexpired
action in the old queue before dispatch. Keep ordinary input intact.
See [DESK-08](../../testing/procedures/native-desktop.md).

## Untrusted: multi-node publications, terminal logs, inputs, database paths, and deployment CLI inputs

- **Each node owns only its granted `node_id`.** `Hello` must match the exact
  `device_id` and `role` of the authenticated device record. `SessionSlot` keeps
  the boundary-validated `client_software` and `client_version` from `Hello`
  (`"unknown"` when omitted, `"invalid"` when invalid, `SYNC-149`) for diagnostic
  logs only: the hub logs them on session connect, on session end (with a fixed
  `reason` word and `duration_ms`, `SYNC-248`) and on refused or failed panel
  file, upload, discard, folder list, and repository clone requests without
  logging private paths, and never uses them for access control, capability
  negotiation, or protocol branching. A
  `DeviceRole::Full` device with a non-empty `dev.node_id` may open both a
  publisher session (`hello.node_id == dev.node_id`) and a subscriber session
  (`hello.node_id.is_empty()`) with the same `device_id` and bearer token; any
  other `hello.node_id` fails with fatal `identity_mismatch`. `register_session`
  advertises `CAPABILITY_NODE_PUBLISH_GRANT_V1` (`"node_publish_grant_v1"`) in
  `Welcome.capabilities` only when `dev.role == DeviceRole::Full` and
  `dev.node_id` is non-empty. Subscriber
  sessions (`slot.node_id == None`) cannot publish nodes, logs, screens, browser
  frames, or node input statuses. The hub sends stored input results to subscriber
  connections for the device that owns the input. A node that submits an input can also receive its immediate reply.
  `start_hub` calls `HubStore::reset_presence` once at server startup so opening
  `HubStore::open` from CLI commands keeps live node presence unchanged.
  `register_node_online` binds `nodes.owner_device_id` on first registration,
  refuses conflicting devices, and caps total nodes at `MAX_SYNC_NODES` (`32`).
  `NodePublish`, `LineLogBatch`, `ScreenSnapshot`, `BrowserFrame`, `DeviceFrame`,
  and node `InputStatus` frames must match the session's owned `node_id`. `HubStore::open`
  adds `sort_order INTEGER NOT NULL DEFAULT 0` to `workspaces` and `panels` if a
  legacy store does not have that column. `apply_node_publish` saves each
  `sort_order`, replaces `workspaces`, `panels`, and `machines` rows only for
  that `node_id`, enforces global `MAX_SYNC_MACHINES` (`32`), and prunes panel
  rows and cached browser frames only for that `node_id`. `board_summary` sorts
  workspaces by `(node_id, sort_order, workspace_id)` and panels by
  `(node_id, workspace_id, sort_order, panel_id)`, updating `history_lines` from
  `panel_logs` (`tail_line_no - base_line_no`) within `scrollback_limit` or
  `MAX_SYNC_SCROLLBACK_LINES` (`24_000`), and returns only stored non-secret
  `MachineSummary` records (storing and relaying fields `10` `started_at_ms`
  and `11` `last_agent_activity_ms` after protocol sanitization as home-side
  display hints without computing billing). The hub also relays
  `PanelSummary.last_activity_at_ms` (field `35`) after protocol sanitization
  as a home-side display and sort hint, and relays
  `PanelSummary.agent_update_wait` (field `36`, `SYNC-150`) after protocol
  sanitization as a home-side display hint. It relays
  `PanelSummary.agent_context_tokens` (field `37`) and
  `agent_cache_expires_at_ms` (field `38`, `SYNC-151`) in the same way, and
  `agent_turn` (field `42`, `SYNC-253`).
- **The allowed desktops and publisher `run_id` stay RAM-only, bound to the active node owner, and clear on disconnect (`SYNC-96`, `SYNC-243`).**
  `HubState::node_desktops` (`crates/horizon-hub/src/node_desktops.rs`) and
  `HubState::node_run_ids` (`crates/horizon-hub/src/node_health.rs`) take values
  only from `NodePublish` of the session that owns the node. The hub writes them
  to no database. `on_node_disconnect` and `take_over_node` remove them before
  any pre-publish `BoardSummary`. `BoardAction.open_desktop`
  uses the same role check and input order as each other board action, so a
  **View & approve** device cannot send it.
- **Home health stays RAM-only, bound to the active node owner, and clears on disconnect (`SYNC-208`).**
  `HubState::node_health` (`crates/horizon-hub/src/node_health.rs`) keeps at
  most `MAX_SYNC_NODES` (`32`) sanitized `HomeHealth` snapshots in RAM. The hub
  writes zero health columns or rows to SQLite. Only the active authenticated
  session of `node_id` updates `node_health` through `NodePublish.health` or
  `Ping.node_health`. When an away subscriber (`owned.is_none()`) sends
  `Ping.node_health`, the hub ignores it, so an away device cannot spoof home
  health. `board_summary_with_health` attaches `NodeSummary.health` only for
  online nodes with an active session and leaves offline nodes at `None`.
  `handle_ping` attaches sorted `Pong.node_health` entries only for away
  subscribers (`Full` and `ViewAndApprove`) and leaves node `Pong` replies
  empty. `on_node_disconnect` removes the entry at once on node disconnect,
  session replacement, or device revocation.
- **Browser and device frames stay RAM-only with bounded LRU storage, demand aggregation, and lower outbound priority.**
  `BrowserFrameCache` and `DeviceFrameCache` (backed by `FrameCache` in
  `crates/horizon-hub/src/frame_relay.rs`) store either the newest latest-slot
  frame (JPEG or WebP) or one bounded H.264 group (the newest key frame and its
  ordered delta frames, capped at `MAX_H264_GROUP_FRAMES` (`120`) frames and
  `MAX_H264_GROUP_BYTES` (`8 MiB`) per panel) per `(node_id, panel_id)` in
  memory under global `32 MiB` LRU caps (`MAX_BROWSER_HUB_FRAME_BYTES` and
  `MAX_DEVICE_HUB_FRAME_BYTES`) and write zero frame bytes to SQLite.
  A new H.264 key frame or a new `stream_id` replaces the panel group. If a
  delta frame would exceed the frame count or byte bound, the hub drops the
  group, marks the panel as needing a key frame, and asks the node by
  increasing `key_frame_epoch` on `BrowserWatchDemand` or `DeviceWatchDemand`
  at most once per second per panel (`KEY_FRAME_REQUEST_INTERVAL`). A held-back
  request is flushed when the interval ends
  (`flush_deferred_browser_key_frame_requests` and
  `flush_deferred_key_frame_requests`), and the panel epoch only rises while the
  owning node connection lives. `BrowserSlotState` and `DeviceSlotState`
  aggregate active `BrowserWatch` and `DeviceWatch` targets into
  `BrowserWatchDemand` and `DeviceWatchDemand` updates (sending
  `active_watchers = 0` when the last watcher stops or disconnects), enforce
  per-subscriber 1-in-flight ACK coalescing with a `3` s stale-in-flight
  recovery timeout for JPEG and WebP, and maintain an ordered per-subscriber
  group cursor with an `8`-frame in-flight window (`H264_IN_FLIGHT_WINDOW`) for
  H.264 that never skips a delta and resets to needing a key frame after the
  `3` s timeout. Each `(subscriber, panel)` entry in `FramePacer` also keeps an
  in-memory `AdaptiveQualityState` (`crates/horizon-hub/src/abr.rs`) driven only
  by hub-local monotonic windowed-minimum RTT baseline, queuing delay, and
  paired in-flight window saturation (never peer clocks or extra wire fields).
  The baseline drops immediately on any lower sample, rises at Tier 0 across a
  completed 30 s non-congested window, and while degraded (`tier > 0`) rises
  only when RTT stays flat and non-oscillating with zero timeouts across a 20 s
  stability window after stepping down; window saturation counts as congestion
  only when queuing delay also rises above baseline. Its four
  discrete tiers only scale that subscriber's requested quality, even
  dimensions, and frame rate downward within existing protocol bounds (never
  above the subscriber's watch target) with hysteresis (`>= 1.5 s` sustained
  queuing bloat or paired window saturation, or `3 s` timeout to step down,
  `>= 6 s` clean delivery relative to baseline to step up) before demand
  aggregation, and are pruned on
  unwatch, disconnect, or node disconnect; one congested watcher therefore
  reduces its own contribution without elevating demand or starving healthy
  watchers. The hub advertises `browser-video-v1` and `device-video-v1` in
  `Welcome.capabilities`. A watcher that did not declare the matching video
  capability, or asked for JPEG or WebP, never receives H.264 frames, and
  mixed-format watchers or an owner without the capability fall back to JPEG
  demand. A subscriber key frame request (`key_frame_epoch`) rewinds only that
  subscriber's cursor when a group is cached and reaches the node only when no
  group is cached. Node disconnect, takeover reconnect, device revocation
  (`disconnect_device_slots`), and panel prune clear groups, key-frame state,
  subscriber `last_key_frame_epoch` tracking (`FramePacer::reset_node`), and
  subscriber cursors, and `BrowserFrame` and
  `DeviceFrame` payloads emit only in the bulk part of a step, after control
  and screen traffic and in turn with the other bulk lanes (`SYNC-181`). `enqueue_client_input`
  clamps `BrowserAction` and `DeviceAction` inputs to `5_000` ms
  (`BROWSER_ACTION_MAX_TTL_MS` / `MAX_DEVICE_ACTION_TTL_MS`) and rejects them
  from `DeviceRole::ViewAndApprove` with `InputOutcome::RoleDenied`.
- **Panel file transfers stay RAM-only, 1-in-flight, role-gated, rate-limited, and timed out.**
  `PanelFileRelayState` (`crates/horizon-hub/src/panel_file/mod.rs`) never reads or
  caches files and writes zero bytes to SQLite (skipping `touch_node_seen` on
  `PanelFileChunk`). `register_session` records each peer's `Hello.capabilities`,
  advertises `CAPABILITY_PANEL_FILE_FETCH_V1` (`"panel-file-fetch-v1"`) in
  `Welcome.capabilities`, and echoes `CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1`
  (`"panel-file-fetch-video-v1"`) and `CAPABILITY_PANEL_FILE_FETCH_TEXT_V1`
  (`"panel-file-fetch-text-v1"`) in `Welcome.capabilities` when the connecting
  peer declared them. `handle_panel_file_request` refuses
  `DeviceRole::ViewAndApprove` devices with `PanelFileOutcome::Refused`,
  enforces at most one active transfer per device and a bounded per-device rate
  window (`DEFAULT_PANEL_FILE_MAX_REQUESTS_PER_WINDOW = 20` per `60 s`, returning
  `PanelFileOutcome::RateLimited`), and returns `PanelFileOutcome::Unavailable`
  without forwarding when the target node is offline or lacks
  `CAPABILITY_PANEL_FILE_FETCH_V1`; it enables video or text in the
  `PanelFileFetchTypes` of the relay only when both the requesting away device
  and the owning home node declared the capability of that type. `handle_panel_file_chunk` enforces node
  ownership, sequential 1-in-flight `PanelFileChunkAck` pacing, cumulative
  bytes up to `MAX_PANEL_FILE_BYTES` (`20 MiB`), and the relay's negotiated
  fetch allowlist (`PanelFileFetchTypes::permits` and
  `PanelFileFetchTypes::detect`: image/PDF always, plus `video/mp4` and
  `video/quicktime`, or `text/plain`, only when that type is negotiated; an
  unnegotiated video or text chunk becomes a terminal
  `PanelFileOutcome::Refused` with an empty `media_type` so older peers never
  receive an unknown MIME type), queuing at most one chunk per
  slot on the lower-priority outbound lane and passing non-`Ok` terminal
  outcomes (including `PanelFileOutcome::Disabled`) through unchanged while
  releasing the active relay slot. `sweep_expired_panel_files` cancels
  stalled transfers after `panel_file_timeout` (`30 s` idle) with
  `PanelFileOutcome::TimedOut`, and revocation or disconnect cancels active
  relays immediately.
- **Scrollback lines, screens, cursors, and inputs stay bounded and sanitized.**
  `flush_staged_terminal_state` stores one SQLite row per scrollback line in
  `scrollback_lines`, cleans each line with `sanitize_ansi_sgr_line`, drops old
  epochs, and evicts lines above `RetentionPolicy`. `panel_screens` keeps only
  the newest `(epoch, screen_rev)` `ScreenSnapshot` per panel, and each
  subscriber keeps at most one coalesced pending `ScreenSnapshot` per visible
  panel, resetting `acked_line_no` on epoch jumps. `SessionSlot` drops cursors
  for panels not in `visible_panels` or `panels`, skips SQLite queries for
  caught-up cursors via `PanelHead`, and caps accumulated cursors per session at
  `MAX_TRACKED_CURSORS` (`MAX_SYNC_TOTAL_PANELS + MAX_SUBSCRIBED_PANELS` =
  `320`), skipping or evicting non-visible cursors above the cap without
  disconnecting valid mirrors.
  `enqueue_client_input` rejects integers above `i64::MAX`, deduplicates
  `(device_id, input_seq)`, allows empty `target_panel_id` only for validated
  `ClientInputPayload::BoardAction`, enforces `authorize_input_for_role`
  (`InputOutcome::RoleDenied` for `DeviceRole::ViewAndApprove` on `RawBytes`,
  `BrowserAction`, `DeviceAction`, and `BoardAction`), caps pending inputs at
  `MAX_PENDING_INPUTS_PER_DEVICE` (`64`), and clamps TTL to
  `MAX_HUB_INPUT_TTL_MS` (`30_000` ms). `sweep_expired_inputs` marks undelivered
  expired inputs `InputOutcome::Expired` so late node reconnects never run them.
  The hub never runs shell commands.
- **Browser engine actions are gated at dispatch time on the target node's capability.**
  `register_session` advertises `CAPABILITY_BROWSER_ENGINE_V1` (`"browser-engine-v1"`) in
  `Welcome.capabilities` for the hub itself. Before `dispatch_pending_inputs_to_node`
  pushes a queued `BoardAction::CreatePanel` with `browser_engine != Unspecified` or a
  `BoardAction::SetBrowserEngine` to the active node connection, it checks that the node
  session advertised `CAPABILITY_BROWSER_ENGINE_V1`. When the node lacks that capability,
  the hub does not forward the action, records `InputOutcome::Refused` with detail
  `"home does not support browser engine choice"` through `record_input_status`, and
  offers that status to the submitting device so the action is not dispatched again.
  `CreatePanel` with `BrowserEngine::Unspecified` still dispatches to nodes without the
  capability.
- **Panel restart actions are gated at dispatch time on the target node's capability.**
  `required_node_capability` names the capability that a queued input needs. A
  `BoardAction::RestartPanel` needs `CAPABILITY_PANEL_RESTART_V1` (`"panel-restart-v1"`)
  on the node session. For a node without it, the hub does not forward the action, records
  `InputOutcome::Refused` with detail `"home does not support panel restart"`, and offers
  that status to the submitting device, so an older home never gets a board action that it
  cannot read and the action is not dispatched again. The role check for board actions
  (`DeviceRole::Full`) applies before this gate.
- **Requests to open waiting questions use the same gate.** A `ClientInput` with
  `OpenWaitingQuestions` needs `CAPABILITY_CONVERSATION_WAITING_QUESTIONS_V1`
  (`"conversation-waiting-questions-v1"`) on the node session. For a node without it, the
  hub records `InputOutcome::Refused` with detail `"home does not open waiting questions"`.
  `authorize_input_for_role` permits the payload only for `DeviceRole::Full`, and
  `sanitize_client_input` refuses a count of `0` or above `64`. The hub does not check the
  queue. The home does that.
- **A message with its Enter uses the same gate.** A `ClientInput` with `RawBytes` and
  `submit` needs `CAPABILITY_INPUT_SUBMIT_V1` (`"input-submit-v1"`) on the node session. An
  older home does not know the mark. It would type the text, write no Enter and report
  `Delivered`. For such a node, the hub does not forward the input. It records
  `InputOutcome::SubmitUnsupported` with detail
  `"home does not take a message and its Enter in one input"`, so the device knows that
  nothing was typed. It then sends each text and its Enter as two inputs. The hub also
  echoes `CAPABILITY_HOME_MESSAGE_QUEUE_V1` (`"home-message-queue-v1"`, `SYNC-247`) in
  `Welcome.capabilities` when the peer declared it and the negotiated capability list has
  room below `MAX_WELCOME_CAPABILITIES`, without displacing legacy 32-entry `Welcome` items.
- **A plain-text question reply uses the same gate (`SYNC-238`, `SYNC-239`).**
  The hub relays `AgentWhy.question` (field `5`) after protocol sanitization. A
  `ClientInput` with `QuestionReply` (field `16`) requires `DeviceRole::Full`
  (`RoleDenied` for **View & approve**) and `CAPABILITY_INPUT_SUBMIT_V1` on the
  node session. For a node without that capability, the hub forwards nothing
  and records `InputOutcome::SubmitUnsupported` with the same detail. An older
  hub skips tag `16`, decodes an empty payload, and refuses the frame.
- **The question of a digit has no gate.** The hub stores and forwards
  `ClientInput.question_answer` with its input and does not examine it (`SYNC-190`). An
  older home drops the name and reads an ordinary digit, as from an older device. The role
  check for `RawBytes` (`DeviceRole::Full`) stays the same.
- **The hub keeps input results until the subscriber confirms receipt.**
  On upgrade, the hub clears the delivery flags that the earlier hub set on enqueue.
  On reconnect, it offers the results without a receipt for the authenticated device in sequence order.
  The results that had their receipt before this connection go again after them, one time for each connection,
  and only while no other result waits (`SYNC-200`).
  It reads at most 64 results per batch when the control queue has space.
  It sends an application `Ping` after the results.
  Only the matching application `Pong` on that connection confirms the exact sequences in the batch.
  A disconnect keeps unconfirmed results available for the next connection.

  A subscriber can query its own acknowledged sequence when both peers agree on
  `input-status-reconcile-v1` for the same store. The query contains only the device ID and sequence number.
  The hub checks for the exact row and the device's history limit in one SQLite read.
  It reports a pruned result only for an absent row below that limit. The query never dispatches input to the home.
- **Database paths and deployment scripts enforce loopback binding, sandboxed service execution, and dry-run cloud safety.**
  `HubStore::open` refuses symlinked parent folders and non-regular database
  files, creates new parent folders at mode `0700`, and creates or checks the
  SQLite file at mode `0600` (`mode & 0o077 == 0`) on Unix. Default `--bind` is
  loopback `127.0.0.1:8787` (`DEFAULT_HUB_PORT`). `deploy/horizon-hub/horizon-hub.service`
  runs `horizon-hub` as the dedicated unprivileged `horizon-hub` system user on
  `127.0.0.1:8787` with `UMask=0077`, `NoNewPrivileges=true`,
  `ProtectSystem=strict`, `ProtectHome=true`, `PrivateTmp=true`,
  `PrivateDevices=true`, and `ReadWritePaths` restricted to the state folder.
  `deploy/horizon-hub/Caddyfile` terminates TLS on `443/tcp` (`auto_https disable_redirects`),
  reverse-proxies only `/sync` to `127.0.0.1:8787`, and returns `404` on all
  other paths. `deploy/horizon-hub/install-hub.sh` checks absolute path syntax
  (refusing `/home` and `/root` under `ProtectHome=true`), FQDN syntax, regular
  executable files, non-symlink state paths, preflight `caddy` / `caddy.service`
  presence before host mutation, rendered unit paths for `--install-prefix` and
  `--state-dir`, `0700` state folders, and `0600` database permissions, and
  supports `--dry-run`.
  `deploy/horizon-hub/provision-hetzner.sh` validates CLI arguments, opens only
  `443/tcp` (plus optional CIDR-scoped `22/tcp`), never prints provider tokens,
  and defaults to `--dry-run` unless `--confirm-create` is passed explicitly.

## Home mode: hub in the process, listen addresses, pairing codes, and probes

When a computer runs as a home, `horizon-core` starts `horizon-hub` inside the
Horizon process. Each TCP connection, HTTP request, discovery probe, and pairing
code candidate on the home listeners is untrusted input.

- **The home store and the listen addresses stay private.** `SyncHomeService::start`
  stores the hub state in `sync-home.sqlite` (`0600`) inside the Horizon root,
  refuses symlinks and wider file modes, and keeps the local publisher bearer
  token for `HOME_LOCAL_DEVICE_ID` in `sync-home-local-token` (`0600`) through
  `Config::write_named_sync_token` and `HubStore::ensure_local_publisher_device`.
  `resolve_home_listen_addrs` puts the loopback address (`127.0.0.1`) first,
  adds non-wildcard tailnet addresses from `discover_home_tailnet` (within
  `MAX_TAILSCALE_STATUS_BYTES` and `TAILSCALE_STATUS_TIMEOUT`), and refuses
  `0.0.0.0`, `::`, multicast, and broadcast addresses. `SyncHomeService::create_code`
  cancels earlier unredeemed codes when it makes a new code, `SyncHomeService::devices`
  omits `HOME_LOCAL_DEVICE_ID`, and `SyncHomeService::revoke` refuses
  `HOME_LOCAL_DEVICE_ID` and disconnects revoked away devices at once.
- **Tailscale status parsing and recovery stay bounded and never run a shell.**
  `discover_home_tailnet` and `parse_home_tailnet_status` in
  `crates/horizon-core/src/sync/home/tailnet.rs` read at most
  `MAX_TAILSCALE_STATUS_BYTES` within `TAILSCALE_STATUS_TIMEOUT` from fixed
  `tailscale` executable candidates with no shell. They accept an `AuthURL`
  only when it starts with `https://`, stays within
  `MAX_TAILSCALE_AUTH_URL_LEN`, and contains no control or whitespace
  characters. They reject every other scheme. `run_tailscale_recovery` in
  `crates/horizon-core/src/sync/home/tailnet/recovery.rs` runs only fixed
  arguments on fixed executable paths (`tailscale up --timeout=2s` or
  `open -a Tailscale` on macOS), with no shell and no user-controlled
  arguments. When local privilege is required or the command fails, it returns
  a manual command instead of escalating privileges.
- **A short pairing code uses a SHA-256 digest and a failed-attempt limit.** A
  pairing code has eight characters from an alphabet of 32 characters (40 bits).
  The hub accepts the code with or without a hyphen, in upper case or lower
  case, for one use within 10 minutes. SQLite stores only the SHA-256 digest of
  the standard form and never stores the plaintext code. After 20 failed
  attempts with a pairing code (`MAX_PAIRING_CODE_FAILED_ATTEMPTS`), the hub
  cancels each active pairing code at once. In
  `crates/horizon-ui/src/home_cli/format.rs`, `horizon home code` prints the
  same single-use `horizon://pair` link as terminal QR text blocks after the
  pairing code and pairing link, with no write to disk.
- **Discovery probes stay separate from authentication.** The hub answers a
  discovery probe without credentials and sends only bounded fields for the home
  name and readiness. A probe reply never contains tokens, pairing codes,
  workspace names, panel titles, or terminal text. The hub does not count a
  discovery probe as a failed attempt with a pairing code.
- **The `horizon home` control socket and user service files stay private and bounded.**
  In `crates/horizon-ui/src/home_cli/ipc.rs`, `ControlServer::bind` creates
  `<horizon_root>/home-ctl` at mode `0700`. It binds the socket as `ctl.new`,
  sets mode `0600` and only then renames it to `ctl.sock`. The file lock
  `ctl.lock` keeps two homes from doing this at the same time.
  Both sides refuse symbolic links, foreign owners, and wider modes. Stale
  cleanup checks that no live home answers and rechecks metadata, and shutdown
  removes `ctl.sock` only when `(dev, ino)` matches. Each accepted socket clears
  `O_NONBLOCK`, reads one line up to `MAX_IPC_FRAME_BYTES` (`16_384` bytes)
  within `5 s`, and checks the JSON schema. `ControlResponse::Devices` carries
  optional `browser_pictures` and `device_pictures` arrays (omitted when empty,
  ignored by older CLIs, defaulted to empty when absent from an older home)
  each bounded to `256` entries (`SYNC-128`, `SYNC-132`). Entries with an
  unknown format or reason, a missing field, or a wrong type are skipped so a
  newer home never prevents an older CLI from printing the device table. Page
  titles in `browser_pictures` and panel titles in `device_pictures` are
  untrusted text; `decode_pictures` in
  `crates/horizon-ui/src/home_cli/ipc/codec.rs` and
  `format_devices_output_with_pictures` in
  `crates/horizon-ui/src/home_cli/format.rs` strip control characters (including
  ANSI escape sequences) and cap length to `MAX_LABEL_CHARS` through
  `sanitize_label` before printing. In
  `crates/horizon-ui/src/home_cli/service.rs` and
  `crates/horizon-ui/src/home_cli/service/render.rs`, a non-default
  `HORIZON_HOME` or `--config` path adds a 12-character SHA-256 suffix to the
  unit name and `launchd` label. Thus `horizon home` and `horizon home stop` on
  one home never overwrite or stop another home's service. Both renderers
  require absolute UTF-8 paths, refuse NUL and newline characters, escape
  `systemd` and XML characters, and write `0600` non-symlink files with zero
  secrets.
- **`horizon home join` changes only the settings of its own `HORIZON_HOME`.**
  In `crates/horizon-ui/src/home_cli/join.rs`, the command reads the pairing
  link or code from its arguments, keeps it in `Zeroizing` memory, and hides it
  in `Debug` output. It stops before it sends the code when a home answers on
  the control socket, when a live session lease shows an open window for the
  same settings, when the settings make this computer a home, when the device is
  already paired with that home, or when the saved homes are full. It waits at
  most 30 seconds, prints no token or code, and writes the token before the
  settings. When the settings write fails, it deletes the token again. When the
  home did not give its name in time, the command waits at most five more seconds
  for the board. It then changes only the name in the settings, and only if no
  window uses them. The name is untrusted text: `late_home_name` removes the
  control characters and limits it to 128 characters, as for each other label.
  The command does not protect the link or code in the shell history or the process list; the
  code stays single-use and stops after 10 minutes.
- **`horizon home stop` leaves no kept agent program.** When
  `features.keep_agents_through_restart` is on, the holders of the agent panels
  run in transient systemd scopes outside the control group of the home service,
  so a restart of the service keeps them. After the home is gone, `report_stopped`
  in `crates/horizon-ui/src/home_cli/mod.rs` ends the program of each holder of
  this home with `panel_holder::close_unshown`, within the bounds that
  [`panel-holder.md`](panel-holder.md) states. `horizon home revoke` ends no
  program, because a revoked device reaches a held program only through the home.
- **`horizon home restart` restarts only its own home and bounds its notice.**
  The operations `restart_drain`, `restart_cancel` and `restart_status` arrive
  only on the private control socket of the home. In
  `crates/horizon-ui/src/home_cli/ipc/codec.rs`, `decode_request` accepts a
  `drain_ms` of at most 24 hours and a reason of at most 400 characters, and
  `RestartNotice::new` (`crates/horizon-core/src/restart_drain.rs`) cleans the
  reason to one line of at most 200 characters before `NoticeStore::write`
  writes it atomically at mode `0600` into the private folder
  `<horizon_root>/restart-drain`. The loop restarts with `exec` of its own
  program and arguments, so the restart starts no other program. Each end of the
  home loop, a restart or a stop, and each start of the home remove the notice,
  so a stopped home leaves no notice for its agents. The command does not prove who asked for the
  restart beyond the owner of the socket, and the reason reaches the agents of
  the home as text.
- While the drain waits, the home publishes the deadline and the reason in
  `NodePublish.pending_restart`. The hub sanitizes the value with
  `sanitize_pending_restart`, stores it as an encoded blob in the
  `pending_restart` column of the node row, and replaces it on each publish of
  that node, so a publish without the field clears it. A new registration of
  the node clears it too, so a home that comes back from the restart does not
  show the old deadline before its first publish. The column is added by
  the schema migration, and an older database gets it on the first start.

## Direct desktop publication (SYNC-216)

A publication can describe a share without an active viewer. Never infer
a watch or live input permission from its owner link. Older hubs must
receive no direct registration. A publisher cannot attach a frame source
or a Device action queue to a direct grant. Check the current handle
before each grant reply. A reconnect must close the remote grant and
discard its pending offers. It cannot reopen the panel or a local viewer.
See the [activation tests](../../testing/procedures/native-desktop.md).

## Panel file transfer

The hub confirms its transfer capability when an away device connects. For each new transfer it checks that the device has Full access and the connected target node declares the capability. The hub binds the transfer to both connections and to the panel. It replaces the request identifier on the node side. It accepts one upload chunk per acknowledgement, shares the per-device rate and concurrency limits with previews, and expires idle transfers. It keeps file bytes out of the store. A disconnect or revocation removes the route.

When a connecting peer declares both `panel-file-transfer-v1` and `panel-file-upload-window-v1`, `register_session` echoes `panel-file-upload-window-v1` in `Welcome.capabilities`. When a connecting peer declares both `panel-file-transfer-v1` and `panel-file-upload-any-v1`, `register_session` echoes `panel-file-upload-any-v1` in `Welcome.capabilities`. The hub enables `PanelUploadProgress::new(true)` (`2 GiB`, `application/octet-stream` allowed) on an upload relay only when both the uploading away device and the target home node declared `panel-file-upload-any-v1`; otherwise the relay enforces the older `20 MiB` image and PDF upload rules. For an active upload, the hub allows a total lifetime of at least 2 hours while still enforcing the per-chunk idle timeout (`panel_file_timeout`) between chunks or replies; fetch and preview keep the shorter total timeout (`4 * panel_file_timeout`). The hub stores no file bytes and keeps one active transfer per device. Each hub session thread uses `mio::Poll` with a per-session `mio::Waker` so queued control, network-share control, file-chunk, and disconnect events wake the session immediately without polling on the 15 ms read timeout, while draining up to 16 buffered WebSocket frames per turn before sleeping. For an upload from a device with `panel-file-upload-window-v1`, `handle_upload` allows up to `PANEL_FILE_UPLOAD_WINDOW` (`8`) unacknowledged chunks in strict ascending sequence order (`2 MiB` max in flight per active upload) and refuses a `9`th unacknowledged chunk or any out-of-order sequence with `PanelFileOutcome::Refused`, removing the relay. For a device without `panel-file-upload-window-v1`, the hub enforces `1`-in-flight stop-and-wait. When forwarding to a home node without `panel-file-upload-window-v1`, the hub buffers at most `7` chunks (`1.75 MiB`) in RAM per active relay and paces them `1`-in-flight to the node.

When a peer declares `panel-file-discard-v1`, `register_session` echoes `panel-file-discard-v1` in `Welcome.capabilities`. `handle_discard` accepts `PanelFileDiscard` (field `46`) only from away device sessions (`node_id == None`; node sessions are closed with fatal `policy_violation`), refuses `DeviceRole::ViewAndApprove` with `PanelFileDiscardOutcome::Refused`, requires both the away device and the online target home node to have declared `panel-file-discard-v1` (otherwise `Unavailable`, sending no frame to an older home), enforces at most `8` in-flight discards per device (including cancel-pending relays) and a separate per-device rate window (`RateLimited`), rewrites `request_id` (and `upload_request_id` for in-progress cancels after removing the active upload relay and dropping any chunks buffered for an older home), and expires unanswered discards after `panel_file_timeout` (`TimedOut`). When an in-progress cancel or client disconnect/revocation arrives after every chunk including the final chunk is already forwarded to a capable home and waiting for its reply, the hub frees the device's upload slot (`by_device`) and keeps the relay in a bounded `pending_cancel` state inside `by_relay_id` instead of dropping it silently; it swallows intermediate and final `PanelFileUploadReply` frames for that relay, sends a saved-path `PanelFileDiscard` to the home when the final reply returns a `saved_path`, and answers the device's discard request with that delete outcome (or the mapped non-OK outcome, `TimedOut` on expiry, or `Unavailable` if the home disconnects). On client disconnect or revocation before the final chunk is forwarded, the hub removes the upload relay and sends a cancel `PanelFileDiscard` to a capable home node so it removes its private `.part` file immediately.

## Network share

Every network-share frame from an away device, every byte from the remote network, and every local process on the home computer that connects to the loopback proxy is untrusted input.

- **Role, capability, and direction are enforced in the hub.** `register_session` advertises `CAPABILITY_NETWORK_SHARE_V1` (`"network-share-v1"`) in `Welcome.capabilities`. `handle_network_share_offer` in `crates/horizon-hub/src/network_share/mod.rs` accepts `NetworkShareOffer` only from an authenticated away device (`node_id == None`) with `DeviceRole::Full` that declared `network-share-v1`, and refuses `DeviceRole::ViewAndApprove` and node publisher sessions with fatal `policy_violation`. `NetworkStreamOpen` from any peer is refused with fatal `policy_violation`. `NetworkStreamResult` is device-to-hub only; `NetworkStreamOpen` is hub-to-device only; data, window, and close frames go both ways. The only `NetworkShareOffer` sent from the hub to a device is `NetworkShareOffer { active: false }` with an empty label and no ranges, queued after `NetworkStreamClose` for its streams when the hub ends the share for a reason the sharing device did not cause (home stop, replacement by another device, hub stop, or control overflow if the session still lives). Stream frames from a non-sharing session, without an active share, or for an unknown `stream_id` are ignored without affecting active streams.
- **A stream ID is not used again.** The hub keeps one counter of stream IDs for its lifetime. A new share, also from the same session, continues from that counter, so a late `NetworkStreamData` or `NetworkStreamClose` for a stream of an earlier share matches no stream of the new share.
- **Scope, concurrency, and flow control stay bounded in RAM.** The hub keeps at most one active share per home; a new active offer replaces the earlier share and closes its streams. Active offers accept only private CIDR ranges (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`, or `fc00::/7`, with prefix `/16`+ for IPv4 and `/48`+ for IPv6; `100.64.0.0/10` is refused). `open_network_stream` checks IP literals against the offered ranges before sending `NetworkStreamOpen`, forwards DNS names to the sharing device, and enforces at most `MAX_NETWORK_SHARE_STREAMS` (`16`) concurrent streams and a `10 s` connect timeout. Each stream starts with a `262_144`-byte window in each direction and bounded per-stream queues (`StreamRx` and `StreamTx` in `crates/horizon-hub/src/network_share/stream.rs`), never holds the hub lock across slow local reads or writes, and closes any stream whose peer exceeds its window. Each session bounds outbound network-share control frames at `MAX_NETWORK_CONTROL_QUEUE` (`256`) entries; an overflow never drops a control frame silently—it ends the active share of that session with reason `control_overflow`, closes all local stream handles, logs a warning, and sets that session's disconnect flag without affecting other sessions. Payload bytes are never written to SQLite and never logged.
- **The share ends with the session, revocation, overflow, or stop.** The active share and all its streams close immediately when the sharing device sends `active = false`, its session disconnects (`on_client_disconnect`), its outbound network control queue overflows (`control_overflow`), the device is revoked (`on_device_revoked`), a second device replaces the share, `HubHandle::stop_network_share` runs, or the hub stops. On home stop, replacement by another device, hub stop, or control overflow (if the session still lives), the hub sends `NetworkShareOffer { active: false }` with an empty label and no ranges to the sharing device after `NetworkStreamClose` for its streams; it does not send this message when the device itself sent `active = false`, when its session closed, or when the device was revoked (its sessions close).
- **The home SOCKS5 proxy binds to loopback only and stays bounded.** `NetworkProxy` in `crates/horizon-core/src/sync/home/network_proxy.rs` binds only to `127.0.0.1:<port>` (default `8789` from `sync.network_proxy_port`; `0` disables the proxy). If the port is busy, the home logs a warning and starts without the proxy. The proxy accepts SOCKS5 with no authentication (`0x00`) and `CONNECT` (`0x01`) for IPv4, IPv6, and domain names, refuses `BIND` and `UDP ASSOCIATE` with `0x07`, enforces a 10-second handshake deadline, caps concurrent connections at `MAX_NETWORK_SHARE_STREAMS` (`16`), and never inspects or logs stream bytes. On local EOF, the proxy calls `NetworkStream::shutdown_write` so buffered outbound bytes still drain to the device while keeping the read direction open until the device closes, an error occurs, or `HALF_CLOSE_IDLE_TIMEOUT` (`120 s`) elapses without device data, then closes both sides; when the device-to-home direction ends first, it closes both sides at once. Each local OS user and each local process of the home computer can use the proxy while a share is active; on a computer with more than one user, set `sync.network_proxy_port` to `0` or stop the share (`horizon home network stop`) if that is not acceptable; a restriction to the home user is a follow-up candidate. It grants access only to the ranges that the away device offered, and Horizon never sets `ALL_PROXY` automatically for panels. `horizon home network` and `horizon home network stop` travel only over the private `0600` control socket.

## What the guarantees do not cover

- **Trust the local account on the approving computer.** A process with
  access to that account can use its signing key. Keep the computer
  separate from devices and terminals that an untrusted user controls.
  The command keeps a private key in a private local directory. It signs
  only setup data or the group reference the person enters in a terminal.
  The person must check the request on the replacement device. The
  computer cannot identify the sender of a reference. A stolen bearer can
  act as the current device until replacement or revocation, including
  initial enrollment if no pin exists. An offline home still accepts its
  old credential until its own transaction succeeds. A replacement cannot
  cancel an action already delivered.
- **TLS termination belongs to Caddy or an external tunnel on non-loopback links.**
  `start_hub` speaks plaintext HTTP/WebSocket on `HubConfig::bind` and logs a
  warning when `--bind` is not a loopback address. Behind a loopback reverse
  proxy (`127.0.0.1`), `UpgradeCallback` sees `peer_ip = 127.0.0.1`, so failed
  unauthenticated upgrades share the loopback `AuthRateLimiter` bucket while
  valid bearer tokens and pairing codes still verify before rate-limit checks.
- **A pairing code does not prove which device presents it.** A person with a
  valid pairing code can name a `device_id` that the home holds for an away
  device. The home then gives that row the new token and the role of the
  code. The earlier holder of the row loses its access until it pairs again,
  and the new holder gets the retained input results of that `device_id`. The
  pairing code is the consent of the owner, as for a new device. The device
  list of the home shows the new name and role.
- **Peers in the same tailnet can reach the tailnet listener of a home.** On a
  tailnet address, the tailnet encrypts the `ws://` link. Any peer in the same
  tailnet can send discovery probes or pairing code attempts up to the
  20-attempt limit. A peer needs a valid pairing code, a bearer token or a valid
  recovery for an active pairing to read the board or send actions.
- **An authenticated `Full` node controls the content of its own `node_id`.**
  A node with a valid `DeviceRole::Full` token can publish arbitrary bounded
  panel metadata, SGR text, and browser or device video streams under its
  granted `node_id`. On relayed H.264 frames the hub checks only the Annex B
  start code, byte cap, and `stream_id > 0` and does not parse H.264 NAL units.
  A subscriber's H.264 decoder must treat every relayed byte as untrusted input.
  On relayed `PanelFileChunk` frames the hub checks the wire bounds, the
  sequence, the total size, that the media type is on the relay's negotiated
  allowlist (image/PDF, plus `video/mp4` and `video/quicktime` only when both
  peers declared `panel-file-fetch-video-v1`, and `text/plain` only when both
  declared `panel-file-fetch-text-v1`; an unnegotiated video or text chunk
  becomes `PanelFileOutcome::Refused` with an empty `media_type`) and stays
  the same in all chunks, and that the first bytes of chunk 0 agree with that
  media type. The home node owns path, panel-output, and file-content policy.
- **A Full access away device can remove each other away device.** This is not
  a new right: the role can type `horizon home revoke` in a terminal of the
  home. A person who loses a device with this role must revoke it at once.
- **An offline away device or an older home cannot complete self-revoke.**
  An away device that is offline cannot send `DeviceSelfRevoke`, so the home
  keeps that device active until **Revoke** or `horizon home revoke`. An older
  home that does not advertise `device-self-revoke-v1` skips unknown field `70`,
  decodes an empty envelope, closes the socket with fatal `invalid_frame`, and
  keeps the device active.
- **Same-user local processes share OS privileges.** Another process of the same
  operating-system user can read the `0600` SQLite file or connect to a loopback
  listener if it holds a valid token.
- **The loopback SOCKS5 proxy has no local user authentication.** Each local OS
  user and each local process of the home computer can use the proxy while a
  share is active; on a computer with more than one user, set
  `sync.network_proxy_port` to `0` or stop the share (`horizon home network stop`)
  if that is not acceptable; a restriction to the home user is a follow-up
  candidate. The proxy grants access only to the ranges that the away device
  offered.
- **The sharing away device controls its remote network and stream bytes are opaque.**
  The sharing away device decides what services exist on its local network and
  resolves DNS names on its side. The hub relays stream bytes without inspecting
  or filtering payload content. The remote local network may belong to another
  person, and the owner is responsible for having permission to use it.
- **Tailscale recovery trusts the local Tailscale installation and platform URL handler.**
  Horizon runs the local `tailscale` executable from fixed candidate paths and
  passes a validated `https://` sign-in URL to the platform browser handler.
  Horizon does not verify the Tailscale package signature or run privileged
  commands to install or start Tailscale.

## Conversation stream relay (`conversation-v1`)

`crates/horizon-hub/src/conversation/mod.rs` and
`crates/horizon-hub/src/conversation/outbound.rs` relay `conversation-v1`
messages in RAM only with zero SQLite writes.

- **Divider flag (`SYNC-163`).** The hub relays the validated flag with
  the block. It cannot infer a divider from an italic paragraph. An older
  hub can drop field `6` when it re-encodes a block. The paragraph remains
  readable, and the subscription and history rules stay the same.
- **Access control and per-device limits.** Both `DeviceRole::Full` and
  `DeviceRole::ViewAndApprove` authenticated away devices that declare
  `conversation-v1` may subscribe to published panels in `panel_heads`.
  `ConversationRelayState` tracks subscriptions and control rate limits per
  authenticated `device_id` across all sessions of that device: at most
  `MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE` (`64`) active subscriptions per
  device and at most `MAX_CONVERSATION_CONTROL_RATE_PER_WINDOW` (`128`)
  control frames (subscribe, unsubscribe, resync) per `10` s per device
  (bounded to `MAX_REGISTERED_DEVICES` rate buckets). Counts release on
  unsubscribe, catalog prune, session disconnect, and immediate device
  revocation. Unauthenticated or revoked devices are rejected and disconnected
  at once, and revocation immediately clears every session's subscriptions and
  outbound state and notifies owning home nodes with `ConversationUnsubscribe`.
- **Session routing, direction enforcement, and deferred node control.** The
  hub overwrites `subscriber_id` with the away session's `conn_id` on inbound
  subscribe/unsubscribe/resync frames and clears `subscriber_id` before
  delivering full/delta/fallback frames to that session. Wrong-direction frames
  (away sending full/delta/fallback or node sending subscribe/unsubscribe/resync)
  close the session with fatal `policy_violation`. When a home node's
  `control_queue` is full, outbound `ConversationSubscribe`,
  `ConversationUnsubscribe`, and `ConversationResync` frames are deferred and
  retried as soon as the node drains its control queue instead of being dropped
  silently. On home node disconnect or takeover, incomplete multi-chunk full
  documents reset to `NeedsResync` (`last_revision = 0`) and deferred
  unsubscribes for that node are cleared.
- **Cursor of a returning device (`conversation-resume-v1`, `SYNC-184`).** The
  hub keeps no document. The stream epoch and revision in a subscribe are
  untrusted, and the hub does not compare them with a document. `Welcome`
  promises an answer for each cursor. A home without the capability sends
  nothing when the cursor is current. For such a connected home, the hub
  therefore replaces the cursor with zero and the home sends a full document.
  A device cannot change this decision. The hub reads the capability from the
  session of the home only. The capability changes no access, role or limit.
- **Only the end of a conversation (`SYNC-244`).** The hub relays
  `ConversationSubscribe.tail` without a check of its values, because the two
  numbers only leave out blocks of a document that the device can get. The hub
  keeps them with the subscription in RAM (`SubscriptionEntry`), and they go
  away with it. The hub does not know the first line of the document that it
  delivered. For such a subscription it therefore stores a cursor of zero, and
  a home that comes back sends a full document.
- **Permission prompt notice.** The hub relays the validated
  `ConversationFallback.approval_open` flag from the home to the subscribed
  session. The hub leaves it false for its own fallbacks. The flag has no
  effect on access or routing. The hub cannot check the terminal prompt.
- **Start page notice (`SYNC-246`).** The hub relays the validated
  `ConversationFallback.start_page` flag in the same way and leaves it false
  for its own fallbacks.
- **Capability isolation and loss-free per-panel outbound bounds.** The hub
  never forwards conversation messages to a home node without `conversation-v1`
  (replying `ConversationFallback::Unavailable`). Each away session holds a
  per-panel `ConversationOutboundQueue` instead of a shared FIFO:
  - A terminal `ConversationFallback` (including `PanelClosed`) replaces all
    queued state for that panel, drains ahead of data frames, and is never
    evicted by overflow from any panel.
  - A new `ConversationFull` (`chunk_index == 0`) replaces older full chunks,
    deltas, fallbacks, or resync markers for that panel.
  - At `MAX_CONVERSATION_DELTAS_PER_PANEL = 8` deltas per panel,
    `MAX_CONVERSATION_OUTBOUND_FRAMES_PER_SESSION = 512` data frames per
    session, or `MAX_CONVERSATION_OUTBOUND_BYTES_PER_SESSION = 8 MiB` per
    session, the hub joins a delta with the last waiting delta of the same
    panel (`SYNC-192`). It joins only two valid deltas of one subscription and
    one stream epoch, where the second one starts at the revision of the first.
    The joined delta obeys the limits of a received delta (512 KiB, 4,096
    blocks, 4,096 removed blocks), and it holds only blocks of these two deltas.
  - Deltas or full chunks are dropped only for the panel itself, when a delta
    does not follow the last one, the joined delta is too large, or the session
    has no room. This transitions that panel to `NeedsResync` so the hub sends
    exactly one `ConversationResync` (`last_revision = 0`) to the home per
    overflow episode as soon as there is room. When a complete document of that
    panel began to go out, its other chunks go out first, and the request
    follows the last one (`SYNC-188`). One noisy panel never starves or
    evicts another panel, and data frames drain in round-robin order across
    panels.
  - The 512 frames do not raise the memory of a session. The byte limit of
    8 MiB is the limit for a home that publishes large documents.
  - Tracked panels per session are capped at
    `MAX_CONVERSATION_OUTBOUND_PANELS_PER_SESSION` (`128`), with unsubscribed
    reject fallbacks capped to half so subscribed and catalog-pruned panels
    always fit.

## Conversation pictures relay (`conversation-pictures-v1`)

`crates/horizon-hub/src/conversation/pictures.rs` and
`crates/horizon-hub/src/conversation/picture_outbound.rs` relay
`ConversationPictureRequest` (field `96`), `ConversationPictureChunk`
(field `97`), and `ConversationPictureCancel` (field `98`) in RAM only with
zero SQLite writes (skipping `touch_node_seen` on `ConversationPictureChunk`).

- **Access control, direction, and capability isolation.** Both
  `DeviceRole::Full` and `DeviceRole::ViewAndApprove` authenticated away
  devices that declare `conversation-v1`, `conversation-epoch-v1`, and
  `conversation-pictures-v1` may request pictures for panels to which that
  session currently holds an active conversation subscription. Wrong-direction
  frames close the session with fatal `policy_violation`. The hub never
  forwards picture frames to a home node that lacks `conversation-pictures-v1`
  and answers the away device with `ConversationPictureOutcome::NotAllowed`.
- **Per-device in-flight, request-rate, and byte-rate limits.** The hub
  tracks per authenticated `device_id`: at most
  `CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE` (`4`) active requests, at
  most `CONVERSATION_PICTURE_MAX_REQUESTS_PER_WINDOW` (`32`) requests per
  `10` s, and at most `CONVERSATION_PICTURE_MAX_BYTES_PER_SEC_PER_DEVICE`
  (`4 MiB/s`) relayed to that device. Overflow returns a terminal
  `ConversationPictureChunk` with `outcome = Busy` without forwarding to the
  home.
- **Explicit per-session outbound bounds and zero silent drops.** Each away
  session holds a dedicated RAM-only `PictureOutboundQueue` separate from
  `SessionSlot::control_queue`, so a full control queue never drops picture
  chunks or error chunks. The data lane caps queued `Ok` chunks at
  `MAX_PICTURE_OUTBOUND_DATA_CHUNKS` (`12`) and
  `MAX_PICTURE_OUTBOUND_DATA_BYTES` (`3 MiB`). A relayed `Ok` chunk advances
  `expected_seq` and `bytes_relayed` only after it is queued; if the data lane
  cannot fit an inbound `Ok` chunk, the hub removes the relay, drops its unsent
  data chunks, sends or defers `ConversationPictureCancel` to the home, and
  queues a guaranteed `Busy` terminal chunk. Every accepted relay reserves one
  slot against `MAX_PICTURE_TERMINAL_ERRORS_PER_SESSION` (`64`), so an active
  relay's terminal error always fits. Immediately rejected requests use a
  separate bounded reject lane (`MAX_PICTURE_REJECT_ERRORS_PER_SESSION = 64`);
  overflow closes the away session rather than dropping an error silently.
- **Request ID rewriting and complete teardown on leave.** The hub rewrites
  each away `request_id` to a unique `relay_request_id` and sets
  `subscriber_id` to the away `conn_id`, mapping chunks back to the away
  `request_id` and clearing `subscriber_id`. Every active relay ends in one
  terminal outcome: normal `last` delivery, a guaranteed terminal error chunk
  to the away session, or a moot end on away cancel, unsubscribe, disconnect,
  or revocation. Panel close (`prune_conversation_state`), stream epoch change,
  and conversation fallback cancel active relays on the home and deliver
  `NotFound` to the away session. Disconnecting an away session cancels its
  active relays even when no subscriptions remain. Periodic hub
  ticks end a relay after `120` s without an accepted `Ok` chunk from its home, and
  at `21` min from the request (`Busy` to away, cancel to home). A chunk of one
  relay starts the idle limit again for each relay of the same home. No chunk
  changes the total limit, so a home that sends small chunks cannot hold a slot
  forever (`SYNC-201`).
  When a home node's `control_queue` is full, outbound
  `ConversationPictureCancel` frames are deferred (bounded to
  `MAX_REGISTERED_DEVICES * 4`) and flushed when the home drains. On home node
  disconnect or takeover, deferred cancels for that node clear and in-flight
  relays finish with `NotFound`.
- **Not guaranteed.** The hub does not decode image bytes or cache completed
  pictures.

## Conversation sent-file relay (`conversation-files-v1`)

`crates/horizon-hub/src/conversation/files.rs` relays
`ConversationFileRequest` (field `107`), `ConversationFileChunk` (field `108`),
`ConversationFileChunkAck` (field `109`), and `ConversationFileCancel` (field
`110`) in RAM only. The hub writes zero bytes to disk or SQLite (skipping
`touch_node_seen` on `ConversationFileChunk`) and never logs a file name or
path (none exists on the wire).

- **Untrusted input.** Every field of all four messages and every chunk byte
  from both the away device and the home node are untrusted.
- **Capability negotiation.** `negotiate_capabilities` includes
  `CAPABILITY_CONVERSATION_FILES_V1` in `Welcome.capabilities` only when the
  connecting peer declared `conversation-v1`, `conversation-epoch-v1`, and
  `conversation-files-v1`.
- **Five ordered `begin` checks.** `handle_conversation_file_request` checks in
  exact order and answers failure with one terminal `ConversationFileChunk`:
  1. Sender is an away device session (not a node session) with
     `DeviceRole::Full`, else `NotAllowed`.
  2. Away session declared `conversation-files-v1`, else `Unavailable`.
  3. Away session holds an active conversation subscription for
     `(node_id, panel_id)` (reusing `ConversationSlotState::has_subscription`),
     else `NotAllowed`.
  4. At most `1` active sent-file transfer and `20` requests per `60 s` per
     authenticated `device_id` using isolated counters separate from panel file
     fetch and conversation pictures, else `RateLimited`. The last chunk of an
     ended transfer holds the slot of its session until the session writer
     takes it: a new request from that session gets `RateLimited`, and the hub
     never replaces a chunk that it did not send. A cancel for the ended
     transfer drops that chunk.
  5. Owner home node is connected and declared `conversation-files-v1`, else
     `Unavailable`.

  Each session holds at most `64` such answers that the away device did not
  read yet. A request that the hub cannot answer because that lane is full is a
  protocol error: the hub closes the away session and drops no answer silently.
- **Stop-and-wait chunk validation and ownership.** The hub holds at most one
  in-flight `Ok` chunk per transfer in `FileOutboundQueue`. Every inbound
  `ConversationFileChunk` from the home must match an active transfer begun
  toward that home, obey 1-in-flight pacing (a second chunk before the owner's
  ack is a protocol error), match `expected_seq`, keep
  `data.len() <= MAX_CONVERSATION_FILE_CHUNK_BYTES` (`256 KiB`), keep a stable
  `total_size <= min(req.max_bytes, MAX_CONVERSATION_FILE_BYTES)` (`256 MiB`),
  and place `last` at the exact byte where the running total equals
  `total_size`. An empty file is exactly one `Ok` chunk (`seq == 0`,
  `last == true`, empty `data`, `total_size == 0`); any other chunk with
  `total_size == 0` breaks the protocol. Any violation ends the transfer with a
  fatal protocol error toward the home and `Refused` toward the away device.
  `ConversationFileChunkAck` is relayed only from the owning away session for
  the in-flight `seq`. `ConversationFileCancel` from the owner ends the transfer
  and is relayed to the home; a cancel from another device or for an unknown
  transfer is dropped without an answer. A `ConversationFileChunkAck` or a
  `ConversationFileCancel` from a node session is a protocol error.
- **Sweeps and complete teardown.** `sweep_expired_file_relays` ends stalled
  transfers after `30 s` idle or `30 min` total (`TimedOut` to away,
  `ConversationFileCancel` to home). Home disconnect, away disconnect, device
  revocation, conversation unsubscribe, fallback, and removed panels
  (`prune_conversation_state`) each end affected transfers, free the per-device
  slot and all map entries, and notify the remaining peer (deferring home
  cancels if the home control queue is full).
- **Not guaranteed.** The hub applies no byte-rate limit beyond 1-chunk
  stop-and-wait pacing, and does not inspect, scan, or cache file contents.

## Repository clone relay (`repo-clone-v1`)

`crates/horizon-hub/src/repo_clone/mod.rs` and
`crates/horizon-hub/src/repo_clone/outbound.rs` relay `repo-clone-v1` messages
in RAM only with zero SQLite writes (skipping `touch_node_seen` on
`RepoSearchReply`, `RepoCloneProbeReply`, and `RepoCloneEvent`). See
`docs/review/trust-boundaries/sync-repo-clone.md` for the full wire and relay
trust boundary.

- **Role, capability, direction, and relay IDs.** The hub declares
  `CAPABILITY_REPO_CLONE_V1` in `Welcome.capabilities`. Wrong-direction frames
  or replies/events for a foreign `node_id` close the session with fatal
  `policy_violation`. Non-`Full` away devices receive typed `ROLE_DENIED`
  refusals with nothing forwarded. Missing `repo-clone-v1` on either peer or an
  offline/unknown home returns `UNAVAILABLE` with nothing forwarded. Each
  forwarded request gets a hub-allocated `relay_id` so one device cannot answer
  or cancel another device's request.
- **Per-device and per-home limits.** Each device holds at most one in-flight
  search (newer replaces older, `10` s timeout to `UNAVAILABLE`), one in-flight
  probe (newer replaces older, `5` s timeout to `UNAVAILABLE`), a shared
  per-device rate window across sessions (`30` requests per `10` s by default,
  `UNAVAILABLE` above the limit), and `1` running clone (`2` per home node,
  `REFUSED` + `BUSY` above the limit). `RepoCloneSlotOutbound` drops `PROGRESS`
  events under queue backpressure while retaining terminal clone events.
  Away-device disconnect keeps the clone entry alive until the home's terminal
  event or home disconnect (which sends `REFUSED` + `UNAVAILABLE` to connected
  away sessions). Device revocation removes the entries and sends
  `RepoCloneCancel` to the home (even if the device already disconnected).

## Pull request and GitHub item relay (`pull-requests-v1`, `pull-request-pictures-v1`, `github-references-v1`)

`crates/horizon-hub/src/repo_clone/pull_requests.rs` relays
`PullRequestListRequest`, `PullRequestListReply`, `PullRequestPictureRequest`,
`PullRequestPictureReply`, `GithubReferenceRequest` and `GithubReferenceReply` in
RAM only. It uses the
admission checks, the relay IDs, the search time limit and the rate window of
the repository clone relay. The hub names `github-references-v1` only to a
device that named it, and leaves the name out when the `Welcome` is full:
`MAX_WELCOME_CAPABILITIES` names for a device that names `paired-devices-v1`, and
`MAX_CAPABILITIES` names for each other device. Read
`docs/review/trust-boundaries/sync-pull-requests.md` for the trust boundary.

## Conversation older history relay (`conversation-history-v1`)

- **Untrusted input.** `ConversationHistoryRequest` from an away session and
  `ConversationHistoryPage` from a home node.
- **Guarantees.** The hub relays both messages in RAM only with zero SQLite
  writes. Direction is enforced (`policy_violation` on wrong direction). Only an
  away session with `conversation-history-v1` and an active conversation
  subscription for `(node_id, panel_id)` can forward a request; the hub rewrites
  `subscriber_id` on requests and clears it on pages. The hub tracks at most one
  active pending history request per `(session, node_id, panel_id)` keyed by
  `(request_id, stream_epoch)` and ordered chunk index, clearing the slot on
  request completion, superseding request, stream epoch rotation, unsubscribe,
  panel close, disconnect, or device revocation. Any late, duplicated,
  out-of-order, or stale-epoch page whose `(request_id, stream_epoch)` does not
  match the active slot is dropped at the hub and can never replace or be
  delivered as the next request's page. If the home is offline, lacks
  `conversation-history-v1`, or the control queue is full, the hub replies
  directly with `ConversationHistoryOutcome::Unavailable`.
- **Limits.** Requests share the per-device conversation control rate limit.

## Settings of a home

Plan requests occupy the same live settings slot as other requests.
The home rechecks the account revision before lookup and delivery.
A second request may receive a busy response. No request waits for
another connection or falls back to the local account.

Only a direct Full subscriber can inspect or decide an app test. The
embedded home rechecks the live call, settings revision, pending ticket,
test owner and account. A dashboard acknowledgment clears a warning. It
cannot assert that an unknown session stopped or launch another test.

The test account extension passes through the same checks as a settings
change. The only possible recipients of a sealed pair are the selected
home process and its own session workbench. Neither the hub nor another
subscriber can request a value in a reply. The action cannot start a test.
The home can remember a separate approval for each product only when
the Full subscriber explicitly selects a matching pair on that home.
Withdrawal removes the selected approval before the home confirms it.
Connection loss never retries the change.

Only a hub in the home process offers `home-settings-v1`. A separate hub
has no handler. A peer can send an operation without a grant or after revoke.
The hub checks the session credential, negotiated capability, **Full access**
and the node of the internal home publisher. Publishers and devices with a
node grant cannot use the handler.

Request IDs increase on each connection. Each connection has one reply slot.
A request that arrives while a reply waits gets a busy response. It does not
end the session.
The home queue holds at most four requests. A request expires after ten
seconds before execution. A disconnect cancels a request that still waits.
An action that already started can finish after a disconnect. The reply
returns only to the same session. The hub puts no settings call in the input
log, the catalog or another subscriber's queue.

A full subscriber can select the network for future local browser panels on the home.
Treat the list and `default_route` as untrusted. Accept only `direct` or a name in that list.
The home checks the proxy addresses and the revision before it saves either change.
A write without the field cannot remove the current selection.
The public browser tools expose the selection by name only.
