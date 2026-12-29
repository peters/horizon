---
procedure: sync-stories
feature: Device Sync story list and story actions wire contract, hub relay, home publisher and note delivery (stories-v1)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync story list test procedure

This feature was removed on 29 December 2026. The procedure is a historical document.

## 1. Purpose

This procedure proves five behaviors of `stories-v1`:

- The wire contract accepts only valid story list and story action messages and
  raises `Welcome` to 64 capabilities while `Hello` stays at 32.
- The hub relays story list and story action requests in RAM only with its
  role, capability, timeout, validation and rate limits, and never resends an
  action on home reconnect.
- The home publisher answers `StoryListRequest` from an in-memory `StoryFeed`
  across two home processes, keeps closed panel stories after a restart, fits
  200 largest stories in under 50 ms and protects log privacy.
- Pure home rules validate agent presets, catalog models and efforts, canonical
  folder allowlists, bounded initial notes, 256/1-day result memory, start rate
  limits and the schema 3 to 4 migration.
- `StoryNoteDeliverer` delivers initial notes strictly as PTY input under
  `SYNC-183` checks (waiting for trust-folder prompts, committing `SENT` before
  Enter, resuming after restart, timing out to `NOT_SENT`), and the UI caller
  opens panels through the shared `CreatePanelAction` path.

## 2. Applicability

- Candidate: any build that changes `stories-v1` in
  `crates/horizon-sync-protocol/`, `crates/horizon-hub/`,
  `crates/horizon-core/` or `crates/horizon-ui/`.
- Platforms: Linux and macOS, automated checks only.
- This procedure does not test: a desktop UI view or an MCP tool. Horizon
  desktop has no view for `stories-v1` yet.

## 3. Safety

This procedure runs automated tests only. The tests use synthetic data, a
temporary SQLite file and a temporary loopback hub. They do not connect to a
real tailnet or a real home.

## 4. Equipment and preconditions

- One computer with the candidate checkout and the Rust toolchain.
- `cargo-nextest` is installed.

## 5. Setup

1. Open a shell in the candidate checkout.

   Result: `git rev-parse HEAD` shows the candidate commit.

## 6. Tasks

### 6.1 STORIES-01: Protocol wire format, limits and capability count

1. Run the `stories-v1` protocol tests:

   ```bash
   cargo nextest run --locked -p horizon-sync-protocol --test stories_v1
   ```

   Result: All 10 tests pass. They prove these results:

   - Envelope fields `131` and `132` encode and decode with fixed wire bytes.
   - A full `StoryRow` and loose agents round trip cleanly.
   - `Welcome` accepts up to 64 capabilities and refuses 65, while `Hello`
     accepts up to 32 and refuses 33.
   - Non-`OK` and `unchanged` replies reject rows, loose agents and
     `truncated`.
   - Every count and text bound applies, `words` and `newest_words` keep line
     breaks, `place` drops full folder paths, and unknown token counts clear.
   - Unknown enum values inside rows and loose agents become unspecified.
   - A reply above 768 KiB is refused, the largest fitted reply fits one frame,
     and eviction drops oldest finished rows, then oldest non-live rows, and
     shortens live rows without removing them.
   - A fitted reply stays within 768 KiB when the hub puts back the longest
     `request_id` (`u64::MAX`).

### 6.2 STORIES-02: Hub relay, capability negotiation and log privacy

1. Run the hub `stories-v1` relay integration tests:

   ```bash
   cargo nextest run --locked -p horizon-hub --test stories_relay
   ```

   Result: All 7 tests pass. They prove these results:

   - Two away devices with the same request ID each receive their own reply,
     `unchanged` relays cleanly, and SQLite receives zero writes.
   - Open story list and pull request list requests do not replace each other.
   - The hub refuses non-`Full` roles (`ROLE_DENIED`), missing capabilities,
     absent homes and disconnected homes (`UNAVAILABLE`).
   - Wrong-direction frames and foreign `node_id` replies close with
     `policy_violation`.
   - Newer requests replace older ones, unanswered requests time out, and the
     rate limit refuses excess requests.
   - Old peers stay within 32 `Welcome` capabilities without `stories-v1`, while
     peers with `stories-v1` receive more than 32 capabilities.
   - Hub logs contain no folder name and no story text.

