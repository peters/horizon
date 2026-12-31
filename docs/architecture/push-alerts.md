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

- **Two triggers:** an unhandled item enters the queue from two sources.
  1. An agent panel enters `NeedsYou` with a non-empty `prompt_id` (permission
     or form prompt).
  2. An agent panel without an open prompt publishes a live plain-text question
     through `published_plain_question`. Its prompt ID is
     `question:<question_id>:<panel_id>` (`plain_question_prompt_id`). If
     `validate_sync_id` refuses the ID, the home skips the question. An open
     permission or form prompt on the same panel wins over a plain-text
     question. Finished turns without a question, started turns, ordinary
     output, stale lanes, mirror panels, ended programs, and errors do not
     enqueue alerts.
- **Who gets the alert for a plain-text question:** the away device that
  registered the push target, with **Full access** or **View & approve**. The
  board already shows the question to both roles (`SYNC-238`). Only a device
  with **Full access** can answer it (`SYNC-239`).
- **Balance constants (Unix seconds):**
  - `ALERT_DELAY_SECS = 20`: wait 20 seconds after eligibility before an alert
    for a permission or form prompt goes out; an answer within that window
    cancels the alert.
  - `QUESTION_ALERT_DELAY_SECS = 120`: wait 120 seconds after eligibility
    before an alert for a plain-text question goes out. The longer delay
    avoids alerts when the person answers at the desktop or when the agent
    continues on its own. An answer within 120 seconds gives no alert and no
    clear.
  - `LOCAL_PRESENCE_SECS = 120`: hold alerts while the device that owns the
    push target is present, or while the home recorded local keyboard or pointer
    input within the last 2 minutes. Held prompts stay in the unhandled queue.
  - `PRESENCE_SETTLE_SECS = 10`: when that presence ends, a held prompt becomes
    eligible at the later of its delay (`20` seconds for a permission or form,
    `120` seconds for a plain-text question) after it opened and 10 seconds
    after the presence ended. The usual reconnect of a device takes less than 10
    seconds, so a short drop gives no alert. The prompt already waited, so it
    does not wait the full delay again.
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
- **The owner knows that it is the owner (`SYNC-249`):** a home has one push
  target, and the last registration takes it. Each device sees
  `target_configured`, but a device did not know if the alerts go to it. If a
  device sends a changed value by itself, for example the time zone of its
  quiet hours, it can take the alerts from another device without a sign.
  - `PushAlertState.target_device_id` (`12`) has the device ID of the owner. The
    hub sends it only to that device and removes it for each other device, so
    no device learns the ID of another one.
  - A device registers again without an action of the person only when the value
    is its own ID. The switch and the settings of the person can still take the
    target, as before.
  - An empty value means another owner, an older home, or a target without a
    stored owner. A device then sends nothing by itself.
  - A change of the owner changes the state, so each connected device gets it.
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
- **Plain-text question startup settle (`QUESTION_SETTLE_SECS = 90`):** after a
  home starts, conversation documents parse one after another, so the first
  prompt lists are incomplete. During the first 90 seconds of the runtime:
  - A stored plain-text question that is absent from the list stays stored.
    After 90 seconds, any stored plain-text question still absent from the
    latest list resolves.
  - A plain-text question in the list that is absent from the store was open
    before the home started. The runtime records no entry, no alert, and no
    badge for it for as long as it stays in the list, so a home update does not
    alert on old open questions.
  - A stored plain-text question that is already due after a restart waits
    until the panel list restores its text in memory.
  - Permission and form prompts keep their earlier startup behavior.
- **Repeated plain-text questions (`QUESTION_REPEAT_SILENT_SECS = 86_400`,
  `MAX_RECENT_QUESTIONS = 64`):** an agent with background work can wake, work
  briefly, and repeat the same question. Each plain-text question carries
  `asks`, a SHA-256 digest of the newest message of the person: its line in the
  terminal log and its text, short answers included. The digest does not use
  `AgentWhy`, because `newest_ask` skips a short answer and `ask_count` stops at
  `WHY_MAX_ASKS = 9`. When a plain-text question that gave an alert returns
  within 24 hours with the same prompt ID and the same `asks`, its new alert
  sets `sound = false` without resetting the 5-minute sound window. When `asks`
  changed, the person wrote in between and the alert uses sound as for a new
  question. The line numbers can start again when the home restarts or the
  terminal gets a new size. A repeated question can then sound one more time.
  The store keeps at most 64 recent
  entries (`prompt_id`, `asks`, `alerted_at`) in an optional list and removes
  the oldest on overflow. The `push_id` of a plain-text question includes
  `opened_at`, so a returning question gets a new relay idempotency key while a
  stored question keeps the same `push_id` after a restart. New store fields
  are optional with defaults and add no new enum value, so older and newer
  homes read `push-alerts.json` in both directions.
