---
applyTo: "crates/horizon-core/src/sync.rs,crates/horizon-core/src/sync/agent_models.rs,crates/horizon-core/src/sync/agent_models/**,crates/horizon-core/src/sync/browser.rs,crates/horizon-core/src/sync/browser/**,crates/horizon-core/src/sync/capabilities.rs,crates/horizon-core/src/sync/conversation/**,crates/horizon-core/src/sync/device.rs,crates/horizon-core/src/sync/device_video/encoder.rs,crates/horizon-core/src/sync/device_video/encoder/**,crates/horizon-core/src/sync/device_video/budget.rs,crates/horizon-core/src/sync/frame_jpeg.rs,crates/horizon-core/src/sync/frame_pacing.rs,crates/horizon-core/src/sync/home_health.rs,crates/horizon-core/src/sync/home_health/**,crates/horizon-core/src/sync/panel_file.rs,crates/horizon-core/src/sync/panel_file_refuse.rs,crates/horizon-core/src/sync/panel_file_worker.rs,crates/horizon-core/src/sync/panel_upload.rs,crates/horizon-core/src/sync/panel_upload/**,crates/horizon-core/src/sync/publisher.rs,crates/horizon-core/src/sync/pull_requests_node.rs,crates/horizon-core/src/sync/pull_requests_node/**,crates/horizon-core/src/sync/publisher/**,crates/horizon-core/src/sync/repo_clone_node.rs,crates/horizon-core/src/sync/repo_clone_node/**,crates/horizon-core/src/browser/sync_mirror.rs,crates/horizon-core/src/browser/handoff.rs,crates/horizon-core/src/browser/mod.rs,crates/horizon-core/src/device/sync_mirror.rs,crates/horizon-core/src/terminal/ansi_export.rs,crates/horizon-core/src/terminal/ansi_export/**,crates/horizon-core/src/terminal/lifecycle.rs,crates/horizon-ui/src/app/browser_mirror_stamp.rs,crates/horizon-ui/src/app/device_mirror_status.rs,crates/horizon-ui/src/app/headless/tick.rs,crates/horizon-ui/src/app/sync/catalog.rs,crates/horizon-ui/src/app/sync/agent_why.rs,crates/horizon-core/src/agent_work/sync_why.rs,crates/horizon-core/src/sync/output_coalesce.rs,crates/horizon-core/src/sync/ws_poll.rs,crates/horizon-core/src/terminal/wake.rs"
---

# Trust boundary of the sync node publisher

The `horizon-core::sync` module and `crates/horizon-core/src/terminal/ansi_export.rs`
export terminal grids off the UI thread, stream node metadata and scrollback to a
Horizon Sync v2 hub, and deliver verified `ClientInput` frames to local PTYs.
The files live in `crates/horizon-core/src/sync.rs`,
`crates/horizon-core/src/sync/panel_file.rs`,
`crates/horizon-core/src/sync/publisher.rs`, and
`crates/horizon-core/src/terminal/ansi_export.rs`. The module boundary notes are
in `docs/architecture/maintainability.md`.

## Untrusted: hub WebSocket frames, watermarks, inputs, and PTY output

Every WebSocket frame received from a hub (`Welcome`, `BoardSummary`, `Ping`,
`Pong`, `PanelSyncRequest`, `ClientInput`, `PanelFileRequest`,
`PanelFileChunkAck`, `ProtocolError`), every byte read from a local child
process PTY, and every local file read for a panel file request is untrusted
input.

- **Configuration and transport bounds run before network traffic.**
  `SyncPublisherConfig::validate` checks the `ws://` hub URL, validates
  `bearer_token` with `validate_token_format`, validates `device_id` and
  `node_id` with `validate_sync_id`, and rejects zero or inverted timer bounds.
  `SyncPublisherConfig` redacts `bearer_token` in `Debug`, zeroizes it on drop,
  and marks the HTTP `Authorization` header sensitive with `set_sensitive(true)`.
  `connect_node_ws` caps WebSocket frames at `MAX_FRAME_BYTES + 4_096` and sets
  TCP `connect_timeout`, `read_timeout`, `write_timeout`, and `socket2` TCP
  keepalive (`15` s idle, `5` s interval).
- **Terminal grids act as the outbox with bounded SGR export off the UI thread.**
  `SyncTerminalHandle` and `GridScrollTracker` read `alacritty_terminal::Term`
  only on the `horizon-sync-pub` worker thread. `format_grid_row` exports visible
  text and its SGR attributes. It bounds combining marks to
  `MAX_COMBINING_CHARS_PER_CELL` (`4`), caps each line at `MAX_SYNC_LINE_BYTES`
  (`4_096`), resets active SGR attributes at the row end and caps each step to
  `MAX_EXPORT_BATCHES_PER_STEP` (`4`) batches of `MAX_BATCH_LINES` (`512`) and
  `MAX_BATCH_ANSI_BYTES` (`262_144`). Grid resizes, history clears, catalog
  re-entries, and process restarts rebase `epoch` above hub-reported watermarks
  (bounded by `MAX_TRACKER_EPOCH` and `MAX_TRACKED_EPOCHS` (`512`)) without
  adopting prior `acked_line_no` values for unpublished terminals, alternate-screen
  sessions skip history backlog polling until returning to the primary screen, and
  `Welcome.store_id` changes reset cached hub watermarks so full state republishes
  to a new store.
- **Event-driven wakeups and per-panel output coalescing stay bounded (`SYNC-109`).**
  `horizon-sync-pub` polls its WebSocket and a per-session `mio::Waker` through
  `crates/horizon-core/src/sync/ws_poll.rs` and `crates/horizon-core/src/sync/publisher/session.rs`.
  The wakeup reads only local atomic flags (`OutputWakeState::generation` and
  `sync_dirty` in `crates/horizon-core/src/terminal/wake.rs`) and local queue
  state; no peer field sets a wakeup interval. `OutputCoalescer`
  (`crates/horizon-core/src/sync/output_coalesce.rs`) exports the first change
  after a quiet period of at least `poll_interval` immediately and defers
  further changes for that panel until `last_export + poll_interval`, keeping
  `sync_dirty` set while deferred so a fast-scrolling PTY or peer input flood
  cannot make the home wake or export faster than the per-panel cadence bound.
  When a partial export leaves pending scrollback, a pending screen snapshot,
  or an epoch change after updating `sent`, the publisher wakes immediately so
  `OutputCoalescer` schedules the next chunk at `last_export + poll_interval`
  rather than waiting for the 1-second idle cap.
