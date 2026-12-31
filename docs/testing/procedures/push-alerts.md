---
procedure: push-alerts
feature: Away-device push alerts runtime and scheduling
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Away-device push alerts test procedure

## 1. Purpose

This procedure makes sure that the home push-alert scheduler, sealed relay
client, `0600` state store, `push-target-v1` hub routing, background runtime
worker, and `HorizonApp` bridge operate correctly. It checks key creation,
away-device registration and commands, presence and quiet-hours deferral,
restart persistence, and relay error handling.

## 2. Applicability

- Candidate: a source build that includes `crates/horizon-core/src/push_alerts/`,
  `crates/horizon-hub/src/push_target.rs`, `crates/horizon-core/src/sync/home.rs`,
  and `crates/horizon-ui/src/app/sync/home_ctrl.rs`.
- Platforms: Linux and macOS.
- This procedure does not test delivery through an external hosted push relay.

## 3. Equipment and preconditions

- Rust stable 1.95 or newer and the system libraries listed in `AGENTS.md`.
- `cargo-nextest` installed in `PATH`.
- A clean checkout of the repository.

## 4. Setup

1. Open a shell in the repository root.

   Result: `Cargo.toml` is in the current directory.

## 5. Tasks

### 5.1 PA-01 — Check wire validation and hub `push-target-v1` routing

1. Run the protocol and hub push-target tests.

   ```sh
   cargo nextest run --locked -p horizon-sync-protocol -p horizon-hub -- push
   ```

   Result: All tests pass. Invalid URLs, oversized lists, and non-canonical
   signing keys fail validation. Both away roles negotiate `push-target-v1`,
   publishers do not, pipelined calls complete in FIFO order, and stale
   broadcasts do not overwrite newer replies. A session with `push-target-v1`
   as its only capability is online but not present, and each call has the
   device of its authenticated session. Only the device that registered the
   target gets its own ID in `target_device_id` (`SYNC-249`).

### 5.2 PA-02 — Check scheduler, quiet hours, sealing, and `0600` persistence

1. Run the scheduler, quiet-hours, relay, and store tests in `horizon-core`.

   ```sh
   cargo nextest run --locked -p horizon-core -- push_alerts
   ```

   Result: All tests pass:
   - Starting the home runtime creates `<horizon_root>/push-alerts.json` with
     mode `0600` on Unix and keeps the same `home_key_id` and
     `home_signing_public_key` after reload.
   - `Register` accepts a valid 32-byte sealing key and valid IANA quiet hours,
     rejects an unknown timezone, and keeps existing `unhandled` items.
   - `Clear` removes the registered target and pending deliveries while keeping
     `unhandled` items.
   - `Snooze`, `Wake`, and `MarkHandled` execute once per `request_id`, report
     the `request_id` in `acked_request_ids`, record open handled prompts in
     `handled_open_prompt_ids` until resolved, and send silent clear updates.
   - The away device that registered the target, or recent local keyboard or
     pointer input, holds alerts without dropping them. A held alert goes out 10
     seconds after the presence ends, and not before 20 seconds after the
     question.
   - Another connected away device does not hold the alert: it goes out 20
     seconds after the question.
   - A drop of 5 seconds of the owner device gives no alert. One question gives
     one alert only.
   - A stored target without an owner loads with the same signing identity, and
     each present away device holds its alerts until the next registration.
   - Quiet hours defer alerts across overnight, same-day, and DST windows and
     bundle waiting prompts into one digest when quiet hours end.
   - `RetryLater` applies bounded backoff, `TokenGone` clears the target and
     broadcasts `target_configured = false` while keeping `unhandled` items, and
     a live `SyncHomeService` WebSocket session completes `Snapshot`,
     `Register`, `Command`, and `Clear` round-trips and stops cleanly.

### 5.3 PA-03 — Check active-blocked `prompt_id` filtering and worker guards

