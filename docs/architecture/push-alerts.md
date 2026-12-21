# Away-device push alerts, snooze and durable handling

## Context

Paired away devices may want optional alerts when an agent panel enters
`NeedsYou` with a `prompt_id` while the owner is away. Alerts must avoid noise
during active work, support snoozing across times and scopes, and never drop an
open prompt silently.

This record covers the pure scheduling and durable queue engine in
`crates/horizon-core/src/push_alerts/`. Relay registration, sealing, and
Device Sync transport follow in a separate change.

## Decision

- **Single trigger:** only entering `NeedsYou` with a non-empty `prompt_id`
  creates an unhandled item. Finished turns, started turns, ordinary output,
  and errors do not enqueue alerts.
- **Balance constants (Unix seconds):**
  - `ALERT_DELAY_SECS = 20`: wait 20 seconds after eligibility before sending;
    answering or resolving within that window cancels the alert.
  - `LOCAL_PRESENCE_SECS = 120`: suppress alerts while the device is in the
    foreground and connected, or the home recorded local keyboard/pointer input
    within the last 2 minutes. Held prompts stay in the unhandled queue and
    become eligible for the 20-second delay once the owner is no longer active.
  - `SOUND_WINDOW_SECS = 300`: send sound on the first alert in a 5-minute
    window; subsequent alerts inside that window set `sound = false`.
  - `ALERTS_PER_HOUR = 12` (window `3600 s`): alert pushes above 12/hour are
    deferred (never dropped) and bundled into one summary digest alert (with
    fixed home-wide collapse key `digest:home` and `panel_unhandled_count`
    reporting only the named panel's notified count) once the window opens.
  - `REMOVES_PER_HOUR = 60` (window `3600 s`): silent clear/badge updates
    (`remove = true`) use a separate sliding window so resolving prompts after
    an alert burst can still request banner removal and badge updates.
    Resolving the last prompt that was folded into a digest emits a clear
    targeting `digest:home` (and also clears `panel:<id>` when that prompt had
    an individual alert earlier). Any new alert or digest drops a stale queued
    clear for that same collapse key.
- **Snooze across times and scopes:** `SnoozeScope::{Prompt, Panel, Home}`
  accepts any future timestamp (bounded by `MAX_SNOOZE_SECS = 30 days`), with
  preset durations for 15 min, 30 min, 1 h, and 4 h (plus caller-supplied local
  target times such as tomorrow 09:00 or custom). Snoozing pauses alerts while
  keeping items in the unhandled queue and badge count. When the snooze ends
  and the prompt is still unhandled, `alert_generation` increments and a fresh
  alert becomes due immediately (no second 20-second settle delay, because the
  prompt was already open when snoozed). `wake` clears a snooze and likewise
  makes matching prompts due immediately (incrementing `alert_generation` only
  when the current generation was already notified), still honoring quiet hours.
- **Quiet hours:** optional per-home `QuietHours` (`enabled`, `start_minute`,
  `end_minute` in `0..1440`, distinct start/end, and IANA timezone evaluated
  via `jiff`). Prompts arriving during quiet hours stay in the durable
  unhandled queue and defer until quiet hours end. When quiet hours end, all
  unsnoozed prompts that waited release immediately, bundling into one digest
  if more than one waited. If a snooze extends past the end of quiet hours, the
  later snooze timestamp wins.
- **Wire contract (`push-target-v1`):** `horizon-sync-protocol` adds additive
  `SyncEnvelope` fields `115`–`118`: `PushTargetRegister` (https relay URL,
  device ID, 32-byte sealing key, home ID, optional `QuietHours`),
  `PushTargetClear`, `PushAlertCommand` (`Snooze`, `Wake`, `MarkHandled` with
  client request ID), and `PushAlertState` (bounded snapshot of unhandled
  entries, active snoozes, handled-but-open prompt IDs, quiet hours, and
  target-configured flag). `push_alerts::relay` seals alert payloads with
  `crypto_box::seal`, splits ephemeral key (`enc`) and ciphertext (`ct`) in
  base64url, signs requests with Ed25519 (`Horizon-Push-Auth` over
  `horizon-push/v1`), enforces `https://` URLs (loopback only in unit tests),
  and maps `2xx` to delivered, `409`/`429`/`5xx`/transport failures to retry,
  and `410` to token-gone. `push_alerts::store` persists the signing seed,
  registered target, snapshot, pending deliveries (capped at `256`),
  handled-while-open prompt IDs, and idempotent command IDs (capped at `256`)
  atomically with `0600` permissions. `horizon-hub::push_target` negotiates
  `push-target-v1` only when the embedded home supplies a bounded channel,
  routes `PushTargetRegister`, `PushTargetClear`, and `PushAlertCommand` from
  authenticated `Full` and `ViewAndApprove` away devices (refusing node
  publishers and node-grant holders), requests an initial snapshot on connect,
  and coalesces `PushAlertState` broadcasts per session.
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
- Presence suppression for both foreground connected clients and recent home
  input, followed by deferred release once inactive.
- Sound suppression inside 5 minutes and sound restored after 5 minutes.
- 12/hour alert cap deferring open prompts and emitting one summary digest
  (with `panel_unhandled_count` scoped to the named panel) when the window
  opens, resolving all digest prompts to emit a clear matching the digest's
  `digest:home` collapse key, and silent clear/badge updates passing under the
  separate 60/hour ceiling.
- Snooze scopes (`Prompt`, `Panel`, `Home`), wake, expiry re-alert with a new
  `alert_generation`, invalid/oversized snooze bounds, and durable snapshot
  round-trip.
- Label sanitization stripping control characters, newlines, and excess length.
- Queue-full boundary refusing to evict existing unhandled items.
- Quiet hours overnight/same-day/DST evaluation, invalid minute/timezone
  rejection, deferral without dropping, digest bundling at quiet-hours end,
  `wake` staying deferred inside quiet hours, and later snooze winning past
  quiet-hours end.
- `push-target-v1` wire round-trip and validation bounds in
  `horizon-sync-protocol::push_target`.
- Sealed `crypto_box` round-trip, Ed25519 `Horizon-Push-Auth` canonical
  signature verification, `remove: true` omitting `enc`/`ct`, HTTPS enforcement,
  HTTP status mapping (`202`, `409`, `429`, `503`, `410`, `401`), and atomic
  `0600` store persistence with bounded queues in `push_alerts::{relay,store}`.
- Hub `push-target-v1` capability gating (both away roles allowed, publishers
  and node-grant holders refused), disconnected-reply dropping, coalesced
  `PushAlertState` broadcasts, immediate register while the initial snapshot is
  in flight (dropping the stale snapshot once a newer reply or broadcast is
  sent), initial snapshot retry with 1 s backoff after connecting while the
  channel is full (and stopping retries on a closed channel),
  concurrent busy call keeping the session open with `resend_last` inside
  `PushTargetSlot` (dropped if a newer reply or broadcast arrives before
  draining), and full-channel backpressure staying connected in
  `horizon-hub::push_target`. Run
  `cargo nextest run -p horizon-hub push_target`.