- **Sealed display metadata and no stored question text:** panel and workspace
  labels stay cleaned single-line strings up to `60` characters (`panel_label`
  uses the lane title for a plain-text question, or the panel label when the
  lane has none). For a plain-text question, `prompt_label` carries the cleaned
  single-line question text up to `MAX_QUESTION_LABEL_CHARS = 240` characters,
  and `SealedPushBody` adds optional `kind` (`"question"`), `question_id`, and
  `panel_id` (absent for permissions, forms, and digests). The question text
  leaves the home only inside the sealed body and is never stored on disk; it
  stays in memory from the latest panel list, and `poll` skips any plain-text
  question whose text is absent. A digest keeps its fixed text
  (`"Multiple prompts waiting"`) and has no subject. No terminal output or tool
  arguments enter the queue.
- **Watched pull requests (`SYNC-242`):** an away device can ask the home to
  watch a pull request until it is ready to try.
  - `PushAlertCommandKind` adds `WATCH_PULL_REQUEST` (`4`) and
    `UNWATCH_PULL_REQUEST` (`5`), with `PushAlertCommand.repository` (`7`) and
    `PushAlertCommand.number` (`8`). Validation requires a repository name that
    `validate_repo_name_with_owner` accepts, a number above `0`, no scope
    (`UNSPECIFIED` and an empty `scope_id`), and `until_unix_secs = 0`. Older
    command kinds refuse a non-empty `repository` or non-zero `number`.
  - `PushAlertState` adds `watched_pull_requests` (`10`, at most
    `MAX_WATCHED_PULL_REQUESTS = 20`) and `watches_pull_requests` (`11`, always
    `true` in this version). A home without the two new kinds refuses the frame
    and the hub ends the session, so a device sends watch commands only when
    `watches_pull_requests` is `true`.
  - `push_alerts::watch` keeps at most `20` entries in `PersistedPushState`
    (`watched_pull_requests`, optional with a default so older and newer stores
    load each other with the same signing key). Matching ignores ASCII case, a
    second watch for the same pull request changes nothing, and a 21st entry
    removes the oldest.
  - Only while at least one entry is not ready, `WatchChecker` runs
    `pull_requests_node::fetch_list` on a `gh` worker thread, one call at a
    time. A home start or the first request starts a check at once. A request
    within `2` minutes after the last check waits for the rest of that time, so
    that a device cannot make the home ask GitHub more often. Then a check runs
    every `2` minutes while any waiting entry is younger than `3` hours, else
    every `15` minutes. A failed call logs one line without
    repository names and waits for the next usual interval. Runtime shutdown
    cancels an active call and does not block the worker.
  - Check results: `Merged` with `IN_TEST_BUILD` becomes ready with text
    `Ready to try in a test build`; `Merged` with `ON_HOME` becomes ready with
    text `Ready to try on this home`; `Closed` without a merge leaves the list
    with no alert; open, waiting, or absent entries stay; entries older than
    `14` days leave the list with no alert because the GitHub list covers `14`
    days.
  - Delivery rules: a ready alert ignores presence because the user explicitly
    asked for it. Quiet hours hold the entry in the list as ready until quiet
    hours end, so alerts still respect sleep windows; a missing push target
    holds it in the same way. The alert counts in the hourly alert tally, but
    the `12`/hour cap does not hold it. It carries the sanitized pull request
    title as `panel_label`, no `workspace_label`, the ready text as
    `prompt_label`, `kind = "ready"`, `repository`, and `number` in
    `SealedPushBody`, collapse ID `pull:<lowercase repository>#<number>`, the
    current badge count, does not change `unhandled`, and uses shared sound
    pacing. Once queued, the entry leaves the list and the new state broadcasts
    to connected devices.
