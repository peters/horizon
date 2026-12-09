---
applyTo: "crates/horizon-core/src/sync.rs,crates/horizon-core/src/sync/agent_models.rs,crates/horizon-core/src/sync/browser.rs,crates/horizon-core/src/sync/browser/**,crates/horizon-core/src/sync/capabilities.rs,crates/horizon-core/src/sync/conversation/**,crates/horizon-core/src/sync/device.rs,crates/horizon-core/src/sync/device_video/encoder.rs,crates/horizon-core/src/sync/device_video/budget.rs,crates/horizon-core/src/sync/frame_jpeg.rs,crates/horizon-core/src/sync/frame_pacing.rs,crates/horizon-core/src/sync/panel_file.rs,crates/horizon-core/src/sync/panel_file_refuse.rs,crates/horizon-core/src/sync/panel_upload.rs,crates/horizon-core/src/sync/panel_upload/**,crates/horizon-core/src/sync/publisher.rs,crates/horizon-core/src/sync/publisher/**,crates/horizon-core/src/sync/repo_clone_node.rs,crates/horizon-core/src/sync/repo_clone_node/**,crates/horizon-core/src/browser/sync_mirror.rs,crates/horizon-core/src/device/sync_mirror.rs,crates/horizon-core/src/terminal/ansi_export.rs,crates/horizon-core/src/terminal/ansi_export/**,crates/horizon-ui/src/app/browser_mirror_stamp.rs,crates/horizon-ui/src/app/device_mirror_status.rs,crates/horizon-ui/src/app/sync/catalog.rs,crates/horizon-core/src/sync/output_coalesce.rs,crates/horizon-core/src/sync/ws_poll.rs,crates/horizon-core/src/terminal/wake.rs"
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
  (`crates/horizon-core/src/sync/device_video/encoder.rs`) with even dimensions
  not above the source, a forced key frame on stream start, on a rising
  `key_frame_epoch` (also on an unchanged page), on a format switch from JPEG,
  and at least every `90` frames, a new `stream_id` on restart or size change,
  and bounded retries so no access unit exceeds `MAX_BROWSER_FRAME_BYTES`.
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
  When a validated `PromptAction` resolves to non-empty bytes with a trailing
  `\r` (such as `y\r`, `n\r`, or a reply), the publisher writes the prefix to
  the PTY at once and queues the trailing `\r` in a bounded
  `MAX_PENDING_PROMPT_SUBMITS` (`64`) list with a `PROMPT_SUBMIT_ENTER_DELAY`
  (`250` ms) delay. The list drains during active sessions and offline backoff
  and clears on a `Welcome.store_id` change; when an entry becomes due, the
  publisher checks again that the panel is still in the live catalog with the
  same active `prompt_id` and a live terminal before it writes `\r`, so a
  resolved or replaced prompt never receives a late Enter.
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
  republishes the catalog whenever `owner_panel_id` changes. The publisher
  worker itself never spawns panels or runs shell commands outside existing
  registered PTYs.
- **Panel file requests run off the UI thread with strict path, owner, content, size, and descriptor checks.**
  `SyncConfig.allow_panel_file_fetch` defaults to `false` for new and existing
  homes. When `allow_panel_file_fetch` is `false`, `PanelFileNodeService`
  returns `PanelFileOutcome::Disabled` with an empty `detail` field before
  inspecting any path or file, so an away device can tell the user to turn the
  setting on without learning anything about files. When the setting is `true`,
  `PanelFileNodeService` on `horizon-sync-pub` serves a `PanelFileRequest` only
  when all six checks pass:
  1. The exact requested path text occurs as a whole path token in the
     retained scrollback or screen of that panel
     (`SyncTerminalHandle::contains_output_text`, which joins soft-wrapped
     terminal rows and skips hidden cells). Before the match there must be the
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
     be those of a PNG, JPEG, GIF, WebP or PDF file (a JSON or text file of
     credentials is refused by its type), the panel must show the full path,
     the file must be a regular file of the home user, and it must be
     `20 MiB` or smaller.
     The check uses the real path after `canonicalize`, so a link cannot give
     a refused folder a different name. It ignores ASCII case, and it refuses
     the entry and all that is below it. A path with a part that is not a
     text name is refused. The list cannot name each program that keeps a
     secret in the home folder. The limit that stays for such a folder is the
     type check: the home sends only a file whose first bytes are those of a
     PNG, JPEG, GIF, WebP or PDF file, and only when the panel shows its full
     path.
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
     WebP, or PDF (`detect_allowed_panel_file_media_type`). The file name is
     never trusted.
  6. Later chunks of at most `256 KiB` (`MAX_PANEL_FILE_CHUNK_BYTES`) read from
     that same open `File` handle only after each `PanelFileChunkAck`, with at
     most `16` active transfers and a `30 s` idle sweep.
  Every refusal other than the off setting returns the same
  `PanelFileOutcome::Refused` chunk with an empty `detail` field so the away
  device gets no hint about file existence. The node records each refusal reason
  and each served file with `tracing::info!` and never logs file bytes.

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