2. Run the hub capability negotiation unit tests:

   ```bash
   cargo nextest run --locked -p horizon-hub --lib longest_welcome legacy_bytes
   ```

   Result: Both tests pass. They prove that a peer without `stories-v1`
   receives the exact `Welcome` bytes of earlier builds, while a peer with
   `stories-v1` receives `direct-desktop-v1`, `github-references-v1` and
   `stories-v1` together.

### 6.3 STORIES-03: Home feed, snapshot mapping, live facts and 50 ms budget

1. Run the home stories unit and service tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- stories
   ```

   Result: All unit tests pass. They prove these results:

   - `StorySnapshot` maps `place` to the last path segment, maps `OPENED` and
     `LINKED` pull requests with piece keys, keeps piece kind unspecified and
     `film` empty, marks unknown token totals with `known = false`, clears
     `panel_id` on ended agents, sends an unspecified state for a pull request
     that no GitHub list named, takes `has_picture` from the newest list, lets
     live board `NeedsYou` override stored
     lane state, enforces protocol list limits and starts each process at a
     distinct 63-bit revision.
   - The stories worker builds zero snapshots while no reader holds the feed,
     builds the initial snapshot on the first request after `Loading`, reports
     `Off` for a newer schema version, rate-limits rebuilds to once per second,
     keeps `revision` unchanged when content does not change and writes zero
     SQLite rows for `LivePanels`.
   - `StoriesNodeService` answers `Loading`, `Off`, `None`, `Ready` and
     `unchanged`, fits 200 largest-size stories in under 50 ms and logs only
     operation, status, counts and encoded byte size.

2. Run the UI live-facts and background work guard tests:

   ```bash
   cargo nextest run --locked -p horizon-ui -- stories
   cargo nextest run --locked -p horizon-ui --test background_work_guard
   ```

   Result: All tests pass. They prove that an unchanged board sends zero
   `LivePanels` updates, changes throttle to at most once each second across
   all panels, live `NeedsYou` and loose panels reach `StoryFeed`, and no raw
   wall-clock timer or raw thread spawn bypasses `BackgroundWork`.

### 6.4 STORIES-04: End-to-end hub, publisher and restart of the home

1. Run the end-to-end `stories-v1` integration test:

   ```bash
   cargo nextest run --locked -p horizon-core --test sync stories
   ```

   Result: The test passes. It uses synthetic stories. It starts two homes one
   after the other in the test process, and proves these results:

   - A peer with `stories-v1` receives `OK` with the story row, last-segment
     `place`, live `NEEDS_YOU` state, live context tokens and loose open agent.
   - A repeat request with matching `known_revision` returns `unchanged = true`
     with empty rows and empty loose agents.
   - After the panel closes and a second home starts with the same
     `stories.sqlite`, the first request returns `LOADING`, the retry returns
     `OK` with a different `revision`, and the closed panel's story stays with
     an empty `panel_id`.
   - An old peer without `stories-v1` stays within 32 `Welcome` capabilities
     and receives `UNAVAILABLE` for a story list request.
   - A publisher without a `StoryFeed` does not advertise `stories-v1` and
     requests receive `UNAVAILABLE`.

### 6.5 STORIES-05: Action wire contract, `Hello.more_capabilities` and hub relay (`SYNC-227`, `SYNC-229`)

1. Run the protocol and hub story tests:

   ```bash
   cargo nextest run --locked -p horizon-sync-protocol --test stories_v1
   cargo nextest run --locked -p horizon-hub --test stories_relay
   cargo nextest run --locked -p horizon-hub --lib sync_hello_forty_capabilities
   ```

   Result: All protocol and hub tests pass. They prove these results:

   - Fields `133` and `134`, `StoryActionStatus`, `StoryAgentNote` (with
     unknown values mapping to `NONE`) and `Hello.more_capabilities` (field
     `13`) encode, split, validate and decode cleanly, and an older peer
     decoding without field `13` still receives a valid first list of 32 names.
   - A 40-capability `Hello` round-trips through a real hub handshake with all
     40 names known to the hub.
   - Bad `action_id` length, empty or oversized `words`, and `runpod_usd` above
     1,000 return `INVALID` before hub rate counting or relay.
   - `story-actions-v1` requires both `stories-v1` and `story-actions-v1` on
     the device and home (`UNAVAILABLE` when missing), non-`Full` roles receive
     `ROLE_DENIED`, wrong-direction frames close with `policy_violation`, and
     disconnected homes do not receive resent actions after reconnect.

### 6.6 STORIES-06: Schema 3 to 4 migration, pure action rules and model arguments (`SYNC-230`, `SYNC-232`)

1. Run the pure rules, migration and argument builder tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- stories::tests::actions
   cargo nextest run --locked -p horizon-core -- stories::tests::migration
   cargo nextest run --locked -p horizon-core -- stories::tests::snapshot
   cargo nextest run --locked -p horizon-core -- agent_model_args
   ```

   Result: All tests pass. They prove these results:

   - A real schema 3 database upgrades to schema 4 and keeps all rows. A step
     with an SQL error leaves the database at schema 3.
   - `apply_agent_model_args` builds exact model and effort argument lists for
     Claude, Codex and Agy and replaces preset model flags without changing
     permission flags.
   - Settings validation refuses missing agent presets (`AGENT_MISSING`),
     catalog-absent models, mismatched efforts, `FAST` speed and excess
     `runpod_usd` (`INVALID`).
   - `FolderGrantTracker` stores raw paths without filesystem calls and removes
     them when a connection ends; `resolve_allowed_folder` rejects unnamed
     paths, outside folders and escaping symlinks (`BAD_FOLDER`).
   - Note builder keeps all lines of the person's sanitized words (up to 2,000
     characters, never cut by a line limit) followed by at most 7 metadata
     lines within 4,000 characters, applies the switch table, cut mark and
     sanitization of escape characters, bracketed-paste ends and leading `-`.
   - `hand_over` saves `newest_words` (with `newest_words_cut`) so words stay
     in the story even after `NOT_SENT`.
   - `build_loose_agents` omits panels with attention `Exited` while each story
     row keeps the state of its lane.
   - Result memory retains 256 entries for 1 day, deduplicates concurrent equal
     requests and enforces per-device start rate limits (6/min, 30/hr).

