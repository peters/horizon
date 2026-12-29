---
procedure: stories-store
feature: Persistent story store on a Device Sync home
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Stories store test procedure

This feature was removed on 29 December 2026. The procedure is a historical document.

## 1. Purpose

This procedure proves that a Device Sync home records stories from agent panels
and lanes in `stories.sqlite`. It proves identity rules, pull request joins,
finished pieces, token totals, schema 1 to 2 migration, crash recovery,
`updated_ms` order, bounds, eviction and log safety. It also proves that an
away device and a non-home desktop record nothing and start no conversation
read for stories.

## 2. Applicability

- Candidate: any build that changes `crates/horizon-core/src/stories/`,
  `crates/horizon-ui/src/app/stories.rs`, `crates/horizon-ui/src/app/stories/`,
  or story wiring in `crates/horizon-ui/src/app/`.
- Platforms: Linux and macOS, automated checks only.
- This procedure does not test: a view of stories. Horizon has no story view
  yet.

## 3. Safety

This procedure runs automated tests only. The tests use temporary directories
and made-up prompts such as `example/board`. They do not read user sessions or
touch `<horizon home>/stories.sqlite`. No step starts a network service.

## 4. Equipment and preconditions

- One computer with the candidate checkout and the Rust toolchain.
- `cargo-nextest` is installed.

## 5. Setup

1. Open a shell in the candidate checkout.

   Result: `git rev-parse HEAD` shows the candidate commit.

## 6. Tasks

### 6.1 STORIES-01: Core store, identity, recovery and worker

1. Run the core story tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- stories
   ```

   Result: All tests pass. They prove these results:

   - Every identity rule (1 through 7) matches the decision table, and an empty
     or blank session ID returns `NoChange` and writes nothing.
   - Equal observations return `NoChange` and do zero SQLite writes.
   - New stores use mode `0600`, WAL mode, `user_version = 2` and random
     32-character hexadecimal IDs.
   - Text bounds cut on Unicode character boundaries and set cut flags.
   - A newer schema version is never opened for writing, never deleted, logs
     one warning and records nothing.
   - A damaged file moves one time to `stories.sqlite.damaged-<unix seconds>`
     and an empty store starts.
   - When the store opens, stale live session rows end with
     `ended_ms = last_ms` in one transaction. A later observation reopens the
     row and does not change story text or story timestamps.
   - `updated_ms` changes only when story content changes. A new, reopened or
     ended session row does not change `updated_ms` or `recent` order.
   - A slug change in the same session ends the earlier story row. When the
     session returns to the earlier slug, that row reopens and the active story
     row ends.
   - After a clear, an ask that comes before the lane leaves one story. The
     session row keeps the time of the ask.
   - Eviction above the cap deletes oldest finished stories without a live
     session first, then oldest unfinished stories without a live session, and
     never deletes a story with a live session.
   - A full bounded channel marks the panel without a UI wait and saves its
     newest value. Normal exit stops at the bounded timeout when the writer
     blocks.
   - No story text appears in `tracing` logs across writes, eviction and
     recovery.

### 6.2 STORIES-02: UI home recording and worker registration

1. Run the UI story tests:

   ```bash
   cargo nextest run --locked -p horizon-ui -- stories
   ```

   Result: All tests pass. They prove these results:

   - A desktop home records stories, marks session end when a panel closes and
     keeps stories across a store restart.
   - A desktop home waits until a panel has a non-empty session ID, so an early
     ask without a lane creates no duplicate story.
   - A replaced session ends one time, also before the first ask of the next
     session. It opens again when the panel returns to it.

2. Run the background work source guard:

   ```bash
   cargo nextest run --locked -p horizon-ui --test background_work_guard
   ```

   Result: All tests pass. `WorkSource::Stories` is registered and no
   untracked writer thread starts.

### 6.3 STORIES-03: Away device and non-home desktop boundaries

1. Run the away device and non-home desktop tests:

   ```bash
   cargo nextest run --locked -p horizon-ui -- away_device_records_nothing_and_creates_no_stories_file non_home_desktop_does_not_run_home_why_pass_or_start_conversation_read
   ```

   Result: Both tests pass. They prove what an away device and a non-home
   desktop must not do:

   - An away device never starts the stories worker and never creates
     `stories.sqlite`.
   - A desktop with sync off, in away mode or with home mode disabled never
     runs `poll_home_mode` or `refresh_agent_why_for_sync`, starts no
     conversation read for stories, starts no stories worker and creates no
     `stories.sqlite`.

### 6.4 STORIES-04: Pull request joins, pieces, tokens and schema 1 to 2 migration

1. Run the core join, piece, token and migration tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- stories::tests::pieces stories::tests::migration stories::tests::work sync::pull_requests_node::tests::gh_process::sync_pull_requests_node_publishes_loaded_rows_with_created_ms_to_story_slot
   ```

   Result: All tests pass. They prove these results:

   - Pure join rules (1 through 5) route pull requests by session time span,
     enforce `Opened` over `Linked`, apply the 10-minute `Linked` freshness
     limit, skip pull requests without a repository and attach the single
     `working` step key.
   - Pure piece and token rules (6 through 8) derive step pieces and merged
     pull request pieces, keep stable IDs and plan order, keep token sums across
     counter decreases and compute piece token differences or `None`.
   - Schema 1 to 2 migration creates one mode `0600` backup `stories.sqlite.v1`
     through SQLite `VACUUM INTO`, preserves all v1 rows and rolls back cleanly
     on failure while disabling worker writes.
   - The store enforces ASCII case-insensitive pull request keys, 64-entry
     bounds, 200-character titles, cascade deletes, zero writes on equal
     events, `updated_ms` rules and fixed 4-query `recent` loads.
   - `PullRequestsNodeService` queries `createdAt` and publishes loaded lists
     into `PullRequestListSlot`.

2. Run the UI session work pass test:

   ```bash
   cargo nextest run --locked -p horizon-ui -- app::stories::tests::session_work_sends_after_panel_observed_with_helpers_and_throttles_token_only_changes
   ```

   Result: The test passes. The UI pass sends `SessionWork` after
   `PanelObserved` with combined main and helper tokens, sends immediately on
   pull request or plan changes, throttles token-only updates to once in 60
   seconds per panel and sends nothing on an unchanged board.

## 7. Pass criteria

- Each task gives its result.
- No test is skipped, unless its `ignore` text names the reason.

## 8. Cleanup

1. Remove the build output if you do not use the checkout again.

   Result: `git status --short` shows no file from this procedure.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../../../testing/reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