1. Run the attention `prompt_id` filter test and the UI background-work guard.

   ```sh
   cargo nextest run --locked -p horizon-core -- needs_you_prompt_id
   cargo nextest run --locked -p horizon-ui --test background_work_guard
   ```

   Result: Both commands pass. `needs_you_prompt_id` returns `Some(id)` only for
   active `TurnState::Blocked` prompts and returns `None` for unseen
   `TurnState::Failed` turns and empty IDs. `PushAlertRuntime::start` passes as
   `SpawnClass::NotWindow`, and `HorizonApp::sync_push_alerts` adds zero G3
   wall-clock hits.

### 5.4 PA-04 — Check Device Sync regression suite and strict Clippy

1. Run the Device Sync suite across the four sync crates.

   ```sh
   cargo nextest run --locked -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- sync
   ```

   Result: All sync tests pass with zero failures.

2. Run strict Clippy on library, binary, and example targets.

   ```sh
   cargo clippy --locked --workspace --lib --bins --examples -- -D warnings -D clippy::unwrap_used -D clippy::expect_used
   ```

   Result: The command exits with status `0` and zero warnings.

### 5.5 PA-05: Check plain-text agent question alerts (`SYNC-241`)

1. Run the plain-text question prompt ID, scheduler, sealed body, runtime
   settle, and UI collection tests.

   ```sh
   cargo nextest run --locked -p horizon-core -- push_alerts
   cargo nextest run --locked -p horizon-core -- plain_question_id_ignores_whitespace
   cargo nextest run --locked -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- push
   ```

   Result: All tests pass:
   - `plain_question_prompt_id` builds `question:<question_id>:<panel_id>` and
     returns `None` when `validate_sync_id` refuses the ID.
   - `collect_push_alert_prompts` collects live plain-text questions with the
     lane title or fallback panel label, lets an open permission win, skips
     working agents, stale lanes, mirror panels, and ended programs, and keeps
     an unchanged stamp on steady frames.
   - Plain-text questions wait 120 seconds, permissions stay at 20 seconds,
     presence that ends after 200 seconds alerts 10 seconds later, and an
     answer before 120 seconds gives no alert and no clear.
   - Quiet hours hold plain-text questions at night and emit one single alert
     or one digest without question text or subject in the morning.
   - Snooze, wake, mark-handled, and clear work with the
     `question:<question_id>:<panel_id>` prompt ID.
   - Startup settle (`90` seconds) keeps missing stored questions until second
     91, mutes unknown open questions for as long as they stay in the list,
     alerts on new questions after second 90, and holds due stored questions
     until the list restores their text in memory with the same `push_id`.
   - Repeated questions within 24 hours with unchanged `asks` alert silently
     with a new `push_id`, changed `asks` or returns after 24 hours alert with
     sound, and the 65th recent entry removes the oldest.
   - `SealedPushBody` includes `kind`, `question_id`, and `panel_id` only for a
     question, keeps the fixed RFC 7748 vector unchanged, and fits 240
     four-byte characters or 240 quotation marks in `MAX_CT_B64U`.
   - `push-alerts.json` loads in both directions across versions with the same
     signing key and stores no question text.

### 5.6 PA-06: Check watched pull-request alerts (`SYNC-242`)

1. Run the push-alert and pull-request node tests in `horizon-core`.

   ```sh
   cargo nextest run --locked -p horizon-core -- push_alerts pull_requests_node
   ```

   Result: All tests pass:
   - Duplicate watches change nothing, ASCII case matches the same repository,
     the 21st watch removes the oldest, and unwatch removes a matching entry.
   - `push-alerts.json` loads in both directions between old and new versions
     with the same signing identity, and restarts keep the watch list.
   - A check runs at once after a restart or the first request. A request within
     2 minutes after the last check waits for the rest of that time.
   - Checks stay idle when the list is empty or all entries are ready, run one
     call at a time every 2 minutes (every 15 minutes when all waiting entries
     are 3 hours old), keep entries on failure, and cancel on shutdown so the
     worker does not block.
   - `IN_TEST_BUILD` and `ON_HOME` become ready with their fixed labels, closed
     without merge and entries older than 14 days leave with no alert, and
     open, waiting, or absent entries stay.
   - Ready alerts seal `kind`, `repository`, `number`, and the sanitized title,
     ignore presence and the 12/hour cap (and count in it), wait during
     quiet hours or without a target, keep the badge unchanged, send two ready
     items together with shared sound pacing, and do not send twice on restart.
   - The deterministic RFC 7748 sealed-body test vector stays identical.