## Panel file transfer

File bytes, type declarations, lengths, sequences and paths from a peer are untrusted. The home checks the file setting and the local panel registration before file access. The worker selects the panel's folder and generates the name of each uploaded file. It publishes a complete file after checking its length and signature. The upload folder and files permit access only to the home user. A preview must name a file in that panel's working folder or a complete upload of that panel. Below the working folder, the refuse list of the fetch applies to the part of the path below the home folder. The home checks the path against retained panel output and opens an owned regular file under the permitted root. A refusal carries no path or file data. Local programs that run as the home user can read or change these files.

### The upload folder

An uploaded file is a temporary file. The home keeps it in a folder of Horizon in the cache folder of the home user: `horizon/panel-files/node-<digest>/panel-<digest>/` below `XDG_CACHE_HOME` or `~/.cache`, and below `~/Library/Caches` on macOS. A relative `XDG_CACHE_HOME` is ignored. The node digest is a part of the SHA-256 of the node ID, and the panel digest is the SHA-256 of the node ID and the panel ID. Two homes of the same user, for example a desktop and a test home, share the cache folder; the node folder keeps their panels apart. The home makes the `panel-files` folder and the folders below it with mode `0700`, opens them without a link (the path to the cache folder itself can go through a link, for example a home folder or a cache folder on a different disk), and refuses a folder that a different user owns or that others can enter. Each file has mode `0600` and a name that the home makes: a random identifier and the suffix of the checked type. The home writes a file under a hidden name that ends with `.part` and gives it the final name only when it is complete. The agent or the shell of the panel runs as the home user, so it can read the path that the home returns.

The home serves an upload only to a request that names the panel of that folder, and only a file with the name form of a complete upload. An unfinished file, a file with a different name, the upload of a different panel and each other file below the cache folder of Horizon are refused.

The home removes uploads with these rules (`crates/horizon-core/src/sync/panel_upload/store.rs`). They run on the publisher thread, not on the UI thread:

- When an upload arrives, the home first removes the uploads of that panel that are older than 7 days.
- A panel folder holds at most 2 GiB and at most 1024 entries. All entries count, also an entry that the home did not write. When a new file does not fit after the age pass, the home refuses it with `RateLimited`. It does not delete a newer file to make room.
- A panel that is absent from the catalog of the home for 10 minutes loses its uploads and its folder. The home applies this rule only below its own node folder, so it never removes the folder of a panel of a different home. The home examines the folders every 30 seconds while it has a connection to its hub. The grace time starts again when the panel comes back, so a catalog that is not complete for a moment deletes nothing. This rule also removes the folders that a stopped home left: their grace time starts at the first examination after the start.
- Every 6 hours, and at the first examination after the start, the home makes the age pass on the panel folders of all node folders. The age rule is the same for each home, so this is correct also for the folders of a different home. An empty node folder of a home that no longer exists stays.
- The folder `~/.horizon-panel-files` of earlier versions gets no new file. The home does not move its files, because a panel can still show their paths; it serves them with the rule above. The age pass removes them after 7 days, then the empty panel folders and the empty folder itself.