### 6.7 STORIES-07: Initial note delivery and restart recovery (`SYNC-231`)

1. Run the note delivery tests against live agent screens:

   ```bash
   cargo nextest run --locked -p horizon-core -- story_note
   ```

   Result: All 3 tests pass. They prove these results:

   - While a trust-folder prompt is open, the note waits and writes zero bytes;
     once the agent waits with an empty field, the paste goes out, field proof
     completes, `waiting -> sent` commits and clears `note_text` before Enter,
     and the note never sends twice.
   - A home restart between `start` and note delivery reloads the persisted
     waiting note and delivers it once.
   - After 3 minutes (`NOTE_TIMEOUT_MS`), on an unreadable agent, or when Enter
     did not go out after the commit, the home
     marks `note = NOT_SENT` and sets story `waits` to
     `"Open the agent and send the note"`.

### 6.8 STORIES-08: End-to-end story actions and shared UI panel creation (`SYNC-230`, `SYNC-232`)

1. Run the end-to-end action test and UI caller tests:

   ```bash
   cargo nextest run --locked -p horizon-core --test sync stories
   cargo nextest run --locked -p horizon-ui -- stories
   cargo nextest run --locked -p horizon-ui --test background_work_guard
   ```

   Result: All tests pass. They prove these results:

   - End-to-end requests through hub, publisher and stories worker exercise
     every status (`OK`, `LOADING`, `NOT_FOUND`, `AGENT_MISSING`, `BAD_FOLDER`,
     `ROLE_DENIED`, `UNAVAILABLE`, `INVALID`), `folder-list-v1` grants,
     concurrent deduplication, repeat after lost answer, `settings`,
     `make_from_panel`, `hand_over`, and home restart recovery.
   - The UI caller opens panels through the shared `CreatePanelAction` path
     with replaced model flags and preserved permission flags, keeps failed
     starts with `waits`, and promotes loose panels using panel name and newest
     ask.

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
