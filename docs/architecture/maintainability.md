# Maintainability Guardrails

This document describes the project boundaries that keep Horizon from drifting
back into large multi-purpose modules.

## Module Boundaries

### Agent skills

`horizon-ui::plugin_install::mcp_skills` owns the additional MCP skill assets,
complete-directory ownership checks, and installation targets. `owned_skills`
publishes complete new trees and records exact installed bytes before an update.
The record permits recovery of interrupted file replacement. Host leases remain
in `user_skills`. Skill references ship with their entry points. The repository
check compares shipped MCP tools and qualified operation lists with the linked guidance.
Private integration caches use exact file synchronization and remove retired
references. They accept prior unrecorded bundles and refuse symlinks before writes.
When Horizon stops to ship a skill, its name stays in `user_skills` as a retired skill, because a
host that crashed leaves its copies on the computer and an agent would continue to follow them.
Horizon removes a copy at startup only if the ownership record or the digest of the last shipped
file agrees. An edited copy stays. `cargo nextest run -p horizon-ui -- retired` examines the owned
copy, the edited copy, and the copy of a host that is still live.


Remote-development provisioning, workers, managed SSH views, repository transfer,
and the Remote Environments modal were removed in #693. Ordinary SSH terminals,
Remote Hosts, Sessions, and remote browser settings remain. Runtime v3 references
are retained only as inert compatibility data with command-replay guards until
versioned migration; no remote-development controller consumes them. Config v11
omits obsolete top-level provider profiles while preserving `browser.remote`.

### `horizon-conversation`

- The `horizon-conversation` crate owns the typed conversation block model
  (`ConversationDocument`, `Block`, `BlockId`, `BlockBody`, `Node`, `Inline`,
  `InlineStyle`, `CodeToken`, `Embed`, `AssetRef`, `StatusLine`, and
  `AgentKind`), its finite structural bounds (`DocumentLimits`,
  `DocumentError`, `ConversationDocumentBuilder`), the block delta helper
  (`changed_blocks`, `BlockDelta`), and the terminal reader tree under
  `src/reader/`. `reader/input/` owns bounded `TerminalLines` input, SGR and
  OSC 8 parsing, and cell encoding. Its `color.rs` classifies terminal colors
  for both foreground accents and background bands. The readers decide which
  rows these colors identify. `reader/raw.rs` owns the pre-Markdown
  `RawDocument` model and inline span resolution; `reader/layout/` (`mod.rs`,
  `tables.rs`) owns frame/table normalization, code-block marking, and prose
  color inference. `reader/wrap.rs` measures text and the first word in
  terminal columns. All readers and layout passes share its wrap detection
  (`is_wrapped_continuation`, `compute_wrap_info_with_min_width`,
  `is_pipe_table_row`).
  `reader/common.rs` owns shared line classifiers and row helpers;
  `reader/active_block.rs` owns block assembly (`ActiveBlock`, `ContinuationSink`); `reader/agent_common/` (`mod.rs`, `tail.rs`) owns the shared
  transcript builder, footer trimming, status, quote, and row-style helpers
  used by the line-format and boxed families, and its `codex_status_rows.rs`
  owns the proof of the Codex status rows below the input box; `reader/claude/` (`mod.rs`, `blank_marker.rs`,
  `question.rs`) owns the Claude Code reader and trailing question card parser;
  `reader/line_format/` (`mod.rs`) owns the Codex, Agy, and Grok readers; and
  `reader/boxed/` (`mod.rs`) owns the OpenCode, Kilo Code, and Pi readers,
  including sidebar cropping. The crate has no UI, PTY, or I/O dependencies and
  does not depend on `horizon-core` or `horizon-ui`, so desktop rendering and
  sync layers can share the same data model and reader.
- `markdown/` owns plain-text escaping (`markdown/mod.rs`), structured Markdown
  writers (`markdown/write.rs`), and the bounded `pulldown-cmark` parser
  (`markdown/parse.rs`) that enforces `DocumentLimits` and trust-boundary rules
  for HTML, `https` links, and embeds.
- `document/` owns the pure worker-thread pipeline from `TerminalLines` or
  `RawDocument` to a validated `ConversationDocument` (`document/mod.rs` for
  orchestration, tool-run grouping, stable IDs, and revision tracking;
  `document/incremental.rs` for incremental tail updates; `document/paged.rs`
  with `paged/page.rs`, `paged/window.rs`, `paged/stability.rs`, and
  `paged/join.rs` for pure backward-paged history parsing, stability-verified
  turn-boundary joins, and page-window eviction; `document/prose.rs` for person
  escaping and agent Markdown emission; `document/table.rs` for pipe-table
  conversion with OSC 8 links; and `document/question.rs` for bounded
  `Question`, `QuestionTab`, and `QuestionReviewAnswer` conversion).
- `embeds.rs` owns the single extension-to-`EmbedKind` table
  (`SUPPORTED_IMAGE_EXTENSIONS`), pure embed path syntax checks, and structured
  embed discovery for attached file markers, tool calls/results, and Markdown
  images.
- `highlight/` owns the single-pass syntax and diff tokenizers
  (`highlight/mod.rs` for dispatch and `diff`, `highlight/clike.rs` for Rust,
  TypeScript/JavaScript, Python, Go, shell, C/C++, and C#, and
  `highlight/structured.rs` for JSON, TOML, YAML, and Markdown).
- `composer/` owns the pure composer rules (`ComposerDraft`, `ComposerAction`,
  `resolve_key_action`, `PromptHistory`, `plan_submit_bytes`, and
  `PROMPT_SUBMIT_ENTER_DELAY`, which `horizon-core::sync` re-exports), so each
  surface uses the same submission rules.

### `horizon-terminal`

- The `horizon-terminal` crate owns the click targets and the search of a
  terminal grid, with no PTY and no UI. It must not depend on egui, eframe,
  wgpu, winit or other Horizon crates, because other applications use it as a
  Git dependency. `logical_line.rs` assembles the text under a grid point from
  soft-wrapped rows and from URL rows a program hard-wrapped; its row-shape
  heuristics are tested under `logical_line/tests/`. `links.rs` finds the OSC 8
  hyperlink, URL or path at a column, `wrapped_path.rs` holds the rule for a
  path that a program wrapped across rows (the visible-path check of
  horizon-core uses the same rule), and `search.rs` matches a literal or regex
  query in lines of text for `search_board` of horizon-core.

### `horizon-sync-protocol`

- The `horizon-sync-protocol` crate owns the binary protobuf v2 wire contract in
  `proto/horizon_sync_v2.proto`. `build.rs` compiles the schema with `protox`
  and `prost-build` and requires no external `protoc` program. `src/lib.rs`
  holds frame and token helpers, `src/pairing_code.rs` holds the 40-bit
  `XXXX-XXXX` short pairing code codec and normalizer, `src/browser.rs`
  validates browser panel metadata, watch targets, frames, actions, and demand
  aggregation, `src/device.rs` validates VNC device panel metadata, watch
  targets, frames, actions, and demand aggregation, and `src/sanitize.rs` cleans
  terminal SGR lines and wire metadata. `src/panel_upload.rs` checks upload progress and file replies.
  `src/state.rs` holds `PanelPublisherState` and `PanelMirrorState`,
  and `src/outbox.rs` holds `InputOutbox` and `evaluate_node_input`. The crate
  has no UI, PTY, or network dependencies.

### `horizon-hub`