Each removal goes through the open handle of the panel folder and removes only a regular file that the home user owns and that has a name form of the home (a complete upload, or an unfinished file that is older than 1 hour; the home deletes a newer unfinished file only together with the folder of a closed panel). The save and the removal run one after the other on the same thread, so a removal never meets a file that a save still writes. The home never follows a link, never deletes below a folder that is not a panel folder, and removes a folder only when it is empty. A panel folder that holds a foreign entry stays, without its uploads. A file that a fetch has open stays readable until the transfer ends.

An away device with **Full access** can also discard a saved upload or cancel an in-progress upload through `PanelFileDiscard` (`panel-file-discard-v1`, `SYNC-105`). `PanelUploads::discard` runs on the publisher thread one after the other with saves and age passes. It returns `Disabled` when `sync.allow_panel_file_fetch` is off and `Refused` when `(node_id, panel_id)` is not a local terminal/agent panel with a working directory. For an in-progress cancel (`upload_request_id > 0`), it drops the matching in-memory `Pending` buffer (`Deleted`, or `NotFound` when absent; no partial file exists on disk while chunks arrive). For a saved-file discard (`saved_path` non-empty), it rejects relative paths and `.`/`..` components, scopes `saved_path` through `UploadRoots::scope` and `is_upload_name` to that panel's private upload folder below `horizon/panel-files/node-<digest>/` in the cache folder (or the legacy `~/.horizon-panel-files/panel-<digest>/` folder of the same panel), opens the folder handle with `O_DIRECTORY | O_NOFOLLOW` and `owned_directory`, and calls `store::remove_upload_file` (`statat(AT_SYMLINK_NOFOLLOW)` verifying a user-owned regular file, then `unlinkat` without `AT_REMOVEDIR`). Symlinks, directories, other panels' folders, non-upload names, and outside paths return `Refused`; absent files return `NotFound`. Because the away device identifies the file by its saved path, any **Full access** device of the same owner can discard an upload saved by another **Full access** device in the same panel.

The rules give no guarantee about the time of a removal on a home without a hub connection, and a program that runs as the home user can keep a copy of an upload in a different place.

## Agent model catalogs

A home with `read_agent_models` runs the model list commands of its coding
agents (`claude --version`, `codex debug models` and `agy models`) in
`crates/horizon-core/src/sync/agent_models.rs`. The output of these commands is
untrusted text: an agent update can change its format, and the shell startup
files of the person can write text before it.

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
  output above 4 MiB. The publisher reads only the newest snapshot.
- **The parsers drop what they do not know.** The Codex parser reads the first
  JSON value and keeps only listed models. The Agy parser reads only lines with
  a tab. Each model ID and effort must pass `is_valid_agent_model_id` and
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

- **No new file read.** The scan reads only the transcript paths that it
  already reads for the branch, from the same offset, with the same limits
  (64 KiB for each line, 16 MiB for each poll), off the UI thread.
- **Only fixed records count.** A Claude Code `api-request` record with
  `querySource` `repl_main_thread` and a Codex `turn_context` record give the
  value. A record with `isSidechain` or another record type gives nothing.
- **The values are checked twice.** The model ID must pass
  `is_valid_agent_model_id` and the level `is_valid_agent_effort`, in the
  scan and again in protocol validation. A value that fails is dropped.
- **Display only.** The home never types these values. A model change still
  goes through `SetAgentModel` and the catalog.
- **Not guaranteed:** that the value is the model of the next request. A
  `/model` command typed in the terminal shows only after the agent sends its
  next request.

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

## Prompt detail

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
- **An agent that writes text to a panel can expose allowed files under the home or temporary folder.**
  When `allow_panel_file_fetch` is on, any program that prints an image or PDF
  path to a panel makes that file (up to `20 MiB`, outside the refuse list of
  the home folder) fetchable by a paired `DeviceRole::Full` away device. This
  includes a picture or a PDF file in a dot folder that the refuse list does
  not name.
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
  the last away device cancels the panel and shuts down the worker.