2. Run the protocol, hub, core, and UI push tests.

   ```sh
   cargo nextest run --locked -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- push
   ```

   Result: All tests pass. Both `WatchPullRequest` and `UnwatchPullRequest`
   validate and round-trip, older bytes decode with an empty watch list and
   `watches_pull_requests = false`, lists of 21 entries fail validation, and
   both `Full` and `ViewAndApprove` away devices route watch commands through
   the hub and receive broadcast state updates.

### 5.7 PA-07: Check messages that an agent chose to send (`SYNC-245`)

1. Run the notice tests.

   ```sh
   cargo nextest run --locked -p horizon-core -p horizon-ui -- notice
   ```

   Result: All tests pass:
   - The scan of a session log gives one message for each successful call of the
     notification tool, and none for a refused call or a subagent.
   - The alert goes out at once, also while the away device is present. It has
     `kind = "notice"`, the panel ID and the cleaned text in the sealed body.
   - A message that is older than 600 seconds, empty, or already accepted gives
     no alert. Local input in the last 120 seconds gives no alert.
   - Quiet hours and the 12/hour cap hold the newest message of each agent.
   - `push-alerts.json` has the call ID and not the text.

2. On a home with a registered away device, ask a Claude Code agent to send a
   short message with its `PushNotification` tool. Do not touch the keyboard of
   the home for 2 minutes before this step.

   Result: The away device shows the text and the name of the agent in a few
   seconds.

### 5.8 PA-08: Check the `notify_person` tool (`SYNC-246`)

1. Run the tests of the tool.

   ```sh
   cargo nextest run --locked -p horizon-core -p horizon-ui -- notify notice
   ```

   Result: All tests pass:
   - The tool refuses an empty message and a message above 240 characters.
   - A shell panel, a mirror panel, a program outside Horizon, a Horizon that is
     not a home, a home without a registered device, and recent local input each
     get a refusal with a code.
   - An accepted message goes to the alert worker one time, with the name of its
     panel. `push-alerts.json` has the request ID and not the text.
   - A request in the queue wakes the host. A hidden window and a home without a
     window also answer it.

2. Start a private home without a window (`horizon home run`) and without a
   registered away device. In it, start a Codex panel and an Agy panel. Ask each
   agent to send a short message with `notify_person`.

   Result: Each agent finds the tool and gets `accepted` `false` with the code
   `no_device`.

3. On a home with a registered away device, ask a Codex agent and an Agy agent to
   send a short message with `notify_person`. Do not touch the keyboard of the
   home for 2 minutes before this step.

   Result: Each agent gets `accepted` `true`. The away device shows the text and
   the name of the agent in a few seconds.

## 6. Pass criteria

- Tasks `PA-01`, `PA-02`, `PA-03`, `PA-04`, `PA-05`, `PA-06`, and step 1 of
  `PA-07` and `PA-08` exit with status `0`.
- `<horizon_root>/push-alerts.json` uses mode `0600` on Unix, keeps
  unhandled prompts across reload, and stores no plain-text question text.
- Outbound pushes stay off until an away device sends `PushTargetRegister`.

## 7. Cleanup

1. Examine `git status` in the repository root.

   ```sh
   git status --short
   ```

   Result: Temporary test directories leave no files in the checkout.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