- The `horizon-hub` crate runs the standalone multi-node binary WebSocket server
  and private SQLite store for Horizon Sync v2, with no UI or PTY dependencies.
  `src/lib.rs` owns `HubConfig`, `HubError`, protocol limits, and client HTTP
  upgrade builders, and `src/main.rs` owns the `horizon-hub` CLI (`init`,
  `issue-token`, `create-pairing-code`, `revoke-device`, `list-devices`, and
  `serve`). `src/auth.rs` and `src/auth/upgrade.rs` own SHA-256 token and
  normalized short pairing digests, 20-attempt pairing cancellation,
  constant-time comparison, `AuthRateLimiter`, and `UpgradeCallback`.
  `src/probe.rs` owns the bounded unauthenticated `GET /sync/probe` HTTP
  responder. `src/frame_relay.rs` owns the generic RAM-only `FrameCache`
  (latest-slot and bounded H.264 group entries), per-subscriber `FramePacer`,
  and `PanelKeyFrameState` rate-limit state. `src/browser.rs` and
  `src/device.rs` own panel-specific watch demand aggregation and relay glue
  (`BrowserFrameCache`, `DeviceFrameCache`, `BrowserSlotState`, and
  `DeviceSlotState`). `src/panel_file/` (`mod.rs`, `discard.rs`) connects a file transfer to its
  authorized device, panel and node and releases its route on timeout or disconnect.
  `src/store.rs` owns `0600` SQLite initialization and per-node catalog
  storage, and `src/queue.rs` owns one-row-per-line `scrollback_lines`,
  `panel_screens`, `PanelSyncCursor` catch-up, and the deduplicated
  `input_queue`. `src/server.rs` and `src/session.rs` own `HubHandle`,
  multi-address listener loops (`HubConfig::bind_addrs`), live `HubDeviceStatus`
  presence and `devices.last_seen_ms` updates, atomic pairing-code cancellation
  on `HubHandle::create_pairing_code`, batched SQLite flushes, `Ping`/`Pong`
  silence timeouts, one-slot coalesced screen delivery, and lower-priority
  browser frame forwarding. `src/session/connection.rs` owns the handshake, the
  loop and the end of one connection. `src/session/outbound.rs` chooses the next
  step of a connection: urgent messages, then the bulk lanes in turn.
  `src/session/panel_cursor.rs` owns the position of a client in each panel.
  `src/session/writer.rs` owns the bytes that the peer did not accept yet.
  `src/session/replace.rs` owns the end of an older connection of the same client
  run. `src/session/input_status.rs` tracks the input results and the receipt for
  each subscriber connection.
  `deploy/horizon-hub/` holds the loopback `horizon-hub.service` `systemd` unit,
  TLS `443` `/sync` `Caddyfile`, idempotent `install-hub.sh`, and `--dry-run`
  `provision-hetzner.sh` helper, while `scripts/qualify-sync-netem.sh` and
  `crates/horizon-core/tests/sync/netem_qualification.rs` cover `300 ms` RTT,
  `2%` loss, and `5 s` blackout qualification.

### `horizon-netsim`

- The `horizon-netsim` crate owns the canonical network impairment profile table
  (`clean`, `mid-haul`, `long-haul`, `satellite`, `lossy-mobile`, `blackout`, `train`, `weak-cell`, `geo-satellite`) and the
  userspace TCP link simulator (`LinkProxy` library and `horizon-netsim` CLI),
  with `#![forbid(unsafe_code)]` and no UI, PTY, or protocol dependencies.
  `src/profile.rs` holds the single source of truth for profile parameters,
  `tc netem` arguments, and shell assignments (tested against the fallback table
  in `scripts/netsim-profiles.sh`). `src/model.rs` holds the deterministic
  SplitMix64 PRNG, `Clock` trait, periodic gap schedule and the measurements.
  `src/path.rs` decides what happens to one packet: rate, delay, loss or outage.
  `src/tcp.rs` is the TCP sender above it on virtual time, with its congestion
  window in `tcp/window.rs`.
  `src/proxy.rs` has the public `LinkProxy` and its accept loop. Below it,
  `proxy/link.rs` holds the state that all connections share, `proxy/connection.rs`
  the threads of one connection, `proxy/lane.rs` the queue of one direction on
  virtual time, and `proxy/sockets.rs` the socket buffers. `src/control.rs` reads
  the commands that change a running link. `src/main.rs` exposes `horizon-netsim`
  proxy mode and `horizon-netsim profiles [--netem <name>]`. `scripts/netsim-shape.sh`
  and `scripts/qualify-sync-netem.sh` apply the same profiles through Linux
  `tc netem` and `ifb`.

### `horizon-wayland`

- Owns the Wayland protocol bridges winit 0.30 does not provide, currently
  trackpad pinch through `zwp_pointer_gestures_v1`. It adopts winit's own
  `wl_display` through libwayland's foreign-display entry point, because
  Wayland only delivers gestures over a client's own surfaces; a second
  connection would see none.
- This crate holds the only `unsafe` Wayland FFI. `PinchBridge::start` is an
  `unsafe fn` whose contract is that the adopted display outlives the bridge;
  its single caller, `horizon-ui::native_app::pinch`, discharges it by owning
  the bridge for the life of the event loop alongside an `OwnedDisplayHandle`
  that drops after it. The crate and that call site carry
  `#![deny(unsafe_code)]` with one scoped `#[allow]` and a `// SAFETY:`
  rationale each; the exception must not widen. The crates permitted
  to use scoped unsafe code are `horizon-wayland` and its single call site
  in `horizon-ui`; every other crate keeps `forbid`.
- `wayland-client` is requested with its `system` feature explicitly, since
  only the libwayland backend can adopt a foreign display. The bridge is
  Linux-only and returns `None` off Wayland, so X11 sessions keep the XInput
  bridge and macOS keeps winit's native pinch.

### External Browser Engine (`peters/browserctl`)

- The browser protocol, engine, filesystem coordinator, MCP server, and
  standalone CLI live in the standalone `peters/browserctl` repository
  (`browserctl-protocol`, `browserctl-core`, `browserctl-control`, and
  `browserctl-mcp`), consumed as pinned Git dependencies.
- `horizon-core::browser::manifest` re-exports `browserctl_control::manifest`
  and adds Horizon's `device` manifest queue (`browser/manifest/device.rs`) for
  native VNC Device panels.
- `horizon-core/src/browser/handoff.rs` binds a person's click to the
  request that the driver observed. It delegates storage and audit to the
  existing coordinator. See the [browser handoff decision](browser-handoff.md).
- `horizon-ui/src/mcp.rs` composes `browserctl_mcp::HorizonBrowserMcp` with
  Horizon's `device_panel` tool so `horizon --browser-mcp` serves both
  `browser_*` and `device_panel` over stdio.
- `horizon-browser-routines` remains a local workspace crate for Teach-mode
  recording and compiling, depending only on `browserctl-protocol`.

### `horizon-core`

- Owns board state, workspace metadata, panel lifecycle, persistence
  projections, and shared layout math.
- `background_work.rs` owns `BackgroundWork`, `WorkSource`, `WorkTicket`,
  `WorkSnapshot`, and `PeriodicGate`. New worker threads that `HorizonApp`
  owns start through this registry and end each job that wakes the UI with
  `WorkTicket::finish`. The parser-based source guard
  `crates/horizon-ui/tests/background_work_guard.rs` forbids new raw
  `std::thread`, `tokio`, `rayon`, or `crossbeam` spawns in guarded UI paths
  with a shrink-only allowlist, classifies every spawn across `crates/*/src`,
  and requires either `PeriodicGate` or an exact reasoned `G3_ALLOWLIST` entry
  for every wall-clock gate in guarded UI and `horizon-core` `Ticketed` files.
  Each table row names one function (with its `impl` header) and its exact
  hit count.
  See `docs/architecture/ui-thread.md` for the exact guard scope and stated
  limits.
- `config.rs` owns configuration loading, validation and aggregate settings.
  Preset models, panel-option conversion and existing default/migration helpers
  live in `config/presets.rs`, with stable public re-exports from the parent.
- `agent_auto_mode.rs` owns the automatic approval mode of each agent kind:
  the arguments, the arguments that select a different mode, and the check of
  an earlier program. `panel/spawn.rs` and `place.rs` get the arguments of each
  agent launch from it, and `config/presets.rs` gets the default arguments.