- **Per-subscriber bounds, fairness, and rate limit.** Before allocating panel
  or subscriber state, `ConversationPublisher` enforces
  `MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER` (`64`) and
  `MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL` (`64`) (returning
  `ConversationFallback::Unavailable` above either cap and releasing counts on
  unsubscribe, panel close, and session reset). Each subscribed panel retains at
  most `MAX_CONVERSATION_REVISION_HISTORY` (`16`) recent document revisions in
  RAM and emits at most `MAX_CONVERSATION_UPDATES_PER_SEC` (`10`) updates per
  second per `(panel, subscriber)` with newest-state coalescing, round-robin
  panel order, fallbacks emitted ahead of data frames, and immediate full
  document replies to `ConversationResync`.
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
- **Permission prompt fallback and home-side composer-submit guard.** Carrying
  `permission_prompt` on `conversation-v1` is a later change. While
  `doc.permission_prompt.is_some()`, `ConversationPublisher` emits
  `ConversationFallbackReason::Unavailable` (without looping on repeated ticks)
  so the away device shows the terminal mirror where the prompt is visible, and
  resumes with a `ConversationFull` on the same `stream_epoch` once the prompt
  closes. Independent of the wire state, while a permission prompt is open on a
  home agent panel, `evaluate_panel_input` checks inbound away composer
  submissions (`RemoteTerminalInputKind::ComposerSubmit`) via
  `validate_remote_raw_bytes`: it refuses bracketed pastes (`ESC[200~`),
  continuation chunks of refused or in-flight pastes, their paired follow-up
  Enter (`\r`) from the same `(panel_id, device_id)` within `PASTE_ENTER_GRACE`
  (`1 s`, because `ClientInputPayload::RawBytes` carries no wire pairing marker;
  after grace expires a later Enter is treated as a normal bare Enter), and
  `PromptDecision::ReplyText` (refused by the total rule for `PermissionOpen`),
  returning `InputOutcome::Refused` with zero PTY bytes. Direct terminal input
  (option digits, bare Enter not paired with a paste, Escape, arrow keys, and
  typed characters in the terminal mirror) and explicit `prompt_id`-bound
  `PromptAction::Approve` and `PromptAction::Reject` pass unchanged.
  `refused_pastes` is bounded at `MAX_REFUSED_PASTES = 256` entries and purged
  on expiry.

## Conversation picture serving (`conversation-pictures-v1`)

`crates/horizon-core/src/sync/conversation/pictures/` (`mod.rs`, `encode.rs`,
`probe.rs`, and `state_machine.rs`) and
`crates/horizon-core/src/sync/conversation/publisher/pictures.rs` resolve,
decode, downscale, re-encode, and chunk conversation pictures on the home
workstation off the UI thread.

- **Untrusted input.** Every `ConversationPictureRequest` and
  `ConversationPictureCancel` from an away device is untrusted.
- **Document identity only, same resolver as desktop.** The home never accepts
  a file path from an away device. It looks up `(panel_id, stream_epoch,
  revision, block_id, embed_index)` inside the panel's active conversation
  document or bounded revision history (`MAX_CONVERSATION_REVISION_HISTORY =
  16`) for an actively subscribed `subscriber_id`. It verifies that the target
  embed has `EmbedKind::Image`, builds `ConversationAssetRoots` through the
  single shared `PanelConversationAssetSource::roots_for_document` function
  used by desktop `panel_conversation_asset_roots` (`launch_cwd` with no `.`
  fallback when absent, `attached_files`, and `doc.agent_sent_files`, with
  `MAX_CONVERSATION_ASSET_BYTES = 20 MiB`), and opens the file through
  `open_resolved_asset`. An away device can never read a file that the desktop
  conversation view would not show.
- **Off-UI-thread decode, content sniffing, and bounded re-encode.** All file
  reads (`read_bounded_opened_file_cancellable`), content-sniffed image
  decoding (`ImageReader::with_guessed_format`, never trusting file extensions),
  downscaling to at most `CONVERSATION_PICTURE_MAX_SIDE` (`1_600` px longest
  side), and PNG or JPEG re-encoding to at most
  `CONVERSATION_PICTURE_MAX_BYTES` (`1_572_864` bytes) run on one lazily
  started worker thread (`horizon-sync-convo-pic`). Original file dimensions
  (`1..=16_384` per side, `<= 64M` pixels) are returned in the chunks and also
  stamped onto `Embed.width` and `Embed.height` in published documents.
