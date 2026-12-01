---
applyTo: "crates/horizon-sync-protocol/**"
---

# Trust boundary of the sync protocol

The `horizon-sync-protocol` crate defines the binary protobuf v2 wire schema,
validation rules, terminal SGR sanitizer, and deterministic mirror reducers.
The files live in `crates/horizon-sync-protocol/proto/horizon_sync_v2.proto`,
`crates/horizon-sync-protocol/src/lib.rs`,
`crates/horizon-sync-protocol/src/sanitize.rs`,
`crates/horizon-sync-protocol/src/state.rs`, and
`crates/horizon-sync-protocol/src/outbox.rs`. The module boundary notes are in
`docs/architecture/maintainability.md`.

## Untrusted: binary wire frames, identifiers, labels, and terminal output

Every byte slice from a network peer, hub store, or remote node is untrusted
input.

- **Frame sizes are checked before protobuf allocation.** `decode_envelope` and
  `encode_envelope` refuse frames above `MAX_FRAME_BYTES` (`1_048_576`) before
  decode or buffer allocation. `decode_hello_frame` refuses initial frames above
  `MAX_HELLO_BYTES` (`4_096`), and empty envelopes return
  `WireCodecError::EmptyEnvelope`.
- **Bearer tokens stay bounded, constant-time, and redacted.**
  `validate_token_format` accepts only `MIN_SYNC_TOKEN_BYTES` (`16`) to
  `MAX_SYNC_TOKEN_BYTES` (`512`) printable non-whitespace ASCII bytes.
  `token_matches` compares valid tokens in constant time. `RedactedToken` prints
  `RedactedToken([REDACTED])` in `Debug` and zeroizes its buffer on drop.
- **Identifiers, labels, paths, coordinates, and counts stay bounded.**
  `validate_sync_id` accepts `1..=MAX_ID_BYTES` (`128`) ASCII `[A-Za-z0-9._:-]`
  bytes with no initial `-`. `sanitize_label` removes control characters and
  caps strings at `MAX_LABEL_CHARS` (`128`), and `sanitize_path_display` caps
  paths at `MAX_PATH_BYTES` (`1_024`). `validate_and_sanitize_envelope` checks
  `PROTOCOL_VERSION` (`2`), `MAX_CAPABILITIES` (`32`), `MAX_SYNC_NODES` (`32`),
  `MAX_SYNC_WORKSPACES` (`64`), `MAX_SYNC_PANELS_PER_WORKSPACE` (`64`),
  `MAX_SYNC_TOTAL_PANELS` (`256`), `MAX_SUBSCRIBED_PANELS` (`64`),
  `MAX_SYNC_CURSORS` (`256`), `MAX_BATCH_LINES` (`512`), `MAX_BATCH_ANSI_BYTES`
  (`262_144`), `MAX_SCROLLBACK_PAGE_LIMIT` (`512`), `MAX_TERMINAL_ROWS` (`500`),
  `MAX_TERMINAL_COLS` (`1_000`), and `MAX_COORDINATE_MAGNITUDE` (`1_000_000.0`).
- **Unknown future protobuf fields and enum numbers do not drop updates.**
  `BoardSummary`, `Welcome`, and `InputStatus` keep known items when a peer
  sends unknown protobuf field tags. Unknown `PanelKind`, `Attention`,
  `DeviceRole`, and `InputOutcome` numbers map to `Unspecified`.
- **Terminal lines keep only printable text, tabs, and SGR attributes.**
  `sanitize_ansi_sgr_line` removes OSC 52 clipboard writes, OSC title changes,
  aborted CSI sequences, C0/C1 control strings, DSR queries, and cursor or mode
  changes. Each line caps at `MAX_SYNC_LINE_BYTES` (`4_096`) and adds `\x1b[0m`
  when an SGR attribute stays open.

## Untrusted: peer roles, client inputs, and mirror convergence

- **Constrained roles cannot send raw terminal bytes or publish nodes.**
  `validate_and_sanitize_hello` refuses `DeviceRole::ViewAndApprove` peers with
  a non-empty `node_id`. `authorize_input_for_role` and `evaluate_node_input`
  refuse `ClientInputPayload::RawBytes` (`MAX_RAW_INPUT_BYTES = 16_384`) from
  `DeviceRole::ViewAndApprove` with `InputOutcome::RoleDenied`. They restrict
  `ClientInputPayload::PromptAction` (`MAX_PROMPT_REPLY_BYTES = 4_096`) to a
  live panel with a matched `active_prompt_id` (`InputOutcome::PromptStale` or
  `InputOutcome::TargetMissing`).
- **Expired inputs never replay or run.** `effective_input_ttl_ms` sets
  `DEFAULT_INPUT_TTL_MS` (`30_000`) when `ttl_ms == 0` and caps TTL at
  `MAX_INPUT_TTL_MS` (`120_000`). `is_input_expired`, `evaluate_node_input`, and
  `InputOutbox::prune_and_collect_replay` (`MAX_PENDING_INPUTS_PER_DEVICE = 64`)
  refuse or drop expired entries after a reconnect.
- **Scrollback and screen reducers bound memory and refuse stale revisions.**
  `PanelPublisherState` and `PanelMirrorState` cap scrollback to
  `RetentionPolicy` (`MAX_SYNC_SCROLLBACK_LINES = 5_000`,
  `MAX_SYNC_PANEL_ANSI_BYTES = 262_144`) and drop older epochs on rollover.
  They cap buffered out-of-order batches and apply `ScreenSnapshot` updates only
  when `(epoch, screen_rev)` advances.

## What the guarantees do not cover

- **Transport encryption and socket upgrade checks live in the transport crate.**
  This crate runs only in memory. TLS, tunnel setup, and HTTP upgrade
  authentication belong to the network transport layer.
- **An authenticated node can publish arbitrary bounded content for its panels.**
  A peer with valid credentials can send synthetic terminal text, titles, or
  attention states within the wire bounds.
- **Same-user local processes share OS privileges.** This library cannot isolate
  memory from another process of the same operating-system user.