- **Each byte from the hub keeps the session (`SYNC-193`).** The home counts a
  byte also when its message is not complete
  ([decision 40](../../architecture/device-sync.md#40-each-byte-from-the-hub-counts-for-the-silence-limit-sync-193)).
  A hub that sends one byte in each 25 seconds thus keeps the session open. This
  is not new, because a `Pong` has the same effect. The home uses no part of a
  message before it is complete. The size limit of a WebSocket frame also applies
  to a frame that is not complete. A byte counts one time, when
  `WsPoll::read` takes it from the socket. An error or the end of the connection
  does not count.
- **An away device can open only a desktop that the operator allowed (`SYNC-243`).**
  `allowed_targets` reads the profiles with the ownership, mode and link checks
  of a connection. A worker reads them each minute, and the home publishes only
  the local ID and the reach. `exec_open_desktop` accepts a target of the last
  list, and the connection reads the profile again. Thus a deleted profile
  refuses the session at once. The action has no field for a route, cannot add a
  target and cannot replace a live session.
- **Home health runs off the UI thread with zero process scans (`SYNC-208`).**
  `HomeHealthSampler` (`crates/horizon-core/src/sync/home_health.rs` and
  `crates/horizon-core/src/sync/home_health/sampler.rs`) runs on the
  `horizon-sync-pub` thread at startup, after one CPU warm-up step, and every
  `HOME_HEALTH_SAMPLE_INTERVAL` (`5` s). It also samples during offline backoff
  and spawns zero threads. It never calls `sysinfo::System::new_all` or
  `refresh_all` and reads no per-process path, argument, or environment
  variable. It reads `System::new`, `refresh_cpu_usage`, `refresh_memory`,
  `System::load_average`, `System::uptime`, active finite Linux `cgroup_limits`,
  and `rustix::fs::statvfs` on the Horizon home folder. It sanitizes the
  snapshot with `sanitize_home_health` and stores it in `HomeHealthSlot`
  (`SyncPublisher::home_health`, `SyncHomeService::home_health`). Outgoing
  `NodePublish.health` and `Ping.node_health` carry the latest snapshot, while
  `PublishSignature` omits `health` and no peer field sets the sample path or
  interval.
- **The home constructs OSC 8 links from cells in its terminal grid.** The
  URI in a cell comes from untrusted terminal output. The exporter removes
  control characters and requires an absolute URI of at most 2,048 input bytes.
  It omits targets from concealed cells. It reserves space for text and SGR
  before it adds links. It closes each link before a style reset or the row end.
  The terminal supplies neither the OSC parameters nor the sequence delimiters.
- **Browser frame export runs strictly off the UI thread and strictly on demand.**
  `BrowserFrameExporter` (`crates/horizon-core/src/sync/browser/exporter.rs`) reads `FrameSlot` only on the `horizon-sync-pub` worker
  thread while `BrowserWatchDemand.active_watchers > 0`, performing zero captures
  or encodes when no peer watches the panel. It exports at most
  `MAX_BROWSER_FPS` (`20`) frames each second for one panel, whatever rate a
  watcher requests, and one stream serves all watchers of the panel. It skips
  unchanged frames with a deterministic 64-bit word hash and downscales RGB8
  buffers to the demanded bounds. It encodes baseline 4:4:4 JPEG with
  libjpeg-turbo through `turbojpeg` in `crates/horizon-core/src/sync/frame_jpeg.rs`
  and steps down JPEG quality to stay within `MAX_BROWSER_FRAME_BYTES`
  (`524_288` bytes). The encoder input is the home's own frame buffer, not data
  from a peer. `encode_rgb_jpeg` checks non-zero dimensions and exact RGB8 byte
  length before the C library reads the buffer, and decoding of JPEG frames from a
  home stays on the Rust decoder of `image`. When `BROWSER_VIDEO_ADVERTISED` is enabled, the run-time
  gate `browser_video_codec_allows_h264` (`sync.device_mirror.video_codec == auto`)
  permits H.264, the shared `DeviceVideoLibraryManager` is ready, and
  `BrowserWatchDemand.format` is `BrowserFrameFormat::H264`, it encodes RGB8
  pixels directly through the shared `H264PanelStream`
  (`crates/horizon-core/src/sync/device_video/encoder.rs`) with fixed-point
  bilinear downscaling into a reusable per-stream buffer (zero per-frame heap
  allocations), OpenH264 adaptive quantization enabled, browser bitrate bounded
  by `browser_quality_to_bitrate_bps` (`400 kbit/s`–`3.0 Mbit/s`, strictly
  `<= quality_to_bitrate_bps`), even dimensions
  not above the source, a forced key frame on stream start, on a rising
  `key_frame_epoch` (also on an unchanged page), on a format switch from JPEG,
  and at least every `90` frames, a new `stream_id` on restart or size change,
  and bounded retries so no access unit exceeds `MAX_BROWSER_FRAME_BYTES`.
  `BrowserFrame.field_focus` tells the watchers the kind of the focused field
  (text, password or a part of the page that the home cannot read). The publisher has no access to
  the text of the field: `FrameSlot::field_focus` holds only the kind.
  `BROWSER_VIDEO_ADVERTISED` is `true` by default (a compile-time kill switch),
  so a home with `sync.device_mirror.video_codec == auto` fetches the verified
  runtime library on the first watched browser panel and advertises
  `browser-video-v1` once ready; setting `video_codec: jpeg` prevents the
  download and keeps the home on JPEG. Picture format status (`SYNC-127`,
  `SYNC-131`, `HomePanelPicture` with aliases `HomeBrowserPicture` and
  `HomeDevicePicture` in `crates/horizon-core/src/sync/browser/picture_status.rs`,
  plus `crates/horizon-core/src/sync/device/picture_status.rs`) is read-only
  observation derived from local settings, local library state, local failure
  counters, and already-validated `BrowserWatchDemand` or `DeviceWatchDemand`;
  reason texts are fixed static strings, each snapshot is written to its shared
  `PictureSlot` only on change and cleared on disconnect or stop, and the
  browser list stays empty if `BROWSER_VIDEO_ADVERTISED` is set to `false`. On a
  home, `HorizonApp::stamp_browser_mirror_status`
  (`crates/horizon-ui/src/app/browser_mirror_stamp.rs`, `SYNC-130`) stamps each
  watched panel's status onto that panel's browser manifest through
  `manifest::sync_host_mirror_in` on the coordination worker thread. The texts
  in `mirror` (`picture_format` and optional `reason`) come from Horizon's own
  fixed labels in `crates/horizon-core/src/sync/browser/picture_status.rs`,
  never from a page, a peer or an away device. `watchers` is a count from the
  hub. Only the host that runs the panel's browser can stamp or clear the
  field, and `browserctl` checks length and control characters again when it
  reads the file. For watched device panels, `HorizonApp::refresh_device_mirror_status`
  (`crates/horizon-ui/src/app/device_mirror_status.rs`, `SYNC-133`, `SYNC-134`)
  keeps one read-only snapshot from the same `HomeDevicePicture` list and feeds
  both `device_panel` (`mirror`) and the home UI `Watched by` row with fixed
  static labels and counts only, so no untrusted text reaches the UI or
  `device_panel`. H.264 browser panels share the single
  `EncodeBudgetController` (`crates/horizon-core/src/sync/device_video/budget.rs`)
  with device panels on `horizon-sync-pub` under
  `sync.device_mirror.encode_budget_percent`. An encode error drops the stream
  and retries the same source frame on the next tick; `3` consecutive failures
  mark the shared `DeviceVideoLibraryManager` failed, fall back to JPEG for
  both browser and device panels until restart, and trigger one publisher
  reconnect without the video capabilities. The runtime library loader boundary
  lives in `docs/review/trust-boundaries/device-video-library.md`. Inbound `ClientInputPayload::BrowserAction` frames are
  evaluated with `BROWSER_ACTION_MAX_TTL_MS` (`5_000` ms), deduplicated in
  `recent_inputs`, re-validated on URL navigation (`http://` / `https://` only),
  and dispatched only to live registered browser panels. A browser panel keeps
  the viewport of the last `Resize` action in memory, after the clamp to the
  protocol limits (`160` to `1_920` by `120` to `1_200`), and the next session
  of that panel starts with it, for example after an engine switch. The value
  is one size for each panel. It is not written to disk. The node publishes
  `BrowserPanelMeta.viewport_control` from its own state (`FIXED` for a session
  without a viewport of its own or a size that `browser_resize` holds, and
  `RESIZABLE` for the others) and puts the published page size into the
  catalog fingerprint in `crates/horizon-ui/src/app/sync/catalog.rs`, so a new
  page size is one new catalog. The published page size is the size of the
  newest frame; a session that has no frame yet publishes the kept `Resize`
  viewport, because it starts with that size. The field is a hint for the reader and does not
  change how the node handles a `BrowserViewportResize`. Frame pacing in
  `crates/horizon-core/src/sync/frame_pacing.rs` reads only the local monotonic
  clock and `max_fps` of a `BrowserWatchDemand` that protocol validation
  clamped to `1..=20`. A watcher cannot make the publisher wait less than
  `1 ms` or look more often than each `5 ms`. The `5 ms` look lasts at most
  `50 ms` after a due time, and a panel sends at most `n + 1` frames in `n`
  intervals. With no watcher, the wait is the poll interval. The pacing does
  not guarantee the requested rate when the page paints slower than the request
  or when encode time exceeds the interval.
- **Device frame export and input dispatch run off the UI thread and on demand.**
  `DeviceFrameExporter` reads `DeviceSessionBridge::latest_frame` only on
  `horizon-sync-pub` while `DeviceWatchDemand.active_watchers > 0`, performing
  zero captures or JPEG encodes when no peer watches the device panel. Inbound
  `ClientInputPayload::DeviceAction` frames require `DEFAULT_DEVICE_ACTION_TTL_MS`
  (`5_000` ms), reject home `view_only` panels with `InputOutcome::RoleDenied`,
  and map normalized coordinates to current framebuffer bounds before
  forwarding to `DeviceSessionBridge::dispatch_input`. See
  `docs/review/trust-boundaries/sync-device.md`.
- **Inbound `ClientInput` frames require target, TTL, live-PTY, prompt, and queue bounds.**
  Every inbound binary frame passes `decode_and_sanitize_envelope`.
  `handle_client_input` ignores inputs for other `node_id`s, deduplicates
  `(device_id, input_seq)` in a `MAX_RECENT_INPUTS` (`256`) ring and in-flight
  board-action map so reconnect replays never run twice, and runs
  `evaluate_node_input` against current wall-clock time, `SyncTerminalHandle::is_live`,
  and the panel's active `prompt_id`. Expired inputs return `InputOutcome::Expired`,
  missing or exited terminals return `InputOutcome::TargetMissing`, and
  `PromptAction` inputs whose `prompt_id` does not match the panel's current
  `active_prompt` return `InputOutcome::PromptStale` without writing to the PTY.
  For `Approve` and `Reject` on a panel of Claude Code, Codex or agy, the home
  does not use a key from the peer or from the hook. It reads the live terminal
  and takes the key from the open permission prompt. Without such a prompt, or
  without an option that permits only this request, it returns
  `InputOutcome::Refused` and writes nothing (`SYNC-28`).
  It does the same for `Approve` on a tool of an MCP server or a web search of
  Claude Code, because the notice does not show the whole request.
  A terminal is live until Horizon stops it or its event loop reports the end of
  the program. The home examines this again directly before the write. An input
  can still be `Delivered` when the program ends before it reads the input
  (`SYNC-196`).
  When a validated `PromptAction` resolves to non-empty bytes with a trailing
  `\r` (such as a reply), the publisher writes the prefix to
  the PTY at once and queues the trailing `\r` in a bounded
  `MAX_DELAYED_ENTERS` (`64`) list (`panel_input/delayed_enter.rs`) with a
  `PROMPT_SUBMIT_ENTER_DELAY` (`250` ms) delay. The Enter of a message in one
  input (`SYNC-183`) waits in the same list. The list drains during active
  sessions and offline backoff and clears on a `Welcome.store_id` change; when
  an entry becomes due, the publisher checks again that the panel is still in
  the live catalog with the same active `prompt_id`, that its terminal is live
  and that no other input went to the terminal after the text, before it writes
  `\r`. A resolved or replaced prompt never receives a late Enter, and a key at
  the home or in the Terminal view of a device keeps the Enter out. In a panel
  with an agent, a question, a permission prompt or a menu that opened after the
  text also keeps it out. The home cannot see a prompt that the agent did not
  draw yet.
  Each entry gives one `InputStatus` when its wait ends: `Delivered` after the
  Enter, `PromptStale` when the prompt closed, somebody typed or another prompt
  opened first, and `TargetMissing` when the terminal ended. A full list refuses
  the next text before it goes to the PTY, so no entry is dropped without a
  result.
  For an unhooked screen decision (`CONV-130`), the home creates an opaque
  ID and holds the exact choices, a digest of the live screen and the
  number of counted inputs at its proof. At publication it checks the
  terminal and the inputs. At delivery it reads the live screen again, and
  it writes only while no other input was counted. The first local or
  paired decision consumes the shared claim. Reply text, pending pastes
  and pending submits are refused. Even a client with a 30 s TTL gets
  at most 500 ms from the hub-normalized timestamp, including model holds.
  Missing or future times at the home fail closed. A legacy client can
  first deliver a choice across a shorter interruption for the exact same
  unused ID. The sender supplies no authority. The program may change the
  screen between the last check and the PTY write.
  Validated `ClientInputPayload::BoardAction` frames queue into a bounded
  `MAX_INBOUND_BOARD_ACTIONS` (`64`) buffer with their computed
  `created_at_ms + effective_client_input_ttl_ms` deadline. Both
  `SyncPublisher::take_board_actions` and the publisher worker's periodic sweep
  drop any queued action whose deadline has passed, clear its in-flight key,
  and emit `InputOutcome::Expired` so an expired action never executes after
  the hub expires it. Non-expired actions drained by the home workstation UI
  report terminal outcomes back through `SyncPublisher::complete_board_action`.
- **Terminal input waits while a model change runs for its panel.** When a
  `SetAgentModel` board action enters the queue, `HeldPanelInputs`
  (`publisher/panel_input.rs`) holds each later `RawBytes` and `PromptAction`
  input for the panel that the action names, until the outcome of that action
  comes back or `MAX_HOLD` (`60` s) passes. Then the publisher delivers the held
  inputs in their order of arrival and sends their `InputStatus`. A held input is
  checked for expiry when it is delivered, with the deadline that the hub uses,
  so an input that the hub reported as `Expired` never reaches the panel later.
  A second copy of a held `(device_id, input_seq)` is dropped, and more than
  `MAX_HELD_PER_PANEL` (`64`) held inputs for one panel give
  `InputOutcome::Refused` with a detail. Other panels, browser and device
  actions, and board actions do not wait. The hold keeps the keys of the model
  command and the keys of the person apart; it does not order input that reached
  the publisher before the action. When a bracketed paste
  (`\x1b[200~`...`\x1b[201~`) is already in flight on a panel, a new
  `SetAgentModel` action waits at most `PASTE_ENTER_GRACE` (`1` s) for the
  remaining paste chunks and single follow-up `\r` to finish so the hold does
  not split a paste from its Enter key; when a held paste and its follow-up
  `\r` release together, the publisher paces `\r` (and any inputs queued behind
  it) by `PROMPT_SUBMIT_ENTER_DELAY` (`250` ms) in FIFO order. `build_machine_summaries`
  publishes only validated non-secret `MachineSummary` metadata (`MAX_SYNC_MACHINES`
  = `32`, `MAX_SYNC_MACHINE_SESSIONS` = `32`), clamps future `started_at_ms`
  and `last_agent_activity_ms` values beyond `MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS`
  to `0` (`0` when unknown, with first agent observation never counted as real
  activity and per-machine activity preserved after agent exit), includes both
  timestamps in the catalog republish signature without per-second republish
  floods, and never publishes SSH hosts, ports, users, or key paths. `build_panel_summaries` clears any invalid or
  self-owned `owner_panel_id` and resets `owner_updated_at_ms` to `0`, and
  republishes the catalog whenever `owner_panel_id` changes. It clamps a
  `last_activity_at_ms` value beyond `MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS` to
  `0` and keeps the value, which the home rounds up to a full minute, in the
  republish signature, so a panel that writes continuously causes one
  publication each minute. It maps unknown `agent_update_wait` (field `36`,
  `SYNC-150`) values to `0` and keeps the value in the republish signature so
  changes publish once and steady state publishes nothing. `agent_turn`
  (field `42`, `SYNC-253`) follows the same rule. The publisher
  worker itself never spawns panels or runs shell commands outside existing
  registered PTYs.
- **Panel file requests run off the UI thread with strict path, owner, content, size, and descriptor checks.**
  `SyncConfig.allow_panel_file_fetch` defaults to `false` for new and existing
  homes. When `allow_panel_file_fetch` is `false`, `PanelFileNodeService`
  returns `PanelFileOutcome::Disabled` with an empty `detail` field before
  inspecting any path or file, so an away device can tell the user to turn the
  setting on without learning anything about files. When the setting is `true`,
  `PanelFileNodeService` dispatches verification and file opening off
  `horizon-sync-pub` onto a bounded `horizon-panel-file` worker
  (`crates/horizon-core/src/sync/panel_file_worker.rs`, at most `4` concurrent
  opens with a `15 s` timeout, waking the publisher session on completion) and
  serves a `PanelFileRequest` only when all six checks pass:
  1. An embed in an agent block of the current conversation document of that
     panel names the requested path (see
     [A path that only the document has](#a-path-that-only-the-document-has)),
     or the exact requested path text occurs as a whole path token in the
     retained scrollback or screen of that panel
     (`SyncTerminalHandle::contains_output_text` in
     `ansi_export/output_search.rs`, which scans newest-first in `256`-row
     slices, releases the terminal lock between slices, checks soft-wrapped
     and program-wrapped rows in one pass per slice, carries soft-wrap
     boundary and continuation context across every slice cut so no partial
     run is checked as a whole line, returns the same answer as the unsliced
     scan and `false` at the caps `MAX_OUTPUT_SEARCH_ROWS = 24_500` and
     `MAX_PLAIN_LOGICAL_LINE_BYTES`, and skips hidden cells; verified by
     `sync_output_search_refuses_suffix_at_long_soft_wrap_slice_cut`,
     `sync_output_search_matches_needle_straddling_long_soft_wrap_cut`,
     `sync_output_search_handles_multibyte_and_wide_chars_at_slice_cut`,
     `sync_output_search_returns_false_at_total_row_cap`, and
     `sync_output_search_matches_main_oracle_property`). Before the match there must be the
     line start, whitespace, a quote, a bracket, `=`, `,` or `:`. After the
     match there must be the line end, whitespace, a quote, a bracket, `,`, `:`,
     `;`, or one `.`, `!` or `?` that the line end or whitespace follows. So a
     request cannot name the end part of a longer printed path or the start of a
     longer printed file name.
     A program can wrap a long path itself: the text view of a coding agent
     ends the row in the path and continues on the next row after its own
     indentation, and the terminal records no soft wrap. The check also
     accepts a path that the panel shows on 2 to 8 rows in sequence
     (`ansi_export/wrapped_path.rs`), when all of these conditions are true:
     - The first part starts at a boundary as above and ends at the end of
       the text of its row. The last part ends at a boundary as above. A part
       between them is the full text of its row.
     - Each part after the first starts after 1 to 16 blank columns. There
       is no other text between two parts. A row that starts at the first
       column is not a continuation: the output of a command starts there.
     - At each row end the program had to wrap: the start of the next part,
       up to its first `/` or `-` or to its end, is longer than the blank
       columns at the end of the row minus a margin of 2 columns. So a
       folder at the end of one row and a file name at the start of the
       next row (the output of `ls` below its command) are not one path.
     - A part before the last does not end with `.png`, `.jpg`, `.jpeg`,
       `.gif`, `.webp` or `.pdf`. So a path at the end of a row and the first
       word of the next row are not one path.
     - No row of the path, apart from the last, is soft-wrapped.

     The rule does not prove that a program wrapped the text. Output that has
     this shape by accident, or that a program in the panel prints with this
     shape, names the joined path. A program in the panel can also print a
     path on one row, so the rule gives it no new path. Checks 2 to 6 apply to
     a joined path without change.
  2. After `canonicalize`, the path is under the user temporary folder, or
     under the user home folder and not in the refuse list, or it is a
     complete upload of that panel (see [Panel file transfer](#panel-file-transfer)).
     The temporary folder rule stands by itself.
     The refuse list (`REFUSED_BELOW_HOME` in
     `crates/horizon-core/src/sync/panel_file_refuse.rs`) is one table of paths
     below the home folder. It is a refuse list, not a permit list: the home
     serves a file from each other folder of the home user, also from a folder
     with a name that starts with a dot, because agents and tools write
     pictures to such folders (for example `.config/app` or `.github` in a
     project). The list names the places where a program keeps a secret or
     the private data of the person:
     - keys and passwords (`.ssh`, `.gnupg`, `.pki`, `.password-store`,
       `.local/share/keyrings`, `.netrc`, `.git-credentials`,
       `Library/Keychains`);
     - cloud accounts (`.aws`, `.azure`, `.kube`, `.docker`, `.config/gcloud`,
       `.config/gh`, `.config/hcloud`, `.runpod`);
     - browser and mail profiles, also those of snap and Flatpak packages and
       of macOS (`.mozilla`, `.librewolf`, `.thunderbird`,
       `.config/google-chrome*`, `.config/chromium*`, `.config/BraveSoftware`,
       `.config/microsoft-edge*`, `.config/vivaldi*`, `.config/opera*`,
       `.var/app`, `snap/chromium`, `snap/firefox`, `snap/*/common/.mozilla`,
       `Library/Cookies`, `Library/Safari` and the browser folders in
       `Library/Application Support`);
     - the state of Horizon (`.horizon`, `.horizon-panel-files`,
       `.config/horizon*`, `.cache/horizon`, `Library/Caches/horizon`,
       `Library/Application Support/horizon*`);
     - the trash (`.Trash`, `.local/share/Trash`).
     The folders of coding agents (`.claude`, `.claude.json`, `.codex`,
     `.gemini`, `.grok`, `.pi`, `.config/claude*`) are not in the list, and
     the home serves from them. An agent keeps and prints pictures there, and
     that is the main use of the fetch. These folders also hold the sign-in
     files of the agent. Four checks guard those files: the first bytes must
     be those of a PNG, JPEG, GIF, WebP, PDF, or negotiated MP4/QuickTime video
     file, or the file must pass the rule for negotiated text (check 5, which
     refuses a JSON or text file of credentials in a hidden folder), the panel
     must show the full path,
     the file must be a regular file of the home user, and it must be
     `20 MiB` or smaller.
     The check uses the real path after `canonicalize`, so a link cannot give
     a refused folder a different name. It ignores ASCII case, and it refuses
     the entry and all that is below it. A path with a part that is not a
     text name is refused. The list cannot name each program that keeps a
     secret in the home folder. The limit that stays for such a folder is the
     type check and the rule for text: the home sends only a file whose first
     bytes are those of a PNG, JPEG, GIF, WebP, PDF, or negotiated
     MP4/QuickTime video file, or negotiated text that passes check 5, and
     only when the panel shows its full path.
  3. Before opening the path, `std::fs::symlink_metadata` on the canonical path
     confirms that the target is a regular file, so the node never opens a
     device, a socket, or a FIFO.
  4. `open_regular_file_confined` opens the file one time from the canonical
     root with `openat` and `O_NOFOLLOW` on every path component plus
     `O_NONBLOCK` on the leaf. It then checks `fstat` on that open descriptor
     for a regular file owned by the uid of the Horizon process (in both roots,
     so files put in a shared `/tmp` by another user are never served) of
     `1..=20 MiB` (`MAX_PANEL_FILE_BYTES`).
  5. The leading bytes read from that open descriptor match PNG, JPEG, GIF,
     WebP, or PDF — or MP4/QuickTime video only when `panel-file-fetch-video-v1`
     is negotiated, or UTF-8 text without a NUL byte only when
     `panel-file-fetch-text-v1` is negotiated (`PanelFileFetchTypes::detect`).
     A file name never makes a file acceptable. For text, `refused_text` then
     refuses more: a hidden file or folder in the real path and `Library` of
     the home folder (Markdown is permitted there), a name that holds a secret
     by custom, and the mark of a private key (`PRIVATE_KEY_MARKS`) in the first
     part. A complete upload of the same panel is exempt. The
     [decision for text](../../architecture/panel-file-text.md) gives the
     reasons. A token in a file with an ordinary name in a visible folder is
     not found.
  6. Later chunks of at most `256 KiB` (`MAX_PANEL_FILE_CHUNK_BYTES`) read from
     that same open `File` handle only after each `PanelFileChunkAck`, with at
     most `16` active transfers and a `30 s` idle sweep.
  Every refusal other than the off setting returns the same
  `PanelFileOutcome::Refused` chunk with an empty `detail` field so the away
  device gets no hint about file existence. The node records each refusal reason
  and each served file with `tracing::info!`, includes `path_scope`
  (`"working_folder"` for `PanelFilePreview` or `"home_wide"` for
  `PanelFileRequest`, so the log tells which request the client sent even
  though both paths share `resolve_panel_file_location`) plus
  the session's validated `client_software` and `client_version` (`"unknown"`
  when absent, `SYNC-149`), and never logs the requested file path or file bytes.

- **The home checks a workspace path before it creates the workspace.**
  A `CreateWorkspace` action can contain an untrusted `cwd`. The publisher
  checks the path on its worker thread with the permissions of the home
  process. It accepts an absolute path to a directory that it can read and
  enter. If the check fails, the home uses its default folder. After it
  creates the workspace, it returns `Delivered` with a fixed reason in
  `InputStatus.detail`. The reason contains no path. An empty path uses the
  default folder with an empty detail.
- **A remote panel restart runs only the restart of the home on a local agent or SSH panel.**
  `RestartPanelAction` carries one untrusted `panel_id` and no command, argument
  or path. The home resolves `panel_id` to a local panel that is not transient,
  returns `TargetMissing` for an unknown id and for a panel that it mirrors from
  another home (a mirror is transient), and refuses a panel that is not an agent
  or SSH panel. For an
  accepted panel it calls `queue_panel_restart`, the same entry as **Restart**
  and **Reconnect** on the home, so the program, its arguments, its folder and
  the resumed conversation come from the stored panel of the home only. The home
  advertises `panel-restart-v1` in its `Hello`.
- **A request to open waiting questions gets one fixed key after a live check (SYNC-170).**
  `OpenWaitingQuestions` carries an untrusted `count` and no key bytes. The hub
  forwards it only from a **Full access** device. `waiting_questions::open`
  returns `Expired` when `created_at_ms` is `0`, in the future or more than
  `MAX_AGE_MS` (5 seconds) old. It returns `TargetMissing` without a panel or
  terminal, and `Refused` for a panel that is not Codex and during a paste or a
  delayed submit of that panel. It then reads the terminal again and builds
  the conversation. It returns `PromptStale` unless the last block is the
  notice for the same count. Only then it writes `OPEN_QUEUED_QUESTIONS`
  (`Shift+Left`). The document of the device never authorizes the key. The
  model hold applies as for terminal input. Not guaranteed: the timestamp is
  the clock of the device, the program can redraw between the check and the
  write, and a perfect copy of the Codex controls in program output can pass
  the check. The key selects no answer and approves nothing. The home
  advertises `conversation-waiting-questions-v1` in its `Hello` when it
  publishes conversations.
- **Remote browser engine switches accept only live local browser panels and available engines.**
  `SetBrowserEngineAction` carries an untrusted `panel_id` and `engine`.
  The home requires a concrete engine (`Chromium` or `Firefox`) whose backend
  availability check passes on the home, resolves `panel_id` to a live local
  browser panel, refuses unknown, non-browser, stopped, remote-session,
  browser-host, mirrored, shared-session, and teach-mode panels with a clear
  `InputStatus.detail`, treats a matching engine as a delivered no-op, and
  delegates switches to `BrowserPanelState::switch_backend`.
  It does not guarantee that the browser program is installed: the availability
  check reports platform support only. A missing program fails when the panel
  starts, and the panel status shows the error.

## Browser launch on the home

The home keeps a new browser panel out of the published catalog while an
away device waits for the launch result. A mirror sends viewport input when
it sees a panel. A missing target reply to that input can hide the real
startup failure. The ordered list and the fallback list use the same set of
visible panels. A slow start becomes visible after eight seconds. Only the
driver can establish that the panel is ready. This delay grants no access
to a browser or to its profile.

## Panel file transfer

File bytes, type declarations, file names, extensions, lengths, sequences and paths from a peer are untrusted. The home checks the file setting and the local panel registration before file access. The home selects the panel's folder, checks the panel quota (`4 GiB`, `1024` entries), pending upload cap (`4 GiB`), and free filesystem space (at least `1 GiB` free after the file via `rustix::fs::fstatvfs`), streams each chunk directly into a temporary `.part` file without holding the file in memory, and generates a UUID file name (appending the lowercased extension of the original file name only when it is 1 to 10 ASCII letters or digits, else no extension; never placing the original file name stem or path components in the path). The upload folder (`0700`) and saved file (`0600`) are owner-only and never executable, and Horizon never opens or runs an uploaded file itself. This guarantees owner-only storage, generated names, non-executable mode, no execution by Horizon, and quota and free-space bounds; it does not guarantee safety of the content if the user or the agent in the panel opens or runs the saved file. A preview and a fetch share one root check (`resolve_panel_file_location` in `crates/horizon-core/src/sync/panel_file.rs`). A preview must name a file in the retained panel output, or in an agent block of the current conversation document, that resolves (after symbolic links) to that panel's working folder, a complete upload of that panel, the home folder minus the refuse list of the fetch, or the user temporary folder. Relative paths resolve against that panel's working folder only, and `..` is refused on both paths. Another panel's uploads stay refused even when panels share a folder. The home opens the resolved path through `open_regular_file_confined` (`openat` with `O_NOFOLLOW` on every component) and checks that it is a user-owned regular file of an allowed type up to `20 MiB`. A refusal carries no path or file data on the wire; the reason stays in the home log only. This rule guarantees that a peer cannot read files outside those roots, in the refuse list, or in another panel's upload folder. It does not stop a paired **Full access** away device from reading any supported image or PDF file (up to `20 MiB`) below the home folder (minus the refuse list), the panel working folder, or the user temporary folder when the panel output or its conversation document names its path. Local programs that run as the home user can read or change these files.

### A path that only the document has

An agent can change the folder in a command and then name a file with a relative
path, for example `cd ~/repo-b-wt/task; scripts/make.sh .work/out.png`. The
terminal output has only `.work/out.png`. The conversation document has the
joined path, and the away device sends that path to open the original. The home
accepts it when an embed in the document names it (`PanelDocumentPaths` in
`crates/horizon-core/src/sync/panel_file/document.rs`):

- The home uses only the current document that it built itself for that panel.
  A document exists only while an away device reads the conversation.
- Only the blocks of the agent count. A path that only a block of the person has
  gives no access through this check.
- The comparison is lexical, after `~/` and a relative path are joined to the
  home folder and the working folder. It reads no file.
- A panel without a working folder on the home does not have this check.
- The off setting, the place rule, and the owner, type and size checks apply
  without change.

A command that the agent shows can join a folder and a name that the agent did
not use together. The joined path gives no access outside the served places.

### The upload folder

An uploaded file is a temporary file. The home keeps it in a folder of Horizon in the cache folder of the home user: `horizon/panel-files/node-<digest>/panel-<digest>/` below `XDG_CACHE_HOME` or `~/.cache`, and below `~/Library/Caches` on macOS. A relative `XDG_CACHE_HOME` is ignored. The node digest is a part of the SHA-256 of the node ID, and the panel digest is the SHA-256 of the node ID and the panel ID. Two homes of the same user, for example a desktop and a test home, share the cache folder; the node folder keeps their panels apart. The home makes the `panel-files` folder and the folders below it with mode `0700`, opens them without a link (the path to the cache folder itself can go through a link, for example a home folder or a cache folder on a different disk), and refuses a folder that a different user owns or that others can enter. Each file has mode `0600` and a name that the home makes: a random identifier and the suffix of the checked type. The home writes a file under a hidden name that ends with `.part` and gives it the final name only when it is complete. The agent or the shell of the panel runs as the home user, so it can read the path that the home returns.

The home serves an upload only to a request that names the panel of that folder, and only a file with the name form of a complete upload. An unfinished file, a file with a different name, the upload of a different panel and each other file below the cache folder of Horizon are refused.

The home removes uploads with these rules (`crates/horizon-core/src/sync/panel_upload/store.rs`). They run on the publisher thread, not on the UI thread:

- When an upload arrives, the home first removes the uploads of that panel that are older than 7 days.
- A panel folder holds at most 4 GiB and at most 1024 entries, and the cache filesystem must keep at least 1 GiB free after the new file. All entries count, also an entry that the home did not write. When a new file does not fit after the age pass or would leave less than 1 GiB free, the home refuses it with `RateLimited`. It does not delete a newer file to make room.
- A panel that is absent from the catalog of the home for 10 minutes loses its uploads and its folder. The home applies this rule only below its own node folder, so it never removes the folder of a panel of a different home. The home examines the folders every 30 seconds while it has a connection to its hub. The grace time starts again when the panel comes back, so a catalog that is not complete for a moment deletes nothing. This rule also removes the folders that a stopped home left: their grace time starts at the first examination after the start.
- Every 6 hours, and at the first examination after the start, the home makes the age pass on the panel folders of all node folders. The age rule is the same for each home, so this is correct also for the folders of a different home. An empty node folder of a home that no longer exists stays.
- The folder `~/.horizon-panel-files` of earlier versions gets no new file. The home does not move its files, because a panel can still show their paths; it serves them with the rule above. The age pass removes them after 7 days, then the empty panel folders and the empty folder itself.

Each removal goes through the open handle of the panel folder and removes only a regular file that the home user owns and that has a name form of the home (a complete upload, or an unfinished file that is older than 1 hour; the home deletes a newer unfinished file only together with the folder of a closed panel). The save and the removal run one after the other on the same thread, so a removal never meets a file that a save still writes. The home never follows a link, never deletes below a folder that is not a panel folder, and removes a folder only when it is empty. A panel folder that holds a foreign entry stays, without its uploads. A file that a fetch has open stays readable until the transfer ends.

An away device with **Full access** can also discard a saved upload or cancel an in-progress upload through `PanelFileDiscard` (`panel-file-discard-v1`, `SYNC-105`). `PanelUploads::discard` runs on the publisher thread one after the other with saves and age passes. It returns `Disabled` when `sync.allow_panel_file_fetch` is off and `Refused` when `(node_id, panel_id)` is not a local terminal/agent panel with a working directory. For an in-progress cancel (`upload_request_id > 0`), it drops the matching `Pending` state and unlinks its temporary `.part` file (`Deleted`, or `NotFound` when absent). For a saved-file discard (`saved_path` non-empty), it rejects relative paths and `.`/`..` components, scopes `saved_path` through `UploadRoots::scope` and `is_upload_name` to that panel's private upload folder below `horizon/panel-files/node-<digest>/` in the cache folder (or the legacy `~/.horizon-panel-files/panel-<digest>/` folder of the same panel), opens the folder handle with `O_DIRECTORY | O_NOFOLLOW` and `owned_directory`, and calls `store::remove_upload_file` (`statat(AT_SYMLINK_NOFOLLOW)` verifying a user-owned regular file, then `unlinkat` without `AT_REMOVEDIR`). Symlinks, directories, other panels' folders, non-upload names, and outside paths return `Refused`; absent files return `NotFound`. Because the away device identifies the file by its saved path, any **Full access** device of the same owner can discard an upload saved by another **Full access** device in the same panel.

The rules give no guarantee about the time of a removal on a home without a hub connection, and a program that runs as the home user can keep a copy of an upload in a different place.

## Agent model catalogs

A home with `read_agent_models` runs the model list commands of its coding
agents (`claude --version`, `codex debug models`, `agy models` and
`pi --mode rpc`) in `crates/horizon-core/src/sync/agent_models.rs` and
`crates/horizon-core/src/sync/agent_models/pi_catalog.rs`. The output of these
commands is untrusted text: an agent update can change its format, and the
shell startup files of the person can write text before it.

For Claude Code, the home first reads the model list that Claude Code keeps for
its own model picker, in `cache/model-catalog/*-cc.json` under
`CLAUDE_CONFIG_DIR` or `~/.claude`
(`crates/horizon-core/src/sync/agent_models/claude_catalog.rs`). This file is
also untrusted: Claude Code writes it from its service, and its format can
change with an update.

- **The file read is bounded and read-only.** The worker opens only the newest
  regular file with that name ending, reads at most 1 MiB and never writes the
  folder. It checks the change time of the file once a minute and reads the
  file again only when it changed. A file that is missing, too large or does
  not parse gives the fixed model names, as before.
- **Entries that do not parse are dropped one by one.** A model without a valid
  ID, a duplicate model, a level that fails `is_valid_agent_effort` and a
  duplicate level are left out; the other models stay. Names, tags, notes and
  level descriptions are display text only. The home types only the model ID
  and the level, never this text.

- **The commands are fixed.** The home builds each command from a constant. No
  peer, hub frame or catalog value goes into a command line. The command runs
  through the interactive shell of the person, as an agent panel does, so it
  can do only what an agent panel can do.
- **The reads are bounded and off the UI thread.** A worker thread runs one
  command at a time in its own pseudo-terminal, so the interactive shell never
  takes the terminal of `horizon home run`. The command writes to a private
  temporary file. The worker stops the command after 20 seconds and drops
  output above 4 MiB. The publisher and its lock-isolated `AgentModelReader`
  handles read only the newest in-memory snapshot outside
  `Mutex<SyncHomeService>`, and return `None` once the publisher or home
  service stops.
- **The parsers drop what they do not know.** The Codex parser reads the first
  JSON value and keeps only listed models. The Agy parser reads only lines with
  a tab. The Pi parser reads JSONL RPC answers (`get_available_models` and
  `get_state`) and at most 1 MiB of `<pi agent dir>/settings.json` for thinking
  defaults. Each model ID and effort must pass `is_valid_agent_model_id` and
  `is_valid_agent_effort`, so an ID cannot start with `-` or hold a space or a
  control character. The publisher sets `node_id` on each catalog.
- **Not guaranteed:** that a published model works for the account of the
  person. The catalog is what the agent command printed or what Claude Code
  wrote in its cache.

## Model in use of an agent panel

The attention worker reads the transcript of each local agent panel to find
its Git branch (`crates/horizon-core/src/agent_work/repository.rs`). The same
scan now also reads the model and the effort level of the agent's last request
(`crates/horizon-core/src/agent_work/model_in_use.rs`), and the publisher puts
them in `PanelSummary.agent_model` and `agent_effort`. The transcript is
untrusted text: the agent writes it, and its format can change with an update.

- **Bounded reads.** Use the same transcript, offset and limits as the
  branch scan (64 KiB for each line and 16 MiB for each poll). The
  attention worker reads the files off the UI thread.
- **Only known record types count.** Use a main Claude Code
  `api-request`, a Codex `turn_context` or the Pi `model_change` and
  `thinking_level_change` records. For Agy, the planner response must come
  from `MODEL` with status `DONE`. Split a known effort suffix with the
  same rule as the catalog. For Grok, read `model_id` and
  `reasoning_effort` from the assistant message. Ignore side conversations.
- **The values are checked twice.** The model ID must pass
  `is_valid_agent_model_id` and the level `is_valid_agent_effort`, in the
  scan and again in protocol validation. A value that fails is dropped.
- **No new command or choice.** The home can compare this model with a
  change that waits. A matching model can cancel the wait or clear the
  indication of a completed change. A record cannot add a choice to the
  catalog. The home checks `SetAgentModel` and the catalog before it
  sends a command.
- **Not guaranteed:** that the value is the model of the next request. A
  `/model` command typed in the terminal shows only after the agent sends its
  next request.

The attention worker reads the last known context size of the agent panel
(`crates/horizon-core/src/agent_work/context_use.rs`), and the publisher puts
it in `PanelSummary.agent_context_tokens` and `agent_cache_expires_at_ms`
(`SYNC-151`).

- **Two numbers.** The home sends a token count and a time. Only Claude
  Code can give a nonzero cache time. The fields contain no session text.
- **Grok has a separate numeric snapshot.** Read `signals.json` only
  beside the indexed history of a session with an assistant model. A hook
  path cannot select this file. Ignore a symbolic link, a special file, a
  file above 16 KiB or a file older than the history. Check the identity
  and size of the open file. Read only the token counts and the assistant
  message count. A change to this file can update the size between
  messages. A local writer can give false counts.
- **The values are bounded twice.** `sanitize_agent_context`
  (`crates/horizon-sync-protocol/src/agent_context.rs`) clears a size of `0`
  or above `MAX_AGENT_CONTEXT_TOKENS` together with its time, and clears a
  time later than the current time plus `MAX_AGENT_CACHE_LIFETIME_MS` and
  `MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS`. The publisher applies it before it
  sends, and protocol validation applies it again on each decode.
- **Bounded publication rate.** The two values are in the republish
  signature. The home producer holds a changed value of a working agent for
  at most 2 seconds, the interval of a brief, so a request of an agent adds
  no publication that its brief does not already cause.
- **Display only.** No code path of the home or of an away device acts on
  the values.
- **Not guaranteed:** that the values are true. A program that can write the
  transcript can make them wrong. The cache time is the time that the agent
  wrote plus the lifetime that it asked for: the home does not ask the
  provider.

## Agent brief

The home reads an in-memory `AgentBrief` (`goal`, `now`, `result`) per agent
panel from its `.jsonl` transcript on `AttentionWorker` and publishes it in
`PanelSummary` fields `29` (`brief_goal`), `30` (`brief_now`), and `31`
(`brief_result`). The transcript text is untrusted agent output and user
prompts that can hold secrets the person typed.

- **Bounded, one-line, no tool input, paired devices only.** `build_panel_summaries`
  runs `sanitize_brief_field` on each brief field so every published value is
  one line with ANSI sequences and control characters removed, whitespace
  collapsed, and length capped at `MAX_BRIEF_CHARS` (`140`) characters and
  `MAX_BRIEF_BYTES` (`160`) UTF-8 bytes. Tool calls publish only
  `<ToolName> <short target>` (a file basename or the first 40 characters of a
  command), never full tool inputs or file contents. The hub relays `PanelSummary`
  only to authenticated paired devices.
- **Throttled republish.** `plan_sync_catalog` includes the brief fields in its
  catalog fingerprint, and `next_sync_catalog` throttles brief-only republishes
  to at most once every 2 seconds per panel so rapid agent output does not flood
  the hub.
- **Not guaranteed:** Horizon does not redact secrets that the person typed into
  a prompt or that an agent wrote as assistant text.

## Agent why and plan

A home publishes the asks of the person and the newest lane plan of each
visible agent panel in `PanelSummary` field `39` (`agent_why`). The source is
the `WhySummary` of the conversation document, the same value that the why
strip of the home desktop shows. The text is untrusted: the person typed the
asks, and the agent wrote the lane line.

- **The text already leaves the home.** The conversation stream already sends
  the full asks and agent messages to a paired away device that opens the
  conversation, and `brief_goal` already sends the first ask. Field `39` sends
  the same text without the stream, so an away device can show it in a list.
- **Bounded and sanitized twice.** `agent_why_from_summary` and
  `build_panel_summaries` run `sanitize_agent_why`, and protocol validation
  runs it again. See [the protocol boundary](sync-protocol.md#agent-why-and-plan).
  The hub relays `PanelSummary` only to authenticated paired devices.
- **Bounded parse work.** The home parses the conversation document of an
  agent panel on the conversation worker, never on the UI thread. It looks at
  the agent panels at most once each second, before a catalog plan. One pass
  starts at most `2` new parses, and at most `1` parse for each panel in `10`
  seconds. It starts a parse only when the terminal changed after
  the last document. A home keeps the conversation document of each visible
  agent panel in memory while it publishes a catalog.
- **Republish only on change.** `plan_sync_catalog` includes a hash of the
  converted value in its catalog fingerprint. The home converts a new
  `WhySummary` only when the document worker gives a new one, so an unchanged
  why causes no republish.
- **Not guaranteed:** Horizon does not redact secrets that the person typed
  into an ask or that an agent wrote in a lane line. A lane line is agent text,
  so its state and plan can be wrong.

## Prompt detail

An attention mark alone cannot open a prompt. The home checks the turn
state before it assigns a prompt ID. It uses the reported wait for a
watched SSH session and keeps the screen check for a title wait.
On failure, the home clears the ID, menu and cached detail at the next
publish, even if the mark stays **Needs you**. No terminal error text
can create a prompt. The update wait is only a display hint.

When a local agent panel waits in `Attention::NeedsYou` with an active prompt,
the home reads an in-memory `PromptDetail` (`detail`, `tool`, `harmless`) from
its `.jsonl` transcript on `AttentionWorker` and publishes it in `PanelSummary`
fields `32` (`prompt_detail`), `33` (`prompt_tool`), and `34`
(`prompt_harmless`). The command text and question text are untrusted agent
output and can hold secrets.

- **Bounded, sanitized, paired devices only, cleared when the prompt ends.**
  `build_panel_summaries` runs `sanitize_prompt_detail` and
  `sanitize_prompt_tool` on the fields so `prompt_detail` holds at most `12`
  lines, `512` characters, and `512` UTF-8 bytes with ANSI sequences and control
  characters removed, and `prompt_tool` holds one line of at most `40`
  characters. For a Claude Code `AskUserQuestion` call with one single-select
  question and 2 to 9 options with non-empty labels that fit in `512` UTF-8
  bytes, `prompt_detail` contains the flattened question line followed by
  `1. label` through `N. label` (each label flattened and capped at `60`
  characters with `…`). Otherwise, and for Codex `request_user_input`,
  `prompt_detail` contains only the flattened question text with no option
  lines, so numbered menu lines come only from the options array and the home
  never sends a partial menu. The home assumes that Claude Code lists options in
  input order before its free-text items, so an away device can send digit `N`.
  When the panel has no active prompt, the publisher clears all
  three fields. The hub relays `PanelSummary` only to authenticated paired
  devices.
- **Conservative home-side harmless classification.** The home tracks pending
  tool calls by ID across parallel calls, removes each call only on its own
  result, and clears all entries at turn end. When more than one call is
  pending, the home sets `prompt_harmless` to `false` and publishes the first
  non-harmless call (or the first call when all are harmless). The home
  classifies `prompt_harmless` from the raw untruncated tool call before
  sanitization. It uses a fixed allow-list of read-only tools and single read,
  test, or build shell commands without chaining, pipes, subshells, control
  characters, non-space whitespace, redirection, environment-variable prefixes,
  quoting, backslash escapes, expansion, comments, or globs (`'`, `"`, `\`, `$`,
  `*`, `?`, `[`, `{`, `~`, `#`, `!`, `(`, `)`). After the command name (and
  subcommand, where present), a flag is accepted only when it is in the fixed
  list of its command; each other flag, unknown attached value, cluster with a
  disallowed letter, flag before a `git` subcommand, or bare `--` makes the
  command not harmless. No command accepts a token that starts with `@`, and
  `npm`, `pnpm`, `yarn`, and `make` accept no extra arguments. For `cargo`,
  `go`, `dotnet`, and `pytest`, each positional and flag value uses
  `[A-Za-z0-9._/-]` with no leading `/` or `..` segment (`,` only in
  `--features`). Questions and all other actions are `false`. An unknown flag
  only costs the quick button: the person answers on the answer page.
  `prompt_harmless` is a home-side display classification only and is never
  trusted from the wire for authorization or execution.
- **Throttled republish.** `plan_sync_catalog` includes the prompt detail fields
  in its catalog fingerprint. Prompt start and prompt end publish at once, while
  rapid detail-only updates on an already active prompt throttle to at most once
  every 2 seconds per panel.
- **Not guaranteed:** Horizon does not redact secrets in command text, tool
  arguments, or question text. A build or test tool still reads its own
  configuration files and code from the repository, such as `.rsp`,
  `conftest.py`, `pytest.ini`, or `Cargo.toml`. The `prompt_harmless` flag does
  not cover repository contents.

## What the guarantees do not cover

- **TLS encryption requires an external tunnel or reverse proxy.**
  `SyncPublisherConfig::validate` refuses `wss://` URLs with
  `SyncPublisherError::InvalidUrl`; non-loopback connections must run over an
  encrypted tunnel or local TLS proxy.
- **A hub holding the node's bearer token can deliver `RawBytes` and `BoardAction` frames.**
  Once a hub authenticates the handshake, the node trusts `ClientInput` frames
  from that hub to reflect the hub's `DeviceRole` enforcement; a compromised hub
  can send `RawBytes` to any live terminal panel registered in `SyncNodeCatalog`
  or queue validated `BoardAction` commands for the home workstation UI.
- **A workspace path check applies at the time of the request.**
  The path can change before a terminal starts. The home follows symbolic
  links that its operating system lets it traverse. Normal terminal launch
  permissions apply when a terminal starts.
- **Wall-clock skew affects TTL checks.** `evaluate_node_input` compares
  `created_at_ms + ttl_ms` against local `current_unix_millis`.
- **An agent that writes text to a panel can expose allowed files under the home, working, or temporary folder.**
  When `allow_panel_file_fetch` is on, any program that prints an image, PDF,
  video or text path to a panel makes that file (up to `20 MiB`, outside the refuse list of
  the home folder) fetchable and previewable by a paired `DeviceRole::Full`
  away device. A joined path in the conversation document has the same effect, and
  the conversation then also shows the picture to each paired device that reads
  the panel. This includes a picture or a PDF file in a sibling folder below
  the home folder, in the user temporary folder, or in a dot folder that the
  refuse list does not name.
- **In-place writes to the same open file can alter unread bytes.** Opening the
  file one time stops a path swap or symlink swap from serving another file, but
  a same-user process that modifies the same open file in place can still change
  bytes before the node reads later chunks.

## Conversation stream publisher (`conversation-v1`)

`crates/horizon-core/src/sync/conversation/publisher.rs` streams conversation
documents from the home workstation (shared by desktop and headless `horizon
home`) only when `features.conversation_view` is enabled.

- **Off the UI thread and bounded lock hold.** `ConversationPublisher` runs on
  `horizon-sync-pub`, copies a bounded grid snapshot under the terminal lock via
  `extract_conversation_snapshot` (the same `CONVERSATION_MAX_SNAPSHOT_ROWS` /
  `CONVERSATION_MAX_LOCK_CELLS` bounds as local conversation views), and runs
  all parsing on one lazily started `ConversationWorker` thread. Unsubscribing
  the last away device cancels the panel and shuts down the worker. The
  published revisions stay in RAM for a limited time, as the next item states.
- **Held state after the last unsubscribe (`SYNC-184`).** The publisher holds
  the state of a panel in RAM after its last subscriber leaves
  (`crates/horizon-core/src/sync/conversation/publisher/resume.rs`). The state
  has conversation text of the person: up to `16` published revisions and the
  cached rows of the tracker. It is never on disk or in a log.
  - **Limits.** The state stays at most 30 minutes (`RESUME_LIMIT`), so an away
    device can come back after its screen was off for some minutes. All held
    panels together use at most 16 MiB (`MAX_HELD_BYTES`), and the oldest panel
    goes first. One panel uses at most 4 MiB (`MAX_HELD_PANEL_BYTES`), and its
    oldest revisions go first. The last revision stays, also when it alone is
    larger than 4 MiB. The limit of 16 MiB has no exception. The size is an
    estimate of the heap data and not a measured value. An expired panel goes
    away at the next publisher step, at most about 1 second later. A panel that
    closes, a new hub session and the end of the home release the state
    immediately.
  - **The cursor is untrusted.** The epoch and the revision in a subscribe can
    only select a base for the comparison. The base must be in the history of
    the publisher, in the same epoch. A cursor above the last published revision
    drops the held state. Zero, another epoch or a revision that left the history
    gives a full document. The answer has only content that a new subscriber
    also gets.
  - **No old content.** The publisher sends no document before a new build of
    the live terminal. A replaced terminal, another agent or cleared scrollback
    starts a new epoch. The publisher also compares the cached rows with the
    terminal before it continues the epoch, and a difference starts a new
    epoch. Thus text that is gone from the terminal does not come back through
    held state.
  - **No rights.** The state has no subscriber, no history position and no file
    right of the earlier subscription. A panel that sent older pages with files
    or pictures is not held. A file or picture request can name a held revision
    after the return. It needs a current subscription and the stream epoch, and
    it gets the folder checks and refuse checks of that moment, as in a live panel.
  - **Access control stays at the hub.** Held state gives no access. A revoked
    device cannot subscribe again, and the state does not name the device.
- **Leading rows of a cut snapshot (`CONV-126`).** The home runs the same
  reader as the local panel. Unproved leading rows produce no reply or
  sent-file reference. A full update or delta removes any stale attribution
  in the live document. Older homes can still send it. A status alone has
  no block line for a history request. The away panel can show Terminal
  and can request history once a block supplies a line. No row count or
  status substitutes for a block line.
  At the replay limit the home carries local evidence of a possible
  style fragment into the live and older copies. Only the worker compares
  the first visible run. The evidence stays on the home. It changes no
  wire field, terminal frame, file check or input rule.
- **Per-subscriber bounds, fairness, and rate limit.** Before allocating panel
  or subscriber state, `ConversationPublisher` enforces
  `MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER` (`64`) and
  `MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL` (`64`) (returning
  `ConversationFallback::Unavailable` above either cap and releasing counts on
  unsubscribe, panel close, and session reset). Each subscribed panel retains at
  most `MAX_CONVERSATION_REVISION_HISTORY` (`16`) recent documents, where the
  old document of a change in parts also counts, and at most
  `MAX_REVISION_HISTORY_BYTES` (16 MiB, the newest change always stays) in RAM.
  It emits at most `MAX_CONVERSATION_UPDATES_PER_SEC` (`10`) updates per
  second per `(panel, subscriber)` with newest-state coalescing, round-robin
  panel order, fallbacks emitted ahead of data frames, and immediate full
  document replies to `ConversationResync`. A subscribe that names the current
  revision gets one new revision with no blocks. This answer obeys the same rate
  limit, so repeated subscribes cannot push the revisions of another subscriber
  out of the history.
- **A large change in parts (`SYNC-203`).** A change of more than 8 KiB goes as
  some deltas in one step. They count as one update and as one entry of the
  history, and together they are not larger than one delta can be plus the
  repeated fields of each part. A subscriber can name each part as its cursor or in
  a picture or file request. The home makes the document of that part again from
  the change that it holds. It has only blocks that the subscriber already got or
  that go to it in that change, and the list of sent files of the two documents.
  A cursor that names a part does not add an entry when the document is the same.
- **A long tool run in pieces (`SYNC-205`).** The home divides only its own
  document, and it takes no number of a run from a subscriber. The pieces have the
  same calls as the run, in the same order. A document has at most
  `DocumentLimits::MAX_BLOCKS` (4,096) blocks with its pieces. If it would have more,
  its runs stay undivided. The number of a piece counts in the size of its message,
  so the limit of a message (`MAX_CONVERSATION_MESSAGE_BYTES`) stays the same. A
  subscriber that does not know the number shows more runs, and no other text.
- **Only the end of a conversation (`SYNC-244`).** `ConversationSubscribe.tail` is untrusted.
  `max_bytes` and `first_line` can only leave out blocks of the live document that the
  subscriber can get without the field. A size of `0` gives one block, and a large size gives the
  complete document. A wrong `first_line` gives this subscriber less or more of the same document,
  and does not change what another subscriber gets. The window adds no document to the history of
  the panel. The home answers a page of the live document directly in
  `handle_history_request`. The page has at most the blocks of the published document and passes
  the same validation as each other page. A request with a `before_line` after the first block of
  the subscriber gets `Unavailable`. A picture or file above the start needs a page that went to
  this subscriber, with the same file at the same position (`SentHistory::has_live`).
- **Untrusted subscribes held before the first catalog.** Each
  `ConversationSubscribe` from an away device is untrusted input. Before the
  home publishes its first catalog, `handle_conversation_subscribe` holds valid
  subscribes in `DeferredSubscribes`
  (`crates/horizon-core/src/sync/conversation/publisher/deferred.rs`).
  `DeferredSubscribes` ignores a wrong `node_id` or zero `subscriber_id` and
  replaces a duplicate `(subscriber_id, panel_id)` entry with no count change.
  It bounds memory to `MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER` (`64`)
  per subscriber and `MAX_DEFERRED_TOTAL` (`4_096`) in total, and returns
  `ConversationFallback::Unavailable` (`stream_epoch = 0`) above either limit.
- **Removal and catalog-time checks for held subscribes.**
  `ConversationUnsubscribe` removes a held entry, also when the hub
  unsubscribes a disconnected or revoked subscriber, and
  `ConversationPublisher::reset` clears the buffer. When the first catalog
  arrives, `flush_deferred_subscribes` drains held entries in
  `(subscriber_id, panel_id)` order through `handle_subscribe`.
  `handle_subscribe` checks access against the live catalog (panel presence,
  agent kind, live terminal, and active limits) before it allocates state. A
  panel that is still absent returns `ConversationFallback::PanelClosed`, and a
  non-agent panel returns `ConversationFallback::NotAnAgent`.
- **Not guaranteed for held subscribes.** No timer expires a held subscribe
  while the home stays connected without a catalog; it stays until the first
  catalog, `ConversationUnsubscribe`, or session reset. The home trusts the hub
  to authenticate devices, assign `subscriber_id`, and send
  `ConversationUnsubscribe` on disconnect or revocation. When
  `MAX_DEFERRED_TOTAL` (`4_096`) entries fill the buffer, a new subscribe from
  another subscriber receives `ConversationFallback::Unavailable` until
  capacity frees or the catalog arrives. A subscribe for a panel that never
  appears returns `ConversationFallback::PanelClosed` only after the first
  catalog arrives.
- **Permission prompt fallback.** The home reads untrusted terminal output.
  Only an active `doc.permission_prompt` sets `approval_open` on an
  `Unavailable` fallback. A complete question form in the read-only
  prompt clears the flag. The reader supplies the fixed label. The home
  still withholds that prompt and applies the same input checks.
  The flag carries no prompt content. It does not
  prove that the action is safe. The publisher compares the flag and the
  reason for each subscriber to prevent repeated notices. When the prompt
  closes, the publisher resumes with a `ConversationFull` in the same
  `stream_epoch`.
- **Start page notice (`SYNC-246`).** The reader decides from untrusted
  terminal output that an agent is ready for its first message. A program can
  draw such a screen. The result is only a fixed text on the away device in
  place of the terminal mirror, and **Terminal** stays one click away. The
  flag carries no terminal text and does not change the input checks.
- **Prompt suggestion (`SYNC-171`).** The home reads `controls.prompt_suggestion`
  from the same bounded worker pass that builds the live tail and publishes it
  only when the document has conversation form and `derive_agent_state` is
  `WaitingForInput`. Terminal restarts, epoch rotations, and alternate-screen
  transitions clear the held suggestion. A change or clear of the suggestion
  alone advances `published_revision` in the same `stream_epoch` and emits a
  `ConversationDelta` carrying the complete replacement (empty string to clear).
  The suggestion is untrusted display text extracted from terminal output and
  never triggers input or grants authority.
- **Messages against the live screen (`SYNC-172`).** The home does not trust the
  away device to know which prompt is open. `panel_input/message_guard.rs`
  reads the live terminal before each part of a message and before its Enter.
  An ordinary message, or its Enter up to 60 seconds later, never reaches an
  open question, permission prompt or overlay. The Enter of a prompt reply has
  the same rule. A question or a permission prompt that is only in the scrollback
  counts as an overlay (`panel/conversation/live_menu.rs`), so it gets no message
  and no digit. An own answer reaches only the own-answer row of an open
  question. A reply that is the number of an option is written as this one digit,
  so no Enter goes to the next question or prompt. The Tab and the Enter after an
  own answer of a multi-select question of Claude Code go through only when the
  terminal shows that answer in its row. An ordinary message never joins text that
  is already in the input field of the agent. The field text comes from the
  screen, so a program can forge it: the worst result is a refusal. The home
  does not send the field text to the away device in the refusal. Shift+Tab
  that is not marked as Terminal-view input never reaches an open permission
  prompt, an unknown prompt, a menu or a full-screen program, because it can
  approve a file and all later edits. A refusal
  writes no byte. A refused Enter ends its message, and the next key of the device
  is a single key again. One character without a name goes to the terminal without a
  check, because it can be a key. An Enter directly after it does not answer a
  question, a permission prompt or a menu. The home refuses it one time, and the
  person can press Enter again. The Enter that submits the ticks of the same open
  question passes. The home reads the terminal at each of the two writes. A paste
  with the mark of `SYNC-167` goes to the terminal without a check, but the mark is
  for one input. An Enter without the mark that is the next input of the device
  within 60 seconds does not answer a permission prompt, or a question that opened
  after the paste. The home refuses it one time (`message_guard/marked_text.rs`). A program
  that forges the screen can only cause a refusal or let the Enter pass to itself. The
  state holds
  at most 256 open messages and 256 marked pastes. It gives no protection against a device with
  **Full access** that sends single keys or marks its input as Terminal-view
  input: such a device can operate the terminal.
- **A message and its Enter in one input (`SYNC-183`).** `ClientInput.submit`
  asks the home to write the Enter after the text. A wrong Enter can approve an
  action, so `panel_input/text_submit.rs` writes it only when the live screen
  shows exactly the text of this input in the input field of the agent, or the
  one placeholder that stands for it, no prompt, question or overlay opened
  after the text, the terminal is the same live one, and its input counter did
  not change. The terminal counts each input of its own keyboard and of all
  devices, and it compares the count and writes the Enter under one lock. When
  one fact is not true or stays unknown, no Enter goes out and the device gets
  `NotSubmitted`. The placeholder of a long paste does not show the text
  (`panel_input/placeholder.rs`). The input counter gives the proof: the field
  was empty before the paste, the terminal got no other input in the second
  before it, and none after it. The start of the home counts as an input. The
  number in the placeholder must also be the count of the text. A placeholder
  that stood in the field before the paste is no proof, because a person can
  have pasted it. For pictures without words, the terminal got no other input in
  the 10 seconds before the paste, and the field shows one placeholder for each
  quoted path. Codex gets one paste for each path of such a message, all in one
  write. Its placeholders must have the numbers from 1 in order. The home does not
  type a text that it cannot compare later: an
  input field that it cannot read now, a long paste without such a number, a
  text with a meaning of its own for the agent, a character that a terminal can
  change, or a text that is too high for the terminal. The device then gets
  `SubmitUnavailable`. The one command of the agent that the home types is the one that
  clears its context (`CONV-335`). It goes only into an empty field of an agent that
  waits, and the compared text is the command itself. The command menu must be open with the
  same command on its one marked row, so an Enter cannot run another command. Without its
  Enter, the home removes this command with one `Ctrl+U`. It does so only when the field
  shows exactly the command and the terminal got no other input, so a device cannot use
  it to remove the text of a person. After the Enter, the home refuses an `Escape` or a
  `Ctrl+C` of a device for one second and while the agent shows that it runs its
  `SessionEnd` hook. A program that forges this status only keeps a stop of the
  composer out. Direct terminal input still goes to it. A device with **Full access** can
  type the same command in the Terminal view, so this gives it no new right. For a panel
  whose input field the home can never read,
  the device gets `SubmitUnsupported`. The kind of the panel alone decides this
  result. While a text waits for its Enter, the later inputs of the panel wait
  in the queue of the model hold, with the same limit and the same check for
  expiry, and a model change waits for the Enter. Direct terminal input goes to
  the terminal at once and ends the wait without an Enter. It waits only during
  a model change and behind an earlier input of its own device. The text of the
  field comes from the screen, so a program in the terminal can forge it. The
  Enter then goes to that same program. The home writes no part of the text to
  the log or into the result. A prompt that opens after the last look and before
  the agent reads the Enter is the remaining gap. The two inputs of an older
  device have the same gap. When the live screen of any of the five agent
  kinds is `Working` (or `WaitingForInput` while the panel queue already holds
  earlier items), no non-input prompt or detailed transcript view is open, and
  the terminal input line is empty, `text_submit.rs` places the untrusted
  message in `PanelMessageQueueHandle` (`MAX_QUEUED_PANEL_MESSAGES = 16`,
  `SYNC-247`), writes zero PTY bytes, refuses slash commands, and merges
  sanitized single-line
  previews (`format_queued_preview`) into `doc.queued_previews`. The home sends
  the waiting entries as one sanitized paste, and only after a settled
  `WaitingForInput` screen with no open prompt,
  card, model switch, context clear, or non-empty input line. One exception is a
  prompt that the agent put back into its field after the Stop key of **Send now**:
  no other input came after that key, and it is less than 10 seconds old.
- **Stop and the waiting messages (`CONV-355`).** `panel_input/stop_key.rs` reads
  the live screen before an interrupt key goes out. It keeps the entries only when
  the key stops a working agent, or when the key is a Stop of the composer and the
  turn ended a moment ago. The same key to a card or a menu keeps nothing. The
  second Ctrl+C for Grok goes out with `write_input_if_untouched`, so an input
  of a person between the two keys cancels it. It cannot answer a prompt that
  the person opened after the Stop.
- **The waiting messages on other devices (`SYNC-250`).** The home publishes the
  full text of each entry to each paired device, also to a device that can only
  view. Such a device already sees the same text in the conversation and in the
  terminal after the message goes out. `exec_message_queue` takes an action only
  for an own panel of the home and for a message that still stands in its queue.
  A late or repeated action changes nothing. The text of an action never goes to
  the terminal, because an action holds only IDs.
- **Plain-text agent questions and replies (`SYNC-238`, `SYNC-239`).** The home
  publishes `AgentWhy.question` only while the program runs, the turn of the
  agent ended, and no prompt is active in the catalog
  (`published_plain_question`). A `ClientInputPayload::QuestionReply` is
  untrusted text from a **Full access** device and waits in `HeldPanelInputs`
  during model switches like other terminal input.
  `panel_input/plain_question.rs` checks on one copy of the
  live screen and under the same terminal input count that the agent waits for
  input (`WaitingForInput`), no non-input prompt is active, and the live
  document yields the same SHA-256 `question_id`. Otherwise it returns
  `PromptStale` and writes zero bytes. For an unfolded reply whose last word
  starts with `@`, `/`, `$`, or `#`, the home appends one space to the paste so
  the cursor does not hold an agent completion list open; command, `?`, and
  trailing-backslash replies stay `SubmitUnavailable`, and unreadable agents
  return `SubmitUnsupported`. After the paste goes out, the Enter follows the
  exact `SYNC-183` checks above. An older home skips tag `16`, decodes an empty
  payload, and types nothing. A program in the terminal can forge the screen
  text; the reply then goes to that same program.
- **The digit of a question card (`SYNC-190`).** `ClientInput.question_answer` names
  the question and the row of a digit. The name is untrusted text of the device. The
  home compares it with the live screen (`panel_input/question_digit.rs`) and never
  writes it to the terminal, the log or a result. The keys that go out are always the
  keys of a row on that screen. The home writes them only when the screen shows this
  question and the digit chooses this row. An input that goes to the terminal after the
  digit arrived keeps the digit out. The comparison of the input counter and the write
  are under one lock. A digit can wait for 1 second, so that the agent can draw. It then
  waits in the list of the Enters, with the same limit of 64 entries. A digit that was
  not typed also keeps the text and the last key of its own answer out. A program in the
  terminal can forge the text of the screen. The digit then goes to that same program. A
  device with **Full access** can send the same digit without a name, so the field gives
  no protection against such a device. It protects a person from a late digit.
- **Composer input at the home.** While a permission prompt is open on a
  home agent panel, `evaluate_panel_input` checks inbound away composer
  submissions (`RemoteTerminalInputKind::ComposerSubmit`) via
  `validate_remote_raw_bytes`: it refuses bracketed pastes (`ESC[200~`),
  continuation chunks of refused or in-flight pastes, their paired follow-up
  Enter (`\r`) from the same `(panel_id, device_id)` within `PASTE_ENTER_GRACE`
  (`1 s`, because `ClientInputPayload::RawBytes` carries no wire pairing marker;
  after grace expires a later Enter is treated as a normal bare Enter). For a
  refused paste, the grace also applies to the clock of the sender
  (`created_at_ms`) for at most `60 s`. A wrong clock can only make the home
  refuse an Enter. The home also refuses
  `PromptDecision::ReplyText` (refused by the total rule for `PermissionOpen`),
  returning `InputOutcome::Refused` with zero PTY bytes. Direct terminal input
  (option digits, bare Enter not paired with a paste, Escape, arrow keys, and
  typed characters in the terminal mirror) and hook-based `PromptAction`
  decisions retain their existing keys. Two keys are different: the home refuses
  one time an Enter that comes directly after one character without a name, and an
  unmarked Enter behind a marked paste (`SYNC-172`). `RawBytes` with
  `ClientInput.direct_terminal_input` (`SYNC-167`) came from typing or a
  paste in the Terminal view of a Full mirror: the home writes it as direct
  terminal input. An unmarked Enter behind a marked paste must not answer a prompt
  that opened after it (`SYNC-172`). The home writes no text, marked or not, while the
  live screen is the detailed transcript view of Codex or Claude Code, because that
  view loses it (`SYNC-220`). The home reads the rows and the cursor row of the
  live screen for this check and puts none of their text in the result or the log. A
  program in the terminal can forge them. The device then gets its text back, and the keys still
  pass. An unmarked Escape or `Ctrl+C` is the exception: the home refuses it in that view
  unless the published attention is idle, done or exited, because it can be a Stop that the view
  would take (`SYNC-221`). These rules give no protection against a device: they prevent a
  lost text and a lost Stop. The mark gives no
  role or prompt authority. The protocol clears it on other payloads.
  Unmarked input, from the composer, the phone or an older peer, keeps the
  byte classification. A screen decision without a hook
  needs a live matching proof (`CONV-130`) and a single-use ID. It sends
  only the one-time confirmation or final refusal digit, with no Enter.
  `refused_pastes` is bounded at `MAX_REFUSED_PASTES = 256` entries and purged
  on expiry.

## Conversation picture serving (`conversation-pictures-v1`)

`crates/horizon-core/src/sync/conversation/pictures/` (`mod.rs`, `encode.rs`,
`observe.rs`, `stamps.rs`, and `worker.rs`) and
`crates/horizon-core/src/sync/conversation/publisher/pictures.rs` resolve,
decode, downscale, re-encode, and chunk conversation pictures on the home
workstation off the UI thread. They also write the pixel dimensions of each
picture into the published conversation document.

- **Untrusted input.** Every `ConversationPictureRequest` and
  `ConversationPictureCancel` from an away device is untrusted (including
  `block_id` and `embed_index`). The conversation document text that names an
  embed path is untrusted. The content of each picture file is untrusted. An
  agent or another process can write, replace, or remove a picture file at any
  time.
- **Document identity only, same resolver as desktop.** The home never accepts
  a file path from an away device. It looks up `(panel_id, stream_epoch,
  revision, block_id, embed_index)` inside the panel's active conversation
  document or bounded revision history (`MAX_CONVERSATION_REVISION_HISTORY =
  16`) for an actively subscribed `subscriber_id`. A block before the live
  tail must pass the older page checks below. It checks that the target
  embed has `EmbedKind::Image`, builds `ConversationAssetRoots` through the
  single shared `PanelConversationAssetSource::roots_for_document` function
  used by desktop `panel_conversation_asset_roots_for_node` (`launch_cwd` with
  no `.` fallback when absent, `attached_files`, `panel_upload` for that panel
  only, `doc.agent_sent_files`, and `places`, with
  `MAX_CONVERSATION_ASSET_BYTES = 20 MiB`), and opens the file through
  `open_resolved_asset`. An away device
  can never read a file that the desktop conversation view would not show.
- **Pictures in the places of the file preview, only with the file setting.**
  An agent can work in the worktree of another repository. The home serves a
  picture there from the places that `resolve_panel_file_location` serves for a
  file preview of the same panel, when `SyncConfig.allow_panel_file_fetch` is
  `true` and the panel has a working folder on the home
  (`HomeFileAccess::asset_source`). With the setting off, or for an SSH, remote
  workspace, machine or mirror panel, the answer stays `NotAllowed`. A name
  without a file in a served place gives `NotFound`. A refused place gives
  `NotAllowed` with a file and without one. The limits of this source are in
  [the conversation boundary](conversation.md). The role rule of pictures does
  not change: a paired device with **View and approve** sees a picture from
  these places as a re-encoded copy. It cannot select a path, because the
  request has no path. Only a **Full access** device can fetch the original.
- **Own panel upload folder only, decided by identity of opened directories.**
  For `panel_upload`, `crates/horizon-core/src/conversation_assets/upload.rs`
  and `dir_identity.rs` share the upload root, `node_folder`, `panel_folder`,
  and `is_upload_name` rules of `crates/horizon-core/src/sync/panel_upload`.
  Before walking any candidate path, the resolver opens the current cache
  upload root and the legacy `.horizon-panel-files` root (when they exist)
  without following symlinks below the cache or home folder and records each
  opened handle's `(st_dev, st_ino)` identity through `MetadataExt`. During
  `walk_confined_in_dir` (including every ancestor directory opened along the
  root and every step of `agent_sent_files`), every opened directory handle is
  compared by `(st_dev, st_ino)` with those recorded identities, never by path
  spelling, `Path::starts_with`, string comparison, `canonicalize` of a request
  path, or case folding. The own-upload branch proves ownership by identity as
  well: the asset path must be absolute or start with `~/`, must contain no
  `..` component, must open a parent directory handle with the same `(st_dev,
  st_ino)` as the panel's own opened private upload folder (checked for owner
  UID, `0700` mode, and `O_NOFOLLOW`), must match `is_upload_name`, and must
  open as a regular file owned by the home user with `O_NOFOLLOW | O_NONBLOCK`
  and `fstat` device, inode, owner, and size checks. Every other path that
  enters either private upload tree (another panel's upload folder, changed
  letter case on case-insensitive APFS, NFC/NFD folder normalization variants,
  symlinked ancestors, bind mounts or firmlinks, unfinished `.part` files,
  non-upload file names, subdirectories, symlinks, or `..` paths) is refused
  with `NotAllowed`, even when `launch_cwd` is `$HOME` or `agent_sent_files`
  names the path.
- **Off-UI-thread decode, content sniffing, and bounded re-encode.** All file
  reads (`read_bounded_opened_file_cancellable`), content-sniffed image
  decoding (`ImageReader::with_guessed_format`, never trusting file extensions),
  downscaling to at most `CONVERSATION_PICTURE_MAX_SIDE` (`1_600` px longest
  side), and PNG or JPEG re-encoding to at most
  `CONVERSATION_PICTURE_MAX_BYTES` (`1_572_864` bytes) run on one lazily
  started worker thread (`horizon-sync-convo-pic`). Original file dimensions
  (`1..=16_384` per side, `<= 64M` pixels) are returned in the chunks.
- **Bounded cache, fairness, and cancellation.** A bounded LRU RAM cache
  (`CONVERSATION_PICTURE_CACHE_MAX_ENTRIES = 32`,
  `CONVERSATION_PICTURE_CACHE_MAX_BYTES = 16 MiB`) keyed by content identity
  (SHA-256 of opened file bytes plus target `max_side`) avoids repeat decode
  work only after `open_resolved_asset` succeeds for the requesting panel.
  Per-subscriber limits (`4` in-flight requests, `4 MiB/s` byte budget) refuse
  flooding with `ConversationPictureOutcome::Busy`. `ConversationPictureCancel`,
  unsubscribe, and session reset set the job's atomic cancel flag and drop
  pending chunks.
- **Not guaranteed.** The home does not send raw original files or animation
  frames beyond the first frame; re-encoded JPEG output is lossy. Isolation of
  private upload trees is decided by the identity of opened directories, not by
  file inode: a hard link to an uploaded file placed inside another allowed
  root shares the file inode in a different directory outside the upload trees
  and is not blocked by the upload-tree guard. A local process running as the
  home user already has full read and write access to every upload folder and
  can read, copy, hard-link, modify, or replace files before the worker reads
  them. Because `panel_upload` allows every complete picture upload in that
  panel's own upload folder, a second paired away device subscribed to the same
  panel can also view a picture that the first away device uploaded to that
  panel.

### Dimension stamps in the published document

A stamp is the `(width, height)` that the home writes into an image `Embed`
of a published `ConversationDocument`. With a stamp, an away device can
reserve the picture box before the picture bytes arrive. An embed with
`(0, 0)` has no stamp. The module doc of `pictures/stamps.rs` gives the model,
the transition table, and the table of what is compared with "current". That
module doc and this section must agree.

**Model.**

- `PanelConversationState` owns the published revisions of a panel and its
  stamps (`PanelPictureStamps`). There is no other owner and no cache that
  more than one panel uses.
- Each different image asset of the newest worker document has one entry, to
  a maximum of `MAX_STAMPED_PICTURES_PER_PANEL = 512`
  (`DocumentLimits::MAX_EMBEDS_PER_DOCUMENT`). An entry is in one of three
  states: `Unstamped`, `Stamped`, or `Doubted`.
- Only a job on the picture worker thread reads a picture file. An
  *observation job* opens the file with `open_resolved_asset` and reads the
  header with `probe_dimensions_from_opened_file`. A *bytes job* is the
  decode for a picture request. The publisher thread (`horizon-sync-pub`) and
  the UI thread read no picture file.
- The picture service gives each job a sequence number that increases. The
  one worker thread runs the jobs in queue order and returns the results in
  that order.
- One pure function, `transition(state, event, now)`, changes the state of an
  entry. Its match has no wildcard arm. The events are `Picture(dimensions)`
  and `NoPicture`.

**Guarantees.**

1. *One revision owner.* In one `(panel_id, stream_epoch)`, the published
   revision increases strictly. A published `(stream_epoch, revision)` names
   one document that does not change. A stamp change between two worker
   outputs gets the next revision from the same counter
   (`publish_due_picture_stamps`).
2. *Source of a stamp.* A published stamp is a value that a job read from the
   file that the asset named under allowed roots `R`. `R` were the roots of
   the stamps from the time the job was put in the queue to the time its
   result was applied. The value is the header dimensions from an observation
   job, or the original dimensions from a bytes job that decoded the picture.
   The two jobs use the same decoder for a file, and a test compares the two
   values for PNG, JPEG, GIF, WebP, and BMP files.
3. *One comparison with "current".* `PanelPictureStamps::apply` is the only
   place that accepts a result. It accepts a result only if the panel has an
   entry for the asset and the sequence number of the job is higher than
   `applied_seq` of the entry. A roots change, a new entry, a new panel state,
   and a new terminal each put `applied_seq` at the highest number that the
   service gave out. Thus a result is dropped if its job was put in the queue
   before one of these events. The publisher compares the roots (full values,
   not a hash) at the start of each step, before it applies results, and when
   it accepts a worker document.
4. *Removal needs two looks.* An entry changes from a state with a stamp to
   `Unstamped` only after two observation jobs gave `NoPicture`, and the
   second job was put in the queue `PICTURE_SETTLE_WINDOW = 250 ms` or more,
   in publisher time, after the first result was applied. These events remove
   no stamp: a bytes job that failed, a refused or cancelled request, a full
   queue, a roots change, a new stream epoch of the same terminal, a new
   subscriber, and a worker document that still has the picture. An entry
   goes away, and its stamp with it, only when its picture is not in a new
   worker document, when the terminal of the panel is replaced, or when the
   panel state goes away.
5. *Stamp at publication.* The publisher writes the stamps of the entries
   into each worker document before it publishes it. A result that does not
   change the dimensions makes no revision. The publisher makes a revision
   only for stamp changes at most one time in each
   `CONVERSATION_MIN_UPDATE_INTERVAL = 100 ms` for each panel. Thus many
   results make few revisions. While the panel publishes documents, a stamp
   change waits at most that time for its revision.
6. *Served bytes.* When a bytes job decodes a picture under the roots of the
   stamps, the publisher applies its original dimensions to the stamps in the
   step that returns the chunks. The chunks carry the same original
   dimensions.
7. *Bounded work.* An entry has at most one observation job in the queue or
   in work at a time. The service holds at most
   `MAX_QUEUED_PICTURE_OBSERVATIONS = 64` waiting observation jobs for all
   panels, and counts them apart from bytes jobs, so observation jobs do not
   make a picture request `Busy`. An entry that is due stays due until the
   service accepts its job. A worker document makes at most
   `MAX_RECHECKS_PER_DOCUMENT = 64` entries due, plus its new entries. Each
   observation reads at most `MAX_CONVERSATION_ASSET_BYTES`. The stamps of a
   panel go away with its panel state.

**When an entry is observed.** An entry becomes due when it is made and when
the roots change. On each new worker document, the 64 entries without an
observation job whose accepted result is the oldest become due, so each entry
is due again in not more than `ceil(entries / 64)` worker documents. A
`Doubted` entry becomes due at the end of the settle window. An `Unstamped`
entry becomes due at `1 s`, `3 s`, `7 s`, `15 s`, and `31 s` after it lost or
did not get its stamp (`UNSTAMPED_RETRY_OFFSETS`).

**Limits.** These are not defects.

- *New picture.* The first revision that shows a picture has no stamp. The
  stamp comes in a later revision, after one job result. The same applies to
  a picture that left the newest worker document and came back, to a panel
  that lost its last subscriber and got a new one, to a panel that closed and
  opened again, and to a new terminal under the same panel key.
- *Quiet change.* A file that changes keeps its old stamp until the next
  observation of its entry. Without a worker document, a roots change, or a
  bytes job that decodes the picture, no observation occurs and there is no
  time limit.
- *Retry end.* A picture without a stamp is not observed by a timer more than
  `31 s` after it lost or did not get its stamp. A later worker document,
  roots change, or bytes job gives the stamp.
- *Header only.* A stamp tells that the header gave these dimensions. A file
  with a correct header and a damaged body has a stamp, and its picture
  request fails.
- *No file lock.* A writer can change the file during the header read. A
  wrong `NoPicture` removes no stamp (guarantee 4). A wrong `Picture` stays
  until the next observation of the entry.
- *No picture for longer than the window.* A file that cannot be read as an
  allowed picture at two observations, as guarantee 4 tells, loses its stamp.
  The cause can be temporary, for example an I/O error or a writer that
  needs more than `250 ms`. The stamp comes back with the next `Picture`
  result.
- *Roots change.* The stamp from the old roots stays published until a
  result under the new roots changes it. In that time the stamp can be for a
  file that the new roots do not allow, or for another file than the new
  roots name. The publisher sees a roots change at the start of its next
  step, or when it accepts a worker document. A result is accepted only if
  the roots did not change between the time its job was put in the queue and
  the time the result is applied. While the roots change again and again, no
  result is accepted.
- *Stamp after the chunks.* The revision with a new stamp can be up to
  `100 ms` later than the result (guarantee 5), and a subscriber gets a
  document at most each `CONVERSATION_MIN_UPDATE_INTERVAL = 100 ms`. Thus
  the revision with a new stamp can arrive at an away device after the chunks
  of the picture. The chunks carry the original dimensions.
- *Revision history.* A stamp revision uses one of the
  `MAX_CONVERSATION_REVISION_HISTORY = 16` places of the revision history, as
  a worker document does. A picture request for a revision that left the
  history gets `NotFound`.
- *Older revision.* A bytes job for an older revision whose roots are not the
  roots of the stamps gives no result for the stamps. A bytes job whose
  request was cancelled gives none.
- *Capacity.* The document builder permits at most 512 embeds in a document,
  so each picture of a built document has an entry. In a document with more
  than 512 different pictures, only the first 512 in document order get a
  stamp.
- *One worker thread.* A result arrives after the jobs that are in the queue
  before it, which can be 64 bytes jobs and 64 observation jobs. There is no
  time limit for a stamp. If the worker thread cannot start, or stops because
  of a panic, no job runs and no stamp changes.

## Conversation sent-file serving (`conversation-files-v1`)

`crates/horizon-core/src/sync/conversation/files/` (`mod.rs` and `open.rs`) and
`crates/horizon-core/src/sync/conversation/publisher/files.rs` validate, open,
and stream agent-sent files from the home workstation off the UI thread with
stop-and-wait chunking. `horizon-hub` relays these messages between capable
`DeviceRole::Full` away devices and capable homes (`docs/review/trust-boundaries/sync-hub.md`).

- **Untrusted input.** Every field of `ConversationFileRequest`,
  `ConversationFileChunkAck`, and `ConversationFileCancel` from a paired device
  through the hub is untrusted. Marker text in the panel transcript is also
  untrusted: any program that the agent runs can print a sent-file marker, so a
  marker grants no transfer right by itself.
- **Document identity and `agent_sent_files` membership only, never a path.**
  `ConversationFileRequest` carries no path or file name field. The home looks
  up `(panel_id, stream_epoch, revision, block_id, embed_index)` inside the
  panel's active document or bounded revision history
  (`MAX_CONVERSATION_REVISION_HISTORY = 16`) for an actively subscribed
  `subscriber_id`. It verifies that the target embed's exact `AssetRef` text is
  present in `doc.agent_sent_files` of that revision (returning
  `NotASentFile` otherwise, regardless of `EmbedKind`: a picture sent as a file
  is served). The `places` source of pictures does not apply to this route. A block before the live tail must pass the older page checks
  below, including membership in the loaded document.
- **Shared resolver, refuse list, and handle-based `fstat` checks.** The home
  builds `ConversationAssetRoots` through `HomeFileAccess::asset_source` and
  `roots_for_document` and opens the file through `open_resolved_asset` on a
  bounded worker thread (`horizon-convo-file`, at most
  `MAX_INFLIGHT_CONVERSATION_FILE_OPENS = 4` concurrent opens, `15 s` open
  timeout). On the opened handle, before returning any bytes or size error, the
  worker verifies:
  1. The canonical path does not lie below any entry of the shared home refuse
     list (`crate::sync::panel_file_refuse::refused_below_home`). The list
     holds the state folders of Horizon, so the home also refuses a sent file
     in the upload folder of another panel. The one exception is a file that
     the resolver opened through the own upload folder of the requesting
     panel, matched by the identity of the opened folder
     (`OpenedAsset::own_upload`). The panel file path (`PanelFileRequest`)
     already serves that file to the same **Full access** device, so the
     exception gives no new access. A path spelling alone never sets it.
  2. `fstat` on the opened handle proves a regular file owned by the home
     process user (`uid_matches`). An empty file is served as one `Ok` chunk
     with no data and `total_size == 0`.
  3. The size is at most `min(req.max_bytes, MAX_CONVERSATION_FILE_BYTES)`
     (`256 MiB`); larger files return `TooLarge` with `total_size` clamped to
     `MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES` (`256 MiB + 1`).
  A resolved path with no file (`AssetResolveError::Missing`) returns
  `NotFound`, the answer of the picture transfer for the same case, so the
  away device can show that the file is gone. All other resolution,
  refuse-list, or owner failures return uniform `Refused`. No answer carries a
  path or detail on the wire. The home never logs a path or file name at
  `info` level or above for this transfer.
- **Stop-and-wait streaming, size-change guard, and bounded lifecycle.** Chunk
  `seq = 0` is read on the open worker; later chunks (at most `256 KiB` each)
  are read on `horizon-sync-pub` only after the matching
  `ConversationFileChunkAck` (`seq`). The time to the acknowledgement selects
  the size of the next chunk (`PartSize`), only between `32 KiB` and `256 KiB`
  and never so small that the file needs more than `1_024` chunks. An away
  device that is slow on purpose thus changes only the size of its own chunks.
  Unknown requests, mismatched panel IDs,
  and out-of-order `seq` acks are ignored (matching `PanelFileNodeService`).
  Each read checks the opened handle's `fstat` size before and after reading; a
  file that shrinks or grows between chunks ends immediately with `Refused` and
  never sends a `last` chunk of wrong size. At most
  `MAX_CONVERSATION_FILE_TRANSFERS = 8` transfers (opening plus active) may run
  at a time across all subscribers (`RateLimited` above the bound), with a
  `30 s` idle timeout between chunks and a `30 min` total lifetime limit
  (`TimedOut`). `ConversationFileCancel`, unsubscribe, panel close, epoch
  rotation, and session reset end affected transfers and close their open
  handles.
- **Role enforcement and no home toggle.** The home does not receive the
  subscriber's `DeviceRole` (it sees only the hub-assigned `subscriber_id`).
  Just as for `panel-file-fetch-v1`, the hub enforces `DeviceRole::Full` in
  `crates/horizon-hub/src/conversation/files.rs`. The home declares
  `conversation-files-v1` whenever
  `conversation-v1` is enabled, with no separate home toggle, because a
  `DeviceRole::Full` away device can already type into the home's terminals.
- **Not guaranteed.** The home does not scan or filter file contents for
  malware or secrets outside the refuse list. In-place writes to the same open
  file that keep its length unchanged can still alter unread bytes before a
  later chunk is read. The `NotFound` and `Refused` answers together tell a
  `DeviceRole::Full` away device if a path that the agent printed has a file,
  also for a path below the refuse list. That device can already learn this
  through a terminal of the home.

## Repository clone on the home (`repo-clone-v1`)

`crates/horizon-core/src/sync/repo_clone_node.rs` and
`crates/horizon-core/src/sync/repo_clone_node/mapping.rs` handle
`RepoSearchRequest`, `RepoCloneProbeRequest`, `RepoCloneStart`, and
`RepoCloneCancel` on the home publisher off the UI thread and off the publisher
loop.

- **Same clone engine and trust boundary.** All source parsing, destination
  checks, `gh` listings, and `CloneJob` runs go through
  `horizon_core::repo_clone`. Read `docs/review/trust-boundaries/sync-repo-clone.md`
  and `docs/review/trust-boundaries/repo-clone.md` for the full list of
  guarantees, bounds (`MAX_ACTIVE_CLONES = 2`, 8 concurrent probes, 4 progress
  events per second per clone, 5-minute repository list cache), workspace
  creation on `Done`, and bounded 2-second cancellation on home stop.

## Pull requests and GitHub items on the home (`pull-requests-v1`, `pull-request-pictures-v1`, `github-references-v1`)

`crates/horizon-core/src/sync/pull_requests_node.rs` answers
`PullRequestListRequest` from one cached `gh api graphql` result, off the UI
thread and off the publisher loop. No value from this request goes to `gh`.
The child module `pictures` answers `PullRequestPictureRequest` for a row of
that list only, and downloads from one GitHub host. The child module
`references` answers `GithubReferenceRequest` with one read of the item that the
request names, on a worker thread, with at most three calls at a time.
Read `docs/review/trust-boundaries/sync-pull-requests.md` for the guarantees
and the limits.

## Conversation older history serving (`conversation-history-v1`)

- **Untrusted input.** `ConversationHistoryRequest` frames from subscribed away
  devices.
- **Guarantees.** `ConversationPublisher` keeps live-tail publishing
  (`ConversationFull` and `ConversationDelta`) isolated from loaded older pages
  (`CONV-63` I4). It enforces `stream_epoch` matching (`StaleEpoch`), keeps at
  most one pending request per `(subscriber_id, panel_id)`, reads older terminal
  rows under the bounded `conversation_lock_row_budget(cols)` lock hold, and
  parses and joins older pages off the UI thread on the shared
  `ConversationWorker`.
- **One line space.** In one `stream_epoch`, the live tail and the older pages
  use one space of block line numbers. The `scroll_tracker` of the panel state
  is its only owner. Only `submit_panel_build_if_due` extracts a snapshot from
  the terminal. The history source gets a copy of each of these snapshots and
  does no extraction of its own. Each page copy reads the same tracker. Thus the
  scrollback limit and the eviction of old rows move the two sides together.
- **Restart of the line space.** When the tracker restarts its block lines
  (clear of the scrollback, terminal reset, eviction of more rows than the
  tracker can follow, a reflow that does not keep the coordinates, terminal or
  agent restart), the publisher starts a new `stream_epoch` and drops each
  build of the old space. A request that waits at that time gets `StaleEpoch`.
  The history source is reset in place before it gets the next snapshot. The
  same reset applies when the worker did not accept a snapshot for it.
- **Files and pictures on a page.** A block number, marker or name from an away
  device cannot authorize a read. Only after a page passes wire validation
  does the publisher record its subscriber, block line, embed index, asset
  and kind for agent-sent files and pictures in person blocks. It retains
  the origin of each position. This records a page prepared for that
  subscription. The wire has no receipt proving that the device displayed the page. A replacement page revokes
  the old positions in its range. A panel keeps the last 512 positions
  across all subscribers. Neither a whole page nor file bytes are pinned.
  A file or picture lookup below the first live line requires the current
  epoch, a retained revision sent to that subscriber with history available,
  a live history source and a tail that still permits more history. The
  home keeps up to 16 qualifying revision numbers per subscriber and panel.
  A build skipped between sends does not qualify. The loaded document
  must still have the same author, embed kind and exact asset. An agent
  file must still be listed as sent. A person picture can use only the
  picture request with the current panel's attachments and own uploads.
  Neither the working directory nor an agent's list grants access at that
  position. The picture worker checks access before using cached bytes.
  A file request for that older person position receives no bytes.
  An invalid or expired position returns `NotFound`. A fallback, clear,
  stream reset or subscription replacement invalidates the corresponding
  positions. The ordinary file and picture checks still apply. The bytes
  of a file can change after the page was sent.
- **Bounds on `before_line`.** A `before_line` above the first block line of
  the published live tail, or above the end of the line space, gets
  `Unavailable`. A page holds only blocks that start below `before_line`. The
  publisher does not return live tail blocks as an older page. If the
  last block groups commands across this line, the publisher cuts the
  group at the first command on or after the line. It uses only the
  worker's command lines for that history snapshot. Text from a device
  cannot select a command. This step adds no blocks or file positions.
- **A page joins `before_line`.** A page starts at the start of the loaded
  range that holds the line directly below `before_line`. Thus no line is
  absent between the page and `before_line`. The history source can have a gap
  between two loaded ranges: its page window releases pages, and the live tail
  can move away from the loaded pages. When the line directly below
  `before_line` is in a gap, the publisher loads the page for that line first
  and the request waits. The publisher does not answer from a range below the
  gap. A page has `has_more_above` set while a loaded range or kept terminal
  rows are below its start. `NoMoreHistory` is the answer only when no kept
  line is below `before_line`.
- **Divider mark (`SYNC-163`).** Only `BlockBody::Divider` sets
  `ConversationBlock.divider`. The text of an agent reply cannot set the
  flag. In full documents, delta upserts and older pages the publisher
  sends the same ID and a single unlinked italic inline in one agent
  paragraph. The [wire limits](sync-protocol.md) apply even to a label
  that came from the local reader.
- **Pages above a `/clear` (`SYNC-206`).** A `/clear` ends the memory of the
  agent, not the history of the panel. The publisher sends the true
  `has_more_above` while its live tail holds the divider, and it serves the
  lines above the divider to a subscriber of that panel. These lines were
  already available to the same subscriber before the clear, and they stay in
  the scrollback of the terminal that the subscriber can see. Thus `/clear` is
  not a way to hide text from an away device. The subscription, epoch, size and
  request checks of all other pages apply.
- **Limits.** Requests for an unsubscribed panel or stale epoch return
  `Unavailable` or `StaleEpoch` without reading terminal scrollback. The
  publisher answers a request only while the panel publishes a document. During
  a fallback state (alternate screen, agent exit, no document yet) the request
  waits. When the live tail starts in the middle of a block, the last block of
  the page is that complete block, so it can repeat rows of the first live tail
  block. Its block line is below `before_line`. While a request waits or a page
  is loaded, the worker builds each snapshot two times, one time for each side.

## Browser handoff (`SYNC-160`)

A return action can be late, repeated or for another request. Compare the
token with the current request before the driver command. At acknowledgement,
require a single confirmation for the same request ID and the normal manifest
check. A new driver or a replacement request must discard old permission.

Publish only the token and the failure flag for a handoff. Keep the reason,
the request ID and the error text on the home. A device with **Full access**
can send the action without a physical click. `browser_handoff` with
`cancel: true` clears a pending request only when `ManifestMirror` has 0
watchers and `user_active` is `false`, and refuses with `handoff_active` while
any mirror watches or a person controls the panel. On a headless home,
`crates/horizon-ui/src/app/headless/tick.rs` attaches a `SyncPublisherBridge`
waker that wakes the loop only when an away `BrowserAction` arrives,
`SyncPublisher` generates one random non-zero `NodePublish.run_id` per publisher
instance without persisting it, and
`BrowserFrameExporter` resets `last_field_focus` alongside `last_scroll_overlay`
on session reset and watch changes.