- `board.rs` should stay orchestration-focused, with board-local submodules for
  agent working-status detection, workspace and panel
  membership changes, arrangement/collision logic, geometry queries, and
  shutdown state. Preset slot collision and swapping lives in
  `board/arrangement/reordering.rs`; the panel resize collision cascade, which
  pushes sibling panels, lives in
  `board/arrangement/panel_collisions.rs`.
- Large board test surfaces should live in `board/tests/` topic files so
  `board.rs` can stay focused on production orchestration.
- `panel.rs` owns panel models and content access; explicit restart logic lives
  in `panel/lifecycle.rs`. `panel/conversation/` (`mod.rs`, `source.rs`, `extract.rs`,
  `grid_copy.rs`, `scroll_tracker.rs`, `anchors.rs`, `worker.rs`, `paging.rs`,
  `paging/{copy,seam_join,slide_bridge,store_ops,worker_state}.rs`, and `tests/`)
  splits orchestration (`PanelView`, `Panel` accessors, and re-exports in `mod.rs`)
  from `ConversationSource` and `ConversationFallback` in `source.rs`, on-demand
  scrollback paging and worker-only `PagedDocument` state in `paging.rs` and
  `paging/`, alongside `ConversationScrollTracker`, bounded cell snapshotting
  reusing `terminal/ansi_export.rs` color and attribute mapping, and the single
  `horizon-conversation` background worker with per-panel tail and page-job
  queues, coalescing, and non-blocking drop. `panel/spawn.rs` keeps content selection and command
  resolution, while `panel/spawn/terminal.rs` owns terminal construction,
  transcript restoration and disconnected/failure snapshots. Remote client views
  retain an execution reference independently of visual workspace membership;
  creation restores an inert transcript and restart refuses local task fallback.
- `device.rs` owns `DeviceViewTarget`, `DeviceInput`, and `DevicePanelState`.
  `device/frame_slot.rs` owns `DeviceFrame`, `DeviceFrameSlot`,
  `DeviceInputCommand`, and `DeviceSessionBridge` for VNC frame reads,
  liveness checks, and input dispatch off the UI thread.
  `device/sync_mirror.rs` owns `SyncDeviceMirrorHandle` and the read-only-by-default
  Sync v2 mirror bridge on `DevicePanelState`.
- `terminal.rs` should keep the terminal types and shared imports; lifecycle,
  event handling, resize policy, selection logic, and content helpers belong in
  `terminal/` leaf modules. `terminal/content.rs` maps a viewport cell to a grid
  point and asks `horizon-terminal` what the cell opens.
  `terminal/lower.rs` decides which rows go into the history when the grid gets
  lower ([record](terminal-lower.md)).
  Terminal destruction sends shutdown, then a helper thread joins and destroys
  the PTY. A finished thread handle can still own a PTY that waits for its child.
  The bounded regression for this case lives in `terminal/lifecycle/tests.rs`.
- `browser/mod.rs` maps engine sessions/events into Horizon panel state and
  retry/teardown behavior. `browser/backend_switch.rs` changes the engine of
  a panel and puts the panel back on its engine when the new one cannot start.
  `browser/manifest.rs` reexports the shared
  `browserctl_control::manifest` implementation alongside Horizon's `device`
  manifest module so existing host callers retain identical types, locks, and
  process identity.
- `runtime_state.rs` should stay focused on persisted board/window orchestration.
  Persisted workspace, panel, template, and session-binding models live in
  `runtime_state/models.rs`, with board/workspace and panel persistence tests in
  `runtime_state/tests/`. `runtime_state/versioning.rs` guards schema compatibility
  on read and write serialization boundaries; supported legacy snapshots still
  migrate in memory. Agent binding orchestration, discovery, and external-store
  parsing belong in `runtime_state/` helper modules.
  Runtime v3 carries opaque owner-session/workspace references through board
  saves and session copies. Remote-bearing snapshots require complete stable IDs
  before migration, save or restore; they never repair missing remote identities.
  A copied reference cannot authorize execution or recreate the removed store.
  Retired managed SSH views remain inert for legacy compatibility and cannot
  restart saved commands locally. Ordinary SSH panels remain supported.
  Binding validation and assignment live in
  `runtime_state/binding_bootstrap.rs`; provider-specific session-store parsing
  belongs in focused leaves such as `runtime_state/agent_sessions/codex.rs`.
  Session activity date formatting lives in `runtime_state/session_display.rs`;
  the UI's `app/panels/session_rebind.rs` renders the recovery menu (with focused rendering and input tests in `session_rebind/tests/`) and collects
  resume/copy actions without changing provider bindings.
- `agent_work/` keeps restart-work evidence separate from conversation binding.
  `command.rs` verifies external executable ownership with a bounded shell probe; functions and aliases keep their ordinary launch.
  `hook_input.rs` enforces the [event and picture budgets](turn-event-pictures.md)
  before provider parsing. `ledger.rs` correlates lifecycle events by prompt.
  `transcript.rs` reads bounded
  provider tails without retaining their content; `policy.rs` makes conservative
  restart decisions from explicit evidence. `store.rs` owns bounded, private,
  atomic metadata writes and one-shot handoff claims. `store/marks.rs` owns the
  file with what the person saw of a panel ([marks ADR](agent-marks.md)); the
  attention worker is its only writer. The UI's internal
  `--agent-work-hook` command records events before initializing plugins or the
  GUI; the dedicated opt-in plugin is leased with the owning host. These
  primitives do not launch turns. `lifecycle.rs` attaches opted-in launch
  identities and prepares/seals handoffs; `repository.rs` fingerprints repository
  contents without writing the repository index
  ([fingerprint ADR](agent-work-fingerprint.md)). Terminal shutdown workers own
  cancellation and PTY exit, keeping filesystem work outside the UI shutdown path.
- `local_store.rs` centralizes agent-store environment paths and read-only
  SQLite opening so discovery, validation, and usage reporting agree.
- `notify.rs` owns desktop notification setting models, panel and workspace
  name cleaning, and single-line text construction, with rate bounds in
  `notify/bounds.rs` and off-thread `notify-send` / `osascript` execution in
  `notify/sink.rs`.
- `terminal/wake.rs` tracks unread events and monotonic output generations.
  The first unread event can wake a window that draws no frame. A quiet
  local conversation in view can also ask for one frame on that first
  event. `terminal/ansi_export.rs` owns `SyncTerminalHandle` and
  `GridScrollTracker` so background sync workers export bounded SGR scrollback
  batches and `ScreenSnapshot`s off the UI thread using the terminal grid itself
  as the outbox. `terminal/mirror.rs` owns `Terminal::spawn_synced_mirror` and
  `SyncMirrorHandle` for PTY-less remote mirror terminals that converge from
  `PanelMirrorState` and forward `RawBytes` input through a registered sink.
- `config/sync.rs` owns `SyncConfig` (default `enabled: true`,
  `guided_setup: true`, and `mode: SyncMode::Off` with empty `hub_url`,
  overridable through `HORIZON_SYNC_V2`, `HORIZON_SYNC_ENABLED`, or
  `HORIZON_SYNC_GUIDED_SETUP`), `SyncRole`, fingerprint hashing, and URL and
  identifier checks. `config/sync/homes.rs` owns
  `SyncMode` (`Off`, `Home`, `Away`), `SavedHome`, `MAX_SAVED_HOMES` (`32`),
  `normalize_home_ws_url`, active-home selection and fallback removal, and
  separate-hub upgrade coexistence (`is_advanced_hub_configured`,
  `is_configured`, `resolved_hub_url`, `effective_role`).
  `config/sync/identity.rs` owns cached hostname and off-UI-thread machine-ID
  resolution (`warm_machine_id_cache`, `effective_identity`,
  `legacy_default_identity`). `config/sync/tokens.rs` owns private `0600`
  bearer-token file helpers on `Config` (`read_sync_token`,
  `read_named_sync_token`, `write_sync_token`, `write_named_sync_token`,
  `delete_sync_token`, and per-home `sync_home_token_filename`,
  `read_home_sync_token`, `write_home_sync_token`, `delete_home_sync_token`),
  separate from `settings.sqlite`. `config/sync/view.rs` owns sync node, mirror
  kind, attention, active-prompt, and input-notice projections on `Config`,
  with unit tests in `config/sync/tests.rs`.
