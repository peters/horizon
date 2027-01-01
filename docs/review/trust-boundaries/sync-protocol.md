---
applyTo: "crates/horizon-sync-protocol/**"
---

# Trust boundary of the sync protocol

Only a direct subscriber with Full access and a current test snapshot
can request a plan check. A check carries no input other than a revision.
The home returns a bounded set of unique web profiles and one final app
row. The state is a known error or three nonnegative counts. There is
no network address, provider response text or account value in the
protocol. Never send a control request to a service named by a peer.

App test review uses at most 4096 bytes of versioned JSON in a settings
snapshot. The consumer must decode the strict typed view and check all
display fields, phase and evidence before presenting an approval. A reply
can select only one defined decision for a current ticket. There is no
file, product, account, selector, device or service address in a decision.
Older homes do not advertise the capability. A subscriber must not send
a decision to them.

The optional test connection version in a home snapshot permits a new
action on the paired settings channel. Never queue a grant for delivery
after a reconnect. Both product flags cannot be false. The action accepts only
matching dedicated test names on the destination, a bounded sealed pair,
or explicit withdrawal. The home checks the sealed domain, scope and
revision. A reply contains configuration, duration and presence flags only.
An absent extension or unknown version disables the action on the subscriber.
Persistent grants require `can_remember` and a separate `remember` source
with dedicated matching names on the destination. A sender cannot turn a
sealed pair into a persistent grant. An older reader sees no valid source.

The `horizon-sync-protocol` crate defines the binary protobuf v2 wire schema,
validation rules, terminal SGR sanitizer, browser and device frame and action
validators, board action and machine summary validators, and deterministic
mirror reducers. The files live in
`crates/horizon-sync-protocol/proto/horizon_sync_v2.proto`,
`crates/horizon-sync-protocol/src/lib.rs`,
`crates/horizon-sync-protocol/src/board_action.rs`,
`crates/horizon-sync-protocol/src/browser.rs`,
`crates/horizon-sync-protocol/src/client_info.rs`,
`crates/horizon-sync-protocol/src/device.rs`,
`crates/horizon-sync-protocol/src/home_health.rs`,
`crates/horizon-sync-protocol/src/network_share.rs`,
`crates/horizon-sync-protocol/src/pairing_code.rs`,
`crates/horizon-sync-protocol/src/panel_file.rs`,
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
- **A short pairing code uses a fixed 32-character alphabet.** For the home
  setup, `encode_short_pairing_code` and `decode_short_pairing_code` convert 5
  entropy bytes (40 bits) into `SHORT_PAIRING_CODE_CHARS` (`8`) characters from
  `PAIRING_CODE_ALPHABET` (`32` characters without `0`, `1`, `I`, or `O`).
  `normalize_pairing_code` and `validate_pairing_code_format` accept a short
  code with or without hyphens in upper case or lower case, convert it to one
  standard eight-character uppercase form (while keeping valid legacy tokens),
  and refuse ambiguous characters. Bearer tokens stay separate from pairing
  codes and keep the 16-byte to 512-byte format above.
- **Identifiers, labels, paths, coordinates, and counts stay bounded.**
  `validate_sync_id` accepts `1..=MAX_ID_BYTES` (`128`) ASCII `[A-Za-z0-9._:-]`
  bytes with no initial `-`. `sanitize_label` removes control characters and
  caps strings at `MAX_LABEL_CHARS` (`128`), and `sanitize_path_display` caps
  paths at `MAX_PATH_BYTES` (`1_024`). `validate_and_sanitize_envelope` checks
  `PROTOCOL_VERSION` (`2`), `MAX_CAPABILITIES` (`32` for `Hello`),
  `MAX_WELCOME_CAPABILITIES` (`64` for `Welcome`), `MAX_SYNC_NODES` (`32`),
  `MAX_SYNC_WORKSPACES` (`64`), `MAX_SYNC_PANELS_PER_WORKSPACE` (`64`),
  `MAX_SYNC_TOTAL_PANELS` (`256`), `MAX_SUBSCRIBED_PANELS` (`64`),
  `MAX_SYNC_CURSORS` (`256`), `MAX_BATCH_LINES` (`512`), `MAX_BATCH_ANSI_BYTES`
  (`262_144`), `MAX_SCROLLBACK_PAGE_LIMIT` (`512`), `MAX_TERMINAL_ROWS` (`500`),
  `MAX_TERMINAL_COLS` (`1_000`), `MAX_SYNC_SCROLLBACK_LINES` (`24_000`), and
  `MAX_COORDINATE_MAGNITUDE` (`1_000_000.0`). `PanelSummary.scrollback_limit` is
  clamped to `MAX_SYNC_SCROLLBACK_LINES`, and `PanelSummary.history_lines` is
  clamped to `scrollback_limit` (when non-zero) or `MAX_SYNC_SCROLLBACK_LINES`.
  When `PanelSummary.owner_panel_id` (field `24`) is non-empty,
  `sanitize_panel_summary` validates it with `validate_sync_id` and rejects
  self-ownership (`owner_panel_id == panel_id`) with
  `ProtocolValidationError::IdentityConflict`. When `owner_panel_id` is empty,
  `sanitize_panel_summary` sets `PanelSummary.owner_updated_at_ms` (field `25`)
  to `0`. Older peers that omit fields `24` and `25` decode cleanly to `""` and
  `0`.
- **`Hello` client software metadata is bounded, validated for logs, and diagnostic only (`SYNC-149`).**
  `Hello.client_software` (field `9`, `MAX_CLIENT_SOFTWARE_BYTES` = `32`) and
  `Hello.client_version` (field `10`, `MAX_CLIENT_VERSION_BYTES` = `64`) are
  additive optional protobuf strings under `PROTOCOL_VERSION` (`2`).
  `sanitize_client_info_for_log` accepts only ASCII `[A-Za-z0-9._+-]` within the
  byte cap, returns `"unknown"` (`CLIENT_INFO_UNKNOWN`) for an empty string, and
  returns `"invalid"` (`CLIENT_INFO_INVALID`) for any value that exceeds the cap
  or contains another byte (such as control characters, newlines, spaces, or
  non-ASCII bytes). `validate_and_sanitize_hello` keeps empty strings empty for
  wire compatibility and replaces invalid non-empty values with `"invalid"`, so
  raw untrusted strings never reach logs. Older peers ignore fields `9` and `10`,
  and newer peers accept `Hello` frames without them. Both fields are
  self-declared and for diagnosis only: they never take part in an access
  decision, a capability decision, or a protocol branch.
