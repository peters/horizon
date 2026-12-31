---
applyTo: "crates/horizon-core/src/push_alerts/**,crates/horizon-core/src/agent_work/agent_notices.rs,crates/horizon-core/src/browser/manifest/notify.rs,crates/horizon-ui/src/mcp/notify_dispatch.rs,crates/horizon-ui/src/app/notify_requests.rs,crates/horizon-sync-protocol/src/push_target.rs,crates/horizon-hub/src/push_target.rs,crates/horizon-core/src/sync/home.rs,crates/horizon-ui/src/app/sync/home_ctrl.rs"
---

# Trust boundary of away-device push alerts

Horizon can deliver optional push alerts to a paired away device through a
user-configured push relay when an agent panel enters `NeedsYou` with a
`prompt_id`. The scheduler (`crates/horizon-core/src/push_alerts/`) keeps a
durable queue of unhandled prompts, enforces pacing and presence rules, tracks
snoozes, and prepares minimal outbound alert descriptors before any relay
transport seals and signs them.

## What is untrusted

- **Panel names, workspace names, lane titles, and plain-text questions.** An
  agent controls its terminal title, lane title, and question text. The
  question text is untrusted text of an agent. Strings can contain control
  characters, line breaks, ANSI escapes, markup, or arbitrary length.
- **Messages that an agent sends with its own notification tool.** The text is
  untrusted text of an agent, and an agent can send many of them. The session
  log is a file that the agent program writes.
- **Requests of the `notify_person` tool.** The request file below
  `<runtime-root>/runtime/notify-requests/` is untrusted. A program of the same
  user can write one, and can use the actor name of another panel.
- **Incoming snooze and handling commands from an away device.** Times can be
  far in the future, in the past, or overflow integer arithmetic; prompt IDs
  can be oversized or unknown.
- **What a client says about its own identity.** A registration can hold any
  relay device ID. It does not tell the home which away device sent it.
- **Pull request titles from GitHub.** A pull request title comes from GitHub
  and is untrusted text. It can contain control characters, line breaks, or
  excess length.
- **Pull request watch requests from an away device.** A device can send
  malformed repository names, zero numbers, or rapid watch and unwatch bursts.

## What the code guarantees

1. **No terminal output and no stored text of an agent.** For
   permission and form prompts, outbound alert descriptors carry only a cleaned
   single-line panel label, workspace label (when present), short fixed prompt
   category label, collapse hash, badge count, and delivery flags (`sound`,
   `remove`, `digest_count`). For a plain-text agent question, `prompt_label`
   carries the cleaned single-line question text (up to `240` characters) and
   optional subject identifiers (`kind = "question"`, `question_id`,
   `panel_id`) inside the sealed body only. The relay and the push service see
   only the sealed form (`enc` and `ct`), never the question text or labels.
   Question text is never written to `push-alerts.json`. Two tool
   arguments can leave the home, because the agent wrote them for the person:
   the message of a successful `PushNotification` call and the `message` of
   `notify_person`. They have the same limits as a question (`kind = "notice"`
   and `panel_id`, sealed body only, `240` characters). The store keeps only the
   call ID. The text of `notify_person` is also in a private request file
   (`0600`) until the host claims it, the call times out, or the queue removes a
   file older than 5 minutes. Other tool arguments, transcripts, and file paths
   never enter the outbound descriptor.
2. **Clean bounded strings.** Panel labels, lane titles, and workspace labels
   strip control characters and line breaks, collapse whitespace to ASCII
   spaces, and cap at `MAX_LABEL_CHARS` (`60` characters). Plain-text question
   labels apply the same sanitization with a cap of `MAX_QUESTION_LABEL_CHARS`
   (`240` characters), fitting inside `MAX_CT_B64U` (`3200`).
3. **Bounded durable state.** The unhandled queue, snooze table, pending clear
   buffer (coalesced per panel), idempotency keys, recent-question repeat
   history (`MAX_RECENT_QUESTIONS = 64`), and sliding-window timestamp logs all
   enforce fixed upper bounds (`MAX_UNHANDLED = 256`, `MAX_SNOOZES = 256`,
   `MAX_PENDING_CLEARS = 256`, `MAX_RECENT_QUESTIONS = 64`) and saturating
   timestamp arithmetic. The call IDs of agent messages (`MAX_SEEN_NOTICES =
   256`) and the messages that wait in memory (`MAX_WAITING_NOTICES = 64`, one
   for each agent) have fixed limits too. A message older than `600` seconds
   gives no alert, and the `12`/hour cap applies to messages. The queue of
   `notify_person` holds at most 32 requests, the host keeps one message for each
   panel, and a message above `240` characters is refused.
4. **Never silently drops open prompts.** Delay, input at the home, presence of
   the device that owns the push target, snooze, and the 12/hour alert cap defer
   delivery and keep the prompt in the unhandled queue. Another paired device
   cannot hold the alerts of a target with an owner. Once presence ends, a snooze expires, or a rate-limit
   window opens, unhandled prompts resume or bundle into a summary digest. Only
   answering/resolving the prompt or explicitly marking it handled removes it.
