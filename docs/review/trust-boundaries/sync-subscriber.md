---
applyTo: "crates/horizon-core/src/config/sync.rs,crates/horizon-core/src/config/sync/**,crates/horizon-core/src/runtime_state.rs,crates/horizon-core/src/sync.rs,crates/horizon-core/src/sync/**,crates/horizon-core/src/browser/sync_mirror.rs,crates/horizon-ui/src/browser_widget/mod.rs,crates/horizon-ui/src/browser_widget/chrome.rs,crates/horizon-ui/src/browser_widget/render.rs,crates/horizon-ui/src/browser_widget/mirror_menu.rs,crates/horizon-ui/src/browser_widget/mirror_page_size.rs,crates/horizon-core/src/terminal/mirror.rs,crates/horizon-core/src/terminal/mirror/**,crates/horizon-ui/src/app/sync.rs,crates/horizon-ui/src/app/sync/**,crates/horizon-ui/src/app/panels/conversation_paging/remote_restore.rs,crates/horizon-ui/src/app/panels/remote_conversation_images.rs,crates/horizon-ui/src/app/panels/remote_conversation_images/**,crates/horizon-ui/src/terminal_widget/open_target.rs,crates/horizon-terminal/src/lib.rs,crates/horizon-terminal/src/links.rs,crates/horizon-terminal/src/logical_line.rs,crates/horizon-core/src/picture.rs,crates/horizon-core/src/pasted_paths.rs,crates/horizon-ui/src/pasted_path_check.rs,crates/horizon-ui/src/main.rs,crates/horizon-ui/src/pdf_page.rs,crates/horizon-ui/src/pdf_page/**,crates/horizon-ui/tests/pdf_page.rs"
---

# Trust boundary of the sync subscriber, cache, mirror terminals, and sync UI

The `horizon-core` sync configuration, runtime-state persistence, and subscriber
modules (`crates/horizon-core/src/config/sync.rs`,
`crates/horizon-core/src/config/sync/homes.rs`,
`crates/horizon-core/src/config/sync/identity.rs`,
`crates/horizon-core/src/config/sync/tokens.rs`,
`crates/horizon-core/src/config/sync/view.rs`,
`crates/horizon-core/src/runtime_state.rs`, `crates/horizon-core/src/sync.rs`,
`crates/horizon-core/src/sync/away_pair.rs`,
`crates/horizon-core/src/sync/browser.rs`,
`crates/horizon-core/src/sync/cache.rs`,
`crates/horizon-core/src/sync/discover.rs`,
`crates/horizon-core/src/sync/discover/probe.rs`,
`crates/horizon-core/src/sync/folder_list_client.rs`,
`crates/horizon-core/src/sync/home.rs`,
`crates/horizon-core/src/sync/home/tailnet.rs`,
`crates/horizon-core/src/sync/latency.rs`,
`crates/horizon-core/src/sync/latency/input.rs`,
`crates/horizon-core/src/sync/pairing_link.rs`,
`crates/horizon-core/src/sync/pairing_qr.rs`,
`crates/horizon-core/src/sync/panel_file.rs`,
`crates/horizon-core/src/sync/panel_file_client.rs`,
`crates/horizon-core/src/sync/panel_upload_client.rs`,
`crates/horizon-core/src/sync/subscriber.rs`,
`crates/horizon-core/src/sync/subscriber/queued_questions.rs`,
`crates/horizon-core/src/sync/subscriber/browser_video.rs`,
`crates/horizon-core/src/sync/subscriber/connection.rs`,
`crates/horizon-core/src/sync/subscriber/dead_link.rs`,
`crates/horizon-core/src/sync/subscriber/folder_list.rs`,
`crates/horizon-core/src/sync/subscriber/node_health.rs`,
`crates/horizon-core/src/sync/subscriber/paired_devices.rs`,
`crates/horizon-core/src/sync/subscriber/panel_files.rs`,
`crates/horizon-core/src/sync/subscriber/question_answer.rs`,
`crates/horizon-core/src/sync/subscriber/simulated_link.rs`,
`crates/horizon-core/src/sync/device_video/decoder.rs`, and
`crates/horizon-core/src/sync/ws_poll.rs`),
`crates/horizon-core/src/terminal/mirror.rs`, and the Sync v2 UI
controller (`crates/horizon-ui/src/app/sync.rs`,
`crates/horizon-ui/src/app/sync/away_ctrl.rs`,
`crates/horizon-ui/src/app/sync/board_mode.rs`,
`crates/horizon-ui/src/app/sync/catalog.rs`,
`crates/horizon-ui/src/app/sync/file_open.rs`,
`crates/horizon-ui/src/app/sync/file_upload.rs`,
`crates/horizon-ui/src/app/sync/file_upload/card.rs`,
`crates/horizon-ui/src/app/sync/home_ctrl.rs`,
`crates/horizon-ui/src/app/sync/home_ctrl/state.rs`,
`crates/horizon-ui/src/app/sync/prompt.rs`,
`crates/horizon-ui/src/app/sync/reconcile.rs`,
`crates/horizon-ui/src/app/sync/actions/`,
`crates/horizon-ui/src/app/sync/ui.rs`,
`crates/horizon-ui/src/app/sync/ui/state.rs`,
`crates/horizon-ui/src/app/sync/ui/banners.rs`,
`crates/horizon-ui/src/app/sync/ui/toolbar.rs`,
`crates/horizon-ui/src/app/sync/ui/popover.rs`,
`crates/horizon-ui/src/app/sync/ui/popover/choose_role.rs`,
`crates/horizon-ui/src/app/sync/ui/popover/connect_home.rs`,
`crates/horizon-ui/src/app/sync/ui/popover/connected_away.rs`,
`crates/horizon-ui/src/app/sync/ui/popover/home.rs`,
`crates/horizon-ui/src/app/sync/ui/popover/home/devices.rs`,
`crates/horizon-ui/src/app/sync/ui/popover/home/qr.rs`,
`crates/horizon-ui/src/app/sync/ui/popover/widgets.rs`, and
`crates/horizon-ui/src/app/sync/ui/popover/advanced.rs`) connect to a Horizon Sync v2 hub off the
UI thread, persist redeemed bearer tokens in a `0600` file separate from
`settings.sqlite`, cache per-panel scrollback, screens, and sequenced outbound
inputs in SQLite, and render remote panels into transient PTY-less mirror
terminals. The architecture decisions and verification matrix are in
`docs/architecture/device-sync.md`, and the module boundary notes are in
`docs/architecture/maintainability.md`.

## Untrusted: hub WebSocket frames, HTTP upgrade headers, and SQLite cache rows

Every HTTP upgrade header and binary WebSocket frame from a hub (`Welcome`,
`BoardSummary`, `Ping`, `Pong`, `LineLogBatch`, `ScreenSnapshot`,
`ScrollbackPageResponse`, `InputAck`, `InputStatus`, `PanelFileChunk`,
`FolderListReply`, `ProtocolError`) and every
blob or row read back from `SyncSubscriberCache` is untrusted input.

- The location button on the Welcome start page can open a form or the
  existing list of homes. It submits no pairing data, selects no home,
  changes no role and starts no local home. The existing controls own
  those decisions. A remote name is display text only.
- A hub can echo, delay or omit its heartbeat reply. The subscriber accepts one reply
  for the outstanding ping on the authenticated socket. It matches both the sequence
  and the echoed timestamp. It measures elapsed time on the local monotonic clock.
  The subscriber keeps at most 256 observations in memory. The graph has no control
  over connection timeouts, retry policy or device permissions.
- Input latency tracking (`crates/horizon-core/src/sync/latency/input.rs`) reads only
  local monotonic `Instant` timestamps on the away device and never trusts peer
  clocks. It keeps at most one pending echo or browser probe in flight per panel,
  caps pending delivery entries at 64, caps rolling samples at 200 per metric
  over 60 seconds, drops expired or rejected probes, and clears pending entries
  on disconnect and reconnect. It performs no disk I/O and has no control over
  protocol timeouts, retry policy, or device permissions.
- **Received home health stays in RAM only, clears on disconnect, and avoids steady-state UI wakeups (`SYNC-208`).**
  `NodeHealthSubState` (`crates/horizon-core/src/sync/subscriber/node_health.rs`)
  stores sanitized `HomeHealth` snapshots per online `node_id` in memory from
  live `BoardSummary` and `Pong` frames (`SyncSubscriber::node_health`), capped
  at `MAX_SYNC_NODES` (`32`) and restricted to nodes that `BoardSummary`
  reported online. The worker sets `node.health = None` on the `BoardSummary`
  copy that it writes to `SyncSubscriberCache` SQLite, so the offline cache
  stores zero live CPU or memory numbers. All entries clear on session disconnect or `store_id` change,
  and `load_snapshot` and offline `board_summary` also clear `node.health`.
  `set_health_level_wake` runs outside the subscriber lock only when a node's
  evaluated `HomeHealthLevel` or badge changes. Steady `Healthy` `Pong` frames
  cause zero idle window wakeups unless `set_live_health_wake` is set. Home
  health numbers are untrusted display hints and give no authority.
- **Event-driven wakeups read local queue state only and preserve all bounds (`SYNC-109`).**
  `horizon-sync-sub` polls its WebSocket and a per-session `mio::Waker` through
  `crates/horizon-core/src/sync/ws_poll.rs` and `crates/horizon-core/src/sync/subscriber/connection.rs`.
  The wakeup reads only local in-memory dirty flags, staged queue lengths, and
  monotonic timer deadlines. A peer cannot make the away device wake faster than
  the inbound frame stream or bypass outbox capacity, role checks, or frame size
  bounds. `update_panel` applies received terminal deltas to attached in-memory
  `SyncMirrorHandle`s before it writes `SyncSubscriberCache` so cache disk I/O
  does not delay typing echo. When `enqueue_mem` or `enqueue_mem_raw_chunks`
  stages an outbound input, it sets an atomic `input_pending` flag, and
  `read_inbound` exits its 16-frame loop after the current frame. Inbound frames
  stay in strict arrival order, and each outbound flush cycle still advances
  inbound work by at least one frame so continuous input never starves
  catch-up.
- **Dead-link probing reads only local monotonic timers and hub RTT samples, and bounds probe rate (`SYNC-113`).**
  `DeadLinkProbe` (`crates/horizon-core/src/sync/subscriber/dead_link.rs`) reads
  only local monotonic send times of unacknowledged outbound `ClientInput`
  frames (bounded by `MAX_PENDING_INPUTS_PER_DEVICE`), the local hub RTT
  (`HubPings::dead_link_rtt`), and the local monotonic time of the last inbound
  frame. The hub RTT is the larger one of the p95 from `HubLatencyHistory` and
  the newest answer time on this connection. That time starts as the time from
  the `Hello` to the `Welcome`. The away device measures it on its own clock,
  never trusts peer clocks and adds no protocol field. It sends a
  probe `Ping` only when unacknowledged input is at least `ack_probe_after`
  (`clamp(3 x hub RTT, 1.5 s, 6 s)`, or `6 s` with no samples) old and no
  `Ping` is in flight. A hub that delays its answers can make this limit longer,
  but never longer than 6 s. This is not new, because the p95 follows the
  answers of the hub too. Any inbound frame clears an active probe, and a
  per-connection cooldown (`last_probe_sent_at`) guarantees that a hub cannot make the
  away device send more than one probe `Ping` per `ack_probe_after` even if the
  hub sends other frames without `InputAck`. An unanswered probe ends only the
  current session with `SyncConnectionFailure::Unreachable` and reason
  `"no answer from the hub"`, records the outage in `HubLatencyHistory`, and
  reconnects with `reconnect_min`.