- `sync.rs` owns `SyncPublisherConfig`, `SyncSubscriberConfig`,
  `SyncSubscriberAuth`, `SyncNodeCatalog`, the non-blocking `SyncPublisher`
  handle, `socket2` keepalive WebSocket handshakes, and jittered exponential
  backoff. `sync/browser.rs` owns `SyncBrowserHandle`, `SyncBrowserMirrorHandle`,
  bounded JPEG decoding into `FrameSlot`, `BrowserAction`/`BrowserCommand` conversion, and strict
  `match_local_browser_host_ref` matching, while `sync/browser/exporter.rs` owns the off-UI-thread
  `BrowserFrameExporter` and its frame hash, scale and JPEG helpers, and
  `browser/sync_mirror.rs`
  bridges `BrowserPanelState` to Sync v2 mirrors and publisher action channels
  and owns `MirrorEngineOffer`, the engine choice that a home published for a
  mirrored panel. `sync/mirror_quality.rs` owns `MirrorPictureQuality`, the
  picture quality presets of a mirrored browser panel and their watch rates.
  `sync/mirror_page_size.rs` owns `MirrorPageSizeState`, the decision when an
  away device requests a page size for a mirrored browser panel.
  `sync/device.rs` owns `SyncDeviceHandle`, `DeviceFrameExporter`,
  header-checked `decode_device_frame_rgb`, `dispatch_device_action`, and
  `DeviceWatchTarget` clamping for on-demand VNC device frame sync.
  `sync/device_video/encoder/scaler.rs` owns the H.264 filter and the
  buffers for each stream. Browser and device frames use the same filter.
  `sync/pairing_link.rs` owns `PairingLink` and `parse_pairing_input` for
  `horizon://pair` links and short pairing codes.
  `sync/away_pair.rs` owns the away pairing steps (request checks, code
  redemption, progress and the settings change) that the Device Sync window and
  `horizon home join` share.
  `sync/panel_file.rs` reads allowed files for previews, and `sync/panel_file_refuse.rs` holds the
  one table of folders below the home folder that the home never serves. `sync/panel_upload.rs` owns
  incomplete uploads, the save of a complete upload and the working folder checks for previews.
  `sync/panel_upload/store.rs` owns the upload folders in the cache folder of the user and the rules
  that empty them (age, size, a closed panel, the folder of earlier versions).
  `sync/publisher.rs` owns hub-watermark scrollback export, `store_id`
  rollover resets, and deduplicated `ClientInput` / `PromptAction` routing on the
  `horizon-sync-pub` thread. In `sync/publisher/panel_input/`, `message_guard.rs` owns the
  check of a message against the live screen, `message_guard/marked_text.rs` owns the check of the
  Enter behind marked text, `message_guard/detailed_view.rs` owns the reasons for a text into the
  detailed transcript view of an agent, which `panel/conversation/transcript_view.rs` finds on the
  screen, `panel_action.rs` gives browser and device actions to their panel,
  `text_submit.rs` owns a message that comes with
  its Enter in one input, `placeholder.rs` compares the placeholder of a long paste or of a
  picture with its text, and `delayed_enter.rs` owns the one bounded list of the texts that
  wait for their Enter, and `home_hold.rs` owns the hold that the home itself starts before it
  types into a panel. `sync/discover.rs` and `sync/discover/probe.rs` own
  bounded `tailscale status --json` peer parsing, concurrent `/sync/probe`
  checks, and the non-blocking `SyncHomeDiscovery` worker handle.
  `sync/home.rs` and `sync/home/tailnet.rs` own `SyncHomeService`,
  `SyncHomeConfig`, `HomeTailnetState`, `resolve_home_listen_addrs`, and
  `discover_home_tailnet`, which run the in-process hub on
  `<horizon_root>/sync-home.sqlite` and `<horizon_root>/sync-home-local-token`
  and bind `127.0.0.1` plus non-wildcard tailnet addresses. `sync/cache.rs`
  owns `SyncSubscriberCache` (`0600`
  per-row SQLite storage for cached boards, scrollback, screens, and durable
  `InputOutbox` rows), and `sync/subscriber.rs` owns `SyncSubscriber` on the
  `horizon-sync-sub` thread with exclusive worker ownership of
  `SyncSubscriberCache`, non-blocking in-memory input staging for UI-thread
  callers, visibility-scoped subscriptions, on-demand scrollback paging, and
  weak-referenced `SyncMirrorHandle` updates. `sync/subscriber/connection.rs` runs the
  connected worker and checks the replies to same-store input status queries.
  `sync/subscriber/browser_video.rs` owns the away-desktop H.264 browser decoder
  session state, watch target rewriting, rate-limited `key_frame_epoch` requests,
  and 3-failure JPEG fallback on `horizon-sync-sub`, backed by
  `sync/device_video/decoder.rs` (`OpenH264DeviceDecoder` and `H264PanelDecodeStream`).
  `sync/subscriber/panel_files.rs` owns the file transfers of the subscriber: the fetch of
  a file from a home panel and the upload of a local file to one.
  `sync/panel_upload_client.rs` checks a local file and sends it in chunks, one chunk for
  each reply of the home.
- Shared domain helpers belong here when both core and UI need them.
- If a UI feature needs to reconstruct runtime state, sync template-backed
  workspace metadata, or format panel/workspace domain labels, prefer adding a
  core API instead of rebuilding that logic in `horizon-ui`.

- `remote_browser_credential` owns provider credentials for remote browser
  sessions: the value-free store trait and sink, the session-only in-memory
  store, the launch-time environment snapshot (`environment`), the `keyring-core`
  adapter (`keyring_store`), the fake store seam,
  and the resolver that turns bindings into one origin-bound authorization
  header through `browserctl_control::remote_authorization`. It never serializes values, never writes a secret back into the
  process environment, and holds no transport, allocation or UI code. `workbench`
  runs OS-store operations on a worker thread with a presence cache the UI
  reads, so a locked store or an unlock prompt never blocks the render loop.