- **Messages that an agent chose to send (`SYNC-245`):** an agent can have its
  own tool to send a message to the person, for example "approve the login on
  your phone". Such a message can be valid for only a few minutes, and the
  other alerts do not carry it: the turn of the agent continues, so the panel
  is not blocked.
  - Source: `agent_work::agent_notices` reads the calls of the
    `PushNotification` tool in the session log of Claude Code, in the same
    incremental pass as the other session facts. A message counts when its call
    has a result that is not an error, so a call that the person refused gives
    no alert. The scan ignores subagents. The hook path does not carry the
    text, because the work store must not hold the contents of tools.
  - The home core (`push_alerts::notice`) does not know which program made the
    message. Another agent program needs only its own reader.
  - The alert goes out at once. The presence of the away device does not hold
    it: the agent decided that the person must see it now, and the device can
    hide the alert while it shows that agent. Local input at the home in the
    last `LOCAL_PRESENCE_SECS = 120` seconds drops the message, because the
    person sees the notice of the agent program there.
  - The home accepts a message at most `NOTICE_FRESH_SECS = 600` seconds after
    the agent sent it, and each call ID one time. Thus an old log gives no
    alert after a restart, but a message that an agent sent during a short
    restart arrives. `push-alerts.json` keeps the last `MAX_SEEN_NOTICES = 256`
    call IDs (`seen_notice_ids`, optional with a default). It never keeps the
    text; a delivery that waits for a retry holds only the sealed body.
  - Quiet hours and the `12`/hour cap hold the newest message of each agent, at
    most `MAX_WAITING_NOTICES = 64`, in memory. A restart in that time loses
    the messages that wait. A change to no push target removes them. The alert
    counts in the hourly tally.
  - `prompt_label` carries the cleaned text up to `240` characters.
    `SealedPushBody` has `kind = "notice"` and `panel_id`. The collapse ID is
    `notice:<panel_id>`, so a newer message replaces the older one of the same
    agent and does not replace an open prompt. A message is not an open prompt:
    it changes no badge count, does not enter `unhandled`, and the home does not
    clear it.
  - Limits: the home reads only the session log of local Claude Code panels. An
    agent on a remote host gives no such alert. An agent that sends many messages uses the shared
    hourly cap, and the prompts of other agents then come in a digest.
- **One tool for all agent programs (`SYNC-246`):** Codex, Agy and other agent
  programs have no notification tool of their own. The Horizon MCP server gives
  them `notify_person` with one input, `message`. The reason for one shared tool
  is that Horizon then needs no reader for the log of each program.
  - Path: the MCP server writes a private request file for the Horizon window
    that owns the panel. The coordination worker of that window claims it and
    deletes the file. A frame checks the caller, keeps the message in memory and
    gives it to `push_alerts::notice` with the messages of `SYNC-245`. All rules
    of `SYNC-245` apply. The request ID is the call ID. Three places empty
    the queue: a frame, the tick of a home without a window, and the wake of a
    window that is hidden or has no display. The tool must have an answer in each
    of them, because the home of a person who is away usually has no window.
  - Caller: only an agent panel on the local board can send. The home takes the
    name of the panel from its board and not from the request, so an agent
    cannot write in the name of another panel by accident. A shell panel, a
    mirror panel and a program outside Horizon get `caller_not_agent_panel`.
  - Answer: `accepted` means that the home took the message. It does not mean
    that the person saw it. The home refuses with a code when it knows that no
    alert can go out: `no_home`, `no_device`, or `person_at_home` after local
    input in the last `120` seconds. The agent then writes the message in the
    conversation. `PushAlertRuntime::notice_reach` reads two atomic values, so
    the answer does not wait for the alert worker.
  - Text: the tool refuses a message above `240` characters and does not cut it,
    because the end of a message can hold the action. The home keeps the newest
    message of each panel in memory.
  - Limits: Claude Code can use both tools. The description of the tool tells it
    to use its own tool, because the home cannot know that two messages are the
    same. The home does not find a secret in a message. The description tells the
    agent not to send one. The tool has no limit for one agent: the shared
    `12`/hour cap applies.