- **Each byte from the hub keeps the session (`SYNC-193`).** For the silence limit
  of 25 seconds, the away device counts a byte also when its message is not
  complete
  ([decision 40](../../architecture/device-sync.md#40-each-byte-from-the-hub-counts-for-the-silence-limit-sync-193)).
  A hub that sends one byte in each 25 seconds thus keeps the session open. This
  is not new, because a `Pong` has the same effect. A byte does not answer the
  probe `Ping` of the dead link rule. The client uses no part of a message before
  it is complete. The size limit of a WebSocket frame also applies to a frame that
  is not complete. A byte counts one time, when `WsPoll::read` takes it from the
  socket. An error or the end of the connection does not count.
- **A slow answer keeps one page request (`SYNC-199`).** A hub or a home that sends
  the parts of an older page slowly keeps the request of that panel open. The limit
  is the number of parts: a page has at most `16` ordered parts, each part counts one
  time, and each wait is at most 90 seconds (60 seconds and the backoff). A part that
  is not the next one of the request that waits starts no new wait. A hub that does
  not answer can only raise the answer time to 60 seconds, and only for the current
  connection. The request holds one place in the state of its own panel. It does not
  stop the live tail or the requests of other panels.
- **Configuration, credential handling, and transport bounds run before traffic.**
  `SyncSubscriberConfig::validate` checks the `ws://` hub URL, refuses
  `DeviceRole::Unspecified`, empty `cache_path`, invalid `device_id`
  (`validate_sync_id`), invalid optional `node_id` (and non-empty `node_id` for
  non-`Full` roles), and invalid timers. It checks `validate_token_format` for
  `BearerToken` credentials and `validate_pairing_code_format` for `PairingCode`
  credentials.
  `SyncSubscriberAuth` and `SyncSubscriberConfig` redact credentials in `Debug`,
  store bearer tokens and pairing codes in `Zeroizing` buffers, and mark
  `Authorization` and `X-Horizon-Pairing-Code` HTTP headers sensitive via
  `set_sensitive(true)`. During `PairingCode` redemption, `connect_sub_ws` sends
  `X-Horizon-Node-Id` when `node_id` is non-empty so the hub binds the device's
  node grant, while keeping `Hello.node_id` empty for the subscriber session.
  When a single-use pairing code is redeemed, `connect_sub_ws` validates
  `X-Horizon-Device-Token` with `validate_token_format` and switches to bearer
  authentication immediately after the HTTP 101 upgrade so a mid-handshake drop
  never strands the redeemed credential. Plaintext bearer tokens stay in memory
  (`redeemed_bearer_token`) and are never written to the SQLite cache file.
  `crates/horizon-core/src/sync/away_pair.rs` is the one pairing path of an
  away device: the Device Sync window and `horizon home join` both use
  `start_away_pair`, `away_pair_progress`, `apply_away_pair` and
  `late_home_name`. The caller writes the redeemed token only with
  `Config::write_home_sync_token` (`0600`)
  and never logs or prints the token or the pairing code.
  When `SyncSubscriberConfig::adopt_granted_role` is `true`, `connect_sub_ws`
  reads `X-Horizon-Device-Role` on HTTP `101`, adopts only `full` or
  `view_and_approve` before `Hello`, and ignores unknown header values. When
  `adopt_granted_role` is `false` (default), `connect_sub_ws` ignores
  `X-Horizon-Device-Role` and sends the configured `role` in `Hello`. After
  `Welcome`, `SyncSubscriber` records `Welcome.role` in `granted_role`, reports
  it from `role()` and `granted_role()`, and enforces it on outbound inputs in
  `enqueue_mem`.
  `SyncSubscriber::last_error`, `SyncSubscriber::last_failure`, and
  `SyncPublisher::last_error` record transport, HTTP upgrade, handshake, and
  `ProtocolError` failures in memory and clear them on a successful `Welcome`.
  `SyncSubscriber` derives typed `SyncConnectionFailure` causes
  (`RefusedPairingCode`, `RemovedDevice`, `Unreachable`, `Other`) locally from
  existing HTTP 401/403 status codes, credential mode, and transport errors with
  no new hub protocol messages. Terminal auth failures (`RefusedPairingCode` and
  `RemovedDevice`) park the worker on its condvar until shutdown or an explicit
  retry so rejected credentials do not trip hub rate limits or exhaust active
  pairing-code attempt budgets, and `SyncSubscriber::retry_now` wakes reconnect
  backoff with a condvar with no UI-thread I/O.
  `SyncHomeService::online_away_device_count` reads only the hub's in-memory
  session map with zero SQLite I/O on the UI thread.
  `connect_sub_ws` caps frames at
  `MAX_FRAME_BYTES + 4_096` and sets bounded timeouts and `socket2` TCP
  keepalive (`15` s idle, `5` s interval). When a developer turns on an
  in-process simulated link (`SyncSubscriber::set_simulated_link`, `SYNC-122`),
  `connect_sub_ws` starts a loopback-only single-accept `horizon_netsim::LinkProxy`
  (`127.0.0.1:0`) for that session, connects the TCP stream through it while
  keeping the WebSocket URL, `Host` header, and auth headers unchanged, and
  drops the proxy when the session ends. `SimulatedLinkRequest` supports
  canonical profiles, validated custom `LinkSpec` runs, and schedules of `1` to
  `16` steps. Total duration clamps to `1` minute through `8` hours (default `1`
  hour). Simulated link state stays in memory only and never writes to disk. One
  bounded `Arc<LinkMetrics>` collector stays shared across reconnects and
  schedule steps, and a replacement starts a fresh collector. `SyncSubscriber`
  also provides `stop_simulated_link`, `simulated_link_report`, and
  `reset_simulated_link_measurements`, and reconnects on step change, stop,
  clear, or expiry. See
  `docs/review/trust-boundaries/sync-link-simulator.md`.
- **Private per-row SQLite cache enforces `0600` permissions, `store_id` resets, and TTLs.**
  `SyncSubscriberCache::open` refuses symlinks, non-regular files, and Unix file
  modes wider than `0600` (creating parent directories with `0700` and new cache
  files with `0600`), sets `WAL` mode and a `5_000` ms `busy_timeout`, and rejects
  a mismatched `device_id`. Stored `BoardSummary`, `ScreenSnapshot`, and
  `ClientInput` blobs pass `decode_and_sanitize_envelope` on read and write. When
  the subscriber is offline, `load_snapshot` and `SyncSubscriber::board_summary`
  clear `online = false` on every cached node so stale presence is never reported
  as live. When `Welcome.store_id` differs from the cached `store_id`,
  `apply_welcome` atomically deletes `cached_board`, `cached_panels`,
  `cached_scrollback`, `input_outbox`, and `dismissed_panels`, and resets
  attached `SyncMirrorHandle`s and in-memory dismissed state.
  `load_dismissed_panels` validates each `dismissed_panels` row with
  `validate_sync_id`, skips malformed rows, and caps the loaded set at
  `MAX_DISMISSED_PANELS` (`1_024`). `SyncSubscriber::dismiss_panel`,
  `reopen_panel`, and `reopen_all_panels` validate identifiers in memory,
  enforce `MAX_DISMISSED_PANELS`, and stage `DismissedOp` entries for
  `horizon-sync-sub` to write to SQLite off the UI thread (including on offline
  wakeups and worker shutdown). Whenever `horizon-sync-sub` applies a live
  `BoardSummary`, it atomically prunes stale `dismissed_panels` rows (and
  in-memory dismissed keys / pending dismiss ops) only for nodes reported
  `online = true` whose live summary carries a non-empty panel catalog and
  omits those panel IDs, so offline nodes and empty-catalog home-restart
  transitions preserve dismissals for surviving `panel_id`s.
  `SyncController::poll_sync` also withholds local catalog publication until
  `startup_receiver` finishes restoring local panels.
  `SyncSubscriberCache` is owned exclusively by the `horizon-sync-sub` worker
  thread after `SyncSubscriber::start` hydrates initial snapshot state, and the
  shared `SubscriberMem` mutex is never held across SQLite or WebSocket I/O.
  `enqueue_input`, `send_board_action`, and `attach_mirror`'s input sink validate
  payloads, `DeviceRole` authorization (`authorize_input_for_role`, denying
  `BoardAction` on `DeviceRole::ViewAndApprove`), `effective_input_ttl_ms`, and
  `MAX_PENDING_INPUTS_PER_DEVICE` (`64`) purely in memory, recording rejections in
  `last_input_error` and staging accepted `ClientInput` frames for `horizon-sync-sub`
  to persist to SQLite off the UI thread (including on offline wakeups and worker
  shutdown).
  The subscriber marks unacknowledged rows past `created_at_ms + ttl_ms` as `InputOutcome::Expired`.
  An acknowledged row keeps its slot until the hub supplies its result.
  The subscriber commits each result to SQLite before it answers the next application `Ping`.
  On reconnect to the same store, it can query up to 64 acknowledged sequences with missing results.
  It archives a row as **outcome unknown** only after a matching, negotiated reply identifies that sequence as pruned.
  The subscriber clears the payload and releases the slot. It keeps the newest 256 completed rows as history.
- **Mirror write receipts observe existing records.** The caller receives the exact
  range allocated during one accepted write. The subscriber checks its local
  outbox generation and matches the device, node, panel and every sequence before
  reporting delivery. Changing stores invalidates outstanding receipts before
  sequence numbers can repeat. Missing or pruned outcomes and cumulative
  acknowledgements cannot establish delivery. A receipt contains no payload,
  cannot be loaded from a peer and confers no right to repeat the write.
  A partial failure can leave some bytes in the terminal.
- **The workspace prompt targets the current home board.**
  `CreateWorkspace` sends the path from the prompt to that home. The prompt
  uses no directory search on the away device. A board switch closes the
  prompt. The subscriber shows a non-empty `Delivered` detail once in the
  Sync notice. It shows the detail as text.
- **Mirrored browser frames decode off the UI thread with zero disk persistence and strict local-host matching.**
  `SyncSubscriber` sends `BrowserWatch` only for explicitly requested targets
  (capped at `MAX_BROWSER_WATCH_TARGETS = 16`). Inbound `BrowserFrame` payloads
  never write to `SyncSubscriberCache` SQLite; `decode_browser_frame_rgb` checks
  JPEG header dimensions against `MAX_BROWSER_VIEWPORT_WIDTH` (`1_920`) by
  `MAX_BROWSER_VIEWPORT_HEIGHT` (`1_200`) before allocating RGB buffers on
  `horizon-sync-sub`, writes decoded RGB8 directly into the attached
  `FrameSlot`, applies or clears optional `BrowserFrame.scroll_overlay` (field
  `12`, already validated against finite `[0.0, MAX_COORDINATE_MAGNITUDE]`
  offsets and `(0.0, MAX_COORDINATE_MAGNITUDE]` spans in
  `horizon-sync-protocol`) on `SyncBrowserMirrorHandle` in memory only (no disk
  persistence and no execution or permission authority), and replies with
  `BrowserFrameAck`. When `BROWSER_VIDEO_ADVERTISED`
  is enabled, `browser_video_codec_allows_h264` permits H.264, and the subscriber's
  `DeviceVideoLibraryManager` is ready, `SyncSubscriber` advertises
  `browser-video-v1` in `Hello`, rewrites `BrowserWatchTarget.preferred_format` to
  `H264`, and decodes inbound Annex B H.264 browser frames on `horizon-sync-sub`
  through `OpenH264DeviceDecoder` (`crates/horizon-core/src/sync/device_video/decoder.rs`)
  and `SessionBrowserVideo` (`crates/horizon-core/src/sync/subscriber/browser_video.rs`).
  All H.264 access unit bytes from a paired home are untrusted input (the hub checks
  only the Annex B start code, byte cap, and `stream_id > 0`). Guarantees: no input
  causes a panic; `OpenH264DeviceDecoder` checks decoded width and height against
  `1..=MAX_BROWSER_VIEWPORT_WIDTH` (`1_920`) and `1..=MAX_BROWSER_VIEWPORT_HEIGHT`
  (`1_200`) before allocating one RGB8 buffer of `width * height * 3` bytes; every
  library error is returned as a typed `DeviceVideoError`; a delta before a key frame,
  a `frame_rev` gap, a new `stream_id` delta, or a decode error resets that panel's
  `H264PanelDecodeStream` to wait for a key frame without replacing the last good
  picture and raises `key_frame_epoch` at most once per second; every frame is still
  acknowledged; an H.264 frame that arrives when no decoder can exist is acknowledged
  and dropped without panicking; unwatched panels and ended connections drop their
  decoder state; and `3` consecutive decode failures on one panel mark the
  subscriber's `DeviceVideoLibraryManager` failed and reconnect once without
  `browser-video-v1` so JPEG is used until the app starts again. Because
  `BROWSER_VIDEO_ADVERTISED` is `true` by default, an away desktop with
  `sync.device_mirror.video_codec == auto` downloads and loads the pinned vendor
  OpenH264 library off the UI thread on the first watched browser panel; setting
  `video_codec: jpeg` (or `BROWSER_VIDEO_ADVERTISED = false`) omits
  `browser-video-v1`, asks for JPEG, and never fetches the runtime library.
  Away-side picture format status (`SYNC-126`,
  `crates/horizon-core/src/sync/browser/picture_status.rs`) observes only
  validated `Welcome` capabilities, local runtime state, and decoded frame
  formats; it uses fixed static reason strings, performs no allocation on read,
  never alters decode, key-frame, or ACK behavior, clears on unwatch and
  disconnect, and returns `None` if `BROWSER_VIDEO_ADVERTISED = false`. The view
  menu (`SYNC-129`, `crates/horizon-ui/src/browser_widget/mirror_menu.rs`) reads
  `BrowserPanelState::sync_mirror_picture` only while open and renders the
  format and static reason text as read-only labels. `match_local_browser_host_ref`
  accepts a remote `BrowserHostRef` only when both `ssh_target` and `profile`
  match this computer's own locally configured `BrowserHostConfig` exactly,
  never opening SSH to untrusted targets.
- **A browser start returns fixed instructions.** A browser driver can put
  paths or private process output in an error. For a local browser launch
  from an away device, the home returns a fixed message for the engine.
  The local window uses the same rule. Do not copy the error to the notice
  or the cleanup log. A pending launch can complete only for the original
  device and input sequence in the same configuration generation. A panel
  with a different local ID cannot confirm startup. After eight seconds,
  delivery confirms creation only. An unknown result never starts a second
  browser. This rule does not check page navigation or provider access.
- **The view menu of a mirrored browser panel sends only an engine that the home published, and shows hub text as text.**
  `MirrorEngineOffer::from_meta` (`browser/sync_mirror.rs`) reads the untrusted
  `BrowserPanelMeta.engine` and `available_engines` of the panel. It maps only
  Chromium and Firefox, ignores unknown values, and gives no choice when the
  home published no engine or when the meta has a `browser_host_ref`. The menu
  (`crates/horizon-ui/src/browser_widget/mirror_menu.rs`) offers an engine only
  to a `Full` device. `app/sync/actions/mirror_engine.rs` examines the role and
  the offer again before it sends, and sends one `SetBrowserEngineAction` for
  one choice through `SyncSubscriber::send_board_action`. The home and the hub
  make the decision: this device shows their `InputStatus` outcome, and the
  detail, which protocol validation limits to `MAX_LABEL_CHARS`, as a text
  label. A switch without an outcome is shown as failed after 45 seconds. When
  the away desktop infers a failed or unchanged engine switch from
  `BrowserPanelMeta.engine`, it builds the notice text locally from two local
  `BackendKind` names and includes no text from the home. The
  picture quality presets (`sync/mirror_quality.rs`) set `max_fps` and
  `quality` of the `BrowserWatchTarget` to fixed values inside the protocol
  bounds; no value from the hub goes into a watch request. The choices stay in
  memory for the life of the panel and are not written to disk.
- **A mirrored browser panel requests a page size only after a use of the panel, inside fixed bounds, and never in a loop.**
  `MirrorPageSizeState` (`crates/horizon-core/src/sync/mirror_page_size.rs`) reads the untrusted
  `BrowserPanelMeta.viewport_width`, `viewport_height` and `viewport_control`
  of the panel only to compare them with the size that this device requested,
  to show them as numbers and to turn the choices off. No value from the hub goes into a request: the
  requested size is the content area of the local panel, at least 320 by 120
  and inside the protocol bounds, or one of two constants. A request needs a focus
  of the panel after a click in the window, a click in the page or a choice in
  the menu on this device, and the `Full` role; `SyncBrowserMirrorHandle::dispatch_command` examines the role
  again. One use gives one `BrowserViewportResize` for one size, and a new
  panel size must hold 300 ms. A home or a hub that publishes a different size
  ends the claim of this device, so a hostile size cannot make this device
  send requests: the next request needs a new use of the panel. A request that
  the home does not publish in 6 seconds ends the claim in the same way. For a
  home that publishes no `viewport_control`, this device sends one request for
  one use of the panel or one new panel size, and reads no size. It
  does not guarantee that the home applies the size; the home decides. The
  choice and the claim stay in memory for the life of the panel.
- **Panel file fetches run off the UI thread, require server capability and `Full` role, and never write to SQLite.**
  `SyncConfig.allow_panel_file_fetch` defaults to `false` for new and existing
  homes. `SyncSubscriber` records `CAPABILITY_PANEL_FILE_FETCH_V1` from
  `Welcome.capabilities` (`supports_panel_file_fetch`). `request_panel_file`
  validates identifiers and path syntax in memory, returns
  `PanelFileFetchError::Unsupported` without sending any frame when the home did
  not declare the capability, returns `PanelFileFetchError::RoleDenied` for
  non-`Full` roles, and allows at most one active fetch at a time.
  `SubscriberFileFetchState` (`crates/horizon-core/src/sync/panel_file_client.rs`)
  checks sequential `seq`, `total_size <= MAX_PANEL_FILE_BYTES` (`20 MiB`),
  allowed MIME type, and leading magic bytes on `seq == 0`, maps
  `PanelFileOutcome::Disabled` to the distinct `PanelFileFetchError::Disabled`
  variant, replies with `PanelFileChunkAck` for 1-in-flight pacing, drops
  buffers when the handle drops or the socket disconnects, and writes zero file
  bytes to `SyncSubscriberCache`.
- **A removal of another away device needs a listed pairing and one click for each send (`SYNC-235`).**
  `remove_paired_device` (`crates/horizon-core/src/sync/subscriber/paired_devices.rs`)
  sends only a device ID and a pairing time that the last `PairedDevicesReply`
  of this connection holds, and never this device. One removal is open at a
  time. A disconnect drops the list, the open request and a removal that did not
  go out, so no removal goes to another home or after a new connection. The
  client accepts a reply only for its newest request. It ignores an older reply,
  and a reply that it did not ask for ends the connection. Names from the home
  are only display text. The popover asks for a confirmation before each removal
  (`crates/horizon-ui/src/app/sync/ui/popover/connected_away/paired_devices.rs`).
- **Away folder list requests validate every untrusted reply, enforce limits, and never touch the local filesystem (`SYNC-138`).**
  `SyncSubscriber` declares `CAPABILITY_FOLDER_LIST_V1` in `Hello` and records
  it from `Welcome.capabilities` (`supports_folder_list`).
  `request_folder_list` and `request_folder_list_with_wake`
  (`crates/horizon-core/src/sync/subscriber/folder_list.rs`) validate `node_id`
  and `path` in memory and return `HomeOffline`, `HomeTooOld`, `RoleDenied`, or
  `Invalid` without a wire frame when the connection, hub capability, role, or
  arguments do not permit the request. `SubscriberFolderListState`
  (`crates/horizon-core/src/sync/folder_list_client.rs`) allocates unique
  request IDs per connection, supersedes an older open request for the same
  consumer with `Superseded`, bounds open requests to
  `MAX_INFLIGHT_FOLDER_LIST_REQUESTS` (`4`), serializes outbound wire frames to
  one in flight at a time, enforces a `5` s time limit (`TimedOut`), resolves
  all open handles to `HomeOffline` on disconnect or reconnect, and frees a
  slot when its handle drops. Every inbound `FolderListReply` is untrusted. The
  client matches both `node_id` and `request_id` against an open request, drops
  unmatched or expired replies, re-validates `home`, `path`, `parent`, entry
  count (`MAX_FOLDER_LIST_ENTRIES`), entry names (`validate_folder_entry_name`),
  recent count (`MAX_FOLDER_LIST_RECENT`), recent paths
  (`validate_folder_abs_path`), and empty payload fields on non-`Ok` outcomes,
  returns `FolderListError::Invalid` with a `tracing` warning on malformed
  replies without a panic, writes zero bytes to `SyncSubscriberCache`, and
  never accesses the local filesystem with a path from a reply.
- **Away repository clone requests validate every untrusted reply and event, bound in-flight work, keep running clones across disconnect, and never touch the local filesystem (`SYNC-144`, `SYNC-145`).**
  `SyncSubscriber` declares `CAPABILITY_REPO_CLONE_V1` in `Hello` and gates
  `request_repo_search`, `request_repo_clone_probe`, and `start_repo_clone`
  (`crates/horizon-core/src/sync/repo_clone_client.rs`,
  `crates/horizon-core/src/sync/subscriber/repo_clone.rs`) on connection state,
  `Welcome` capability, `DeviceRole::Full`, and protocol bounds before sending.
  See `docs/review/trust-boundaries/sync-repo-clone.md`.
- **A click on a file path in a mirrored panel shows only a checked image or PDF from the home, under a local name that the home does not select.**
  The terminal widget (`crates/horizon-ui/src/terminal_widget/open_target.rs`)
  gives a Ctrl+click or Cmd+click on a path or a `file://` link in a mirror
  terminal to the UI job (`crates/horizon-ui/src/app/sync/file_open.rs`) and
  starts no local program with that text. A `file://` link ends there with a
  notice. For a path, the job calls `request_panel_file` with the text that
  the panel shows; one fetch runs at a time. Dropping a cancelled
  `PanelFileFetchHandle` clears the subscriber's local in-flight state at once
  so a follow-up click is not blocked as `Busy`. The file is untrusted. The
  subscriber accepts only an allowed type whose signature agrees with the
  first bytes, and at most `MAX_PANEL_FILE_BYTES` (`20 MiB`). The worker
  thread `sync-file-preview` writes the bytes to a new file in a private
  temporary folder (folder mode `0700`, file mode `0600`). The file name
  has only ASCII letters, digits, `-` and `_` from the name on the home (at
  most 40 characters), a random part, and the suffix from
  `FetchedPanelFile::suffix`, which comes from the checked type and not from
  the name on the home. The folder holds the 16 newest files and Horizon
  removes it at exit. The same worker thread decodes a PNG, JPEG, GIF or WebP
  file for the preview window with `horizon_core::picture::decode_preview`:
  the decoders are safe Rust code, the picture is at most 16384 pixels on a
  side, the decoder allocates at most 768 MiB, and the result is at most 4096
  pixels on a side. A file that does not decode shows as a card.
  After the person clicks a PDF path, or selects another page,
  `file_open/pages.rs` asks `pdf_page.rs` for one raster. A Sync worker
  starts the current executable in its internal page mode. This is the
  only automatic process for a preview. It starts with an empty environment
  and a fixed working directory. Its input pipe carries a page number,
  a side limit and the already checked bytes. The child gets no home or
  local path from the job. The child entry in `main.rs` precedes settings,
  logging and UI startup. `pdf_page/render.rs` checks the byte limit and
  PDF signature again and renders only the requested page. It does not
  dispatch scripts, launch URLs or select a program from document data.
  One decoder is active per desktop process. The worker checks the page
  count and both dimensions before allocating up to 25 MiB for RGBA
  pixels (a side of at most 2560 pixels or the device limit). It requires
  exactly those bytes and a successful exit. Closing a preview cancels
  the worker's request. On cancellation, error or an eight-second timeout,
  the worker stops and reaps the child. Failed pages keep the file actions.
  The preview window (`file_open/window.rs`) is a modal dialog. Only a
  button can open a file or folder in a desktop application.
  The save (`file_open/save.rs`) writes the bytes to the Downloads folder of
  the person with `create_new`, so it replaces no file and follows no
  existing link at that name; the name is the same safe stem, a number in
  brackets where necessary, and the checked suffix. The open starts the
  opener of the desktop (`xdg-open` or `open`) with the absolute path of the
  private copy as one argument, and **Show in folder** starts it with the
  Downloads folder. The copy puts the path text of the panel on the
  clipboard. The frame loop only polls the fetch handle and channels. The
  name in the window has no control characters and at most 48 characters. In a mirror terminal,
  `Terminal::clickable_at_point` continues a path after each row that has
  text in its last column, for at most 64 rows in each direction, because the
  mirror grid does not record the soft wraps of the home terminal. The text
  of the rows is content of the home. A wrong join gives a longer path, which
  goes only into the fetch request to that same home.
- **A file drop on a mirrored panel sends the file, never a local path, and types only a checked path from the home.**
  `SyncSubscriber` declares `CAPABILITY_PANEL_FILE_TRANSFER_V1` and
  `CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1` in `Hello` and records them from
  `Welcome.capabilities` (`supports_panel_file_upload`,
  `supports_panel_file_upload_any`). `upload_panel_file`
  (`crates/horizon-core/src/sync/subscriber/panel_files.rs`) returns
  `PanelFileUploadError::Unsupported` and sends no frame when the hub did not
  confirm the transfer capability, returns `PanelFileUploadError::HomeTooOld`
  when the file needs `panel-file-upload-any-v1` and the home did not confirm
  it, returns `RoleDenied` for a role that is not `Full`, and permits one
  transfer at a time, a fetch or an upload. The local file is the person's own
  choice (a drop or a paste), not peer input: `PanelUploadFile`
  (`crates/horizon-core/src/sync/panel_upload_client.rs`) opens only a regular
  non-empty file on the worker thread `sync-file-upload-read` (up to
  `MAX_PANEL_UPLOAD_BYTES` = `2 GiB` of any type when the home supports
  `panel-file-upload-any-v1`, else `MAX_PANEL_FILE_BYTES` = `20 MiB` image or
  PDF, returning `HomeTooOld` for files only the new rule accepts) and streams
  chunks of at most `256 KiB` from the open handle without buffering the whole
  file in memory, stopping with `FileChanged` if the file length changes during
  the send. `SubscriberFileUploadState` sends one chunk for each
  `PanelFileUploadReply` (or up to `PANEL_FILE_UPLOAD_WINDOW` = `8` chunks in
  flight in strict sequence order when `Welcome.capabilities` includes
  `panel-file-upload-window-v1`), and ends the upload on a reply with a wrong
  sequence, on a path before the last chunk, on a last reply without a path,
  on a refusal, on 45 seconds without a reply, on a disconnect and when the
  handle drops. The reply is untrusted. Protocol validation makes
  `saved_path` an absolute path of bounded length without control characters.
  The UI job (`crates/horizon-ui/src/app/sync/file_upload.rs`) types that
  path into the same home panel only after all files of the drop are saved,
  quoted for a POSIX shell by `format_posix_path` and through the paste
  encoder of the mirror terminal. It never types a path of this device into a
  mirrored panel on a drag or file drop, and it types nothing when a file fails.
  A drop or a paste on a mirrored agent panel that shows the Conversation
  view with the conversation document of the home stages a tile in the
  composer tray and types nothing (`panel_accepts_conversation_composer_drops`
  reads the remote document for a mirrored panel). The document only selects
  between the two routes; both routes send the file with the same upload and
  never send a path of this device.
  A file in the composer tray of a mirrored panel uses the same job
  (`crates/horizon-ui/src/app/sync/file_upload/composer.rs`). The tile path is
  the person's own choice and stays on this device. The saved path in the
  reply is untrusted: the job keeps it only when it is not empty, has no
  control character and is at most `MAX_ASSET_REF_BYTES` long, and else
  removes the tile. `mirror_submit_with_home_paths` replaces each tile path
  with its saved path before the write plan of a **Send**, and refuses the
  **Send** with no write when one tile has no saved path. The write quotes
  each path with `format_attachment_ref`. A saved path goes only to the panel
  that the upload named, and this device does not record it in
  `attached_files`, so the home cannot make a file of this device readable
  for the Conversation view. It does not check that the saved path is in the
  upload folder of the home: the home is the peer that the person paired
  with, and the path returns only to that home.
  When a person pastes text into a mirrored panel, the pasted
  text is untrusted clipboard input: the pure parser
  (`crates/horizon-core/src/pasted_paths.rs`) refuses empty text, text over
  `64 KiB`, paths over `4096` bytes, more than `8` non-empty lines, control
  characters and NUL, relative paths, non-local `file://` hosts, invalid
  percent-encoding or non-UTF-8 sequences, mixed backslash-escaped and unescaped
  spaces, and any non-path line (all or nothing). A bounded off-UI-thread worker
  (`crates/horizon-ui/src/pasted_path_check.rs`, queue cap `8`, `250 ms`
  deadline) checks every candidate with `symlink_metadata` (following symlinks
  with `metadata`, matching `PanelUploadFile`) and refuses folders, missing
  paths, sockets, FIFOs, and devices without opening them. For a regular file
  the worker then makes the checks of `PanelUploadFile::probe` (not empty, up
  to `2 GiB` of any type for a home with `panel-file-upload-any-v1`, else up to
  `20 MiB` image or PDF) and reads only the file header; a file that the home
  would refuse stays pasted text. While a pasted-path mirror upload sends or
  shows a failure card (and only before home paths are typed), the card offers
  **Type the original path** so the person can explicitly cancel the upload and
  type the original text instead. The frame loop only polls a channel and the
  upload handle. Only active window chunks are held in memory, and file bytes
  are never written to `SyncSubscriberCache`.
- **Mirrored device frames decode off the UI thread with zero disk persistence and a read-only default.**
  `SyncSubscriber` sends `DeviceWatch` only when `Welcome.capabilities`
  includes `CAPABILITY_DEVICE_FRAMES_V1`, clamping and capping targets to
  `MAX_DEVICE_WATCH_TARGETS` (`16`). Inbound `DeviceFrame` payloads never write
  to `SyncSubscriberCache` SQLite; `decode_device_frame_rgb` validates JPEG
  header dimensions against `3_840` by `2_160`, `MAX_DEVICE_PIXELS`
  (`8_294_400`), and wire geometry before allocating pixels on
  `horizon-sync-sub`, writes decoded RGB8 into `DeviceFrameSlot`, and replies
  with `DeviceFrameAck`. `SyncDeviceMirrorHandle` starts with
  `interactive_enabled = false`, enforces `DeviceRole::Full` and
  `!remote_view_only()`, and routes validated `DeviceAction` commands through
  the bounded outbox. See `docs/review/trust-boundaries/sync-device.md`.
- **Subscriptions are visibility-scoped and mirror terminals run without a PTY.**
  `set_visible_panels` deduplicates valid `(node_id, panel_id)` pairs and caps
  active screen subscriptions at `MAX_SUBSCRIBED_PANELS` (`64`), while
  `request_scrollback_page` bounds pending page requests to `MAX_PAGE_QUEUE` (`64`)
  and `MAX_SCROLLBACK_PAGE_LIMIT` (`512`). `Terminal::spawn_synced_mirror` creates
  an `alacritty_terminal::Term` with `event_sender: None`, `child_pid: None`, and
  clamped grid bounds (`1..=MAX_TERMINAL_ROWS`, `2..=MAX_TERMINAL_COLS`,
  `1..=MAX_SYNC_SCROLLBACK_LINES`). Remote history meter metadata
  (`scrollback_limit`, `history_lines`) received from `BoardSummary` or live
  mirror states is clamped to `1..=MAX_SYNC_SCROLLBACK_LINES` and never lets an
  untrusted hub inflate local grid allocation or override local scrollback paging
  bounds. `PanelMirrorState` runs `sanitize_ansi_sgr_line`
  before `build_mirror_vt_bytes` resets terminal modes (`MODE_RESET`
  disabling mouse reporting, alternate screen, origin mode, scroll margins,
  non-ASCII G0 charsets, cursor-key mode, and autowrap) and
  feeds sanitized text, SGR attributes and OSC 8 links into `ansi::Processor`.
  When the epoch and dimensions match and `base` and `tail` do not decrease,
  `update_panel` builds a small `MirrorUpdate` under `SharedSub` and calls
  `SyncMirrorHandle::apply_mirror_update` without a full state clone. This
  append path runs only when the handle stamp matches `before`, for at most
  `2_048` retained new lines while `front_debt` plus the floor advance stays
  within `512`. Any stamp mismatch or other change returns `NeedsFull`, clones
  the state once, runs a full rebuild with `ESC[3J`, and resets `front_debt` to
  `0`. Panels without attached handles perform zero full clones.
  `SyncSubscriberCache::persist_panel_write` commits each changed delta in one
  immediate transaction with primary-key range deletes, checks the SQLite panel
  header before incremental writes, skips unchanged repeats, and falls back to a
  full rewrite on header mismatch or drift. Limit: the top of the mirror
  history can hold up to `512` stale lines that the home dropped; the screen is
  never affected. `SyncSubscriber::panel_mirror_floor` reads `(epoch, base_line_no)`
  in O(1) without a scrollback clone.
  `ScreenSnapshot.input_modes` is untrusted. Sanitization keeps only the bits in
  `INPUT_MODES_KNOWN`. The mirror resets cursor-key mode, keypad mode,
  bracketed paste and the Kitty keyboard flags on each apply, then
  `input_mode_vt_bytes` builds fixed sequences for those bits only
  (`CSI ? 1 h`, `ESC =`, `CSI ? 2004 h`, `CSI = flags ; 1 u` with flags at most
  31). When an apply has no screen and its epoch is above 0, the mirror builds
  these sequences from the modes that its own terminal has now, which came from
  an earlier sanitized screen of the same panel (`CONV-329`). A home can thus
  keep an old mode on until it sends a screen, but it cannot set another mode
  in this way. Bit 8 (`INPUT_MODE_ALT_SCREEN`) records only a local boolean on the
  mirror so predictive local echo stays off in full-screen programs. The field
  cannot carry other escape sequences, mouse modes or text. The modes change
  only how the away device encodes its own key presses and pastes for the home
  terminal (`SYNC-73`) and whether local echo prediction is suppressed
  (`SYNC-110`).
  The mirror stores a link on its cells. A click opens the URI with the same
  platform handler that a local terminal uses. The handler decides which
  schemes it supports. The label can differ from the target.
  The wire cannot request a clipboard write or a PTY query reply. Mirror
  panels keep the source terminal's exact `(rows, cols)` grid and scale only the
  rendered cell/font metrics inside the panel viewport without sending automatic
  resizes back to the source terminal.
- **Predictive local echo uses only local key events and the local mirror, sends nothing new, and keeps no-echo input hidden.**
  `EchoPredictor` (`crates/horizon-core/src/sync/predict.rs`) runs purely in
  memory on the away device, bounded to `MAX_PREDICTIONS_PER_PANEL` (`64`)
  entries per mirrored terminal panel, and defaults to off
  (`sync.predictive_echo = false`). It sends no protocol frames and writes no
  cache data. It reads only local key events and the sanitized local mirror
  grid, starts in `PredictMode::Hidden` after any non-printable key, control or
  modifier chord, paste, cursor move, resize, mismatch, expiry, or focus change,
  and draws characters only after the home echoes the first character on the
  line, so password prompts and other no-echo input never appear on screen.
  Any untrusted mirror snapshot that disagrees with a prediction or changes the
  cursor row drops all predictions and returns to `PredictMode::Hidden`.
- **Sync UI keeps idle sessions zero-overhead, keeps token files private, keeps I/O off the UI thread, and isolates transient mirrors.**
  `SyncConfig` defaults to `enabled: true` (`HORIZON_SYNC_V2` and
  `HORIZON_SYNC_ENABLED` override in isolated or disabled runs),
  `guided_setup: true` (`HORIZON_SYNC_GUIDED_SETUP` override), and
  `mode: SyncMode::Off` with an empty `hub_url`, an empty `homes` list, and
  `active_home_id: None` (`is_configured() == false`); while `effective_hub_url()`
  is empty and no sync runtime is active, `HorizonApp::poll_sync` spawns zero
  `horizon-sync-*` worker threads and reads or writes zero sync files on disk,
  even if the **Device Sync** popover is opened or local identity fields are
  edited. When an existing installation loads a separate-hub configuration with
  no `mode`, `homes`, or `active_home_id`, `SyncConfig` keeps
  `mode == SyncMode::Off` with `is_advanced_hub_configured() == true` and
  `effective_hub_url()` equal to the configured `hub_url` (even if both
  `publish_local` and `subscribe_remote` are disabled). `effective_hub_url()`
  returns an empty string in `SyncMode::Home` and `SyncMode::Away` so the
  separate-hub runtime never pairs legacy `sync-bearer-token` or
  `sync-node-token` files with a saved home's address; away-mode callers read
  `resolved_hub_url()` together with `Config::read_home_sync_token`. Legacy
  `sync-bearer-token` and `sync-node-token` files remain untouched. `SyncConfig`
  caps `homes` at `MAX_SAVED_HOMES` (`32`), checks each `id` with
  `validate_home_id` (`validate_sync_id` plus rejection of `.`, `..`, `/`, `\`,
  `:`, and NUL), and cleans `name` with `sanitize_label` (`MAX_LABEL_CHARS`).
  `normalize_home_ws_url` accepts `<host>[:<port>]`, `[<ipv6>][:<port>]`, `ws://`,
  or `wss://` with non-zero ports and refuses unbracketed IPv6 addresses, user
  fields, query strings, fragments, whitespace, and control characters.
  `SyncConfig::effective_identity`
  performs zero file I/O on the UI thread: it resolves the OS hostname via
  cached `rustix::system::uname()` (with `HOSTNAME` fallback) and appends a
  short deterministic SHA-256 suffix from `CACHED_MACHINE_ID`, which is
  populated read-only off the UI thread via `SyncConfig::warm_machine_id_cache_async`
  at GUI startup and `SyncConfig::warm_machine_id_cache` on `horizon-sync-ctrl`
  without writing any file to disk. Already-paired installations that upgrade
  with an existing `sync-bearer-token` or `sync-node-token` and blank
  `node_id`/`device_id` pin `SyncConfig::legacy_default_identity` on
  `horizon-sync-ctrl` so existing hub device grants and SQLite caches remain
  valid, while newly paired installations persist their resolved identity on
  token redemption. `SyncConfig::validate`
  checks `ws://` hub URLs, `validate_sync_id` node/device identifiers, and
  `MAX_LABEL_CHARS` (`128`) display names before saving non-secret settings to
  `settings.sqlite` and reconfiguring live without a restart. Pairing codes stay
  in `Zeroizing<String>` draft buffers and are cleared on submission; redeemed
  bearer tokens are written only to `<horizon_root>/sync-bearer-token` (or
  `<horizon_root>/sync-node-token`) via `Config::write_sync_token` (`create_new`
  `0600` temp file, `sync_all`, atomic rename, and symlink/mode checks in
  `Config::read_sync_token`) on the `horizon-sync-ctrl` background thread, never
  to `settings.sqlite` or `runtime_state.yaml`. `Config::read_named_sync_token`,
  `Config::write_named_sync_token`, and `Config::delete_named_sync_token` apply
  the same `0600` non-symlink rules to `<horizon_root>/sync-home-local-token`
  for `SyncHomeService` in `crates/horizon-core/src/sync/home.rs`, and
  `Config::sync_home_token_filename`, `Config::read_home_sync_token`,
  `Config::write_home_sync_token`, and `Config::delete_home_sync_token` isolate
  each saved away-mode home's bearer token in
  `<horizon_root>/sync-home-token-<home_id>` and keep legacy
  `sync-bearer-token`, `sync-node-token`, and `sync-home-local-token` files
  unchanged. When
  `publish_local` is enabled
  with `DeviceRole::Full` and `subscribe_remote` is enabled, `horizon-sync-ctrl`
  starts the single-token fallback `SyncPublisher` (with
  `stop_on_identity_mismatch = true`) only after `SyncSubscriber` receives
  `CAPABILITY_NODE_PUBLISH_GRANT_V1` (`"node_publish_grant_v1"`) in
  `Welcome.capabilities`, so legacy `Full` tokens with empty `node_id` stay
  subscriber-only with no retry loop or false toolbar error while explicit
  `HORIZON_SYNC_NODE_TOKEN` and `HORIZON_SYNC_NODE_DEVICE_ID` overrides continue
  to start eagerly.
  `SyncController` runs `SyncPublisher::start`, `SyncSubscriber::start`, token
  file reads/writes/deletes, and worker `shutdown` on `horizon-sync-ctrl` with
  generation tags so stale worker completions are discarded without blocking a
  UI frame. When sync is configured and failing or refused, the toolbar control
  and **Device Sync** popover surface `status_error`,
  `SyncSubscriber::last_error`, and `SyncPublisher::last_error` in an explicit
  error state. Remote workspaces set `workspace.transient = true` and remote
  panels set `panel.transient = true` (with read-only
  `PanelContent::SyncPlaceholder` for panel kinds without a live mirror) so
  `RuntimeState::from_board_with_detached_workspaces` excludes transient panels,
  transient empty workspaces, workspaces whose panels are all transient, and
  transient `active_workspace_local_id`, `focused_panel_local_id`, and
  `detached_workspaces` references on autosave or unclean exit.
  `SyncController::reap_closed` records closed mirrors in `dismissed`, persists
  them through `SyncSubscriber::dismiss_panel`, and removes empty sync
  workspaces only when they leave `BoardSummary.workspaces` and hold no local
  panels; **Dismissed mirrors** in the **Device Sync** popover lets the user
  reopen dismissed mirrors in the current session or after a restart.
  `RemoteMirrorState` (`sync/prompt.rs`) caches each mirror panel's
  `BoardSummary` attention state, `attention_updated_at_ms`,
  `last_activity_at_ms` (a home-side sort hint for the sidebar order, used
  only when it is not `0`), `agent_update_wait` (a home-side display hint for
  the sidebar `Update` mark and tooltip, `SYNC-150`), the context readout
  (`agent_context_tokens` and `agent_cache_expires_at_ms`, home-side display
  hints that the wire decoder bounds, `SYNC-151`; the mirror compares the
  cache time with the clock of this device, so a clock difference between
  the two computers moves the `cold` mark by that difference), active prompt
  metadata (`active_prompt_id`, `active_prompt_label`, already sanitized and
  bounded by the wire decoder), and ownership link hint (`owner_panel_id`,
  `owner_updated_at_ms`) in memory only. The home catalog planner
  (`sync/catalog.rs`) resolves `owner_panel_id` from in-memory browser and
  device panel owner state with zero disk I/O on the UI thread, excludes
  external actors, self-ownership, closed panels, invisible panels, and
  transient mirrors, and records `owner_updated_at_ms` when ownership changes.
  On the away device, `SyncController::linked_owner_panel` and
  `SyncController::linked_owned_panels` resolve ownership links only between
  live mirror panels on the same `node_id` and never link across nodes or to
  local panels. The link tool of the panel head focuses and reveals only live linked
  mirrors and performs no work when no ownership link exists. The cached
  attention state displays in the Workspaces sidebar (`SYNC-41`), sidebar
  badges, and panel titlebar/border overlays (`SYNC-42`), filtered by
  `BoardViewMode` so mirrors on hidden boards do not leak across views; detached
  mirror windows also reap closed mirror
  `panel_screen_rects` and prune removed workspaces without mutating local
  state. For `DeviceRole::ViewAndApprove` mirrors, `sync/prompt.rs`, `panels.rs`,
  `file_drop.rs`, `lifecycle.rs`, and `terminal_widget` block raw keyboard
  events, clipboard text and image paste, middle-click primary paste, file-drop
  paste, and PTY mouse reports with a dismissible notice while keeping local
  scrollback, selection, copy, and hyperlinks enabled. Active prompts render an
  prompt bar at the bottom edge of the panel, wired to
  `SyncSubscriber::send_prompt_action`. For a `BlockedCause::Permission` prompt
  that has approve and reject bytes, the bar shows **Deny** and **Allow** and no
  reply field. For each other active prompt, the bar shows a **Reply** field and
  **Send** (`SYNC-28`). `BoardViewMode`
  (`sync/board_mode.rs`) filters UI rendering, sidebar, minimap, search, and
  command palette to one board at a time (`RemoteNode` or `Local`) without
  mutating or deleting hidden local workspaces; `RuntimeState` persistence
  continues to save local workspaces and exclude transient mirrors regardless of
  the active view mode. Transient workspaces and
  mirrors are also excluded from local `SyncNodeCatalog` publication and agent
  thread continuation, remote machines from `BoardSummary.machines` render
  read-only metadata in the sidebar (treating `started_at_ms` and
  `last_agent_activity_ms` as home-side display hints, clamping future times
  beyond `MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS` to `0`, and never computing
  billing from them) and open sessions only through
  `BoardAction::OpenMachinePanel` on the owning home node (never opening direct
  SSH from the away device), `FitPanel` leases enforce a single active holder
  per home panel (rejecting another device with `TargetMissing` `"fitted by
  another device"` while the current lease is unexpired, and allowing takeover
  after 300-second expiry while preserving the original dimensions), skip local
  terminal resize commits while leased, renew every 60 seconds from the away
  device (clearing local **Fitted** state if the subscriber stops, the mirror
  goes offline, the role leaves `Full`, a renewal send fails, or the hub/home
  reports a non-`Delivered` `InputStatus`), and restore original terminal
  dimensions on holder release, mirror close, reconfigure/shutdown, or
  300-second lease expiry, remote board CRUD actions (`CreatePanel`,
  `CreateWorkspace`, `ClosePanel`, `RenamePanel`, `MovePanel`, `CloseWorkspace`,
  `RenameWorkspace`, `MoveWorkspace`, `ArrangeWorkspace`) forward from mirror
  workspaces and panels
  to the owning home node on `DeviceRole::Full` devices (without spawning local
  panels inside mirror workspaces, reassigning mirror panels into local
  workspaces, rearranging local mirror workspaces before the home summary
  arrives, or optimistically renaming when a send is rejected; mirror
  workspaces show the home's published `WorkspaceSummary.layout` preset and
  disable arrange controls on `DeviceRole::ViewAndApprove`; home-side
  `MovePanel` preserves arranged workspace presets by swapping slots and
  resizing per preset rules, and accepts a `MovePanel` size from an away device
  after `clamp_coords` (finite, at most `1e6`) and `clamp_panel_size` (a minimum
  size only). A headless home fits the terminal grid to that size. With
  `features.conversation_pty_width` set to `fixed` (default) and
  `features.conversation_view` on, an agent panel that entered Conversation view
  keeps at least 120 columns by 30 rows. With `follow_panel`,
  the terminal follows the panel size. In all modes, `bounded_terminal_grid` caps the grid at 500
  rows and 1000 columns, so a large size cannot make a large PTY (`SYNC-75`); an away device sends a mirror panel's size or position only on
  pointer release and holds its local layout against board summaries for at
  most 3 seconds after the release (`SYNC-74`); home-side
  `CreatePanel` matches a home preset only by exact `(name, kind)`, clears
  preset `args` when a different custom `command` is supplied, and returns
  `TargetMissing` for unmatched `Ssh` presets without borrowing another
  preset's `args` or `ssh_connection`. For a Codex panel with no preset match
  and no command, the home adds only `--no-alt-screen` at this step. The
  home does not use text from the name as a command argument. An explicit
  command or a preset match gets no additional screen option.
  An agent panel that `CreatePanel` or `OpenMachinePanel` starts with
  the default program of its kind starts in the
  automatic approval mode of that program (`agent_auto_mode`:
  `codex --approve-for-me`, `claude --permission-mode auto`, `agy --mode auto`,
  `grok --permission-mode auto`), in which the reviewer and the sandbox of the
  program stay on; the away device cannot select the mode or its arguments,
  Horizon never adds a bypass, `yolo`, skip-permissions or always-approve
  option, and a preset of the home whose arguments select a mode or that has a
  custom command starts unchanged; on a
  `DeviceRole::Full` device every user close of a mirror panel, the `×`
  included, goes through `close_mirror_panel_on_home_instead` and sends
  `ClosePanel` to the home without a local dismiss (`SYNC-78`) when the
  subscriber is online, the last summary shows the home online and the close
  is queued; otherwise the close falls back to a local dismiss, so an offline
  mirror can still be closed, and each subscriber start on a `Full` device
  reopens every local dismiss; a view-only
  device still dismisses locally, and **Close on home** / **Close Workspace on
  Home** are shown only on `DeviceRole::Full` devices; **Restart** and
  **Reconnect** of a mirror panel go through `restart_mirror_panel_on_home`
  from `queue_panel_restart`, which sends `RestartPanel` on a `Full` device with
  an online home through a hub that lists `panel-restart-v1` in `Welcome`
  (`mirror_restart_refusal`; an older hub closes the session on the unknown
  action) and otherwise only shows a notice, so this device never tears
  down a mirror terminal or starts a local program in a mirror panel
  (`SYNC-124`)), and local
  or hub input rejections (`Expired`, `PromptStale`, `RoleDenied`,
  `TargetMissing`, outbox full) surface as explicit dismissible notices.

- A shortcut that tidies a remote row uses the selected node's published
  workspace origins and panel rectangles. It checks the granted role, the
  active connection and the store identity. It queues existing arrange and
  absolute move actions for the attached workspaces within the reliable
  input limit. Each device renders the resulting home summary.
- **The saved view of a home board keeps bounded catalog values, and uses them only to select a view.**
  The session file of an away desktop keeps, for each home, the pan and the
  zoom of the main window, the ID, the name and the frame of each mirror
  workspace, and the ID of the focused mirror panel
  (`RuntimeState.board_views`, `crates/horizon-core/src/view_restore.rs`).
  These values come from a validated board summary. One view keeps at most 256
  workspace frames and the file keeps the views of at most 8 homes, the newest
  first. On the next start, `plan_view_restore` compares the saved IDs and
  names with the live board and does arithmetic on the frames: it ignores a
  frame or a centre that is not finite, limits the zoom to the normal range,
  and replaces a view that shows no workspace with a fit of a live workspace.
  The restore runs one time for each home in a run, and one more time when
  the first board came from the offline cache; a pan or a zoom of the person
  in between cancels the second one, so a home cannot move the view again
  with later summaries.
  A saved value is never a path, a command or input for a panel, and a home
  cannot select the view of another home or of the local board. Not
  guaranteed: that a home which gives a workspace the name of another one
  does not move the view to that workspace.
- **The home sets the initial size of a new terminal.**
  `CreatePanel` uses the panel rectangle after the home applies its workspace
  layout. The home calculates the columns and rows before it starts the PTY.
  With `features.conversation_pty_width` set to `fixed` (default) and
  `features.conversation_view` on, an agent panel that opens in Conversation view
  starts at 120x30 or larger. With `follow_panel`, the terminal follows the panel size.
  The Sync screen limits (`bounded_terminal_grid`) bound that allocation. A fit
  lease starts only with **Fit to this device**.

## Direct desktop on an away device (SYNC-217)

- Treat a retired `desktop-stream-<uuid>` panel as offline, even on
  a cached board. Never send an action for that panel from an old
  outbox. A cached picture and a claimed control flag cannot start
  a viewer. Require a new direct share after an
  upgrade. See [SYNC-218](../../architecture/device-sync.md#retired-desktop-relay-sync-218).
- A panel ID, the cached board and the owner link give no access.
  Require the negotiated capability, the current live board, a
  connected Device on an online node and an explicit watch.
  Keep a direct target out of terminal, browser and Device watches
  on the hub. Reject direct input before a sequence number or
  an outbox record exists.
- Generate a new 32-byte proof for each request. Send only its SHA-256
  digest through Sync. Keep the proof, grant and endpoint out of
  settings, logs, status messages and the board cache. Use only a
  current reply for the exact node, panel and request. Reject a
  higher permission, a reserved address or an invalid certificate digest.
  Do not retry on a relay.
- The grant sets an upper limit. Require the current **Full access**
  role and the explicit **Interact** choice on the registered mirror.
  Require a fresh image before that choice. Never route a direct
  command through the general device action queue.
- One renewal can wait for a reply. A reply after the deadline
  cannot renew a connection. Check the same grant under the subscriber
  lock at image publication and removal. Notify the UI outside the lock.
  Clear the image and control on loss of the grant or the last watch.
  A disconnect invalidates all pending replies. A new connection
  requires a fresh proof and a new choice of **Interact**.

See the [direct viewer procedure](../../testing/procedures/direct-desktop-viewer.md).
The [device boundary](sync-device.md) covers the helper and the transport.

## Home setup, pairing links, and tailnet discovery

Each pairing code, pairing link, `tailscale status --json` report, and peer
probe reply is untrusted input.

- **The home service runs off the UI thread with a private store and private listeners.**
  Before the person selects a role in **Device Sync** (`choose_role.rs`), Horizon
  starts no sync worker thread and writes no sync file. On a home,
  `home_ctrl.rs` dispatches `SyncHomeService::start` (`crates/horizon-core/src/sync/home.rs`)
  on `horizon-sync-ctrl`, which
  starts `horizon-hub` in the Horizon process on `sync-home.sqlite` (`0600`) and
  stores the `HOME_LOCAL_DEVICE_ID` bearer token in `sync-home-local-token`
  (`0600`) through `Config::write_named_sync_token`. `ActiveHomeCode` keeps the
  active pairing code and `horizon://pair` link in `Zeroizing` memory buffers
  with redacted `Debug` output for `popover/home.rs`, and keeps the encoded
  `PairingQrMatrix` in a `Zeroizing` module buffer with redacted `Debug` output.
  The QR code carries the same single-use pairing secret as the pairing code.
  `popover/home/qr.rs` caches its GPU texture by the link string in
  `PairingQrCache`, paints it dark on light only while the code is active and
  unexpired, and drops both the matrix and cached texture when the code expires,
  is redeemed, is replaced, or the home stops. `resolve_home_listen_addrs`
  binds `127.0.0.1` first and adds only non-wildcard tailnet addresses of the
  computer, never `0.0.0.0` or `::`. `SyncHomeService::devices` omits
  `HOME_LOCAL_DEVICE_ID`. `SyncHomeService::revoke` (**Revoke**) and
  `SyncHomeService::stop` (**Stop being home**) run on `horizon-sync-ctrl`,
  disconnect affected sessions at once, and keep paired device records in
  `sync-home.sqlite`.
- **Terminal and clipboard text is untrusted, including text from a saved home.**
  A click on a `horizon://` target goes to `PairingLink::parse` before the
  desktop opener or the home file request. A clipped `//pair?` target with
  a code fails this check. A parse error shows a fixed message. The click
  handler does not log the target or put it on the clipboard.
  A valid link opens the same confirmation for plain text, an OSC 8 label,
  an encoded address and a paste in the pairing field. It shows the parsed
  destination and hides the code. A discovery refresh cannot change that
  destination. No click on terminal output authorizes a connection.
  **Pair & Connect** sends the code and device name. A local home, a busy
  controller or advanced setup refuses the terminal request.
  The home sets the role. A refused code keeps the previous credentials.
  Only the live board of the accepted pairing with a saved token can show
  the green confirmation. This does not prove who printed the link or who
  controls the address. Terminal history, mirror caches and the clipboard
  can already contain the original text.
- **Pairing codes and pairing links stay in memory with strict field checks.**
  `PairingLink::parse` (`parse_pairing_link`) and `parse_pairing_input` parse a
  pairing link of the form `horizon://pair?home=<host>[:<port>]&code=<code>` in
  memory, and Horizon adds no URL handler to the platform. The parser requires
  the exact `horizon://pair` prefix with no user field, path, fragment,
  duplicate query key, or unknown query key. It checks `<host>` as a host name,
  IPv4 address, or `[<ipv6>]` address with no initial `-`, space, or control
  character, refuses an unbracketed IPv6 address, and adds brackets in
  `format_pairing_link`. It checks an optional `<port>` as a non-zero TCP port
  and checks `<code>` as an eight-character pairing code. The pairing controller
  keeps the pairing code in a `Zeroizing` buffer, redacts it in `Debug`, and
  never writes a pairing code, pairing link, or pairing QR matrix to disk.
  `PairingQrMatrix::encode` (`crates/horizon-core/src/sync/pairing_qr.rs`)
  enforces the same `MAX_PAIRING_LINK_LEN` (`512` bytes) cap before encoding at
  error correction level M.
- **Tailnet discovery and peer probes run on a worker thread without secrets.**
  `discover_home_tailnet` runs `tailscale status --json` directly with no shell
  and closed standard input (with macOS path fallbacks when `tailscale` is
  missing from `PATH`), caps output at `MAX_TAILSCALE_STATUS_BYTES`
  (`16_777_216` bytes), and stops the child after `TAILSCALE_STATUS_TIMEOUT`
  (`3` s). `discover_tailnet_homes` and `SyncHomeDiscovery` run
  `tailscale status --json` directly with no shell, bounded to
  `DEFAULT_TAILSCALE_CMD_TIMEOUT` (`5` s) and `16 MiB` of output.
  `parse_tailscale_peers_json` checks `BackendState == "Running"`, cleans DNS
  names, skips `self_ips`, ranks personal and workstation peers ahead of tagged
  fleet nodes (`prioritized_count`), and caps peers at `MAX_DISCOVERY_PEERS`
  (`1_024`). `SyncHomeDiscovery` streams prioritized peer probe results first
  and then scans the remaining peers off the UI thread with immediate
  cancellation when `cancel()` runs or the handle drops. `probe_peers` uses at
  most `MAX_DISCOVERY_CONCURRENCY` (`32`) worker threads and caps each
  `/sync/probe` check at `timeout` (`DEFAULT_PROBE_TIMEOUT` = `450` ms) and
  `MAX_PROBE_RESPONSE_BYTES` (`4_096` bytes). It checks `horizon_sync_probe == 1`,
  `protocol_version == 2`, and `validate_sync_id` on `node_id`, cleans
  `home_name` with `sanitize_label`, and sends no credential or board data.
  Each saved home on an away device keeps its redeemed bearer token in its own
  `0600` file `<horizon_root>/sync-home-token-<home_id>` validated by
  `Config::sync_home_token_filename` and its own `0600` SQLite cache
  `sync-cache-<device_id>-<home_id>.sqlite`. It leaves `sync-bearer-token`
  untouched, sets `adopt_granted_role = true` on away `SyncSubscriberConfig`
  instances, and uses `resolved_hub_url()` / saved home addresses rather than
  legacy `effective_hub_url()`. When a discovered peer's MagicDNS name does
  not resolve in OS DNS, `run_pair_away_home` falls back on `horizon-sync-ctrl`
  to the peer socket address that answered `/sync/probe`. In `away_ctrl.rs`, a
  switch between saved homes clears the previous home's transient mirrors first,
  and **Unpair** deletes only the selected home's token and cache files on
  `horizon-sync-ctrl`.

## Agent model changes from an away device

`SetAgentModelAction` (board action field `12`) asks the home to change the
model and the effort level of one agent panel. The home runs it in
`crates/horizon-ui/src/app/sync/actions/model_switch.rs` with the plan of
`crates/horizon-core/src/sync/agent_model_switch.rs`. The model ID, the effort
and the panel ID are untrusted.

- **Only catalog values reach the terminal, and only in safe states.** Both the
  remote action and the local picker pass through `decide_model_switch`
  (`crates/horizon-core/src/panel/conversation/model_picker.rs`) and write
  through `HorizonApp::write_composer_pty_bytes`. The home looks up the model
  and the effort in the catalog that it published for the agent kind of the
  panel (reading through the publisher's lock-isolated `AgentModelReader` in
  home mode so home-service lock contention never causes a spurious refusal,
  and clearing the reader on home stop). Before any key goes to the panel, the
  home returns `TargetMissing` for
  a missing panel, and `Refused` with a detail for an unsupported agent kind, a
  value outside the catalog, a working agent, an open permission prompt or
  unrecognized prompt, an open agent menu, an open question, a stopped agent, an
  active alternate screen, unsent text in the agent terminal input field, an
  active Stop-restore clear, or an active change for the panel or for another
  panel that shares its settings file. Protocol validation already refuses a
  value with a space, a control character or a leading `-`, so the agent cannot
  read extra text as a prompt or an option.
- **The keys are fixed and never wipe observed unsent text.** The home sends
  Ctrl-U, the agent's own model command, Escape where the agent opens a
  completion list, and Enter. For an action of an away device, the home reads the
  live terminal directly before Ctrl-U (`SYNC-195`). While the line has unsent
  text, the home sends zero bytes, and after 1 second it refuses. When the field
  is empty, or when the reader does not find it, Ctrl-U guards the start of the
  command line. A key that the agent did not show within 250 milliseconds is not
  seen.
- **Live state is checked before every delayed step.** Before each delayed
  write step, `model_switch_step_state_allowed` examines the live panel state.
  Command steps require `WaitingForInput`, and Claude Code's `Switch model?`
  answer accepts `WaitingForInput` or `PermissionOpen(Parsed)`. If the state
  changes between steps, or if Stop interrupts the panel, the home stops the
  switch with zero further bytes and returns `Refused` (or `TargetMissing` when
  the panel closed). It puts saved settings back only if the agent received a
  key of the change.
- **A change that waits gets the same checks when it goes out.** With
  `SET_AGENT_MODEL_WAIT_WHEN_DONE` the home checks the model and the effort
  against the catalog, answers `Waiting` and keeps the change in memory
  (`crates/horizon-ui/src/app/sync/actions/model_switch/waiting.rs`). It keeps one
  change for each panel, so an away device cannot fill the memory of the home. When
  the agent was idle for 2 seconds, the home checks the catalog and the live state
  again, holds the terminal input of away devices and types the command. An away
  device cannot make the home type while the agent works or a prompt is open. The
  number of tries at an agent that is done has a limit (`SYNC-194`). A change stays
  when the device that sent it loses its access later.
- **The home answers one known question, once.** In a conversation with a
  prompt cache, Claude Code asks `Switch model?` before it changes the model.
  The home sends one Enter only when the screen shows that title and a
  `Yes, switch to` choice that names the requested model. A `Kept model as`
  line gives `Refused` at once, with the detail
  `Claude Code kept the current model`. The home answers no other question.
- **The home reports success only after the agent confirms.** It counts the
  confirmation lines of the agent on the screen before the first key and
  waits up to 8 seconds for a new one. One model change at a time runs for a
  panel, and for each settings file, so two Claude Code or two Agy panels never
  overlap. A missing confirmation gives `Refused` with a detail, and a closed
  panel gives `TargetMissing`. In both cases the home first puts the saved
  settings back, if the agent received a key.
- **Other input to the panel waits.** Text, keys and prompt answers that an
  away device sends to the panel after the model change action wait in the
  publisher until the change has an outcome, and then arrive in their order.
  Without this rule, a message typed during the change went into the middle of
  the model command (`SYNC-123`). The home can start the same hold itself. An
  away device cannot start, extend or end that hold.
- **The default for new sessions does not change.** Claude Code and Agy save a
  model change in their settings file. The home reads the file on a worker
  thread before the first key and puts back the model keys after the agent
  confirms. When no other key changed, the file gets its earlier bytes. When
  the file cannot be read as JSON, the home refuses the change.
- **Not guaranteed:** that the agent accepts the model for the account of the
  person, or that a concurrent edit of the same model keys in the settings
  file survives. The running session of the agent keeps the new model.

- **Mirrored agent briefs render as plain text only.** `RemoteMirrorState::from_summary`
  copies the sanitized `brief_goal`, `brief_now`, and `brief_result` strings
  from `BoardSummary` panels. The desktop sidebar shows `brief_now` (or
  `brief_result` when `Attention::Done`) as secondary text on the panel row and
  shows `Goal`, `Now`, and `Result` lines in hover tooltips. The subscriber
  draws these strings only as plain egui text and never passes them to a shell
  or child command.
- **The agent why renders as plain text only.** `PanelSummary.agent_why`
  (field `39`) reaches the desktop subscriber after protocol validation, which
  sanitizes and limits it. `RemoteMirrorState::from_summary` converts it. The
  why strip shows it only when the conversation document of the panel has no
  message of the person, has older rows above it and has no divider of a
  `/clear` (`CONV-314`). The
  subscriber draws it as plain egui text and never passes it to a shell or
  child command. It carries no line number, so it cannot make the view jump.
  The change does not prove that the text is current: a home can send an old
  message.
- **Mirrored prompt details render as plain text only.**
  `RemoteMirrorState::from_summary` copies the sanitized `prompt_detail`,
  `prompt_tool`, and `prompt_harmless` fields from `BoardSummary` panels. The
  prompt bar shows `prompt_detail` in its hover tooltip as plain egui text and
  never passes it to a shell or child command. `prompt_harmless` is a home-side
  display classification only and is never trusted from the wire for
  authorization or execution.

## Pending restart of a home

An away device reads `NodeSummary.pending_restart` from the board summary
(`crates/horizon-ui/src/app/sync/pending_restart.rs`). The value is untrusted
display text that protocol validation already bounds. The device shows only
the value of the online home node whose board the window shows, or on the
Local board of the home that the home row opens, in the Device Sync chip and
window. It never acts on the value. A wrong deadline changes only the text, and the chip
redraws once a second only while a value is present.

## What the guarantees do not cover

- **TLS encryption requires an external tunnel or reverse proxy.**
  `SyncSubscriberConfig::validate` accepts `ws://` URLs only; non-loopback hub
  connections must run over an encrypted tunnel or local TLS proxy.
- **Tailnet discovery does not prove which peer is the intended home.** Any
  online peer in the same tailnet can answer a discovery probe and report a
  bounded label. The pairing code or the saved bearer token authenticates the
  session when the person connects. Horizon registers no URL handler for
  `horizon://pair` on the platform.
- **Same-UID local processes can access process memory or `0600` files.**
  `0600` cache permissions protect against other OS users on the host, not
  another local process running under the same OS user.
- **The home and the hub select the path that a file drop types.** The away
  device cannot verify that `saved_path` names the file that it sent. A home
  or hub that sends a different absolute path makes the away device type
  that quoted path into the panel of that same home. This gives the home no
  input that it cannot type into its own panel. The home rules for an upload
  (the setting, the panel folder, the limits) are in
  `docs/review/trust-boundaries/sync-publisher.md`.
- **The image and PDF decoders and the external viewer read content from the home.**
  The signature and byte limit do not establish that the content is safe.
  After the user clicks a path, the picture decoder or the PDF child
  processes the bytes. A separate process contains a PDF parser crash and
  releases temporary memory on exit. The child requests zero core files,
  five seconds of CPU and 640 MiB of address space before parsing. On
  macOS the child adds the virtual size at startup to that address space
  limit. The kernel can reject a limit below the existing mappings.
  A smaller inherited limit takes precedence. If the measurement or a
  limit request fails, the child exits before reading the PDF. Enforcement
  depends on the OS. The output cap does not bound parser allocations.
  The child runs as the same user, without a filesystem or network
  sandbox. These measures give no guarantee of decoder correctness.
  Only the explicit open action gives the file to the viewer selected by the
  desktop. A saved copy in Downloads remains untrusted.
- **The runtime H.264 decoder is native vendor code.** Once the pinned SHA-256
  matches and the OpenH264 library loads into the process, Horizon relies on the
  vendor binary to parse untrusted H.264 bitstreams from a paired home. The pinned
  version and SHA-256 verification in
  `docs/review/trust-boundaries/device-video-library.md` are the mitigation, as for
  the home encoder.
- **An authenticated hub controls remote board and terminal content.**
  Within wire and SGR sanitization bounds, the subscriber renders the catalog,
  ownership link hints, and terminal lines published through the configured
  hub. `owner_panel_id` controls only same-node mirror link display and local
  focus navigation and never grants input or control authority. `DeviceRole::Full`
  mirror input forwarding sends user keystrokes to the target `(node_id, panel_id)`
  named by that board.

## Conversation stream receiver (`conversation-v1`)

`crates/horizon-core/src/sync/conversation/receiver.rs` and
`crates/horizon-core/src/sync/subscriber/conversation.rs` hold synchronized
remote conversation documents in RAM only when `features.conversation_view` is
enabled.

- **Mirrored prompt controls (`CONV-135`, `SYNC-28`).** A question
  block never grants terminal input. With **View & approve**, the
  existing **Reply** control remains bound to the active prompt.
  **Full access** keeps the ordinary composer for a conversation
  document and can use **Reply** in **Terminal**. The UI change
  grants no permission, adds no message type and does not guarantee
  that a prompt remains open after the person responds.

- **Bounded assembly, zero-growth refusal, and re-validation.**
  `RemoteConversationState` delegates multi-chunk `ConversationFull` reassembly
  to `ConversationFullReassembler` (`MAX_CONVERSATION_FULL_CHUNKS = 16`,
  `MAX_CONVERSATION_FULL_BYTES = 8 MiB`, `DocumentLimits::MAX_BLOCKS`, and
  `DocumentLimits::MAX_EMBEDS_PER_DOCUMENT`). Chunk `0` of any
  `ConversationFull` always clears any prior incomplete assembly and starts a
  fresh bounded reassembly; the stale-document drop rule applies when the
  assembled full completes without mutating the committed document or
  requesting a resync. Out-of-order continuation chunks, mismatched chunk
  headers, and oversized full or delta frames are refused before growing
  buffered state and clear any partial assembly before queueing a deduplicated
  per-panel `ConversationResync` request (strictly bounded to
  `MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE = 64` so one noisy panel cannot
  evict another). Disconnect, reconnect, fallback, and unsubscribe also clear
  partial assembly state. Uniquely owned documents update in linear time
  without cloning unchanged blocks, and every committed full document is
  re-validated with `ConversationDocument::validate`.
- **Conversations of panels off the screen (`SYNC-197`).** The subscriber holds
  the state of a panel that leaves the screen in RAM
  (`crates/horizon-core/src/sync/subscriber/conversation/held.rs`). The state has
  conversation text of the person and is never on disk or in a log.
  - **Guaranteed.** At most 64 panels, at most 16 MiB for all of them, and at most
    30 minutes for each. The size is an estimate of the documents and not a
    measured value. An expired panel goes away at the next board summary or
    change of the subscriptions, and it never comes back on the screen. A held
    panel has no subscription, takes no message and gives no snapshot. A lost or
    new connection drops all held state, so a revoke, a changed role or another
    home store leaves none. A board summary drops each panel that is not live on
    an online home. At the return, the text is unconfirmed until the home answers,
    and it gives no right to a file or a picture.
  - **Not guaranteed.** Until the answer comes, the person can read text that the
    agent already cleared on the home. Such text was on this screen before, on the
    same connection.
- **Pending previews (SYNC-166).** A validated delta replaces the entire
  list even if it has no block updates. A full snapshot supplies only
  the final chunk's list. Taking a snapshot for a reader or joining
  older pages preserves the live list. Equal previews can be distinct
  items. A missing item gives no proof of receipt or completion. Never
  replay previews as input or feed them to a file or question opener.
  A previous connection cannot confirm a queue. Retain the document
  but mark the queue unavailable during resync. A new subscription
  for that tail asks for a full document. A partial reply cannot
  confirm it. Do not reset the resume base of an ordinary tail.
- **Prompt suggestion (SYNC-171).** `RemoteConversationState` accepts
  `prompt_suggestion` only after full-chunk reassembly and validation pass
  (final chunk only) or after delta validation passes (complete replacement,
  empty string clears to `None`). Stale fulls or invalid frames leave the
  committed suggestion unchanged, and any fallback clears it to `None`. Offline
  cached pages withhold the suggestion. The away desktop treats the suggestion
  as untrusted hint text only: explicit `Tab` or `Space` copies it into the
  editable local draft with zero PTY or wire writes, and sending still requires
  an explicit user submit through `ClientInputPayload::RawBytes`.
- **Screen decisions (CONV-130, SYNC-28).** A cached board or a title
  cannot authorize a decision. A fresh board on this connection must
  report the same online node, panel, permission label and active prompt
  ID. Full and View & approve may send only an explicit approval or
  refusal for that ID. The subscriber checks the connection and target
  under its lock at enqueue and before dispatch. Earlier pending input
  on the panel blocks the action. Its 500 ms ordered entry has no replay
  payload, even across a fast reconnect. The home checks its own proof
  and consumes it once. A change at the home can invalidate the click
  before delivery. A user must inspect the request in the live terminal.
- **The digit of a question card (SYNC-190).** The title, the tab and the labels of
  a card are untrusted text of the home. The desktop sends them back only as the name
  of a digit (`SyncSubscriber::answer_question`). It opens and starts nothing from
  them. It sends the digit only when the card that it painted last shows the newest
  question. A home that changes the question gets no answer from an old card. The
  role check and the limits of the outbox are the same as for each raw input. The
  name gives no right. A person with **Full access** can send the same key without a
  name in the Terminal view.
- **The result of a message with its Enter (SYNC-204).** The result and its `detail`
  are untrusted text of the home. The desktop shows `detail` as plain text and
  starts nothing from it. Only `Refused`, `TargetMissing`, `RoleDenied`,
  `SubmitUnavailable` and `SubmitUnsupported` are a claim that nothing of the text stands
  in the field: the home typed nothing, or it removed its clear command again. The
  hub makes the claim `RoleDenied` before a relay, and it keeps no result of a home for
  that input. A result can make the
  desktop send a message again one time at most: the two last ones start the way
  with two inputs, and a message on that way asks for no `submit`. The command of
  **Clear context** (`CONV-335`) never starts that way. Each other
  result, a lost result and a changed store never send it again. A home that lies
  can thus get the same text two times, but not more, and it already controls the
  terminal that gets it. The role, the online state and the limits of the outbox
  are the same as for each raw input. When `Welcome.capabilities` includes
  `CAPABILITY_HOME_MESSAGE_QUEUE_V1` (`"home-message-queue-v1"`, `SYNC-247`),
  `SyncSubscriber::submit_message_while_working` sends one marked `submit`
  input while the mirrored agent works even if an earlier idle attempt recorded
  `SubmitUnsupported` for that panel, while keeping idle checks unchanged.
- **Count of waiting questions (SYNC-170).** `ConversationBlock.waiting_questions`
  is untrusted. Validation keeps it only on a divider block and at most `64`.
  The desktop draws the divider for it and offers no action. A Device Sync
  client that offers the action sends only `OpenWaitingQuestions` with the
  count, and only when the hub lists `conversation-waiting-questions-v1`. The
  count proves nothing about the queue. The home makes that check.
- **Number of a tool run (SYNC-205).** `ConversationBlock.run` is untrusted. It can
  only put the calls of a tool run at the end of a tool run that is before it in the
  same document and that has no number. The joined run has at most
  `MAX_TOOL_CALLS_PER_RUN` (`256`) calls. In each other case, the block stays as it
  came. The device reads the blocks one time from the first to the last. Thus no number
  can remove or repeat a call, change a text or start a loop. The numbers stay in
  memory only for the blocks of the tail and of one incomplete document. The view of a
  panel with a joined run is a second document of at most the size of the tail. The
  limit for panels off the screen counts both. A wrong number can show the calls of two
  runs as one run. This gives the home no new right, because it also writes the calls.
- **Waiting question opener (CONV-127, SYNC-121).** Only a person with Full
  access can ask to open the form. Require a live node, the same panel,
  stream epoch and current document, no resync and no earlier pending
  input for this panel. The subscriber checks these conditions under its
  lock. Only the fixed `Shift+Left` bytes enter the existing sequenced
  outbox. This action never grants approval or submits an answer. The
  worker checks the connection, panel and waiting group again at dispatch.
  Only the live batch holds the key. The cache keeps its sequence and
  500 ms lifetime with a null payload. On a new connection, the cache
  expires the unacknowledged entry even if the same questions return.
  On the same connection a new click first expires overdue unacknowledged
  input. An acknowledged input without a final status still blocks a new
  opener. The one-second pause in the UI never retries or skips a sequence.
  Ordinary input keeps its sequence and replay rules, including a manual
  press of the same key. The key on the wire carries no question or
  stream identifier. A disconnect cannot recall input already sent.
  The home can still change screens in flight. Clock skew may shorten
  or extend the delivery window.
- **No automatic execution or network fetch, and no local file access for `agent_sent_files`.**
  Received conversation blocks are pure data; composer submissions travel only
  through explicit user actions over existing `ClientInputPayload::RawBytes`.
  `ConversationDocument.agent_sent_files` holds paths of the home workstation's
  file system named by terminal text; on the away device they are untrusted
  display data and opaque identifiers only. The away side must never open them
  as local files: `RemoteConversationState` offers no local file resolution for
  them, and `panel_conversation_asset_roots` returns empty
  `ConversationAssetRoots` for transient and synced-mirror panels. An away
  device with `DeviceRole::Full` can request the bytes of an embed from the home
  by document position over `conversation-files-v1` (see below), never by
  sending a path. Each entry is
  bounded by `DocumentLimits::MAX_EMBEDS_PER_DOCUMENT` (`512`) count and
  `DocumentLimits::MAX_ASSET_REF_BYTES` (`512`) bytes and checked against
  `horizon_conversation::is_valid_embed_path_syntax` (rejecting empty values,
  control, bidi, line-separator, and invisible characters, URL schemes, and UNC
  paths).
- **Start page notice (`SYNC-246`).** The receiver uses the untrusted
  `start_page` flag only with `NoConversationForm` for a subscribed panel. It
  selects fixed text and an empty document with stream epoch `0`. That
  document starts no request for a picture, a file or an older page. A
  fallback without the flag or a full document replaces it.
- **Permission prompt notice.** The receiver uses the untrusted
  `approval_open` flag only with `Unavailable` for a subscribed panel.
  It selects fixed text on the away device. The flag cannot enable input,
  identify a prompt or send an answer. A fallback without the flag or a
  new full document clears the approval notice. An older hub can drop
  the flag. An unavailable document without the flag gives a general
  terminal notice. It cannot establish the presence of a question.
  The terminal mirror still shows the prompt. Each synchronized
  `ConversationDocument` has `permission_prompt = None`.

## Conversation picture receiver (`conversation-pictures-v1`)

`crates/horizon-core/src/sync/subscriber/conversation_pictures.rs` and
`crates/horizon-ui/src/app/panels/remote_conversation_images.rs` request,
reassemble, and decode conversation picture bytes on an away desktop when
`features.conversation_view` is enabled and `Welcome.capabilities` includes
`conversation-v1`, `conversation-epoch-v1`, and `conversation-pictures-v1`
(`SYNC-147`).

- **Untrusted input.** Every `ConversationPictureChunk` from the hub or home
  (its `request_id`, `(node_id, panel_id)`, `seq`, `last`, `total_bytes`,
  `original_width`, `original_height`, `encoded_width`, `encoded_height`,
  `format`, `outcome`, and `data`) and every `Embed.width` and `Embed.height`
  stamp in a remote `ConversationDocument` is untrusted input.
- **Stated limits and bounded assembly.** `ConversationPictureSubState` bounds
  in-flight wire requests to `CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE`
  (`4`, bounding chunk assembly RAM to `6 MiB`), outbound picture frames to
  `MAX_OUTBOUND_PICTURE_FRAMES` (`64`), and the wait time of a request to
  `CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT` (`100 s` without an accepted chunk of
  any picture) and `CONVERSATION_PICTURE_CLIENT_TOTAL_TIMEOUT` (`20 min` from the
  request). Only an accepted `Ok` chunk starts the idle limit again. No chunk
  changes the total limit, so a peer that sends small chunks cannot hold a slot
  forever (`SYNC-201`). `apply_chunk` is the single
  wire acceptor: it drops unknown, duplicate, late, or wrong-panel chunks and
  validates `seq < CONVERSATION_PICTURE_MAX_CHUNKS` (`6`),
  `data.len() <= CONVERSATION_PICTURE_CHUNK_BYTES` (`262_144`),
  `1..=CONVERSATION_PICTURE_MAX_BYTES` (`1_572_864`), `format` in
  `{Png, Jpeg}`, `original_size` within `1..=16_384` per side and `<= 64M`
  pixels, `encoded_size` within `1..=1_600` per side, header consistency across
  chunks, and `last` versus `total_bytes` progress before copying bytes,
  aborting malformed streams with `ConversationPictureCancel`.
- **Off-UI-thread decode, single panel acceptor, and zero local file access.**
  Completed bytes decode on one shared lazy background thread
  (`away-convo-pic-decode`) through `horizon_core::picture::decode_preview`
  (`MAX_PICTURE_SIDE = 16_384`, `MAX_PICTURE_PIXELS = 64M`,
  `MAX_DECODE_BYTES = 768 MiB`), never write to SQLite or disk, and never open
  a local file on click. `PanelConversationImageCache` binds one
  `RemoteConversationImageBackend` to `(subscriber, node_id, panel_id,
  stream_epoch)` and recreates it on any binding mismatch;
  `accept_panel_outcome` drops outcomes from any older `stream_epoch`,
  superseded `correlation_id`, or cancelled job. GPU textures stay within
  `ConversationImageCache` caps (`64 MiB`, `128` textures, `512` entries, `2`
  uploads per frame).
- **Content, phase, failures, capability fallback, and cancellation.** Each
  picture entry has two facts, and each fact has one owner. The content (the
  stamp, the size of the accepted bytes and the box size) is
  `AwayPictureContent` (`entry_state.rs`); the pure function
  `away_picture_content_transition`, which has no wildcard arm, is its only
  writer. The phase (the transfer and the painted state) is the
  `EntryJobState` of `ConversationImageCache` (`image_cache/entry.rs`); the
  painted state is the total function `ImageEntry::paint` of the phase and the
  texture. A first stamp for a picture keeps a transfer in flight or a texture
  of the same size and sends no request. A different stamp cancels the
  transfer, drops the texture and fetches the picture again one time. A
  document revision without a valid stamp for a picture changes no content
  state. The box size is the validated stamp; without a stamp it is the wire
  size of the accepted bytes, and before that the default placeholder height.
  When the delivered wire size is not the stamp, the stamp keeps the box and
  the picture is fetched again one time for that stamp (`mismatch_retried`). A
  transient failure (`Busy`, disconnect, timeout, panel reset, unsubscribe)
  paints the placeholder with the reserved box, or keeps the texture, in the
  wait and while the retry is in flight; it paints no failure tile. `NotFound`
  paints the failure tile and keeps it while the re-probe is in flight. A final
  failure (`NotAllowed`, `TooLarge`, `NotAPicture`, a decode error) paints the
  failure tile until the stamp changes or the binding is made again. The retry
  of a transient failure and the re-probe after `NotFound` occur after a
  bounded wait, on a new document revision and on reconnect. When
  `conversation-pictures-v1` is absent, the away device sends zero picture
  requests and keeps the tile. Off-screen movement of the panel, panel close,
  Terminal view switch, unsubscribe, `stream_epoch` change, or disconnect
  flushes `ConversationPictureCancel` and releases GPU textures.
- **Not guaranteed.** Within the protocol bounds, the home controls which
  stamped dimensions and decoded pixels it sends for an embed; a hostile home
  can send an unhelpful picture or change stamps across revisions, and the away
  device relies on the safe Rust decoder crates within the stated pixel and
  memory limits. A stamp is a pair of dimensions: a picture that changes on the
  home and keeps its dimensions gets no new stamp, so the away device keeps the
  old picture until it fetches the picture again for a different cause.

## Conversation sent-file receiver (`conversation-files-v1`)

`crates/horizon-core/src/sync/subscriber/conversation_file_client.rs` and
`crates/horizon-core/src/sync/subscriber/conversation_files.rs` implement the
away-side streaming client engine for `conversation-files-v1` when
`enable_conversation_sync` is enabled and `Welcome.capabilities` includes
`conversation-v1`, `conversation-epoch-v1`, and `conversation-files-v1`. The
away desktop declares `conversation-files-v1` in `Hello` alongside
`conversation-v1`. The away-side save engine and automatic-save decision state
live in `crates/horizon-core/src/sync/conversation_file_save/`. Clicking **Download** on a non-picture sent-file row in a mirrored panel
(`crates/horizon-ui/src/app/sync/file_download/`) calls
`request_conversation_file` and `start_conversation_file_save`. When
`features.conversation_auto_save_files` (default `true`) is on, newly arrived
non-picture sent-file rows painted live in Conversation view start the same
save path automatically with `max_bytes = CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES`
(`25 MiB`).

- **Untrusted input.** Every field of every inbound `ConversationFileChunk` and
  all received file bytes from the hub or home are untrusted.
- **Capability and role gating.** `SyncSubscriber::supports_conversation_files`
  returns `true` only while connected with negotiated `conversation-files-v1`
  and `DeviceRole::Full`. `SyncSubscriber::request_conversation_file` returns
  `Offline`, `Unsupported`, or `RoleDenied` without sending any wire frame
  when those preconditions are not met. A request that the wire rules refuse
  (an invalid id, a zero `stream_epoch`, `revision` or `max_bytes`, or an
  `embed_index` above the limit) returns `Protocol`, also without a wire
  frame.
- **Strict stream validation and memory bound.** `ConversationFileClientState`
  never trusts the home or hub: it checks `seq` order, chunk size
  `<= 256 KiB`, stable `total_size <= min(max_bytes, 256 MiB)`, exact `last`
  placement, empty-file single-frame shape (`Started { total_size: 0 }` then
  `Finished` with no data chunk), and 1-in-flight pacing. Any protocol break
  ends the transfer with `ConversationFileFetchError::Protocol` and sends
  `ConversationFileCancel`. The engine never collects the full file: at most two
  chunks of one transfer are in memory at a time, and `ConversationFileChunkAck`
  leaves only after the consumer takes that chunk from
  `ConversationFileFetchHandle`.
- **Queue, timeouts, cancel, and threads.** One transfer runs at a time per
  away client (separate from panel file fetch and upload), with a FIFO queue of
  at most `8` waiting requests (`Busy` above `8`). Client timeouts are `45 s`
  idle without progress and `30 min` total (`TimedOut` + wire cancel).
  `cancel()` and `Drop` send `ConversationFileCancel` for active transfers;
  disconnect fails all active and queued transfers with `Disconnected`.
  `supports_conversation_files`, `request_conversation_file`, `try_recv`,
  `progress`, `cancel`, and `Drop` never block the UI thread; wire I/O runs on
  `horizon-sync-sub`, and blocking `recv_timeout` runs only on consumer or
  worker threads.
- **Not guaranteed.** The engine does not scan file bytes for malware.

### Away-side sent-file save (`conversation_file_save`)

`crates/horizon-core/src/sync/conversation_file_save/` writes a received
`conversation-files-v1` stream to disk on a `sync-file-save` worker thread and
decides when an embed saves automatically. Clicking **Download** on a mirrored sent-file row, or live arrival with
`features.conversation_auto_save_files` enabled
(`crates/horizon-ui/src/app/sync/file_download/`), calls
`start_conversation_file_save` through the shared request builder.

- **Untrusted input.** Every chunk field, all file bytes, and the embed asset
  text that gives the file name are untrusted.
- **Fixed folder and safe name.** `conversation_files_folder` returns the
  Downloads folder joined with `Horizon`. `sanitize_conversation_file_name`
  keeps only the last path component (split on `/` and `\`), removes control
  characters, NUL, bidirectional controls (`U+202A` to `U+202E`, `U+2066` to
  `U+2069`), and `<>:"|?*`, trims leading dots and spaces and trailing dots and
  spaces, cuts to 120 bytes on a UTF-8 boundary, keeps an extension only up to
  16 ASCII letters or digits, and falls back to `file`.
- **Safe write and cleanup.** The writer opens the target folder with
  `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC` (creating missing folders with mode
  `0700` and refusing a symlink target folder). It writes chunks to a new
  `.horizon-<uuid>.part` file (`create_new`, mode `0600`, `O_NOFOLLOW`), calls
  `sync_all`, checks that the byte count on disk equals `total_size`, reserves
  the first free final name (`name.ext`, `name (2).ext`, up to 1000 tries,
  `create_new`, mode `0600`, `O_NOFOLLOW`), and renames the part file over that
  reservation. It never replaces an existing file, symlink, or folder and never
  sets an execute bit. On macOS it sets the download mark
  (`com.apple.quarantine`, value `0081;<hex seconds>;Horizon;`) on the part
  file before the first byte, so macOS examines the saved file at its first
  open, the same as a file that a browser downloads. The mark is not
  guaranteed: a file system without extended attributes refuses it, the save
  continues, and the log records only the error kind. Linux has no such mark.
  Failure, cancel, or drop removes the part file and any
  empty reservation. At the start of a save, regular `.horizon-<uuid>.part`
  files older than one day are removed without following symlinks, examining at
  most 64 entries.
- **Thread, memory, and logging bounds.** `start_conversation_file_save` takes
  an existing `ConversationFileFetchHandle`, so the away engine queue (1 active
  plus 8 queued) bounds live save threads to 9. The worker writes each chunk
  before it takes the next chunk, keeping memory at the engine bound of two
  chunks. The calling thread never touches the disk and never waits. Progress
  wakes run at most 10 times a second, and the last event always wakes. Disk
  errors carry only `std::io::ErrorKind`; logs record only the error kind and
  `request_id`, never a file name or path.
- **Automatic-save untrusted input and bounds.** For automatic save, the
  conversation document, the asset text, the size text, the revision order, and
  the times of arrival all come from the home and are untrusted.
  `AutoSaveTracker` (`crates/horizon-ui/src/app/sync/file_download/auto.rs`)
  and `ConversationFileAutoSaveState` are pure state with no I/O. The change
  guarantees: no automatic save of an older row (each new watch, stream epoch,
  or full document baselines all existing rows; a new revision is live only when
  painted within `AUTO_SAVE_LIVE_WINDOW = 2 s` of `unobserved_since`); at most
  `20` files and `256 MiB` for a panel in a run (a file counts toward the
  `256 MiB` total when its save finishes, so saves that already run can take
  the total above `256 MiB` while the `20`-file cap keeps one panel below
  `500 MiB`); at most `25 MiB` for one automatic file, enforced by the home
  through `max_bytes` and again by the save engine; bounded tracker state
  (`4096` known `(asset, size)` pair hashes per panel failing closed until the
  next baseline, `256` watched panels LRU, `64` per-epoch dedupe pairs FIFO);
  nothing is opened or run automatically; and every automatic-save failure ends
  quietly in Ready with **Download** and no error text.
- **Not guaranteed.** The save engine does not scan file content for malware
  and never opens or runs a saved file. A person who opens a saved file opens
  untrusted content. A home with **Full access** pairing can send up to these
  bounds of unwanted files into `Downloads/Horizon` while the Conversation view
  is open; turning `features.conversation_auto_save_files` off stops automatic
  saves while keeping manual **Download**.

## Conversation older history receiver (`conversation-history-v1`)

- **Untrusted input.** `ConversationHistoryPage` frames and history extent
  fields on `ConversationFull` and `ConversationDelta` from the home.
- **Guarantees.** When `conversation-history-v1` is absent, the away device
  sends zero history requests and keeps the live tail. When active,
  `SyncSubscriber` keeps at most one in-flight history request per
  `(node_id, panel_id)` with a 15-second timeout (`CONVERSATION_HISTORY_REQUEST_TIMEOUT_SECS`),
  matches `(request_id, stream_epoch, before_line)` against the request so
  replies for another line and late pages from superseded, ended, or
  stale-epoch requests are dropped with zero state change, validates
  and reassembles chunked pages with bounded memory, prepends only blocks
  strictly below the oldest loaded line, caps resident older pages at
  `MAX_LOADED_HISTORY_PAGES`, releases older pages on return to live bottom, and
  never blocks loaded content on network replies.
- **Retry rule.** An `Unavailable` or `StaleEpoch` answer, a page that cannot
  be applied, and a request without an answer are temporary causes. The request
  stays alive and `SyncSubscriber` sends it again by itself after a backoff
  that starts at 1 second, doubles for each attempt and is at most 30 seconds.
  The view sends zero requests during the backoff, so a home that always
  refuses gets at most one request in 30 seconds for each panel. The retries
  do not stop while the cause stays. A new full document of the same epoch
  makes a waiting retry due at once. A reconnect, a new stream epoch, a
  fallback, a release of the older pages and a panel close end the retry. A
  connection end, and a release of the older pages that ends a request, give
  the panel a new history generation, so the view asks again for the same
  position later. A new stream epoch drops the older pages.
- **A disconnected reader.** The last board and document are cached input.
  Only the same board session, role, subscriber, panel and previously painted
  document can stay on screen while disconnected. The document is the live
  tail, or the tail with its loaded older pages. It is read only. A document
  with an open permission prompt does not stay. A document with an open
  question stays with its card. While the home is offline, a card takes no answer and
  the composer queues no answer, Stop or model choice. The panel shows that the home is offline. A new connection,
  removal, refusal or stop invalidates this use. The opaque session number
  is local. It grants no access. A refusal clears it before another retry
  can clear the error. No update to the hub or the outbox follows.
  A board that lists the source as offline is not a removal. A home that
  stops reports this state before its hub closes the connection. The node and
  the panel must still be in that board. If one of them is not there, the use
  ends. The hub also lists a home as offline after a revoke of that home. The
  text can then stay on screen. This is text that this device already had and
  showed. It is read only, and no new data comes. A revoke of this device does
  not use the offline state. The hub closes the connection and answers the
  next try with `401` or `403`. That refusal ends the use, also after a board
  that lists the source as offline.
  This check does not erase the separate terminal mirror. The fallback
  view can still show rows that the device received before removal.
- **Restore rule.** When the view was above the live bottom, it searches
  for its message for at most 90 seconds (`remote_restore`). A disconnect
  in the same epoch does not extend that time. The home can add output
  before the view connects again. The view uses `has_more_above` to
  decide if it can request another page. An empty answer to a request
  for an earlier start of the tail preserves the newer extent. A reply
  for a line that the view did not request leaves the original timeout
  in force and cannot trigger an immediate retry. The limit of one open
  request per panel still applies. A match at the edge of the live tail
  is undecided and can cause one more search of the gap (`CONV-304`). A
  home that moves its tail from copy to copy can repeat this only until
  the 90 seconds end. The view keeps the fingerprints of the message
  and its predecessor in memory, including on the frame that completes a
  restore. It also keeps the height of the message on the screen (`CONV-307`).
  It never sends these values to the home or writes them to a file.
  A fallback between frames can remove the page that held the message.
  In the same epoch, a fresh full document must have at least the saved
  revision and still report earlier history for this search to start.
  The view uses the receiver's full generation only to detect a change.
  It restores no permissions, prompts or files from a previous document.
  If the message never arrives, the view stays at the live tail.
- **Hole rule.** The receiver records the line where the loaded older pages
  end. This line is the `before_line` of the first page, limited to the first
  line of the tail at that time, or the first line of a page that the page
  limit dropped. When the live tail starts after that line, the receiver puts
  one divider with the label `"Some messages are not loaded here"` between the
  older pages and the tail. The receiver makes this divider itself, with the
  end line as its block id. It keeps the older pages and holds no rows that
  the tail released, so memory stays bounded. A restore releases pages
  if the gap contains lines that it did not search or a message that
  it found in an earlier live tail. A gap that it searched without a
  match does not restart the search. The receiver records the
  first missing line with the composed document. Find uses that line and
  `has_more_above` to report incomplete coverage. The reader also uses
  this line to resume a search for the saved position after a restart.
  A divider from the home cannot mark a gap, even with the same label.
  Find requests no history.
- **`/clear` rule.** A home can mark a divider on the wire (`SYNC-163`), but
  an older home sends the divider of a `/clear` as a block of agent text that
  the away device cannot identify. Thus the away device does not look for the
  divider to decide about history. It uses the statement of the
  home. The home says that history is above the divider and serves it
  (`SYNC-206`), so the receiver keeps its older pages and its request. An older
  home says that no history is above the tail (`has_more_above` is `false`)
  while its tail holds the divider. When an applied full document or delta says
  this, the receiver releases the older pages and the subscriber ends the
  request of the panel and its retry, also when the stream epoch did not
  change. While the last tail says this, the receiver drops an `Ok` page and
  the view sends no request. When the home reports more
  history, a new request works as before. The home decides which lines it
  serves (see `sync-publisher.md`).
- **Limits.** Older pages are dropped on stream epoch change, on fallback,
  and when the home says that no history is above the tail (an older home says
  this at a `/clear`). The receiver cannot fill a hole in place: the
  person returns to the live bottom, which releases the older pages, and
  scrolls up again. The hole rule compares lines, so it can show the divider
  when the hidden lines belong to a block that is still partly in the tail.

## Divider mark (`SYNC-163`)

Treat the flag and the label from the home as untrusted display data.
Apply the [wire checks](sync-protocol.md) to full documents, deltas and
history pages before use. Restore the marked block as a divider with its
original ID. An invalid delta cannot replace the last good document.
Without the flag, keep the agent paragraph even if the words match a
divider. An older home or relay can omit the flag.

A home can mark `Conversation cleared` to exclude earlier requests from
**Why** on its own mirror and to dim the messages above the line. The flag is no proof that any text was erased.
It grants no access, starts no operation and does not decide which pages
are available. The receiver uses `has_more_above` for that decision.
**Turns** continues to list only person messages.

## Browser handoff (`SYNC-160`)

The catalog can be stale. Give each request a different button identity.
Send a return action only from a device with **Full access** (`SyncSubscriber::role`)
and only while `SyncBrowserMirrorHandle::is_home_online` is `true` for the
token that the person saw. When the home node goes offline or the subscriber
session disconnects, clear active picture format metadata and RAM-only
`NodeSummary.run_id` (`SyncSubscriberCache` never writes `run_id` to SQLite),
refuse outbound `BrowserAction` commands, and show the connection-lost notice so
no delayed action enters the outbox. A delivery result does not clear a handoff.
Keep the control available for a retry until the home changes the request.
The home checks identity and the hub enforces the role.

## Settings of a home

Treat a remote app review as untrusted display data. Require the exact
test version and capability. Reject malformed, oversized or inconsistent
records before showing any decision. Keep the ticket with the current
connection and never replay it after an error. Reinspect the same home
before deciding again. A decision is a request to the trusted home.
The subscriber cannot independently verify a claim about a remote app.

Treat home names, snapshots and replies as untrusted. The subscriber requires
one online node, the negotiated capability, **Full access** and the address of
the selected home. It permits loopback and tailnet address ranges without
link simulation. This address check cannot prove the identity of a peer.
Use only trusted direct connections.

A draft belongs to one open editor and one connection. The subscriber sends
one request at a time. It seals a value before the message enters the wire
codec. It does not write these requests or snapshots to the cache, outbox,
local configuration or local vault. A lost reply can mean that the home made
the change. Reload the current state before another edit.