- `browser/remote_session.rs` turns a configured remote target into the
  driver's `RemoteSessionRequest`: endpoint and limits from the provider,
  `alwaysMatch` capabilities from the target (device fields placed by the
  provider's adapter kind), and the authorization header resolved from the
  credential stores at create time. Nothing here allocates or renders; the
  panel keeps the request for Retry and never consults a store again.

- `browser/remote_identity.rs` caches friendly remote-session labels and full
  hover details from provider evidence, keeping requested settings separate.
  Remote lifecycle transitions clear the evidence; the UI only sizes and
  truncates the cached label.

### `horizon-ui`

- Owns rendering, egui interaction, transient view state, and deferred UI
  actions.
- `app/mod.rs` orchestrates frame flow only.
- `native_app/pinch.rs` bridges Linux trackpad pinch into the existing zoom
  path: window-scoped XInput 2.4 pinch and focus events on X11, and the
  `horizon-wayland` bridge on Wayland. Older X11 servers and compositors
  without pointer gestures retain keyboard/scroll zoom.
- `panel_zoom.rs` (with unit tests in `panel_zoom/tests.rs`) owns panel zoom
  stops (`25%`–`400%` plus `Fit`), cached zoom selector labels, deferred
  native-menu ownership resolution, and viewport-scoped gesture latches across
  smoothed frames. `browser_widget/` (`chrome.rs`, `render.rs`,
  `render/tests.rs`, and `input/pointer.rs`) shares page zoom with
  `browser_zoom` via `BrowserCommand::SetZoom` and `FrameSlot::zoom_percent()`
  on local Chromium and Firefox within frame-pixel and texture bounds, shows
  disabled `Fit` for Safari, remote devices, remote browser hosts, and
  `browser_resize`-pinned viewports, and suppresses zoom-modifier wheels
  locally while forwarding them on fixed pages that own the gesture.
  `device_widget/` draws the zoom selector, anchors the zoomed image under the
  pointer, and clips VNC input to the visible area (`device_widget/tests/zoom.rs`).
  `browser_widget/mirror_menu.rs` (with unit tests in `mirror_menu/tests.rs`)
  owns the view menu of a mirrored browser panel and its per-panel choices; it
  does no Sync I/O. `browser_widget/mirror_page_size.rs` (with unit tests in
  `mirror_page_size/tests.rs`) draws the page size section of that menu and the
  line below the toolbar, and sends the resize that `MirrorPageSizeState`
  returns through the panel. `app/sync/actions/mirror_engine.rs` sends the engine choice
  as a board action and gives the outcome back to the menu.
  `device_widget/mirror.rs` owns away-device rendering from `DeviceFrameSlot`,
  the default **View only** / **Interact** gate, and normalized input forwarding
  for Sync v2 device mirrors without starting a local VNC session.
- `app/bootstrap.rs` constructs the initial application state and configures
  startup-only fonts and install discovery. It does not own per-frame polling,
  provider actions, or remote execution lifetime.
- `app/` leaf modules stay focused:
  - `actions/`: overlay/layout math, panel lifecycle helpers, palette/shortcut
    dispatch, picker flows, and canvas interaction helpers
  - `browser_requests`: transient host polling and the host state of a
    requested browser panel, and the actor panel lookup that routes a request
    from a live agent panel
  - `browser_create_dispatch`: the host side of a claimed create request, which
    creates the panel, audits its dispatch and publishes its result
  - `browser_create_lifecycle`: the pending creates that the host starts,
    judges for readiness and retires when the board goes away; a starting
    create is judged on the manifest snapshot the coordination worker last
    read at a bounded interval, and a remote create waits there for its
    credential values and its provider slot
  - `browser_create_failure`: the terminal failures that a create reports
  - `browser_manifest_stamp`: the host stamp of the browser manifests, and the
    workspace stamp that keeps MCP authorization current
  - `browser_host_io`: the one coordination worker that runs the claims,
    audits, manifest stamps and results of the browser request pumps in the
    order they were asked for; a later frame applies each outcome in the same
    order; an outcome asked for on a board that a session switch replaced
    refuses its request and changes no panel of the board that stands now
  - `browser_request_claims`: the claims of create, visibility and close
    requests, which run on the coordination worker
  - `browser_visibility_requests`: visibility changes for agent requests; the
    board decides whether a request may apply, the worker audits and publishes
    it, and a later frame shows or hides the panel
  - `browser_close_requests`: the audited close queue, kept pending until the
    panel's teardown signal settles and the remote release is established
  - `browser_cleanup`: closes ended browser panels on the host polling cadence,
    after pending creates report their failure; uses the core board's ended-session
    query and existing close path so remote holds and teardown remain tracked
  - `device_mirror_status`: shared home snapshot of watched device panel picture
    statuses refreshed on the 500 ms host tick without blocking, read by
    `device_panel` observations and the home UI `Watched by` row
  - `browser_remote_create`: planning for a create that names a remote target
    from configuration and from the values the workbench read, so no frame
    takes a credential-store lock: provider, capabilities and credentials
    resolved before any panel exists, typed refusals that carry no value, the
    per-provider session limit, and the bookkeeping of holds and leases
  - `browser_remote_credentials`: the OS-store values a remote create needs,
    read one at a time on the workbench thread and polled without waiting, so
    a locked store never holds a frame
  - `browser_remote_slots`: the provider slot of a remote create, leased on
    the coordination worker, and the allocation each applied lease is recorded
    in until its release is established
  - `canvas`: canvas rendering and HUD
  - `canvas_backdrop`: the backdrop of the canvas. It holds the numbers of the
    design (the stops of the sky, the ellipse of the glow and the ramp of the
    horizon line), the shapes for a rectangle and the cache of those shapes,
    keyed by the rectangle, the pixels per point and the theme. The tokens of
    its colours are in `theme.rs`; `canvas` paints it and clips it to the canvas.
  - `canvas_scroll`: viewport-local scroll gesture ownership and canvas event consumption
  - `canvas_drag`: viewport-local ownership for primary drags starting on empty canvas
  - `lifecycle`: frame orchestration and repaint pacing, with application-exit
    ownership and persistence sequencing in `lifecycle/shutdown.rs`
  - `headless`: windowless home runner (`HeadlessHomeRunner` in `headless.rs`
    and `HorizonApp::step_headless_tick` in `headless/tick.rs`) that operates
    `HorizonApp` through `Context::run_logic` and a `Condvar` with no window or
    GPU. See [home workstation with no window](headless-home.md).
  - `home_cli` (crate-root module): `horizon home` CLI parser (`home_cli/mod.rs`),
    foreground daemon that connects `HeadlessHomeRunner` and `SyncHomeService`
    (`home_cli/daemon.rs`), private Unix control socket and JSON wire codec
    (`home_cli/ipc.rs` and `home_cli/ipc/codec.rs`), per-instance `systemd --user`
    and `launchd` lifecycle and unit renderers (`home_cli/service.rs` and
    `home_cli/service/render.rs`), `H4` terminal output text (`home_cli/format.rs`),
    and away pairing from a shell (`home_cli/join.rs`).
  - `notify`: desktop-focus observation and grouped desktop notice scheduling
    for `Attention` transitions from `app/attention.rs`
  - `panel_chrome`: `panel_chrome.rs` paints the radius-10 panel frame,
    focused/unfocused border, flat head fill (rounded top corners, square
    bottom corners), and row-2 hairline. `panel_chrome/head.rs` is the single
    source of truth for one-row (40 px) and two-row (76 px) panel head
    geometry, non-overlapping row-1 and row-2 layout, and the Linux Cast slot;
    `panel_chrome/head/tools.rs` places the right-aligned tools cluster
    (History, Linux Cast, and Details) and defines the fallback order when
    horizontal space runs out (History drops first, then Cast, then Details
    last, while status and close stay visible), with geometry and fallback unit
    tests in `panel_chrome/head/tests.rs`.
    `panel_chrome/tool.rs` is the one painter of a head tool (a 14 px glyph and
    a word, with no frame), its glyphs, and the contrast rule for a coloured
    word; Cast, Details, and the tools of a mirrored panel use it.
    `panel_chrome/details.rs` owns the `Details` head tool, panel metadata pair
    collection, wrapped drawer layout and contrast-checked overlay painting,
    session id copy feedback, and AccessKit metadata.
    `panel_chrome/mirror.rs` places the origin, Fit, upload and linked tools of
    a mirrored panel in row 1 and sets the order in which their words give way
    when the panel is narrow. `panel_chrome/status.rs` paints unified
    attention status (`Working` ring, `Done` dot, `Background` hollow dot,
    `Needs you` filled chip) and frameless SSH status. `panel_chrome/titlebar.rs`
    paints the workspace accent dot, Semibold title, plain session id, close
    button, and inline rename editor. `panel_chrome/view_toggle.rs` paints the
    row-2 word-only `Conversation` / `Terminal` tabs, the 2 px accent segment
    on the hairline, and its 15 px vertex-colored glow mesh.
    `panel_chrome/badges.rs` formats and paints the plain monospace history
    readout.
  - `panels`: `panels.rs` orchestrates panel areas and snapshots.
    `panels/body.rs` selects and draws the panel body and fullscreen view.
    `panels/details_drawer.rs` owns the presentational `DetailsDrawerState`,
    `Escape` and `Details` tool keyboard handling, drawer preparation and
    pointer-hit checking before body rendering, overlay painting over the body,
    and outcome application (with headless `HorizonApp` tests in
    `panels/details_tests.rs`).
    `panels/conversation_body.rs` orchestrates the conversation body frame,
    feeds the shared conversation worker for visible agent panels in
    Conversation view, reconciles per-panel view caches, dispatches navigation
    keys, and keeps PTY sizing and keyboard forwarding active. Focused leaves
    under `panels/conversation_body/` split picture and embed cache wiring and
    reconciliation (`images.rs`), composer layout reservation and rendering
    (`composer.rs`), click, action, and navigation key helpers (`input.rs`),
    the current document and live agent state of local panels and mirrors
    (`live_state.rs`, no painting), and the local upload-scope unit test
    (`tests.rs`), alongside focused UI
    integration tests in `panels/conversation_tests.rs` and
    `panels/conversation_image_tests.rs`.
    `panels/conversation_paging.rs` (tested in
    `panels/conversation_paging_tests.rs`) isolates local paged-history document
    selection (`history_view()` vs live tail), `HistoryExtentInput` collection,
    once-per-page older prefetch, released-gap reload, live-bottom and window
    page release, and bounded `request_page_containing` width-reflow anchor
    restore.
    `panels/layout.rs` computes panel frames, body insets, screen geometry, and
    canvas clips. `panels/interaction.rs` collects widget interactions, applies
    panel outcomes, and commits terminal resizes. `panels/interaction/drag.rs`
    owns drag state for freeform and arranged panels.
    `panels/interaction/context_menu.rs` owns the panel context menu.
    `panels/resize.rs` and `panels/resize/tests.rs` own the screen-sized resize
    grip (six corner dots on a 32-point hit target) and its input sublayer.
  - `remote_hosts_overlay`: overlay state/input shell with query/filter,
    layout, row/header paint helpers and the SSH/Desktop mode plus destination
    workspace controls split into `remote_hosts_overlay/`, plus the per-host
    context menu; the overlay only reports an `Open`, `SetDefaultWorkspace`
    or `SaveShortcut` action
  - `remote_hosts`: overlay lifecycle and catalog refresh, with workspace
    resolution, VNC port resolution (`RemoteLaunch`) and panel creation in
    `remote_hosts/launch.rs`, config-backed
    preferences (the default workspace) in `remote_hosts/preferences.rs`, and
    host shortcuts saved as presets in `remote_hosts/shortcuts.rs`
  - `sidebar`: sidebar rendering and deferred sidebar actions, with the pinned bottom
    `MACHINES` footer (height reservation, 40 % cap, cached cost totals, fold
    header, and idle-machine rule) in `sidebar/machines_footer.rs`, the root
    toolbar in `sidebar/toolbar.rs` (its Menu in
    `sidebar/toolbar/buttons.rs`), and the described Menu rows in
    `sidebar/rich_menu.rs`
  - `settings`: settings editor state and save/apply flows (`settings/shell.rs`
    owns the wide/narrow shell and section dispatch, `settings/menu.rs` owns
    section metadata, search filtering, side menu, and narrow chip bar, and
    `settings/widgets.rs` owns shared cards, rows, switches, and segmented
    choices)
  - `session`: startup bootstrap and session catalog/rebind flows, with startup
    result types in `session/types.rs` and loading/recovery rendering in
    `session/loading.rs`
  - `persistence`: runtime/config save glue
  - `sync`: Sync v2 controller (zero worker threads or sync disk I/O while
    `hub_url` is empty) and `horizon-sync-ctrl` background worker in `sync.rs`,
    Home-vs-Local `BoardViewMode` isolation, restart
    camera/workspace continuity, and dismissed-mirror reopen actions in
    `sync/board_mode.rs` (the saved view of a board and its selection are in
    `horizon-core` `view_restore.rs`; `app/view_restore.rs` collects the
    workspace frames and applies the result), local catalog planning and fingerprinting in
    `sync/catalog.rs`, transient mirror workspace and panel reconciliation
    (including read-only `SyncPlaceholder` panels) in `sync/reconcile.rs`,
    mirrored agent attention state, titlebar/border
    attention overlays, the linked panel tool of the panel head, and the View & approve prompt bar and input-block
    notice in `sync/prompt.rs` (tested in `sync/prompt_tests.rs`),
    the away-side send of dropped or pasted files to a mirrored home panel in
    `sync/file_upload.rs` (its card, panel head tool and drop hint are paint
    only, in `sync/file_upload/card.rs`), the away-side fetch and preview of a
    home file that the person clicks in a mirrored panel in `sync/file_open.rs`
    (local preview starts for composer attachments and clicked terminal picture
    paths in `file_open/local.rs`, the window in `file_open/window.rs`, its
    dimensions in `file_open/window/size.rs`,
    pan and zoom in `file_open/window/view.rs`, the save to Downloads in
    `file_open/save.rs`, the picture decoder in `horizon_core::picture` and page
    selection in `file_open/pages.rs`). The PDF worker in `pdf_page.rs` controls
    a single child process. The child renders a page in `pdf_page/render.rs`.
    The same Sync module handles home-side
    inbound board action execution and away-side dispatch in `sync/actions/`
    (`mod.rs`, `board.rs` for remote workspace and panel create/rename/move/close
    actions, `machines.rs` for non-secret home machine publishing and remote
    open, `fit_lease.rs` for 300-second Fit-to-This-Device resize leases,
    `model_switch.rs` for the model change of an agent, and `tests.rs`). The home
    side of a model change is in `model_switch.rs`, `model_switch/live_line.rs` and
    `model_switch/settings.rs`. The away side, which sends the action and settles its
    answer, is in `model_switch/away.rs`.
    A change that waits for its agent is in `model_switch/waiting.rs`, with its rule
    in `panel/conversation/model_switch_wait.rs` of `horizon-core`.
    The module also handles off-UI-thread away discovery, pairing redemption, multi-home
    switching, and per-home unpairing in `sync/away_ctrl.rs`, and focused unit
    tests in `sync/tests.rs` and `sync/tests/`.
    `sync/ui.rs` owns shared Device Sync UI models, the origin and
    `Fit`/`Fitted` panel head tools (drawn with `panel_chrome/tool.rs`), input-failure notices, and mirror visibility
    and scrollback-page checks. `sync/ui/state.rs` owns the eight `A4`
    `SyncControlState` variants, `SyncBannerKind` classification, and dynamic
    toolbar button width. `sync/ui/banners.rs` owns the reusable popover header
    status pill and the three status banners with the **Retry** action.
    `sync/ui/toolbar.rs` owns the toolbar slot and the click of the Device Sync
    control. `sync/ui/chip.rs` owns what the control shows: the board of the
    window (`<home>`, **Local**, `Home`) and the state of the connection.
    `sync/ui/popover/board_rows.rs` owns the list **Show in this window**.
    `sync/home_ctrl.rs` and `sync/home_ctrl/state.rs` run `SyncHomeService`
    startup, pairing-code creation, snapshot refresh, revocation, and stop
    actions on `horizon-sync-ctrl` off the UI thread. `sync/ui/popover.rs`
    reads `SyncConfig::effective_guided_setup`, `mode`, `homes`, and
    `is_advanced_hub_configured` to select the popover route, owns the guided
    popover frame chrome, dispatches `H1` to `sync/ui/popover/choose_role.rs`,
    `H2`/`H3` to `sync/ui/popover/home.rs` and `sync/ui/popover/home/devices.rs`,
    shared guided frames and vector icons to `sync/ui/popover/widgets.rs`,
    **Connect to a home** (`A1`) to `sync/ui/popover/connect_home.rs`,
    **Connected away device** (`A3`) to `sync/ui/popover/connected_away.rs` and
    `sync/ui/popover/connected_away/dismissed.rs`,
    and dispatches the
    separate-hub form to `sync/ui/popover/advanced.rs`
  - `undrawn`: `eframe::App::logic` background pass for hidden, minimized, or
    unpresented windows and bounded `TERMINAL_WAKE_PASS` proxy wakes
  - `view`: canvas pan/zoom state, coordinate transforms, and focus-to-bounds helpers
  - `workspace`: workspace frame orchestration and rename/drag UI, with
    paint/render/toolbar helpers split into `workspace/`
- `conversation_composer/` (`mod.rs`, `focus_height.rs`, `frame.rs`,
  `input.rs`, `paint.rs`, `model_picker/`, and `tests/`)
  owns the egui composer widget of the conversation view: the growing
  multi-line field, attachment tiles, anchored model picker popup, Send and
  Stop controls, question answer card, and focus release (`Ctrl+Escape`). It
  emits `ComposerAction` values only and does no file I/O and no PTY writes. It does not read dropped files
  or drop positions from egui input; the host file-drop router
  (`app/file_drop.rs` in the panel integration task) hit-tests
  `ComposerWidgetState::last_drop_rect`, sets `ComposerProps::file_drop_hovered`,
  and delivers drops through `ComposerWidgetState::offer_dropped_files`.
- `input/` and `terminal_widget/` follow the same rule: split event
  translation, layout, rendering, and behavior helpers into dedicated modules
  instead of extending a single file. `terminal_widget/grid_viewport.rs` owns
  the single pure cell-to-pixel and pixel-to-cell mapping (`grid_viewport`,
  `GridViewport`, `GridFit::{Exact, FitBoth, FitWidthThenScroll}`) shared by
  rendering, pointer hit-testing, selection, IME cursor placement, and
  scrollbar layout; `terminal_widget/scroll_state.rs` owns per-panel horizontal
  and vertical viewport scroll offsets (`col0`, `row0`), combined scrollback
  plus `row0` navigation (`scroll_rows`, `set_rows`,
  `reset_scrollback_for_input`, `scroll_terminal_to_search_match`,
  `scroll_terminal_to_rows_from_bottom`), pure cursor
  follow transitions (`follow_step`, `vertical_follow_step`, `band_move`), and
  the two-slot measured cell cache stored in
  `PanelRenderCaches::terminal_scroll_state` as a sibling of
  `terminal_grid_cache`; `terminal_widget/find_highlight.rs` owns single-panel
  find state (`TerminalFindState`), count formatting, and the separate
  post-grid highlight paint pass (`paint_find_highlights`) through
  `GridViewport::cell_span_rect`; the source guard in `terminal_widget/grid_viewport.rs`
  and `app/panels/conversation_pty_width_tests.rs` prevents other production
  modules under `terminal_widget/` or `app/` from performing direct
  cell-to-pixel arithmetic or bypassing `scroll_state.rs` for vertical
  scrollback writes. Browser-widget input keeps frame-level
  coordination in `browser_widget/input.rs`, with independent keyboard/IME and
  pointer-capture state machines in `browser_widget/input/keyboard.rs` and
  `browser_widget/input/pointer.rs`.
- `conversation_view/` owns the virtualized egui renderer for
  `horizon_conversation::ConversationDocument`. `mod.rs` orchestrates the
  top-level view state and pure-data `ConversationAction` output without
  mutating domain state; `frame.rs` splits frame rects, reconciles scroll
  intent, and paints the jump-to-live strip and status line; `viewport.rs`
  builds the vertical `ScrollArea`, steps scroll animation, and runs the
  scroll-viewport and visible-block passes; `test_support.rs` holds the
  `#[cfg(test)]` layout snapshot and test inspection accessors on
  `ConversationView`;
  `premeasure.rs` owns the bounded off-screen pre-measure loop and
  post-viewport anchor reconciliation pass; `nav_keys.rs` owns single-owner
  Conversation view keyboard navigation routing (`PageUp`, `PageDown`, `Home`,
  `End`, and `Ctrl` variants) and the exposed `jump_to_history_top` hook;
  `scroll_anim.rs` owns the bounded `190 ms` cubic ease-out `ScrollAnimation`
  state machine (travel capped at `1.5` viewports, live bottom target,
  reduced-motion bypass, and immediate cancel) executed through
  `virtual_list/scroll_state.rs` on the unified `ScrollAnchor` path;
  `scrollbar_estimate.rs` owns `HistoryExtentInput`, `HistoryScrollbarEstimate`
  (keyed solely by `LayoutInputs`), and per-panel paging/reflow UI state
  (`ConversationPagingState`).
  `divider.rs` paints the session lines, finds the newest clear line and dims the
  shapes of the blocks above it.
  `style.rs` holds the zoom-scaled typography, spacing, radii, and syntax token
  palette mapping. `cache.rs` owns the bounded per-block `BlockLayoutCache` and
  FNV-1a content hashing. `virtual_list/` (`mod.rs`, `slots.rs`,
  `scroll_state.rs`, and `estimate.rs`) owns `f64` prefix-sum offsets,
  unloaded top reserve integration, 2.5-viewport prefetch triggers,
  visible-range binary search, height estimates, the unified `ScrollAnchor`
  pin (`capture_anchor`, `restore_anchor`, `scroll_to_block`), and
  follow-the-tail state (with paged-history anchor tests in
  `anchor_tests/paged_history/`). `inline.rs`, `lane_row.rs` (tested in
  `lane_row_tests.rs`),
  `code.rs`, `table.rs`, `blocks.rs`, `tool_run.rs`, `question.rs`, and
  `embed.rs`, `image_budget.rs`, and `image_cache/` (`mod.rs`, `entry.rs`, `schedule.rs`)
  render styled spans (`https`-only link
  filtering), quiet trailing agent lane rows, syntax-colored unwrapped code blocks, horizontally scrollable
  tables, person bubbles, lists, quotes, tool runs, question cards, decoded
  image embeds, failure states in the reserved box, unknown-kind chips, and the
  budget-bounded, fixed-point GPU texture cache (`ConversationImageCache`) via
  `EmbedPainter`. `why_strip/` (`mod.rs`, `layout.rs`, `paint.rs`, `plan.rs`,
  `started_with.rs`, `why_strip_tests.rs`, `plan_tests.rs`, and
  `started_with_tests.rs`) renders the cached 34-point session why strip and
  overlay sheet (including the `STARTED WITH` section, lane progress ticks,
  state word, and plan section) above the list through
  `app/panels/conversation_why.rs` (tested in `conversation_why_tests.rs` and
  `conversation_why/goal_tests.rs`, and called from `panels.rs`,
  `panels/body.rs`, and `conversation_body.rs`), using the summary and goal
  placement produced by `horizon_conversation::why`,
  `horizon_conversation::lane`, and `horizon_conversation::started_with`.
  `horizon-core::conversation_assets` (`conversation_assets/mod.rs`, `dir_identity.rs`,
  `resolve.rs`, `upload.rs`, `worker.rs`, and `tests/`) and `horizon-core::picture` own component-by-component
  root-confined asset resolution, header-only dimension probing, bounded decoding,
  and the off-UI-thread `ConversationImageWorker`. `examples/conversation_gallery.rs`
  provides a standalone gallery (including `--images-demo` and `--zoom`),
  4,096-block benchmark, and 20-image / 30-image cache benchmark harness.

- `app::settings::remote_browsers` (`remote_browsers/mod.rs`, `providers.rs`,
  `credentials.rs`, and `profile.rs`) renders remote browser allocations,
  provider readiness, credential entry, portable profiles, and browser network
  routes inside the settings card grid. It reads the editing config and the
  app-held `CredentialWorkbench`; typed values go to the workbench only, never
  to the YAML buffer, and its input buffers are scrubbed when the settings
  editor closes.

## Decisions and regression checks

The [ADR rule](living-adrs.md) applies to each code change. The local
readiness check and the PR job use `scripts/check_adr.py`. Review connects
the changed rule to its expected results and tests.

## File Size Policy

The automated line-limit and `too_many_lines` suppression checks cover
`horizon-browser-routines`, `horizon-conversation`, `horizon-core`,
`horizon-hub`, `horizon-netsim`, `horizon-sync-protocol`, `horizon-terminal`,
and `horizon-ui`; extracting a new crate is not an escape hatch for oversized
modules.

- Start splitting a Rust source file before it reaches roughly 600 lines.
- CI fails non-test Rust source files above 1000 lines in:
  - `crates/horizon-browser-routines/src`
  - `crates/horizon-conversation/src`
  - `crates/horizon-core/src`
  - `crates/horizon-hub/src`
  - `crates/horizon-netsim/src`
  - `crates/horizon-sync-protocol/src`
  - `crates/horizon-terminal/src`
  - `crates/horizon-ui/src`
- Inline `#[cfg(test)]` modules should stay at the end of the file; the line
  limit is measured on the production-code portion before that block.
- `#[allow(clippy::too_many_lines)]` is not an acceptable substitute for
  decomposition in those source trees.

## Review Heuristics

Use these checks during implementation and review:

- Does this file have one reason to change?
- Is any shared logic duplicated across UI and core?
- Is render code mutating domain state directly when it could emit a deferred
  action instead?
- Is a module tree clearer than one more helper stuffed into the current file?
- Does code that runs during a frame wait for file I/O, a lock, a process or
  the network? Move it to a worker thread. The
  [UI thread guide](ui-thread.md) gives the patterns and a review checklist.

If the answer to any of those is "yes", follow the
[pull-request scope rules](../agents/pull-requests.md#pull-request-scope): land purely
mechanical moves in a focused prerequisite PR and keep each semantic change to
one independently testable outcome.


### Shared Chromium lifecycle

`browserctl_core::session::SharedBrowserSession` provides an opt-in process and
profile group. Each driver owns its own page target and connection. Reservations
cover queued startup, and page lifecycle controls cannot terminate a live sibling.
Final release retires the process before profile cleanup; failed startup retains
the exact child control, and failed target close remains pending. Existing
`start_session` callers retain exclusive sessions.

### Shared Firefox lifecycle

`session::SharedSessionGroup` selects a Chromium or Firefox profile group.
`webdriver/shared.rs` owns Firefox context reservations, page cleanup and exact
process retirement. Each page filters BiDi events to its context tree. Classic
commands select their context and execute under one shared lock and one deadline;
session-global routes are rejected. Failed page cleanup retains its context and
registration IDs for bounded retries while preserving active siblings.

An ambiguous Firefox context-creation reply retains ownership until exact-process
reap and blocks further creation in that generation. Runtime capture registrations
join the same retry ledger as startup registrations.

### Browser profile membership

`horizon-core::browser::shared_session` owns local profile-group membership,
shared-page launch options, and duplicate eligibility. Runtime snapshots persist
the group ID independently of panel identity. Session copies rekey groups while
preserving shared membership; cleanup retains the registered group until exact
process retirement and final profile deletion.

Once a profile group has been shared, its backend remains fixed for that group's
lifetime, including after a sibling panel closes. This prevents switching away
while a closed sibling still owns the profile during asynchronous teardown.
Standalone profiles retain ordinary backend switching.

### Duplicate requests

The control manifest stores duplicate requests in a nested queue that older hosts
cannot misinterpret as independent creation. `app::browser_duplicate` revalidates
the actor, workspace, source ownership, readiness and handoff state before invoking
the core operation and exposing the result.

The panel titlebar menu and public `browser_duplicate` tool expose shared-page
creation for ready local Chromium and Firefox panels. UI duplication reveals the
new panel; tool requests pass through host authorization. The public tool contract
and smoke gate include duplication without exposing browser transport endpoints.

### Remote allocation recovery

Remote allocation recovery is split between the engine's
`webdriver/remote/recovery` (private identity and authorization) and its `probe`
module (bounded exact-session WebDriver and provider reporting evidence), core's
`browser/remote_recovery` (scope and exact lease ownership), the browser control
`manifest/recovery` queue, and the UI's `app/browser_recovery` dispatch and
`settings/remote_recovery` presentation. Network work does not run on the UI thread.

Remote Android Chrome single taps use `webdriver/session/remote_click` for
bounded geometry settling and visual-viewport conversion, plus native touch
input. Its JavaScript preflight performs geometry checks and scrolling only;
Safari, desktop and multi-click paths retain their existing native dispatch.
The gate requires negotiated `platformName=Android` and `browserName=chrome`;
other Chromium-branded names retain their existing dispatch until their native
coordinate semantics are validated. The geometry fixtures run in the browser-engine CI tier.

The preflight requires visual-viewport evidence. It retains native hit-testing
for transparent interactive controls and the first client-rectangle convention
of Element Click; searching later fragments is a separate behavior change.

### Shared remote-provider capacity

`browser/remote_usage` owns the provider-independent usage snapshot, refresh
state, credential snapshot and provider API adapters. It performs no session
admission or mutation. `settings/remote_usage` only renders snapshots and collects
refresh actions. Adding a provider API requires an adapter and normalization,
without changing the shared display. `RemoteProviderProfile::local_session_limit`
expresses whether an adapter uses a local grid limit or provider-managed capacity.
Allocation ownership and cleanup remain in the existing recovery modules.

The `manifest/provider_usage` queue carries only safe provider summaries between
MCP and its owning host. `controller/provider_usage` is the MCP transport boundary;
`app/browser_provider_usage` performs host authorization and dispatch into the
shared core model. The CLI plan runner invokes the same public tool. Provider API
and credential logic must not be copied into either transport or UI rendering.

### Linux casting

Long-term identities live in private per-device files managed by
`castctl_airplay::PairingStore` (pinned from `peters/castctl`), separate from
YAML and temporary PINs. Its file lease spans authentication, streaming and
teardown; forgetting uses the same lease. Settings Devices and MCP
`paired`/`forget` share the host casting state, including busy checks and
metadata refresh. The settings leaf module only renders metadata and collects
actions.

`castctl-airplay` owns receiver discovery, authenticated pairing, encrypted
control and video, per-receiver reservations, and the bounded encoder worker.
`horizon_core::browser::manifest::cast` defines the workspace-scoped
request/result contract; `horizon-ui::mcp` exposes the public `cast` tool and
`app::casting::claim` runs queue claims, answer writes/retries, and
`paired`/`forget` pairing-file I/O on the `HostIo` coordination worker so
blocking I/O never stalls the UI thread (while `app::device_request_pump` wakes
for pending requests even without presented frames).
`horizon-ui::app::casting` separates source validation and capture, picker
rendering, and host request handling. `casting::popup` owns transient placement
and exact-session close bindings. Picker/menu overlap pauses only the affected
source; request and asynchronous frame delivery both recheck coverage. Session
switches cancel and discard cast bindings; shutdown cancels workers before the
host exits. Capture remains limited to fully visible, unobscured regions of the
main Horizon render target. Runtime and build details are documented in
[Linux casting](../casting.md).

### Empty-board Welcome start page

`horizon-ui::app::welcome` owns the empty-board start page (`welcome.rs` frame
and tile rendering, `welcome/tiles.rs` copy, `welcome/art.rs` vector drawings,
`welcome/layout.rs` column geometry, `welcome/cache.rs` cached wrapped-text
metrics, `welcome/pickup.rs` **Pick up where you left off** section, and
`welcome/frame.rs` off-UI-thread `PATH` probing and tile action dispatch).
`WelcomeCache` caches wrapped layout metrics by canvas width, height, theme,
pickup row count, and shortcut row count so an idle empty board performs zero
per-frame text layout or filesystem I/O.

### Device Sync conversation stream (`conversation-v1`)

`horizon-sync-protocol::conversation` is split into `mod.rs` (shared wire
constants), `validate.rs` (receive-side limit and invariant checks using
`horizon_conversation::DocumentLimits`), `convert.rs` (lossless borrowed and
owning model conversions), and `chunks.rs` (linear-time chunk packing, delta
building, and bounded in-order chunk reassembly). `horizon-hub::conversation` splits into
`mod.rs` (RAM-only relay, per-device subscription and rate limits, and deferred node control) and
`outbound.rs` (loss-free per-panel bounded outbound state and round-robin drain, with its tests in `outbound/tests.rs`).
`horizon-core::sync::capabilities` centralizes node and subscriber capability lists,
`horizon-core::sync::conversation` splits the home `ConversationPublisher`
(`publisher.rs`) from the away `RemoteConversationState` (`receiver.rs`), and
`horizon-core::sync::subscriber::conversation` integrates subscriptions and
resync handling into `SyncSubscriber` without growing `subscriber.rs`.