- **Limits:** `MAX_UNHANDLED = 256`, `MAX_SNOOZES = 256`,
  `MAX_PENDING_CLEARS = 256` (coalesced to one pending clear per collapse key
  when the 60/hour clear ceiling is reached), and
  `MAX_WATCHED_PULL_REQUESTS = 20`. When the unhandled queue reaches capacity,
  `record_prompt` reports `PushAlertError::QueueFull` without evicting existing
  unhandled items.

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
- The hub gives `target_device_id` to the owner only, in the reply to a call and
  in a broadcast, also after the owner changed
  (`only_the_owner_of_the_push_target_learns_that_the_alerts_go_to_it`). A
  cleared target has no owner, and old bytes give an empty value.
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
- Plain-text agent question alerts (`SYNC-241`):
  - `horizon_core::agent_work::sync_why::tests::plain_question_id_ignores_whitespace_and_changes_with_word_or_slug`
    checks `plain_question_prompt_id` and `validate_sync_id` limits.
  - `horizon_ui::app::sync::home_ctrl::plain_question_alerts::tests::collect_push_alert_prompts_handles_plain_questions_precedence_filters_and_stamp`
    checks collection, lane-title and fallback labels, open-permission
    precedence, working/stale/mirror/exited filters, and stamp stability.
    `a_short_answer_in_a_long_session_counts_as_a_new_message` in the same
    module checks that a second short answer changes `asks` and the stamp in a
    session with `WHY_MAX_ASKS` messages, and that a read without a new message
    changes neither.
  - `horizon_core::push_alerts::question_tests` checks the 120-second delay,
    20-second permission delay, 10-second release after presence, quiet hours
    single and digest outputs, snooze/wake/mark-handled/clear with
    `question:<question_id>:<panel_id>`, 24-hour silent repeats, `asks` change
    sound, 64-entry history eviction, two-way store compatibility with the same
    signing key, and absence of question text from the store file.
  - `horizon_core::push_alerts::relay::tests::sealed_body_includes_question_subject_omits_for_permission_and_fits_max_ct`
    and `seal_matches_deterministic_rfc7748_interop_vector` check the sealed
    subject fields, unchanged fixed vector bytes, and `MAX_CT_B64U` bounds for
    240 four-byte characters and 240 quotation marks.
  - `horizon_core::push_alerts::runtime::tests::plain_question::start_settle_keeps_missing_stored_mutes_unknown_and_waits_for_list_on_due_question`
    checks the 90-second startup settle rules, due-question wait for list, and
    stable `push_id` after restart.
- Watched pull-request wire round-trip, validation, old-bytes decoding, and 20-item
  cap in `horizon-sync-protocol::push_target::tests::push_alert_watch_pull_request_wire_round_trips_and_validates`;
  dedup, 21st eviction, ASCII-case matching, and check outcomes in
  `horizon-core::push_alerts::watch::tests`; two-way store compatibility,
  cadence, single-flight, failure recovery, non-blocking hang cancellation,
  sealed ready payload, presence override, quiet hours, missing target, hourly
  cap bypass, unchanged badge, simultaneous pair, and restart idempotency in
  `horizon-core::push_alerts::runtime::tests::watch`; and hub `Full` /
  `ViewAndApprove` routing and broadcast in
  `horizon-hub::push_presence::full_and_view_and_approve_devices_send_watch_commands_and_receive_state_broadcast`.
  Run `cargo nextest run --locked -p horizon-core -- push_alerts pull_requests_node`.
- Messages that an agent chose to send (`SYNC-245`):
  - `horizon_core::agent_work::agent_notices::tests` checks one message for each
    call after its result in a growing log, no message for a refused call, a
    subagent or a copied request, and the limits of the log.
  - `horizon_core::push_alerts::runtime::tests::notice` checks the sealed text,
    no repeat after a restart, no text in the store, the age limit, local input,
    quiet hours, the hourly cap and a cleared target.
  - `horizon_ui::app::sync::home_ctrl::agent_notice_alerts::tests` checks the
    labels, the stamp and that a mirror panel gives no message.
  - Run `cargo nextest run --locked -p horizon-core -p horizon-ui -- notice`.
- One tool for all agent programs (`SYNC-246`):
  - `horizon_core::browser::manifest::notify::tests` checks the text limits, the
    addressed host, the caller of an answer, a cancelled request and a full
    queue.
  - `horizon_core::push_alerts::notice::tests` checks a missing device and the
    limit of the local input.
  - `horizon_ui::mcp::notify_dispatch::tests` checks the refusals before the
    queue, the answer of the host and a host that does not answer.
  - `horizon_ui::app::notify_requests::tests` checks each refusal of the host, a
    busy home, the path to the alert worker of a real home service, no text in
    `push-alerts.json`, and the wake of the host.
  - `horizon_ui::app::headless::tests` and
    `horizon_ui::app::device_request_pump::tests` check the answer of a home
    without a window and of a host that draws no frame.
  - Run `cargo nextest run --locked -p horizon-core -p horizon-ui -- notify notice`.

See [the push-alerts test procedure](../testing/procedures/push-alerts.md).