- **Identity-bound dimension stamping model.** A picture identity
  (`PictureIdentity`) is `(canonical_path, byte_len, modified)` taken from the
  same confined `open_resolved_asset` file handle that probes or serves the
  file. A dimension stamp is a fact about that identity, never about an asset
  path alone. All probe state lives in one bounded LRU map keyed by
  `(panel_id, AssetRef)` (`MAX_PROBED_DIMENSIONS_PER_PANEL = 4_096`, matching
  `DocumentLimits::MAX_BLOCKS`, and `MAX_PROBED_DIMENSIONS_TOTAL = 8_192`,
  refreshed on hit and cleared on panel close or reset) with no parallel
  pending set and no path-only carry-forward map:
  - **States, token guard, and single transition function:** all state
    transitions flow through one exhaustive pure function
    `transition(state, event) -> (state, effects)` in `pictures/state_machine.rs`
    (zero wildcard arms) over `Absent(seq)`, `Probing(seq, attempts,
    previous_identity)`, `Found(seq, identity, dims, roots_fp, recheck_after,
    revalidating)`, `PermanentFailure(seq, kind, identity, roots_fp)`, and
    `TemporaryFailure(seq, kind, identity, roots_fp, attempts, retry_after)`.
    Every state carries a monotonic observation sequence number `seq` (bumped
    whenever a newer identity, probe start, roots change, epoch rotation,
    eviction, or panel close is observed), the current document's `roots_fp`,
    and the panel's `stream_epoch`. Every asynchronous or deferred job (probe or
    bytes encode) captures `(current_identity, seq, roots_fp, stream_epoch)` in
    a non-cloneable `JobToken` handed out by the start effect (`QueueProbe`,
    `ReprobeChanged`, or `start_bytes_job`); every completion event
    (`ProbeResult*`, `BytesRequest*`) requires ownership of a `JobToken` and
    cannot be constructed without one. `transition()` drops any completion whose
    `token.seq() < state.seq()`, whose `token.identity() !=
    state.current_identity()`, whose `token.stream_epoch() !=
    state.stream_epoch()`, or whose `token.roots_fp()` does not match
    `state.current_roots_fp()` with `TransitionEffects::stale()`, unchanged
    state, and zero revision; any caller-side disk `stat` check is an
    optimization only, never the guard. Under the stale-while-revalidating
    invariant, a published stamp for identity `X` is removed or replaced only by
    positive knowledge: (a) a newer identity was observed for that key (`stat`
    shows different size or mtime, or the file is gone), (b) a completed probe
    or settled bytes decode failure of the current identity reports different
    dimensions or a permanent failure, or (c) a positive policy result computed
    against the current roots fingerprint of the current published document and
    current `stream_epoch` reports the picture is no longer allowed by the
    roots. A `NotAllowed` answer computed against an older revision's roots or
    an older `stream_epoch` is dropped as stale. Revalidation is a flag
    (`revalidating: Option<RevalidationToken>`) on `Found`, and `Probing` exists
    only for a key with no stamp. Starting,
    queueing, deferring past the inline budget, hitting a full worker queue,
    backing off, evicting entries, a `RootsChange` in itself, or a timer tick
    never clears or downgrades a visible stamp; when the LRU evicts a `Found`
    entry of a picture still present in the previous published document of the
    same epoch, `StampResolution::KeepPrevious` carries the stamp forward until
    positive knowledge replaces or clears it.
    Every opened-file failure (`NotAnImage`, `TooLarge`, `Unsettled`, opened
    `PartialOrUnreadable`) carries `Some(identity)`; `identity: None` occurs
    only when no file was opened (`InvalidAsset`, `NotFound`, `NotAllowedYet`,
    pre-open `Unreadable`). A file whose size or mtime changes between two
    checks, or whose mtime is within `PICTURE_WRITE_SETTLE_WINDOW = 250 ms`, is
    treated as unsettled: keep the previous `Found` stamp (or none), schedule a
    re-check, and never record `PermanentFailure`. `NotAllowedYet` retries
    immediately on `roots_fp` change with attempts reset; `PartialOrUnreadable`
    and `Unsettled` retry with bounded exponential backoff (`250 ms` or `1 s` up
    to `16 s`) while documents contain the picture; `NotFound` retries on timer
    backoff up to `MAX_DIMENSION_PROBE_ATTEMPTS = 5` and re-checks on worker
    documents within the rotating cursor window.
  - **Single writer of dimensions, bytes-server reporting, and liveness bound:**
    only `ProbeResultOk` with a current `JobToken` writes `Found` dimensions.
    The home bytes server (`resolve_and_encode_picture`) never writes `Found`
    dimensions directly; it reports token-guarded `PictureEvent`s
    (`BytesRequestOk`, `BytesRequestDecodeFailure`, `BytesRequestIoError`,
    `BytesRequestNotAllowed`) carrying the opened `PictureIdentity` and settle
    status. `BytesRequestOk` confirms the current `Found(F)` identity without
    changing dimensions, and for any different identity or non-`Found` state it
    bumps `seq` and emits `ReprobeChanged` so the single writer (`ProbeResultOk`)
    probes the current file on disk ahead of the picture chunks. A bytes-path
    failure for identity `X` never erases a `Found` stamp for a different
    identity `F != X`, never becomes permanent for the path, and maps
    read/metadata errors to `PartialOrUnreadable` (never `NotAllowedYet`).
    Once a file settles as a complete valid picture within current roots and
    stays unchanged while a document with `N <= 4_096` unique images contains
    it, the published embed reaches its true dimensions within at most
    `max(ceil(N / 64), 1)` worker documents or `1` timer tick (`<= 16 s`) plus
    at most `2` probe completions with no other external event.
  - **Identity re-check trigger and cost bound:** each time a worker document
    contains a picture, `ConversationPublisher` (running on `horizon-sync-pub`,
    never the UI thread) verifies `roots_fp` and runs a cheap metadata `stat`
    on `identity.canonical_path`, rate-bounded by
    `MAX_IDENTITY_RECHECKS_PER_DOCUMENT = 64` stats per worker document using a
    per-panel rotating cursor. For a document with thousands of pictures, each
    worker document or scheduled probe pass performs at most `64` `stat` calls
    and at most `MAX_INLINE_REPROBES_PER_DOCUMENT = 8` header-only
    `open_resolved_asset` re-probes on detected changes or root changes (O(1)
    filesystem work per step, zero UI thread work); any additional revalidating
    pictures keep their current `Found` stamp (`revalidating = Some(token)`) and
    queue an async probe on `horizon-sync-convo-pic` (falling back to
    `recheck_after` without clearing the stamp if the worker queue is full).
    Between the last observation of a resident `Found` picture and the next
    identity re-check (when no new worker document or bytes request arrives, or
    while rotating through `N > 64` pictures at
    `MAX_IDENTITY_RECHECKS_PER_DOCUMENT = 64` per worker document), a quiet
    on-disk overwrite is not noticed until the next re-check window
    (`ceil(N / 64)` worker documents) or bytes request.
  - **Published document rule, properties, and served-bytes agreement:** a
    published embed carries dimensions for the last verified identity (or
    `(0, 0)` until first probed), kept intact while revalidating or carried
    forward across LRU eviction until positive knowledge updates or clears it.
    When positive knowledge observes new dimensions or a missing/disallowed/
    permanently failed file, the next published revision carries the new
    dimensions (or `(0, 0)`) through `PanelConversationState`, the single owner
    of the strictly increasing published revision sequence per
    `(panel_id, stream_epoch)` (immutable history, zero epoch rotation on probe
    updates, monotonic stamps per unchanged resident identity, zero enrichment
    revisions on a `RootsChange` with unchanged pictures, and zero visible flip
    with at most one revision when rewritten bytes have equal dimensions).
    When `resolve_and_encode_picture` serves bytes for a newer identity than
    the current stamp, `BytesRequestOk` triggers `ReprobeChanged` and
    `ConversationPictureService::poll` runs an immediate header-only probe
    through `ProbeResultOk` so the new document revision is committed ahead of
    the picture chunks in `ConversationPublisher::step`.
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
  frames beyond the first frame; re-encoded JPEG output is lossy.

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
