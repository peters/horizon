---
applyTo: "crates/horizon-relay/**,crates/horizon-sync-protocol/**,crates/horizon-core/src/sync/**,crates/horizon-ui/src/app/sync.rs,crates/horizon-core/src/terminal/ansi_export.rs"
---

# Trust boundary of the sync relay

Horizon Sync mirrors workspaces, terminal scrollback, attention states, and
browser frames between a sync host and sync clients through a sync relay.

Every HTTP upgrade header, WebSocket frame, JSON field, label, terminal line,
browser frame, and local cache or configuration file is untrusted. The code
checks the relay token before WebSocket upgrade, enforces fixed wire and SQLite
bounds, strips non-SGR control sequences, and keeps all I/O and terminal grid
work off the UI thread.

## Authentication and transport rules

- **Every WebSocket connection requires a valid relay token before upgrade.**
  `crates/horizon-relay/src/server.rs` checks the `Authorization: Bearer` header
  with constant-time `token_matches` in the HTTP handshake. A missing or wrong
  relay token gets HTTP `401 Unauthorized` before any WebSocket frame is read.
- **Token format and hello checks stay bounded.** `validate_token_format`
  accepts only `MIN_SYNC_TOKEN_BYTES` (`16`) to `MAX_SYNC_TOKEN_BYTES` (`512`)
  printable ASCII bytes. After upgrade, the first text frame must arrive within
  `HELLO_TIMEOUT_MS` (`5_000` ms), stay within `MAX_HELLO_MESSAGE_BYTES`
  (`4_096`), and pass `token_matches`.
- **Unauthenticated and implicit non-loopback `ws://` endpoints fail.**
  `horizon-relay` binds `127.0.0.1:7878` by default. `RelayConfig::validate` and
  `SyncConfig::validate` refuse non-loopback `ws://` binds and connections
  unless an explicit relay token is set.
- **Plaintext `ws://` needs a private tunnel or external TLS.** On an untrusted
  network, the operator must put TLS (`wss://`) in front of the sync relay or
  use a private tunnel such as Tailscale or SSH.
- **Secret values never enter debug output or trace logs.** `RelayConfig`,
  `SyncConfig`, and `PeerMessage` redact the relay token as `[REDACTED]` in
  `Debug` and zeroize stored tokens on drop. Both `crates/horizon-ui/src/main.rs`
  and `crates/horizon-relay/src/lib.rs` block `tungstenite` trace targets.

## Untrusted wire, terminal and browser inputs

- **WebSocket, batch, and command bounds drop or reject bad peers.**
  `WebSocketConfig` enforces `MAX_WS_FRAME_BYTES` (`8_388_608`) and
  `MAX_WS_MESSAGE_BYTES` (`8_388_608`), while `chunk_updates_for_push`,
  `chunk_snapshot`, and `chunk_sync_events` split multi-panel pushes and
  catch-up snapshots at `MAX_SYNC_BATCH_JSON_BYTES` (`524_288`). The sync relay
  caps active clients at `MAX_CONCURRENT_CLIENTS` (`32`), host batches at
  `MAX_UPDATES_PER_PUSH` (`128`), per-client queued commands at
  `MAX_PENDING_COMMANDS_PER_CLIENT` (`64`), and total queued commands at
  `MAX_PENDING_COMMANDS` (`256`). Unanswered commands expire after
  `COMMAND_TIMEOUT_MS` (`15_000` ms) or fail at once when a host disconnects,
  and slow clients with full outbound queues are disconnected so they resync
  from `RelayStore` without gaps. Incremental catch-up falls back to a
  deduplicated full snapshot when retained events after `since_seq` exceed
  `MAX_INCREMENTAL_CATCHUP_EVENTS` (`256`) or `MAX_INCREMENTAL_CATCHUP_BYTES`
  (`4_194_304`), and clients reset `last_seq` on `catchup_overflow`.