- **`Hello.client_instance` and `Hello.connect_number` name a run of a client (`SYNC-187`).**
  They are fields `11` and `12`, additive under `PROTOCOL_VERSION` (`2`). The
  decoder accepts each length up to `MAX_HELLO_BYTES`. The hub uses the instance
  only when it has exactly `CLIENT_INSTANCE_BYTES` (`16`) bytes and the number is
  not `0`. Each other value has the meaning "older client" and is not an error.
  The two fields are self-declared. They take no part in an access or a
  capability decision, and their only effect is the end of an older session of
  the same authenticated device
  ([decision 34](../../architecture/device-sync.md#34-a-new-connection-replaces-the-older-one-of-the-same-run-sync-187)).
- **Unknown future protobuf fields and enum numbers do not drop updates.**
  `BoardSummary`, `Welcome`, and `InputStatus` keep known items when a peer
  sends unknown protobuf field tags. `WorkspaceSummary.sort_order` (field `9`)
  and `PanelSummary.sort_order` (field `21`) use `uint32` so older peers that
  omit them default to `0`, and `validate_and_sanitize_envelope` keeps both
  values unchanged. `WorkspaceSummary.layout` (field `10`) uses
  `WorkspaceLayoutPreset` so older peers ignore the field or default it to
  `Unspecified` (`0`), and unknown enum numbers sanitize to `Unspecified`.
  Unknown `PanelKind`, `Attention`, `DeviceRole`,
  `InputOutcome`, `PanelFileOutcome`, and `WorkspaceLayoutPreset` numbers map
  to `Unspecified`.
- **Terminal lines keep printable text, tabs, SGR attributes and bounded OSC 8 links.**
  `sanitize_ansi_sgr_line` removes OSC 52 clipboard writes, OSC title changes,
  aborted CSI sequences, C0/C1 control strings, DSR queries, and cursor or mode
  changes. Each line caps at `MAX_SYNC_LINE_BYTES` (`4_096`) and adds `\x1b[0m`
  when an SGR attribute stays open.
  The sanitizer accepts OSC 8 with empty parameters and the seven-bit string
  terminator. It removes control characters from the URI. It drops a target
  that exceeds 2,048 input bytes or lacks a valid URI scheme. Each line ends
  with the link closed, including a line that reaches the byte limit.

## Untrusted: peer roles, client inputs, and mirror convergence

- **Browser panel metadata, watch demands, frames, and actions stay bounded.**
  `BrowserPanelMeta` caps display URLs at `MAX_BROWSER_URL_LEN` (`4_096`) bytes
  without control characters, sanitizes `page_title` to `MAX_LABEL_CHARS`,
  clamps viewport bounds to `MAX_BROWSER_VIEWPORT_WIDTH` (`1_920`) by
  `MAX_BROWSER_VIEWPORT_HEIGHT` (`1_200`), maps unknown `engine` values to
  `BrowserEngine::Unspecified`, bounds `available_engines` to
  `MAX_BROWSER_AVAILABLE_ENGINES` (`4`) entries (deduplicated, dropping
  `Unspecified` and unknown values), maps unknown `viewport_control` values to
  `BrowserViewportControl::Unspecified`, and validates optional
  `BrowserHostRef` hints (`ssh_target` non-empty, `<= 255` bytes, no leading
  `-`, whitespace, or control characters; `profile` empty or `1..=40` lowercase
  alphanumeric or `-`; `page_id` as a sync ID). `BrowserHostRef` is a
  non-secret hint only: a subscriber must never open SSH to a host that is not
  already configured in its own local `BrowserHostConfig`. `BrowserWatch` caps
  targets at `MAX_BROWSER_WATCH_TARGETS` (`16`), rejects duplicate
  `(node_id, panel_id)` entries, and clamps width to `[160, 1_920]`, height to
  `[120, 1_200]`, frame rate to `[1, 20]`, and quality to `[30, 85]`.
  `CAPABILITY_BROWSER_VIDEO_V1` (`"browser-video-v1"`) declares support for
  `BrowserFrameFormat::H264` (`3`, Annex B byte stream, one access unit per
  `BrowserFrame`), `BrowserFrame.key_frame` (field `10`),
  `BrowserFrame.stream_id` (field `11`), `BrowserWatchTarget.key_frame_epoch`
  (field `8`), and `BrowserWatchDemand.key_frame_epoch` (field `9`).
  `aggregate_browser_watch_demand` selects H.264 only when every watcher asks
  for H.264, falls back to JPEG when H.264 and non-H.264 watchers disagree, and
  returns `key_frame_epoch = 0` (the hub sets the epoch).
  `BrowserFrame` requires `frame_rev > 0`, viewport within `[1, 1_920]` by
  `[1, 1_200]`, non-empty data up to `MAX_BROWSER_FRAME_BYTES` (`524_288`),
  and format-specific magic bytes: JPEG (`FF D8 FF`), WebP (`RIFF....WEBP`), or
  H.264 Annex B start code (`00 00 01` or `00 00 00 01`). JPEG and WebP refuse
  `key_frame = true` or `stream_id != 0` and validate optional `dirty_rect`
  strictly inside the viewport without integer overflow. H.264 requires
  `stream_id > 0` and refuses `dirty_rect`. Optional `scroll_overlay` (field
  `12`, `BrowserScrollOverlay`) is peer-supplied display geometry: every float
  must be finite, `scroll_x` and `scroll_y` must lie in
  `[0.0, MAX_COORDINATE_MAGNITUDE]` (`1_000_000.0`), and `viewport_width`,
  `viewport_height`, `client_width`, `client_height`, `content_width`, and
  `content_height` must lie in `(0.0, MAX_COORDINATE_MAGNITUDE]`. Cross-field
  consistency (such as `scroll <= content - client`) is not guaranteed on the
  wire; consumers clamp defensively before rendering. Older peers ignore field
  `12`. `field_focus` (field `13`, `BrowserFieldFocus`) is a hint for display
  and gives no permission. It holds only the kind of the focused field, never
  its text. Sanitization changes an unknown value to `EMBEDDED`, so a consumer
  hides the text that the person types.
  `BrowserAction::NavigateUrl` allows only `http://` and `https://` URLs with a
  non-empty authority and no whitespace or control characters (refusing
  `file://`, `javascript:`, `chrome://`, `about:`, and `data:`). Pointer and
  wheel normalized coordinates must be finite and in `[0.0, 1.0]`.
- **Device panel metadata, watch demands, frames, and actions stay bounded.**
  `CAPABILITY_DEVICE_FRAMES_V1` (`"device-frames-v1"`) declares support for
  `DeviceWatch` (field `50`), `DeviceWatchDemand` (field `51`), `DeviceFrame`
  (field `52`), and `DeviceFrameAck` (field `53`). `DevicePanelMeta`
  (`PanelSummary` field `26`) contains only non-secret framebuffer dimensions,
  connection status, `view_only`, and sanitized `desktop_name`, never VNC host,
  port, password, or SSH target. `DeviceWatch` caps targets at
  `MAX_DEVICE_WATCH_TARGETS` (`16`), rejects duplicate `(node_id, panel_id)`
  pairs, and clamps width to `[160, 3_840]`, height to `[120, 2_160]`, frame
  rate to `[1, 15]` for JPEG and `[1, 60]` for H.264 (`MAX_DEVICE_H264_FPS`),
  and quality to `[30, 90]`. `DeviceWatchDemand` gets the same frame rate bound
  for its format. `DeviceFrame` requires
  `frame_rev > 0`, framebuffer and encoded dimensions within `3_840` by `2_160`
  and `MAX_DEVICE_PIXELS` (`8_294_400`) with encoded dimensions at most
  framebuffer dimensions, `DeviceFrameFormat::Jpeg`, non-empty data up to
  `MAX_DEVICE_FRAME_BYTES` (`524_288`), and JPEG magic bytes (`FF D8 FF`).
  `DeviceAction` (`ClientInput` field `11`) requires finite `[0.0, 1.0]`
  coordinates, `button_mask <= 0xFF`, non-zero scroll deltas in `[-32, 32]`,
  non-zero `keysym`, and non-empty `text` up to `4_096` bytes with no NUL byte.
  See `docs/review/trust-boundaries/sync-device.md`.
  `ClientInput.direct_terminal_input` (field `12`) is a plain flag. Sanitizing
  keeps it only on `RawBytes` and clears it on every other payload. It gives
  no authority; the home uses it only to skip the composer message guard for
  Terminal-view input (`SYNC-167`, `SYNC-172`). The flag is for one input: an Enter
  without it behind a paste with it is checked. A paste with it does not go into the
  detailed transcript view of an agent (`SYNC-220`), but an Escape or `Ctrl+C` with it
  does (`SYNC-221`). An older peer ignores or drops it.
  `ClientInput.submit` (field `14`) asks the home to write the Enter after the
  text (`SYNC-183`). Sanitizing keeps it only on `RawBytes` and clears it on every
  other payload. An input with `submit` loses `direct_terminal_input`, because a
  message always has the guard. An older peer drops the field and reads a text
  without its Enter, so a sender uses it only with the capability
  `input-submit-v1`. The outcomes `NotSubmitted` (`7`), `SubmitUnavailable` (`8`)
  and `SubmitUnsupported` (`9`) go only to a device that sent the field.
  `CAPABILITY_HOME_MESSAGE_QUEUE_V1` (`"home-message-queue-v1"`, `SYNC-247`)
  declares that the home enqueues `ClientInput.submit` messages sent while any
  of the seven agent kinds works without changing wire message definitions.
  `ClientInput.question_answer` (field `15`) names the question that a digit answers
  (`SYNC-190`). Sanitizing keeps it only on `RawBytes` without `submit` and without
  `direct_terminal_input`. The title and the label have the limit of the question
  itself, `MAX_TEXT_BYTES` (256 KiB). A longer one is an error for the frame. The field
  gives no authority. Because of it, the home can only refuse a digit or write it later.
  An older peer drops the field and reads an ordinary digit.
  `ClientInputPayload::QuestionReply` (field `16` of `ClientInput`, `SYNC-239`)
  names a plain-text question by `question_id` (1 to 64 ASCII `0-9a-z` bytes)
  and carries `text` (at most `MAX_PROMPT_REPLY_BYTES`, non-empty after
  control characters other than line break and tab, and Escape, are removed).
  Only `DeviceRole::Full` can send it; `DeviceRole::ViewAndApprove` gets
  `RoleDenied`. Sanitizing clears `submit`, `direct_terminal_input`, and
  `question_answer` on it. An older peer skips field `16`, decodes an empty
  payload, refuses the frame, and types nothing.
- **The cursor row of a question is a hint, not authority.**
  `ConversationQuestion.focus` (field `9`) tells an away device which row of
  the question the home terminal has the cursor on. An unknown or missing
  value becomes `Choice`. `ConversationQuestion.cursor` (field `10`) is the
  option on that row in a multi-select question. The reader of the document
  ignores an index outside the options. An away device uses it only to select its next key.
  The home does not trust an away device to have read it.
- **Machine summaries carry non-secret display metadata only, and board actions stay bounded.**
  `MachineSummary` includes only non-secret display fields (`node_id`, `name`,
  `provider`, `size`, `place`, `price_per_hour`, `folder`, `status`,
  `sessions`, `started_at_ms` (field `10`), and `last_agent_activity_ms`
  (field `11`)) and never includes SSH host, port, user, identity file,
  known-hosts file, or proxy-jump data. `started_at_ms` and
  `last_agent_activity_ms` are home-side Unix epoch millisecond timestamps (`0`
  when unknown). Both values are display hints only: an away device must clamp
  future times and must never compute billing from them. `sanitize_machines`
  caps machines at `MAX_SYNC_MACHINES` (`32`), deduplicates `(node_id, name)`
  case-insensitively, caps sessions per machine at `MAX_SYNC_MACHINE_SESSIONS`
  (`32`), checks machine names (`validate_machine_name`, `1..=64` ASCII
  `[A-Za-z0-9._-]` with no leading `-` or `.`) and session names
  (`validate_machine_session`, `1..=64` ASCII `[A-Za-z0-9._-]` with no leading
  `-`), cleans display fields, and clamps `started_at_ms` and
  `last_agent_activity_ms` to `0` when a value exceeds the receiver's current
  clock by more than `MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS` (`300_000` ms).
  Older peers ignore fields `10` and `11` cleanly.
  `sanitize_panel_summary` applies the same clamp to
  `PanelSummary.last_activity_at_ms` (field `35`), a home-side activity time
  rounded up to a full minute (`0` when unknown). The value is a display and
  sort hint only, and older peers ignore field `35` cleanly.
  `sanitize_panel_summary` also maps unknown `PanelSummary.agent_update_wait`
  (field `36`, `SYNC-150`) values to `AGENT_UPDATE_WAIT_NONE` (`0`); the value
  is a display hint only and older peers ignore field `36` cleanly.
  `sanitize_panel_summary` applies `sanitize_agent_context` to
  `PanelSummary.agent_context_tokens` (field `37`) and
  `agent_cache_expires_at_ms` (field `38`, `SYNC-151`): a size of `0` or above
  `MAX_AGENT_CONTEXT_TOKENS` clears both values, and a time later than the
  current time plus `MAX_AGENT_CACHE_LIFETIME_MS` and
  `MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS` becomes `0`. A time in the past stays,
  because it tells that the cache ended. The values are display hints only and
  older peers ignore the two fields cleanly.
  `sanitize_board_action` validates every `BoardAction` variant: identifiers use
  `validate_sync_id`, coordinates stay finite within `MAX_COORDINATE_MAGNITUDE`
  with non-negative panel sizes, `CreatePanel.command` stays within
  `MAX_BOARD_ACTION_COMMAND_BYTES` (`512`) with no control characters,
  `OpenMachinePanel` checks `machine_name`, `session`, `preset`
  (`MAX_MACHINE_PRESET_BYTES` = `32`), and `folder` with no control characters,
  and `FitPanel` requires `rows` in `1..=MAX_TERMINAL_ROWS` and `cols` in
  `2..=MAX_TERMINAL_COLS` when `release` is `false`. `ArrangeWorkspace` (field
  `11` of `BoardAction`) validates `workspace_id` with `validate_sync_id` and
  accepts only explicit `WorkspaceLayoutPreset` targets (`Default`, `Rows`,
  `Columns`, `Grid`), rejecting `Unspecified` and unknown enum values with
  `ProtocolValidationError::InvalidPayload`; `SetBrowserEngine` (field `13` of
  `BoardAction`) validates `panel_id` with `validate_sync_id` and accepts only
  explicit `BrowserEngine` targets (`Chromium`, `Firefox`), rejecting
  `Unspecified` and unknown values with
  `ProtocolValidationError::InvalidPayload`; `RestartPanel` (field `14` of
  `BoardAction`) validates `panel_id` with `validate_sync_id` and carries no
  other field; `CreatePanel.browser_engine`
  (field `6`) maps unknown `BrowserEngine` values to `Unspecified`; an older
  peer that does not know field `11` or `13` decodes an empty `BoardAction`
  oneof and rejects it cleanly.
  `sanitize_client_input`
  allows an empty `target_panel_id` only for `ClientInputPayload::BoardAction`.
- **Constrained roles cannot send raw terminal bytes, browser actions, device actions, board actions, or publish nodes.**
  `validate_and_sanitize_hello` refuses `DeviceRole::ViewAndApprove` peers with
  a non-empty `node_id`. `authorize_input_for_role` and `evaluate_node_input`
  refuse `ClientInputPayload::RawBytes` (`MAX_RAW_INPUT_BYTES = 16_384`),
  `ClientInputPayload::BrowserAction`, `ClientInputPayload::DeviceAction`, and
  `ClientInputPayload::BoardAction` from `DeviceRole::ViewAndApprove` with
  `InputOutcome::RoleDenied`. They restrict
  `ClientInputPayload::PromptAction` (`PromptAction::approve`,
  `PromptAction::reject`, and `PromptAction::reply_text`, with
  `MAX_PROMPT_REPLY_BYTES = 4_096`) to a live panel with a matched
  `active_prompt_id` (`InputOutcome::PromptStale` or
  `InputOutcome::TargetMissing`).
- **Input status queries use the existing v2 frames.** A subscriber offers
  `input-status-reconcile-v1` in `Hello`. The hub confirms the capability in
  `Welcome` when `known_store_id` matches its store.
  A query uses `InputStatus` with the device ID, sequence number, zero outcome, and empty detail.
  The hub reports a pruned sequence with zero outcome and the detail `outcome unknown (hub history pruned)`.
  The subscriber accepts that reply only for an outstanding query.
  Peers without the capability use the usual input and heartbeat frames.
- **Expired inputs never replay or run.** `effective_input_ttl_ms` sets
  `DEFAULT_INPUT_TTL_MS` (`30_000`) when `ttl_ms == 0` and caps TTL at
  `MAX_INPUT_TTL_MS` (`120_000`). `effective_client_input_ttl_ms` caps
  `ClientInputPayload::BrowserAction` at `BROWSER_ACTION_MAX_TTL_MS` (`5_000`)
  and `ClientInputPayload::DeviceAction` at `MAX_DEVICE_ACTION_TTL_MS`
  (`5_000`, default `DEFAULT_DEVICE_ACTION_TTL_MS = 5_000`).
  `is_input_expired`, `is_client_input_expired`, `evaluate_node_input`, and
  `InputOutbox::prune_and_collect_replay` (`MAX_PENDING_INPUTS_PER_DEVICE = 64`)
  refuse or drop expired entries after a reconnect.
- **Scrollback and screen reducers bound memory and refuse stale revisions.**
  `PanelPublisherState` and `PanelMirrorState` cap scrollback to
  `RetentionPolicy` (`MAX_SYNC_SCROLLBACK_LINES = 24_000`,
  `MAX_SYNC_PANEL_ANSI_BYTES = 262_144`) and drop older epochs on rollover.
  They cap buffered out-of-order batches and apply `ScreenSnapshot` updates only
  when `(epoch, screen_rev)` advances.
- **`ScreenSnapshot.input_modes` carries known bits only.**
  `sanitize_screen_snapshot` clears each bit outside `INPUT_MODES_KNOWN`
  (application cursor keys, application keypad, bracketed paste, five Kitty
  keyboard flags, and alternate screen). An older peer ignores field `13` or
  unknown bits, and its mirror keeps the default modes. An older separate
  `horizon-hub` decodes and encodes each snapshot again, so it drops unknown
  bits before they reach the away devices.
- **Panel file messages stay bounded and check file magic bytes.**
  `CAPABILITY_PANEL_FILE_FETCH_V1` (`"panel-file-fetch-v1"`) declares support
  for `PanelFileRequest` (field `40`), `PanelFileChunk` (field `41`), and
  `PanelFileChunkAck` (field `42`). `sanitize_panel_file_request` checks
  `node_id`, `panel_id`, non-zero `request_id`, and `path` (non-empty, at most
  `MAX_PANEL_FILE_PATH_BYTES` = `1_024` bytes, no control characters).
  `sanitize_panel_file_chunk` caps `seq` below `MAX_PANEL_FILE_CHUNKS`
  (`1_024`), `data` at `MAX_PANEL_FILE_CHUNK_BYTES` (`262_144` bytes), and
  `total_size` at `MAX_PANEL_FILE_BYTES` (`20_971_520` bytes). For
  `PanelFileOutcome::Ok`, it checks an allowed MIME type (`image/png`,
  `image/jpeg`, `image/gif`, `image/webp`, `application/pdf`, `video/mp4`,
  `video/quicktime`, or `text/plain`) and checks on `seq == 0` that
  `PanelFileFetchTypes::ALL.detect(&chunk.data)` matches `media_type`
  from the leading bytes (requiring an ISO BMFF `ftyp` box with size `>= 12`
  and an explicit video major brand for MP4/QuickTime, rejecting audio-only
  `M4A `, `heic`, and `avif`, and UTF-8 without a NUL byte for text). The hub and home gate `video/mp4` and
  `video/quicktime` delivery behind `panel-file-fetch-video-v1` (converting
  unnegotiated video fetches into `PanelFileOutcome::Refused` with empty
  `media_type` so older hubs and away peers never receive video chunks), and
  `text/plain` behind `panel-file-fetch-text-v1` in the same way. The text check
  examines only the first chunk, so a receiver must accept wrong bytes in a
  later chunk and must show the text, never run it. Panel
  uploads keep `detect_allowed_panel_file_media_type` (the original five
  image/PDF types, with `application/octet-stream` fallback under
  `panel-file-upload-any-v1`). Non-`Ok` chunks (`Refused`, `Unavailable`,
  `RateLimited`, `TimedOut`, `Disabled`, and `Unspecified`) must set
  `last = true` with empty `data`, `total_size = 0`, and empty `media_type`.
  `sanitize_panel_file_chunk_ack` checks `node_id`, `panel_id`, non-zero
  `request_id`, and `seq < MAX_PANEL_FILE_CHUNKS`.

## Agent model catalogs

`NodePublish.agent_models` and `BoardSummary.agent_models` carry
`AgentModelCatalog` values. `sanitize_agent_model_catalogs` caps the catalogs
at `MAX_AGENT_MODEL_CATALOGS` (`64`), the models of one catalog at
`MAX_AGENT_MODELS` (`48`) and the levels of one model at
`MAX_AGENT_MODEL_EFFORTS` (`8`). It refuses a kind that is unknown or not a
coding agent, a duplicate kind for one node, a duplicate model ID and, in a
`NodePublish`, a `node_id` of another node. A model ID must have 1 to 96 ASCII
characters from `[A-Za-z0-9._:/-]`, must not start with `-` and must not hold
`--`. An effort must have 1 to 24 characters from `[a-z0-9_-]` and must not
start with `-`. Labels and descriptions go through `sanitize_label`. An empty
label becomes the model ID, and a default level that the model does not offer
becomes empty. The tags of a model and of a level are cut to
`MAX_AGENT_BADGE_CHARS` (`48`) characters, and the note and the level
description to `MAX_AGENT_NOTICE_CHARS` (`240`). A warning mark without a tag
is cleared. `effort_options` keeps one entry for each level in `efforts`, in
that order, and drops an entry for any other level; an empty level name becomes
the level ID. These fields are display text only.

`PanelSummary.agent_model` and `agent_effort` name the model and the level of
the last request of an agent panel. `sanitize_panel_summary` clears a model ID
that fails the model ID rule above, and clears the level when it fails the
effort rule or when the model ID is empty. These fields are display text only.

`PanelSummary.agent_model_wait` (field `40`) names a model change that waits, or
waited, for the agent. `sanitize_agent_model_wait` removes the field when the state
is unknown or the model ID fails the rule above, clears a level that fails the
effort rule, and keeps `detail` only for a failure, as one label line with a
limit. `SetAgentModelAction.wait` with an unknown value, or
`SET_AGENT_MODEL_WAIT_KEEP_CURRENT` with a model or an effort, is refused. The
field is display text only: it starts no change.

`PanelSummary.message_queue` (field `41`, `SYNC-250`) has the messages that wait on
the home. `sanitize_message_queue` removes control characters other than a line break
and a tab, removes an entry without an ID or with the ID of an earlier entry, and keeps
at most 16 entries and 16 KiB of text for each panel. An entry over the limit keeps its
start and gets `text_cut`. A home publishes at most 128 KiB of such text, so its panels
stay below the frame limit. The text is untrusted display text. A device can put it into
its own message field, where the person reads it before it goes out.
`PanelSummary.agent_turn` (field `42`, `SYNC-253`) is a display hint. An unknown value
becomes `0`. A wrong value changes only the view of the device: the home checks each
message against its own record of the turn.
`MessageQueueAction` (`BoardAction` field `16`) must have a valid panel ID, a known
operation and a message ID that is not zero.

## Agent brief

`PanelSummary.brief_goal` (field `29`), `PanelSummary.brief_now` (field `30`),
and `PanelSummary.brief_result` (field `31`) carry one-line agent brief strings.
`sanitize_panel_summary` runs `sanitize_brief_field` on each string: it removes
ANSI escape sequences and control characters, collapses ASCII and Unicode
whitespace to single spaces, trims ends, and caps each value at
`MAX_BRIEF_CHARS` (`140`) characters and `MAX_BRIEF_BYTES` (`160`) UTF-8 bytes
(cutting on a word boundary and adding `…` when truncated). Older peers ignore
fields `29` to `31` and decode missing fields as empty strings.

## Agent why and plan

`PanelSummary.agent_why` (field `39`) carries the asks of the person and the
newest lane plan of an agent panel. The values are untrusted text that the
person typed or that the agent wrote. `sanitize_panel_summary` runs
`sanitize_agent_why`:

- It makes each string one line with the same steps as a brief field. Each
  ask is capped at `MAX_AGENT_WHY_ASK_CHARS` (`280`) characters and `600`
  UTF-8 bytes. A lane title or step is capped at `120` characters. The `next`,
  `waits` and step note values are capped at `240` characters.
- It drops the lane when the slug is empty, longer than `48` bytes or has a
  character other than ASCII letters, digits, `-`, `_` and `.`. It also drops
  the lane when the state is unspecified or unknown. An unknown step mark
  becomes `AGENT_LANE_MARK_NONE`.
- It keeps at most `10` steps, clamps `ask_count` to `1` through `9`, and
  clears `first_ask` when it is the same as `newest_ask`.
- It keeps the text of one value at or below `MAX_AGENT_WHY_BYTES` (`4096`).
  It removes step notes first, then the last steps, then `first_ask`.
- It sanitizes `AgentWhy.question` (field `5`, `SYNC-238`): `id` must have 1 to
  64 ASCII `0-9a-z` characters, and `text` becomes one plain line up to `240`
  characters (`480` bytes). A bad `id` or empty `text` removes only `question`
  and keeps the rest. `question` counts in `agent_why_text_bytes` and stays
  when step notes and steps drop.
- It removes the value when it has no ask, no lane, and no question.

Older peers ignore field `39` and field `5`. A missing field means that the
home sends no why or no question for the panel. The value is display text only
and grants no input or action.

## Count of waiting questions

`ConversationBlock.waiting_questions` (field `7`) and
`OpenWaitingQuestions.count` are untrusted numbers.

- `sanitize_block` refuses a `waiting_questions` value on a block that is not
  a divider and a value above `MAX_QUESTION_TABS` (`64`). `0` means no count.
  The decoder gives `BlockBody::QuestionsWaiting` for a count and makes its
  words from the count, so the label of the peer is validated and then not
  used.
- `sanitize_client_input` refuses an `OpenWaitingQuestions` count of `0` or
  above `64`. `authorize_input_for_role` permits it only for
  `DeviceRole::Full`. The payload holds no key bytes.
- A peer that does not know field `7` shows the divider. A peer that does not
  know field `13` decodes an input without a payload, and validation refuses
  it.

The count grants nothing. The home checks the live terminal before it writes
the one fixed key (see the publisher boundary).

## Number of a tool run

`ConversationBlock.run` (field `8`) is an untrusted number. `sanitize_block` keeps each
value on each kind of block, because the number cannot change the text of the block. `0`
means no number. The receiver compares the number with the blocks that it has, and a
number that does not fit has no effect (see the subscriber boundary). A peer that does
not know field `8` shows each block as a tool run of its own.

## Prompt detail

`PanelSummary.prompt_detail` (field `32`), `PanelSummary.prompt_tool` (field
`33`), and `PanelSummary.prompt_harmless` (field `34`) describe what an agent
waits for when `active_prompt_id` is non-empty. The command text and question
text are untrusted agent output and can hold secrets. `sanitize_panel_summary`
clears all three fields when `active_prompt_id` is empty. When an active prompt
is present, it runs `sanitize_prompt_detail` on `prompt_detail` (removes ANSI
escape sequences and control characters, keeps at most `MAX_PROMPT_DETAIL_LINES`
(`12`) lines, and caps the result at `MAX_PROMPT_DETAIL_CHARS` (`512`) characters
and `MAX_PROMPT_DETAIL_BYTES` (`512`) UTF-8 bytes) and `sanitize_prompt_tool` on
`prompt_tool` (one line without ANSI sequences or control characters, capped at
`MAX_PROMPT_TOOL_CHARS` (`40`) characters). `sanitize_prompt_line` flattens one
line of prompt text and `sanitize_prompt_option_label` caps a question option
label at `MAX_PROMPT_OPTION_LABEL_CHARS` (`60`) characters with `…`. `prompt_harmless` is a home-side
classification for away display only. The home sets it to `true` only when one
pending call exists and it is a read-only tool or a single allow-listed read,
test, or build command without chaining, redirection, environment-variable
prefixes, quoting, backslash escapes, expansion, comments, or globs (`'`, `"`,
`\`, `$`, `*`, `?`, `[`, `{`, `~`, `#`, `!`, `(`, `)`). A flag is accepted only
when it is in the fixed list of its command; each other flag makes the command
not harmless. No command accepts a token that starts with `@`, and `npm`,
`pnpm`, `yarn`, and `make` accept no extra arguments. For `cargo`, `go`,
`dotnet`, and `pytest`, each positional and flag value uses `[A-Za-z0-9._/-]`
with no leading `/` or `..` segment (`,` only in `--features`). A build or test
tool still reads its own configuration files and code from the repository, such
as `.rsp`, `conftest.py`, `pytest.ini`, or `Cargo.toml`. The `prompt_harmless`
flag does not cover repository contents. An unknown flag only costs the quick
button: the person answers on the answer page. Peers never trust `prompt_harmless` from the wire for
authorization or execution. Older peers ignore fields `32` to `34`, and an older
peer or separate hub that enforces the previous 4-line cap truncates a question
with more than 3 options to 4 lines.

## Pending restart of a home

`NodePublish.pending_restart` and `NodeSummary.pending_restart` carry the
deadline and the reason of a planned restart. `sanitize_pending_restart` drops
a value with a zero deadline and passes the reason through `sanitize_label`
with `MAX_RESTART_REASON_CHARS` (`200`), so it is one line without control
characters. The hub sanitizes the value again before it stores it. These
fields are display text only: an away device never acts on them, and a wrong
deadline only changes the text that it shows.

## Home health of a node (`SYNC-208`)

`HomeHealth` and `NodeHealth` carry host resource numbers only across additive
fields `Ping.node_health` (`3`), `Pong.node_health` (`3`),
`NodeSummary.health` (`7`), and `NodePublish.health` (`8`). They carry no
path, host name, process name, command line or secret. They add no
`SyncEnvelope` tag and no capability token.

`sanitize_home_health` drops an all-zero snapshot when `memory_total_bytes`,
`disk_total_bytes`, `cpu_cores`, and `uptime_secs` are all `0`. It clamps
`cpu_percent` to `0..=100`, `cpu_cores` to `0..=MAX_HOME_CPU_CORES` (`4_096`),
and `load_avg_1m_x100` to `0..=MAX_HOME_LOAD_AVG_X100` (`1_000_000`). It clamps
`memory_used_bytes` to `memory_total_bytes`, `disk_avail_bytes` to
`disk_total_bytes`, and `sampled_at_ms` with `clamp_machine_timestamp_ms`.

`sanitize_board_summary` clears `NodeSummary.health` and sets
`NodeSummary.run_id` (field `9`, matching `NodePublish.run_id` field `10`,
`SYNC-96`) to `0` whenever `node.online` is `false`. `sanitize_pong_node_health` drops invalid `node_id` values and empty
snapshots and still accepts the `Pong`. It deduplicates entries by `node_id`
and keeps at most `MAX_SYNC_NODES` (`32`) entries. Older peers ignore the
additive fields, and the numbers and `run_id` give no authority.

## Allowed desktops of a node (`SYNC-243`)

`DesktopTarget` carries the local ID of a target, its reach, a last contact
and the ID of the panel with a live session. It has no field for a host, a
user, a port or a key. `sanitize_desktop_targets` refuses a message with an
invalid target ID, an invalid panel ID, two equal target IDs or more than
`MAX_DESKTOP_TARGETS` (`64`) entries. An unknown reach becomes unspecified. The
home sends at most that number, so a large folder cannot stop its catalog.
`OpenDesktopAction` needs a target ID of 1 to 48 lowercase characters and an
exact `desktop-direct-<uuid>` panel ID. A message with other values is refused.
The list gives no authority: the home compares the request with its own files.

## Panel file transfer

The capability `panel-file-transfer-v1` adds an upload chunk, its reply and a panel folder preview request. Each message identifies one node, panel and request. The decoder bounds each chunk at 256 KiB. The home verifies the total length, the sequence and the media signature. A successful final upload reply carries the saved path. Error replies carry an outcome and an empty path.

The capability `panel-file-upload-any-v1` is additive in protocol version 2 (no protocol version bump) and adds optional `PanelFileChunk.file_name` (field `11`, at most `255` UTF-8 bytes, no control characters). On the upload path with `panel-file-upload-any-v1`, `MAX_PANEL_UPLOAD_BYTES` is `2 GiB` (`MAX_PANEL_UPLOAD_CHUNKS` = `8192`), and the media type is the detected image or PDF signature when it matches, or `application/octet-stream` otherwise. The original file name, length, bytes, and extension from a peer are untrusted. The fetch and preview path is unchanged: it keeps `MAX_PANEL_FILE_BYTES` (`20 MiB`), `MAX_PANEL_FILE_CHUNKS` (`1024`), and the image and PDF allowlist.

The capability `panel-file-upload-window-v1` defines `PANEL_FILE_UPLOAD_WINDOW` (`8`) over existing fields `43` and `44` with no new wire fields. Peers without the capability keep `1`-in-flight stop-and-wait pacing.

The capability `panel-file-discard-v1` adds `PanelFileDiscard` (field `46`) and `PanelFileDiscardReply` (field `47`). `sanitize_discard` checks `node_id`, `panel_id`, non-zero `request_id`, and requires exactly one target: either a valid bounded `saved_path` (at most `MAX_PANEL_FILE_PATH_BYTES` with no control characters) with `upload_request_id == 0`, or an empty `saved_path` with a non-zero `upload_request_id`. `sanitize_discard_reply` checks `node_id`, `panel_id`, non-zero `request_id`, and a known non-`Unspecified` `PanelFileDiscardOutcome`. An older peer that does not know field `46` skips the unknown tag, decodes an empty `SyncEnvelope`, and refuses the frame with `WireCodecError::EmptyEnvelope`.

## Device self-revoke

`CAPABILITY_DEVICE_SELF_REVOKE_V1` (`"device-self-revoke-v1"`) declares support for `DeviceSelfRevoke` (field `70`) and `DeviceSelfRevokeResult` (field `71`). `DeviceSelfRevoke` carries no `device_id`, so a peer cannot name another device on the wire. `DeviceSelfRevokeResult` carries one `bool revoked` field. An older peer that does not know field `70` skips the unknown tag, decodes an empty `SyncEnvelope`, and refuses the frame with `WireCodecError::EmptyEnvelope`.

## Paired away devices

`CAPABILITY_PAIRED_DEVICES_V1` (`"paired-devices-v1"`) declares support for
`PairedDevicesRequest` (field `127`) and `PairedDevicesReply` (field `128`).
Treat the device IDs, the names, the times and the outcome as untrusted.
`sanitize_paired_devices_request` needs a request ID above zero. It accepts a
pairing time only together with a valid `remove_device_id`.
`sanitize_paired_devices_reply` accepts at most `MAX_PAIRED_DEVICES` (`128`)
devices with different valid IDs, cleans each name with `sanitize_label`, and
maps an unknown role or outcome to `Unspecified`. `BUSY`, `FAILED` and an unknown
outcome have no devices. A valid envelope gives no access by itself: the hub
checks the role. An older peer decodes an empty `SyncEnvelope` and refuses the
frame with `WireCodecError::EmptyEnvelope`.

## Network share

`CAPABILITY_NETWORK_SHARE_V1` (`"network-share-v1"`) declares support for `NetworkShareOffer` (field `80`), `NetworkStreamOpen` (field `81`), `NetworkStreamResult` (field `82`), `NetworkStreamData` (field `83`), `NetworkStreamWindow` (field `84`), and `NetworkStreamClose` (field `85`). Every frame, CIDR string, host string, and payload byte is untrusted input.

- Direction: `NetworkStreamResult` goes from the device to the hub only; `NetworkStreamOpen` goes from the hub to the device only; `NetworkStreamData`, `NetworkStreamWindow`, and `NetworkStreamClose` go both ways. `NetworkShareOffer` goes from the device to the hub, except that the hub sends `NetworkShareOffer { active: false }` with an empty label and no ranges to the sharing device (after `NetworkStreamClose` for its streams) when the hub ends the share for a reason the device did not cause (home stop, replacement by another device, hub stop, or control overflow if the session still lives). This is the only hub-to-device `NetworkShareOffer`; the hub does not send it when the device itself sent `active = false`, when its session closed, or when the device was revoked.
- `sanitize_network_share_offer` cleans `label` with `sanitize_label` (`MAX_LABEL_CHARS`), caps `cidrs` at `MAX_NETWORK_SHARE_CIDRS` (`8`), and when `active` is `true` requires 1 to 8 private ranges parsed by `parse_private_cidr` (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16` with prefix `/16`..=`/32`, or `fc00::/7` with prefix `/48`..=`/128`; `100.64.0.0/10`, loopback, link-local IPv6, multicast, and public ranges are refused). When `active` is `false`, `cidrs` is cleared.
- `sanitize_network_stream_open` requires `stream_id > 0`, `port` in `1..=65535`, and a valid IP literal or ASCII DNS hostname of `1..=253` bytes (`validate_network_stream_host`).
- `sanitize_network_stream_result` requires `stream_id > 0` and maps unknown `NetworkStreamOutcome` numbers to `Unspecified`.
- `sanitize_network_stream_data` requires `stream_id > 0` and `1..=32_768` bytes (`MAX_NETWORK_STREAM_DATA_BYTES`).
- `sanitize_network_stream_window` requires `stream_id > 0` and `credit_bytes` in `1..=262_144` (`NETWORK_STREAM_INITIAL_WINDOW_BYTES`).
- `sanitize_network_stream_close` requires `stream_id > 0`.

## What the guarantees do not cover

- **Transport encryption and socket upgrade checks live in the transport crate.**
  This crate runs only in memory. TLS, tunnel setup, and HTTP upgrade
  authentication belong to the network transport layer.
- **An authenticated node can publish arbitrary bounded content for its panels.**
  A peer with valid credentials can send synthetic terminal text, titles, agent
  brief fields, agent why fields, prompt detail fields, `owner_panel_id` values,
  `owner_updated_at_ms` timestamps, or attention states within the wire bounds.
  `owner_panel_id` is a display and navigation hint only and grants no remote
  authority. Brief fields and prompt detail fields are display text only and
  carry no secret redaction. `prompt_harmless` is a display hint only and is
  never trusted from the wire for authorization or execution.
- **An authenticated node controls its published H.264 video stream bytes.**
  Protocol validation checks only the Annex B start code, byte cap, and
  `stream_id > 0` on H.264 frames and does not parse H.264 NAL units. A
  subscriber's H.264 decoder must treat every relayed byte as untrusted input.
- **Same-user local processes share OS privileges.** This library cannot isolate
  memory from another process of the same operating-system user.

## Conversation stream (`conversation-v1`)

`crates/horizon-sync-protocol/src/conversation/` defines wire validation and
conversions for `ConversationSubscribe` (field `90`), `ConversationUnsubscribe`
(field `91`), `ConversationResync` (field `92`), `ConversationFull` (field `93`),
`ConversationDelta` (field `94`), and `ConversationFallback` (field `95`) under
protocol version `2` capability `conversation-v1`.

- **Shared bounds from one source.** Every structural document limit comes
  directly from `horizon_conversation::DocumentLimits`, link validation calls
  `horizon_conversation::is_allowed_link_target`, and `agent_sent_files` syntax
  validation calls `horizon_conversation::is_valid_embed_path_syntax` (which
  uses `is_forbidden_asset_char` and `is_network_or_url_ref`) with no copied
  literals.
- **Pending previews (`SYNC-166`).** The model checks up to 32 ordered
  nonblank lines of at most 1,024 UTF-8 bytes each. It refuses controls,
  invisible direction marks and Unicode line and paragraph separators.
  Use the same validator on encode and decode. The final full chunk and
  each delta include these bytes in their budgets. A preview grants no
  input, file access or permission. Older relays may omit all previews.
- **Prompt suggestion (`SYNC-171`).** `ConversationFull.prompt_suggestion`
  (field `16`, final chunk only) and `ConversationDelta.prompt_suggestion`
  (field `15`, complete replacement where empty clears) share
  `validate_prompt_suggestion` on encode and decode. It enforces
  `MAX_PROMPT_SUGGESTION_BYTES` (`1,024` bytes) and refuses non-empty values on
  non-final full chunks, whitespace-only non-empty strings, C0/DEL/C1 control
  characters, and deceptive display characters (`is_deceptive_display_char`).
  The final full chunk and each delta include these bytes in their
  `MAX_CONVERSATION_MESSAGE_BYTES` budgets. The text is untrusted display data
  and grants no input, file access, or authority. Older peers ignore fields
  `16` and `15`, and absent fields decode to empty (`None`).
- **Per-frame size and chunking caps.** `ConversationFull` and
  `ConversationDelta` are bounded at `MAX_CONVERSATION_MESSAGE_BYTES`
  (`524_288` bytes) inside `MAX_FRAME_BYTES` (`1 MiB`), and chunked full
  documents are capped at `MAX_CONVERSATION_FULL_CHUNKS` (`16`) and
  `MAX_CONVERSATION_FULL_BYTES` (`8_388_608` bytes). `ConversationFull` carries
  `agent_sent_files` (field `11`) only on the final chunk, and
  `ConversationDelta` carries an optional `ConversationAgentSentFiles`
  submessage (field `10`) only when the list changed from `base_revision` (an
  empty `files` list inside a present submessage clears the list; an absent
  field leaves the receiver's list unchanged). `ConversationFullReassembler`
  enforces strict chunk ordering, header equality, cumulative byte/block/embed
  limits, and cross-chunk block-ID uniqueness before growing buffered state,
  refusing out-of-order, duplicate, or over-limit chunks without allocating.
- **Strict receive validation.** Receive validation checks header, revision,
  chunk-index, and collection-count limits before computing encoded lengths or
  allocating deduplication sets. It rejects invalid identifiers,
  `revision == 0`, `base_revision == 0`, `revision <= base_revision`, invalid
  chunk indices, `status`, `queued_previews`, `prompt_suggestion`, or `agent_sent_files` on non-final chunks,
  `agent_sent_files` entries above `DocumentLimits::MAX_EMBEDS_PER_DOCUMENT`
  (`512`) count or `DocumentLimits::MAX_ASSET_REF_BYTES` (`512`) bytes or
  failing `is_valid_embed_path_syntax` (empty, control, bidi, line-separator,
  or invisible characters, URL schemes, or UNC paths), duplicate block or
  removed IDs, unused fields on block or node variants, out-of-range heading
  levels, out-of-bounds or mid-UTF-8 code token ranges, disallowed link
  targets, excess embeds, excess nesting depth, and unspecified enum values
  with typed `ProtocolValidationError` values. Unknown inline style bits are
  truncated to known `InlineStyle` flags.
- **Permission prompt notice.** The full and delta encoders refuse a document
  with an active `permission_prompt`. The untrusted Boolean field
  `ConversationFallback.approval_open` (field `6`) carries no prompt text,
  option or answer. `sanitize_conversation_fallback` accepts `true` only
  with reason `Unavailable`. An older peer ignores the field. A missing
  field means `false`. Validation cannot establish that a prompt is open.

- **Start page notice (`SYNC-246`).** The untrusted Boolean field
  `ConversationFallback.start_page` (field `7`) carries no terminal text.
  `sanitize_conversation_fallback` accepts `true` only with reason
  `NoConversationForm`. An older peer ignores the field. A missing field
  means `false`.

- **Divider mark (`SYNC-163`).** The home controls `ConversationBlock.divider`
  (field `6`) and the label. For full documents, delta upserts and history
  pages, `sanitize_block` accepts a true flag only on an agent block with
  one paragraph, one italic inline, no link and no other payload. The usual
  style mask applies. `divider_label` rejects an empty or whitespace-only
  label, a control character, a line or paragraph separator, or more than
  `DocumentLimits::MAX_STATUS_BYTES` UTF-8 bytes. The larger inline limit
  alone would let a delta put an invalid divider in the document.
  Both model conversions check the marked block and keep its ID and text.
  A missing or false flag leaves the paragraph as agent text. No label
  or style proves that a terminal clear occurred.

## Conversation pictures (`conversation-pictures-v1`)

`crates/horizon-sync-protocol/src/conversation/pictures.rs` defines wire
validation and limits for `ConversationPictureRequest` (field `96`),
`ConversationPictureChunk` (field `97`), and `ConversationPictureCancel`
(field `98`) under protocol version `2` capability `conversation-pictures-v1`
(which requires `conversation-v1` and `conversation-epoch-v1`).

- **Identity only, never a path.** `ConversationPictureRequest` carries only
  `(node_id, panel_id, request_id, subscriber_id, stream_epoch, revision,
  block_id, embed_index, max_side)`. No file path field exists on the wire.
  `embed_index` is bounded to `< DocumentLimits::MAX_EMBEDS_PER_BLOCK` (`16`).
- **Bounded payload and chunking.** Each `ConversationPictureChunk` carries at
  most `CONVERSATION_PICTURE_CHUNK_BYTES` (`262_144` bytes) of `data`, at most
  `CONVERSATION_PICTURE_MAX_CHUNKS` (`6`) chunks, and `total_bytes` at most
  `CONVERSATION_PICTURE_MAX_BYTES` (`1_572_864` bytes). `original_width` and
  `original_height` are bounded to `1..=16_384` (and `width * height <= 64M`).
  `encoded_width` and `encoded_height` are bounded to
  `1..=CONVERSATION_PICTURE_MAX_SIDE` (`1_600`). `format` must be `Png` or
  `Jpeg` on `Ok` chunks and `Unspecified` on error chunks.
- **Typed outcomes.** `ConversationPictureOutcome` carries `Ok`, `NotFound`,
  `TooLarge`, `NotAPicture`, `NotAllowed`, or `Busy`. `Unspecified` is rejected.
  Error chunks must have `last = true`, empty `data`, `seq = 0`, and zeroed
  size and format fields.
- **Time limits.** The four time limits of a picture are constants of this crate.
  An assertion at compile time keeps the two limits of the hub longer than those of
  the away device (`SYNC-201`).
- **Not guaranteed.** Protocol validation does not verify that encoded bytes
  decode cleanly; the receiver validates and decodes bytes on a worker thread.

## Conversation sent files (`conversation-files-v1`)

`crates/horizon-sync-protocol/src/conversation/files.rs` defines wire
validation, limits, and error constructors for `ConversationFileRequest` (field
`107`), `ConversationFileChunk` (field `108`), `ConversationFileChunkAck` (field
`109`), and `ConversationFileCancel` (field `110`) under protocol version `2`
capability `conversation-files-v1` (which requires `conversation-v1` and
`conversation-epoch-v1`). See `sync-publisher.md`, `sync-hub.md`, and
`sync-subscriber.md` for the home, hub relay, and away client boundaries.

- **Untrusted input.** Every field of all four messages and every payload byte
  is untrusted.
- **Identity only, never a path.** `ConversationFileRequest` carries only
  `(node_id, panel_id, request_id, subscriber_id, stream_epoch, revision,
  block_id, embed_index, max_bytes)`. No file path or file name field exists on
  the wire. `embed_index` is bounded to `< DocumentLimits::MAX_EMBEDS_PER_BLOCK`
  (`16`), and `max_bytes == 0` is rejected.
- **Bounded payload, chunking, and size reporting.** Each
  `ConversationFileChunk` with outcome `Ok` carries `seq < MAX_CONVERSATION_FILE_CHUNKS`
  (`1_024`), non-empty `data` of at most `MAX_CONVERSATION_FILE_CHUNK_BYTES`
  (`262_144` bytes), and `total_size` in `1..=MAX_CONVERSATION_FILE_BYTES`
  (`268_435_456` bytes, 256 MiB) with `data.len() <= total_size`.
  One more `Ok` shape is valid, for an empty file: `total_size == 0` with
  `seq == 0`, `last == true`, and empty `data`. Each other `Ok` chunk with
  `total_size == 0` is rejected.
  `CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES` (`26_214_400` bytes, 25 MiB) is
  defined here as the single limit constant for later away-side automatic save.
- **Strict outcomes and error shape.** `ConversationFileOutcome` carries `Ok`,
  `NotAllowed`, `NotFound`, `NotASentFile`, `Refused`, `TooLarge`,
  `Unavailable`, `RateLimited`, or `TimedOut`. `Unspecified` and unknown enum
  numbers are rejected as protocol errors. Any non-`Ok` chunk must have
  `seq == 0`, `last == true`, and empty `data`. Only `TooLarge` may carry a
  non-zero `total_size`; senders clamp sizes above `MAX_CONVERSATION_FILE_BYTES`
  to `MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES`
  (`MAX_CONVERSATION_FILE_BYTES + 1`), and any larger value is rejected.
- **Ack and cancel bounds.** `ConversationFileChunkAck` requires valid IDs,
  non-zero `request_id`, and `seq < MAX_CONVERSATION_FILE_CHUNKS`.
  `ConversationFileCancel` requires valid IDs and non-zero `request_id`.
- **Not guaranteed.** Protocol validation does not inspect file contents, media
  types, or per-transfer sequence continuity across frames; the home, hub, and
  away engines enforce transfer state and policy.

## Repository clone (`repo-clone-v1`)

`crates/horizon-sync-protocol/src/repo_clone.rs` defines wire validation and
bounds for `RepoSearchRequest` (field `100`), `RepoSearchReply` (field `101`),
`RepoCloneProbeRequest` (field `102`), `RepoCloneProbeReply` (field `103`),
`RepoCloneStart` (field `104`), `RepoCloneEvent` (field `105`), and
`RepoCloneCancel` (field `106`) under protocol version `2` capability
`repo-clone-v1`.

- **Bounded inputs and outputs.** Validation requires `validate_sync_id` for
  `node_id` (and non-empty `workspace_id` on `Done`), non-zero `request_id`,
  queries up to `MAX_REPO_SEARCH_QUERY_BYTES` (`256`) with no control
  characters, up to `MAX_REPO_SEARCH_RESULTS` (`50`) rows with validated
  `owner/repo` (`100`/`100` bytes) and `200`-character sanitized descriptions,
  raw `source` up to `MAX_REPO_SOURCE_INPUT_BYTES` (`512`) with no control
  characters, canonical `host` up to `MAX_REPO_HOST_LEN` (`253`), absolute
  paths up to `MAX_PATH_BYTES` (`1_024`), sanitized non-empty `workspace_name`
  up to `MAX_LABEL_CHARS` (`128`), `percent <= 100`, and untrusted display
  `error_detail` up to `MAX_REPO_CLONE_ERROR_DETAIL_CHARS` (`200`) characters
  only when `state` is `Failed` and `error` is `Other`.
- **Strict enums and old-peer safety.** Receive validation refuses `Unspecified`
  and unknown status, outcome, state, error, and refusal values and forbids
  fields that do not match the active variant. An older peer that does not know
  fields `100` to `106` decodes `WireCodecError::EmptyEnvelope`. See
  `docs/review/trust-boundaries/sync-repo-clone.md`.

## Pull requests and GitHub items (`pull-requests-v1`, `pull-request-pictures-v1`, `github-references-v1`)

`crates/horizon-sync-protocol/src/pull_requests.rs` bounds
`PullRequestListRequest` (field `119`), `PullRequestListReply` (field `120`),
`PullRequestPictureRequest` (field `121`) and `PullRequestPictureReply` (field
`122`). `github_references.rs` beside it bounds `GithubReferenceRequest` (field
`123`) and `GithubReferenceReply` (field `124`). Titles and branch names are untrusted text from GitHub. An older peer
decodes `WireCodecError::EmptyEnvelope`. Read
`docs/review/trust-boundaries/sync-pull-requests.md` for the guarantees and
the limits.

## End of a conversation (`SYNC-244`)

`ConversationSubscribe.tail` (field `6`) is a `ConversationTail` message with
`max_bytes` (field `1`) and `first_line` (field `2`). It is additive and has no
capability. Each value of the two numbers is valid, and the home bounds the
result by its own document. An older hub removes the field and an older home
ignores it, and the device then gets the complete live document.

## Conversation resume (`conversation-resume-v1`)

Protocol version `2` adds capability `conversation-resume-v1` with no new
message or field. The capability promises an answer for each
`ConversationSubscribe` with a cursor. The cursor is untrusted input for the hub
and the home. Validation of `ConversationDelta` does not change: the revision must
be above `base_revision`, and `base_revision` must be above zero. A delta with no
blocks is valid. The [publisher boundary](sync-publisher.md) gives the limits of
the held state.

## Conversation older history (`conversation-history-v1`)

Protocol version `2` adds capability `conversation-history-v1` (requiring
`conversation-v1` and `conversation-epoch-v1`), optional proto3 history extent
fields on `ConversationFull` and `ConversationDelta` (`has_more_above`,
`unloaded_older_rows`, `loaded_history_rows`), and two `SyncEnvelope` messages:
`ConversationHistoryRequest` (field `111`) and `ConversationHistoryPage` (field
`112`).

- **Untrusted input.** Every inbound `ConversationHistoryRequest` and
  `ConversationHistoryPage` from a remote peer.
- **Guarantees.** `sanitize_conversation_history_request` and
  `sanitize_conversation_history_page` reject invalid identifiers, zero
  `request_id`, zero `stream_epoch` on requests or `Ok` pages, invalid chunk
  bounds (`1..=MAX_CONVERSATION_FULL_CHUNKS`), oversized payloads
  (`MAX_CONVERSATION_MESSAGE_BYTES`), non-ascending block IDs, blocks at or
  above `before_line`, non-empty blocks on non-`Ok` outcomes, and limit
  violations under `DocumentLimits`. Row counts clamp to
  `CONVERSATION_HISTORY_MAX_ROWS`. `ConversationHistoryPageReassembler` enforces
  the same whole-document limits as `ConversationFullReassembler` across all
  chunks of one page (chunk bounds and order, header equality, cumulative
  encoded bytes, `DocumentLimits::MAX_BLOCKS`,
  `DocumentLimits::MAX_EMBEDS_PER_DOCUMENT`, and cross-chunk ascending block
  IDs) and clears partial state on any error. Older peers that do not know the
  new optional extent fields ignore them on `ConversationFull` and
  `ConversationDelta` under proto3 rules.
- **Limits.** History row counts are estimates reported by the home workstation.

## Browser handoff (`SYNC-160`)

Treat `BrowserPanelMeta.handoff` and `BrowserAction.hand_back` as untrusted.
Discard a zero token in metadata and a request on a browser host reference.
Reject a return action with a zero token. Apply the browser action lifetime and
the **Full access** check. The token grants no rights. Only the home can
compare it with the current request.

## Settings of a home

Fields 113 and 114 carry `HomeSettingsRequest` and `HomeSettingsReply`.
Treat the node ID, operation, revision, sealed bytes, options and reply as
untrusted. Check the request ID, the operation shape, and the size of each
field. Only an inspection has revision zero. A success needs the complete
snapshot with a 32-byte public key and at most 64 distinct names.
A failure has a fixed outcome and no snapshot. The home also checks reserved
names, the revision and the clear text. A valid envelope gives no access by
itself.
