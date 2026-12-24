# Away-device push alerts, snooze and durable handling

## Context

Paired away devices may want optional alerts when an agent panel enters
`NeedsYou` with a `prompt_id` while the owner is away. Alerts must avoid noise
during active work, support snoozing across times and scopes, and never drop an
open prompt silently.

This record covers the scheduling engine, sealed relay transport, `0600`
persistence, `push-target-v1` hub routing, background home runtime
(`crates/horizon-core/src/push_alerts/runtime.rs`), and `SyncHomeService` /
`HorizonApp` wiring.

## Decision

- **Single trigger:** only entering `NeedsYou` with a non-empty `prompt_id`
  creates an unhandled item. Finished turns, started turns, ordinary output,
  and errors do not enqueue alerts.
- **Balance constants (Unix seconds):**
  - `ALERT_DELAY_SECS = 20`: wait 20 seconds after eligibility before sending;
    answering or resolving within that window cancels the alert.
  - `LOCAL_PRESENCE_SECS = 120`: hold alerts while the device that owns the
    push target is present, or while the home recorded local keyboard or pointer
    input within the last 2 minutes. Held prompts stay in the unhandled queue.
  - `PRESENCE_SETTLE_SECS = 10`: when that presence ends, a held prompt becomes
    eligible at the later of 20 seconds after it opened and 10 seconds after
    the presence ended. The usual reconnect of a device takes less than 10
    seconds, so a short drop gives no alert. The prompt already waited, so it
    does not wait the full 20 seconds again.
  - `SOUND_WINDOW_SECS = 300`: send sound on the first alert in a 5-minute
    window; subsequent alerts inside that window set `sound = false`.
  - `ALERTS_PER_HOUR = 12` (window `3600 s`): alert pushes above 12/hour are
    deferred (never dropped) and bundled into one summary digest alert (with
    fixed home-wide collapse key `digest:home` and `panel_unhandled_count`
    reporting only the named panel's notified count) once the window opens.
  - `REMOVES_PER_HOUR = 60` (window `3600 s`): silent clear/badge updates
    (`remove = true`) use a separate sliding window so resolving prompts after
    an alert burst can still request banner removal and badge updates.
    Clearing a prompt on a panel targets `panel:<id>` (`panel_collapse_id =
    Some(...)`) only when it was the last individually notified prompt on that
    panel; if another unhandled prompt on the same panel still has
    `notified_single = true`, the scheduler emits a silent badge-only update
    (`remove = true`, `panel_collapse_id = None`, updated `badge` and
    `panel_unhandled_count`) so the remaining prompt's banner stays visible.
    Resolving the last prompt that was folded into a digest emits a clear
    targeting `digest:home` (and also clears `panel:<id>` when that prompt was
    the last individually notified prompt on its panel). Any new alert or
    digest drops a stale queued clear for that same collapse key.
- **Presence belongs to the owner of the push target:** an alert goes to one
  device, so only a person at that device makes the alert unnecessary. Another
  connected away device does not hold it.
  - The hub gives the home the device ID of the authenticated session with each
    `push-target-v1` call (`PushTargetCall::device_id`). The home stores the ID
    of the session that registered the target as
    `PushTarget::owner_device_id`. `PushTargetRegister` has no field for it, so
    a client cannot name another device.
  - A session with `push-target-v1` as its only capability refreshes push state
    and does not show a person. `HubHandle::away_device_present` does not count
    it. A session without capabilities counts, because an earlier client can
    send none. The number of online devices on the desktop counts each session,
    as before.
  - A registration that changes only the owner or the quiet hours keeps the
    pending deliveries. A different relay, relay device, sealing key or home ID
    drops them.
  - `owner_device_id` is optional in `push-alerts.json`. A target that an
    earlier version stored has no owner, and each away device that is present
    holds its alerts, as before. The next `PushTargetRegister` sets the owner.
    An earlier version ignores the field, uses its own rule, and removes the
    field at its next save.
  - Limits: a person who reads the question on another away device also gets the
    alert. After a restart of the home, a held prompt becomes eligible 10
    seconds after the start, so a device that connects later than that can get
    one alert.
- **Snooze across times and scopes:** `SnoozeScope::{Prompt, Panel, Home}`
  accepts any future timestamp (bounded by `MAX_SNOOZE_SECS = 30 days`), with
  preset durations for 15 min, 30 min, 1 h, and 4 h (plus caller-supplied local
  target times such as tomorrow 09:00 or custom). Snoozing pauses alerts while
  keeping items in the unhandled queue and badge count. When a snooze expires
  and no other covering snooze (panel or home) remains active on the prompt,
  `alert_generation` increments and a fresh alert becomes due immediately (no
  second 20-second settle delay, because the prompt was already open when
  snoozed). While a covering outer snooze is still active, an expiring narrower
  snooze does not bump `alert_generation` or mark the prompt eligible. `wake`
  clears a snooze and likewise makes matching unsnoozed prompts due immediately
  (incrementing `alert_generation` only when the current generation was already
  notified), still honoring quiet hours.
- **Quiet hours:** optional per-home `QuietHours` (`enabled`, `start_minute`,
  `end_minute` in `0..1440`, distinct start/end, and IANA timezone evaluated
  via `jiff`; when disabled, both `horizon-sync-protocol` and `horizon-core`
  allow an empty timezone or validate non-empty timezone syntax consistently).
  Prompts arriving during quiet hours stay in the durable unhandled queue and
  defer until quiet hours end. When quiet hours end, all unsnoozed prompts that
  waited release immediately, bundling into one digest if more than one waited.
  If a snooze extends past the end of quiet hours, the later snooze timestamp
  wins.
- **Wire contract (`push-target-v1`):** `horizon-sync-protocol` adds additive
  `SyncEnvelope` fields `115`–`118`: `PushTargetRegister` (https relay URL
  rejecting query, fragment, and userinfo; base64url `relay_device_id` allowing
  leading `-`; 32-byte sealing key; home ID; optional `QuietHours`),
  `PushTargetClear`, `PushAlertCommand` (`Snooze`, `Wake`, `MarkHandled` with
  client request ID), and `PushAlertState` (bounded snapshot of unhandled
  entries, active snoozes, handled-but-open prompt IDs, quiet hours,
  target-configured flag, paired canonical base64url `home_key_id` (22 chars,
  16 bytes) and `home_signing_public_key` (43 chars, 32 bytes), and bounded
  `acked_request_ids`). `push_alerts::relay` seals alert payloads using
  ephemeral X25519 key agreement (`ring`), HKDF-SHA256 (`salt =
  "horizon-push-seal/v1"`, `info = ephemeral_pub || recipient_sealing_key`),
  and ChaCha20-Poly1305 with a random 12-byte nonce and `aad = ephemeral_pub`,
  encoding `enc = b64u(ephemeral_pub)` and `ct = b64u(nonce || ciphertext ||
  tag)`. Requests are signed with Ed25519 (`Horizon-Push-Auth` over
  `horizon-push/v1`), enforce `https://` URLs with no userinfo/query/fragment
  (loopback only in unit tests), disable HTTP redirects (`max_redirects(0)` so
  `307`/`308` cannot downgrade HTTPS or leak `Horizon-Push-Auth`), and map
  `2xx` to delivered, `409`/`429`/`5xx`/transport failures to retry, `410` to
  token-gone, and `3xx`/`4xx` refusals to rejected. `push_alerts::store`
  persists the signing seed, registered target, snapshot, pending deliveries
  (capped at `256`), handled-while-open prompt IDs, and idempotent command IDs
  (capped at `256`) atomically by creating a unique sibling temp file with
  `create_new(true)` and mode `0600` on Unix (plus defense-in-depth
  `set_permissions(0o600)` and cleanup on write/rename error).
  `horizon-hub::push_target` negotiates `push-target-v1` only when the embedded
  home supplies a bounded channel, routes `PushTargetRegister`,
  `PushTargetClear`, and `PushAlertCommand` from authenticated `Full` and
  `ViewAndApprove` away devices (refusing node publishers and node-grant
  holders) through a bounded per-session FIFO queue (`MAX_PENDING_PUSH_CALLS =
  16`, falling back to `request_resend_last` only when the queue itself is full
  or the channel is closed), requests an initial snapshot on connect, and
  stamps every call completion and `set_broadcast` update with a monotonic
  sequence number so `take_outbound` never delivers a stale broadcast or
  snapshot after a newer reply.
- **Home runtime worker and UI wiring:** `push_alerts::runtime::PushAlertRuntime`
  runs on a dedicated `horizon-push-alerts` background thread
  (`SpawnClass::NotWindow` in `background_work_guard`) started by
  `SyncHomeService` whenever home mode starts, wiring a bounded `64`-slot
  `HubConfig::push_target` channel so `horizon-hub` automatically negotiates
  `push-target-v1` on every home. On startup, the runtime loads
  `<horizon_root>/push-alerts.json` or atomically generates and persists a fresh
  `0600` state (durable 16-byte `home_key_id` and 32-byte Ed25519 signing seed)
  before any away session connects so the first `PushAlertState` snapshot
  already advertises a stable signing identity. Outbound push delivery stays off
  until an away device registers a target (suppressing outbound scheduling while
  unconfigured so rate-limit budgets are never spent while still expiring
  snoozes and retaining durable `unhandled`). `Register` validates the 32-byte
  sealing key and `QuietHours::from_proto` before mutating state and drops
  pending deliveries sealed for a prior target while preserving durable
  `unhandled` and `snoozes`; `Clear` clears the target and pending deliveries
  while preserving `unhandled`; `Command` enforces snooze bounds
  (`now < until <= now + MAX_PUSH_SNOOZE_SECS`), applies idempotent `Snooze`,
  `Wake`, and `MarkHandled` via `seen_command_ids` (surfaced as
  `acked_request_ids`), tracks handled-while-open prompt IDs until resolved, and
  emits silent clears. Delivery retries `RetryLater` with bounded backoff
  (capped at `300 s`, `12` attempts max), clears the target and broadcasts
  `target_configured = false` on `TokenGone` while preserving `unhandled`, and
  drops only the single rejected attempt on `Rejected`.
- **Non-blocking UI bridge across windowed, headless, and undrawn modes:**
  `AttentionBoard::needs_you_prompt_id` reports a non-empty `prompt_id` only for
  actively blocked `NeedsYou` panels (excluding failed turns and reconciled
  panels). `HorizonApp::sync_push_alerts` runs at the end of
  `refresh_attention(ctx)`—covering windowed, headless `horizon home`, and
  minimized/undrawn modes—recording local keyboard/pointer events via a
  lock-free `AtomicU64` (remaining `0`/`None` in headless and undrawn modes so
  alerts are never falsely suppressed), guarding prompt reconciliation while
  `startup_receiver.is_some() || attention.reads()` so persisted `unhandled`
  prompts survive restart until the first ledger read finishes, and passing an
  atomic stamp to `SyncHomeService::sync_push_prompts` so steady-state frames do
  zero allocations and never block the UI thread.
- **Durable handling:** every open prompt stays persisted in
  `PushAlertSnapshot` until `resolve_prompt` (answered/closed from any device)
  or `mark_handled` (explicit user action). Snapshot reload preserves open
  items, generations, snoozes, and rate timestamps. Swiping away a banner on a
  client or hitting the hourly cap never removes an unhandled item. Outbound
  `badge` and `panel_unhandled_count` count only prompts with
  `notified_generation.is_some()` (the prompts actually sent to the device,
  including prompts marked notified as part of the current alert or digest),
  while `unhandled_count()` and `PushAlertSnapshot` retain every open prompt
  durably for state sync. Resolving or marking handled a prompt that was never
  sent to the device therefore leaves the device badge accurate and emits no
  silent clear, spending zero slots of the 60/hour clear budget.
- **Sanitized metadata only:** outbound `OutboundPush` descriptors contain only
  cleaned single-line labels (max `60` characters, control chars removed), a
  fixed prompt kind label, collapse key, badge count, `sound`, `remove`, and
  `digest_count`. No terminal, prompt body, or tool text enters the queue.
- **Limits:** `MAX_UNHANDLED = 256`, `MAX_SNOOZES = 256`, and
  `MAX_PENDING_CLEARS = 256` (coalesced to one pending clear per collapse key
  when the 60/hour clear ceiling is reached). When the unhandled queue reaches
  capacity, `record_prompt` reports `PushAlertError::QueueFull` without
  evicting existing unhandled items.

## Verification

Run `cargo nextest run -p horizon-core push_alerts`. Tests cover:

- Delay cancellation when answered inside 20 seconds, and single send after 20
  seconds.
- Presence suppression for both a connected owner device and recent home
  input, followed by deferred release once inactive.
- `push_alerts::runtime::tests::presence`, one engine step for each second of a
  simulated clock: a second away device does not hold the alert (sent after 20
  seconds), and the owner device holds it. A session of the owner that ends 27
  seconds after the question gives the alert at 37 seconds. A drop of 5 or 9
  seconds gives no alert, and one question gives one alert only. A target
  without an owner keeps the earlier rule. A changed owner keeps the pending
  deliveries. Stores load in both directions between versions with the same
  signing identity.
- Sound suppression inside 5 minutes and sound restored after 5 minutes.
- 12/hour alert cap deferring open prompts and emitting one summary digest
  (with `panel_unhandled_count` scoped to the named panel) when the window
  opens, resolving all digest prompts to emit a clear matching the digest's
  `digest:home` collapse key, and silent clear/badge updates passing under the
  separate 60/hour ceiling.
- Snooze scopes (`Prompt`, `Panel`, `Home`), wake, expiry re-alert with a new
  `alert_generation`, expiring narrower snoozes not bumping `alert_generation`
  while an outer panel/home snooze remains active, invalid/oversized snooze
  bounds, and durable snapshot round-trip.
- Clearing one notified prompt on a panel while another notified prompt remains
  emits a silent badge update (`panel_collapse_id = None`), targeting
  `panel:<id>` only when the last notified prompt on that panel clears.
- Label sanitization stripping control characters, newlines, and excess length.
- Queue-full boundary refusing to evict existing unhandled items.
- Quiet hours overnight/same-day/DST evaluation, invalid minute/timezone
  rejection, consistent disabled-mode timezone syntax validation across
  protocol and core, deferral without dropping, digest bundling at quiet-hours
  end, `wake` staying deferred inside quiet hours, and later snooze winning
  past quiet-hours end.
- `push-target-v1` wire round-trip and validation bounds in
  `horizon-sync-protocol::push_target` (including leading-`-` base64url
  `relay_device_id`, rejection of URL query/fragment/userinfo, paired canonical
  base64url `home_key_id`/`home_signing_public_key`, and bounded
  `acked_request_ids`).
- Sealed `ring` X25519 + HKDF-SHA256 + ChaCha20-Poly1305 round-trip, low-order
  key rejection, deterministic RFC 7748 interoperability test vector, Ed25519
  `Horizon-Push-Auth` canonical signature verification, `remove: true` omitting
  `enc`/`ct` (and badge-only clears omitting `panel_collapse_id`), HTTPS and
  no-userinfo/no-query/no-fragment enforcement, `max_redirects(0)` refusing
  `307`/`308` without contacting redirect targets, HTTP status mapping (`202`,
  `409`, `429`, `503`, `410`, `401`), and atomic mode-`0600` store creation
  with error temp-file cleanup and bounded queues in
  `push_alerts::{relay,store}`.
- Hub `push-target-v1` capability gating (both away roles allowed, publishers
  and node-grant holders refused), disconnected-reply dropping, coalesced
  `PushAlertState` broadcasts, pipelined multi-command bursts delivered in FIFO
  order through the bounded per-session queue (`16`) with `resend_last`
  fallback when full or closed, monotonic sequencing preventing stale
  broadcasts or snapshots from being delivered after a newer call reply, and
  initial snapshot retry with 1 s backoff after connecting while the channel is
  full (and stopping retries on a closed channel) in
  `horizon-hub::push_target`. Run
  `cargo nextest run -p horizon-hub push_target`.
- Presence over real sessions in `crates/horizon-hub/tests/push_presence.rs`: a
  session with only `push-target-v1` is online but not present, a session
  without capabilities is present, the call has the device of the authenticated
  session, and the count of online devices does not change. Run
  `cargo nextest run -p horizon-hub --test push_presence`. The live test in
  `horizon-core::push_alerts::runtime` proves that the store gets that device as
  the owner.
- Home runtime worker startup `0600` key persistence, `Snapshot` / `Register` /
  `Clear` / idempotent `Command` round-trips, handled-while-open suppression and
  cleanup on resolve, foreground and local-input presence suppression and
  release, `RetryLater` backoff, `TokenGone` target clearing with durable
  `unhandled` preservation, and clean live-hub shutdown in
  `horizon-core::push_alerts::runtime`, plus active-blocked `needs_you_prompt_id`
  filtering in `horizon-core::attention` and `background_work_guard`
  classification in `horizon-ui`. Run:
  `cargo nextest run --locked -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- push`
  and `cargo nextest run --locked -p horizon-ui --test background_work_guard`.
  See [the push-alerts test procedure](../testing/procedures/push-alerts.md).