- **Workspace, panel, and SQLite counts stay bounded.** Snapshots and
  `RelayStore` enforce `MAX_SYNC_WORKSPACES` (`64`),
  `MAX_SYNC_PANELS_PER_WORKSPACE` (`64`), `MAX_SYNC_TOTAL_PANELS` (`256`), and
  `MAX_RETENTION_EVENTS` (`2_000`). `RelayStore` deletes orphan panel rows on
  each board update and refuses symlinked database paths.
- **Identifiers and labels are cleaned before storage or display.**
  `validate_sync_id` limits wire IDs to `1..=MAX_ID_BYTES` (`128`) safe ASCII
  characters with no initial `-`. `sanitize_label` strips control characters and
  caps names, titles, and reasons at `MAX_LABEL_CHARS` (`128`).
- **Terminal scrollback allows only printable text and SGR attributes.**
  `sanitize_ansi_sgr_line` strips OSC 52 clipboard writes, OSC title changes,
  terminal queries, C0/C1 controls, and non-SGR CSI sequences. Scrollback caps
  at `MAX_SYNC_SCROLLBACK_LINES` (`5_000`), `MAX_SYNC_LINE_BYTES` (`4_096`), and
  `MAX_SYNC_PANEL_ANSI_BYTES` (`262_144`). `replay_files_to_ansi_lines` reads at
  most `MAX_REPLAY_FILES` (`16`) regular files and `MAX_REPLAY_TAIL_BYTES`
  (`4_194_304`) bytes per file.
- **Browser frames and actions enforce image and URL rules.** Frames check
  `MAX_BROWSER_FRAME_DIM` (`4_096`), `MAX_BROWSER_FRAME_PIXELS` (`8_294_400`),
  `MAX_BROWSER_PNG_B64_BYTES` (`4_194_304`), and `MAX_BROWSER_URL_BYTES`
  (`4_096`). `decode_png_base64_rgb` checks that the PNG header matches the
  declared width and height before frame allocation. `is_safe_browser_url`
  accepts only `http://`, `https://`, and `about:blank`, and actions enforce
  `MAX_BROWSER_COORD` (`16_384.0`), `MAX_BROWSER_TEXT_BYTES` (`4_096`),
  `MAX_BROWSER_KEY_BYTES` (`64`), `MAX_TERMINAL_INPUT_B64_BYTES` (`16_384`), and
  `MAX_COMMAND_BYTES` (`4_096`).

## UI-thread and mirror isolation rules

- **All network, SQLite, cache, PNG, and terminal grid work runs on workers.**
  The sync host worker exports ANSI SGR lines and computes deltas through
  `SyncTermHandle`, and the sync client worker sanitizes lines and builds or
  appends `PreparedSyncedGrid` instances off the UI thread. `SyncWake` calls
  `request_repaint` when data arrives, with zero periodic idle timers.
- **Mirror terminals open no PTY and start no child process.**
  `Terminal::from_prepared_synced_grid` and `Terminal::spawn_synced_mirror` use
  an in-memory terminal grid with `exit_only` event filtering. Mirrored output
  never writes to the local clipboard or runs local commands.

## What Horizon Sync does not guarantee

- **Confidentiality on plaintext `ws://` links.** Without external `wss://` TLS
  or an encrypted tunnel such as Tailscale or SSH, an observer on a non-loopback
  network can read traffic.
- **Read-only limits for a peer that holds the relay token.** An authenticated
  sync client can send terminal input, create panels and workspaces, and
  navigate synced browsers while the sync host is online.
- **Truthfulness of a compromised sync relay or sync host.** A peer with the
  relay token can send false panel output, false attention states, or synthetic
  browser frames within the wire bounds.
- **Isolation from another local process of the same OS user.** Another process
  of the same user can read `<horizon_home>/sync.json`, `relay.token`,
  `relay.sqlite`, or `sync-client-cache.json`.