5. **Clear updates have their own ceiling.** Outbound `badge` and
   `panel_unhandled_count` count only notified prompts, so silent clear/badge
   updates (`remove = true`) are emitted only for prompts that were previously
   sent to the device (targeting `panel:<id>` only when the last individually
   notified prompt on that panel clears, omitting `panel_collapse_id` for
   silent badge-only updates when another notified prompt remains on that
   panel, and targeting `digest:home` when the last prompt in a digest
   resolves) and use a separate 60/hour sliding window so resolving a prompt
   after an alert burst can still request banner removal and a badge update.
6. **Disabled until configured.** No alert leaves the home unless an away
   device registers a push target.
7. **Strict wire validation.** `push-target-v1` messages require HTTPS relay
   URLs without userinfo, query strings, or fragments, base64url device IDs,
   32-byte sealing keys, bounded IDs, valid snooze scopes, paired canonical
   base64url home signing identity fields (`home_key_id`,
   `home_signing_public_key`), bounded state and acked-command lists (`256`),
   and consistent quiet-hours ranges and timezone validation before entering
   application state.
8. **Sealed outbound transport and private local state.** Outbound alert
   metadata is sealed with ephemeral X25519 + HKDF-SHA256 (`horizon-push-seal/v1`)
   + ChaCha20-Poly1305 (`ring`) before leaving the home, signed with the home's
   Ed25519 seed (persisted via unique `create_new` temp files created with mode
   `0600` on Unix and atomic rename), and posted only over `https://` with
   redirects disabled (`max_redirects(0)`) so `3xx` responses cannot downgrade
   TLS or leak `Horizon-Push-Auth`. Silent clears omit `enc`/`ct` (and
   badge-only updates omit `panel_collapse_id`), and temporary relay responses
   (`409`/`429`/`5xx`) keep the bounded delivery queue intact for retry.
9. **Hub capability gating and ordered delivery.** `horizon-hub` advertises
   `push-target-v1` only when the embedded home supplies a bounded channel,
   accepts requests only from non-publisher away sessions (`Full` or
   `ViewAndApprove` without a node grant), buffers pipelined client calls in a
   bounded per-session FIFO queue (`16`), sequences call replies and broadcasts
   monotonically so stale broadcasts never overwrite newer replies, and drops
   replies if the requesting session disconnects. Each call has the device ID
   of the authenticated session, and the home stores that ID as the owner of a
   registered target. No ID from the request is used for it. A session with
   `push-target-v1` as its only capability does not count as present.
10. **Non-blocking home runtime isolation.** `PushAlertRuntime` (`runtime.rs`),
    started by `SyncHomeService` (`sync/home.rs`) and fed by `HorizonApp`
    (`home_ctrl.rs`), keeps all disk persistence (`0600`) and relay HTTP I/O on
    its dedicated background worker thread, filters incoming prompts to valid
    sync IDs from active blocked `NeedsYou` turns (excluding failed turns and
    reconciled panels), validates `Register` sealing keys and IANA quiet-hours
    timezones (`QuietHours::from_proto`) and `Command` snooze bounds before
    mutating state, drops stale sealed deliveries when the registered target
    changes or clears, and skips prompt reconciliation during startup and
    in-flight ledger reads so durable unhandled prompts survive restarts.
11. **Bounded pull request watch checks and private names.** The home accepts at
    most `20` watched pull requests (`MAX_WATCHED_PULL_REQUESTS`) with validated
    `owner/repo` names and non-zero numbers. A device can make the home ask
    GitHub at most one time in `2` minutes, with one `gh` call at a time off the
    worker thread. Failed checks log one static reason line with no repository
    names. Repository names and pull request titles go only to paired away
    devices of this home in `PushAlertState` and inside the sealed alert body
    (with titles sanitized to one line of at most `60` characters), never in
    plaintext relay fields or logs.
12. **The owner of the target stays private.** `PushAlertState.target_device_id`
    goes only to the device with that ID (`SYNC-249`). The hub removes it for
    each other session before it makes the frame, so a paired device cannot learn
    which device gets the alerts. The value gives no permission: it only tells a
    device that it can register again by itself.

## What the code does not guarantee

- **Background delivery on mobile OSes.** Mobile operating systems deliver
  silent background updates on a best-effort basis; the authoritative badge
  and cleared list reconcile on the next connected session.
- **Truthfulness of agent-set titles.** An agent may set a misleading title up
  to `60` characters.
- **Truthfulness of a message.** An agent can send a misleading message. The
  alert names the agent panel, and a message never answers a prompt.
- **Silence for a person at another device.** Only the owner device and
  input at the home hold an alert. A person who reads the question on another
  away device also gets the alert.
- **An owner for each stored target.** A target from an earlier version has no
  owner until the next registration. Each away device that is present holds its
  alerts until then.
- **Removal of a target with its device.** When the owner device is revoked, the
  target stays until a new registration, a clear, or a token-gone answer from
  the relay. A revoked device is never present, so nothing at that device holds
  the alerts.
- **Honest capabilities.** A paired device chooses the capabilities that it
  sends, so it can decide if its own sessions count as present. This changes
  only the alerts of its own target and of a target without an owner.
- **Relay availability.** While the relay is unreachable, the queue persists
  locally and retries once eligible.
