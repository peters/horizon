# Persistent story store on a Device Sync home

Accepted on 2026-12-28.

## Context

A person asks an agent for a task, and the agent works on it in one or more
sessions. When the panel closes or Horizon stops, Horizon forgets the request,
the plan and the result. A story is one task that the person asked for. A
Device Sync home must keep each story after the panel, the session and the
process end, so a later message can send recent stories to an away device.

This change stores stories on the home. No UI element shows stories yet. The
automated test procedure lives at
[stories-store.md](../testing/procedures/stories-store.md).

## Decision

The home records stories from `AgentWhy` summaries and turn-ledger session
metadata in `crates/horizon-core/src/stories/` and
`crates/horizon-ui/src/app/stories.rs`.

### Storage, format and recovery

- **Location and permissions.** The store lives at
  `<horizon home>/stories.sqlite` (`HorizonHome::stories_path`). Horizon creates
  the file with mode `0600` in a private directory, enables SQLite WAL mode and
  sets `PRAGMA user_version = 2`.
- **Newer schema version.** If `stories.sqlite` has `user_version > 2`, Horizon
  inspects the file read-only, logs one warning, disables story writes and
  never opens the file for writing or deletes it.
- **Schema 1 to 2 migration.** Before migration, Horizon writes a one-time
  backup `stories.sqlite.v1` with mode `0600` through SQLite `VACUUM INTO`
  (never a plain copy of a WAL file). Then Horizon runs the schema 1 to 2
  migration in one `Immediate` transaction. Any backup or SQL error leaves
  `stories.sqlite` at schema 1 and disables recording.
- **Damaged file.** If `stories.sqlite` is corrupt or does not match the v1 or
  v2 schema, Horizon moves the database and its journal files one time to
  `stories.sqlite.damaged-<unix seconds>` and starts an empty v2 store.
- **Crash recovery on open.** When `StoryStore::open` opens the database, it
  ends every live session row with `ended_ms = last_ms` in one transaction and
  leaves `stories` untouched. A panel that disappeared during a crash no longer
  blocks eviction. The next observation of a surviving panel reopens its row
  (`ended_ms = NULL`) and does not change story text or story timestamps.
- **Tables and identifier.** Table `stories` holds `id`, `title`, `words`,
  `newest_words`, `words_cut`, `newest_words_cut`, `slug`, `folder`, `state`,
  `next`, `waits`, `plan`, `created_ms`, `updated_ms` and `finished_ms`. Table
  `story_sessions` holds `story_id`, `agent`, `session_id`, `panel`,
  `first_ms`, `last_ms`, `ended_ms`, token counters (`base_*`, `newest_*`,
  `sum_*` with suffixes `input`, `cache_write`, `cache_read`, `output`) and
  `tokens_complete`. Table `story_prs` holds `story_id`, `repository`
  (`COLLATE NOCASE`), `number`, `source`, `step_key`, `first_ms`, `title`,
  `branch`, `state`, `created_ms`, `updated_ms` and `finished_ms`, with primary
  key `(repository, number)`. Table `story_pieces` holds `id`, `story_id`,
  `kind` (`step` or `pull_request`), `step_key`, `repository`, `number`,
  `title`, `finished_ms`, `tokens_*`, `tokens_known` and `position`. Table
  `story_steps` holds `story_id`, `step_key`, `started_ms` and `started_*`
  token columns. All child tables use `ON DELETE CASCADE`. Column `plan` stores
  the steps and marks as JSON. Each story `id` and piece `id` is 32 random
  lowercase hexadecimal characters made by the home.

### Bounds and eviction

- **Field caps.** Story title has a cap of 120 characters. Pull request and
  piece titles have a cap of 200 characters. Pull request head branch has a cap
  of 96 characters. `words` and `newest_words` have a cap of 2,000 characters
  each, cut on a Unicode character boundary with boolean cut flags
  (`words_cut`, `newest_words_cut`). A plan holds at most 10 steps of 120
  characters for text and note. `next` and `waits` have a cap of 400 characters
  each.
- **Per-story bounds.** Each story keeps at most 64 pull requests and 64
  finished pieces. Above the cap, the oldest finished rows leave first. A pull
  request that the cap would remove again at once is not added, so a session
  that still names it causes no write and does not move the story. The piece of
  a step that is in the plan does not leave, because the next pass would make
  it again with a new time.
- **Retention limit.** The store keeps at most 2,000 stories. Above that cap,
  Horizon deletes the oldest finished story without a live session first, then
  the oldest unfinished story without a live session. A story with a live
  session (`ended_ms IS NULL`) never goes, even above 2,000 stories.

### Identity rules

`decide_story` in `crates/horizon-core/src/stories/identity.rs` is a pure
function that maps known stories and new panel facts:

0. **Known session ID required.** Horizon records nothing for a panel until its
   session ID is non-empty. `decide_story` returns `NoChange` when `session_id`
   is empty or blank, so a panel cannot create a duplicate story before its
   session ID arrives.
1. No ask and no lane give no story.
2. When a session has a story without a slug and its first lane arrives, that
   same story gets the slug, title, state and plan.
3. When a session has a story with the same slug, that same story updates. If
   its session row ended earlier, that row reopens (`ended_ms = NULL`) and any
   other live story row of the same session ends at that time.
4. When the slug changes in a session, Horizon creates a new story whose
   `words` are the newest ask at that time. The old story stays as it was, and
   the live session row of the old story ends at that time so old stories do
   not stay live forever.
5. When a panel has a story with the same slug and the session ID changes
   (clear, restart or resume), Horizon updates that same story, adds a new
   session row and sets `ended_ms` on the earlier live session row of that
   panel. The ask of the new session usually comes before its lane, so rule 1
   has then made a story without a slug for it. That early story goes into the
   continued story in the same transaction: its session row moves and keeps its
   start time and its token counters, its pull requests and pieces move too,
   its newest ask becomes `newest_words`, and its own row is deleted. Only a
   story without a slug and without another session goes in.
6. The same slug in a different panel never joins. A slug is free text, so a
   wrong join is worse than two stories.
7. A gone lane or an empty `AgentWhy` changes nothing and does not end a story.

Title uses the lane title when present, else the first non-empty line of
`words`. State uses the lane state (`needs_you`, `working`, `waits`, `parked`,
`done`), else `none`. `finished_ms` is set when state becomes `done` and
cleared when state leaves `done`.

`stories.updated_ms` changes only when story content changes (`title`, `words`,
`newest_words`, `slug`, `folder`, `state`, `next`, `waits` or `plan`), or when
a new pull request or a new finished piece joins the story. Token total updates
and new, reopened or ended session rows leave `stories.updated_ms` unchanged,
so they do not reorder `StoryStore::recent`.

### Pull request joins, finished pieces and token totals

Pure functions in `crates/horizon-core/src/stories/pieces.rs` decide how
session pull requests, GitHub pull request snapshots and session token totals
map onto stories:

1. **Which story.** Each `story_sessions` row covers the time from `first_ms`
   to `ended_ms` (or open-ended when `ended_ms` is `NULL`). The first story of
   a session also covers times before `first_ms`. A pull request joins the
   story of its session that covers `first_seen_at_ms`; without a time, it
   joins the live story.
2. **Evidence and freshness.** `Opened` pull requests join immediately.
   `Linked` pull requests join only when the home GitHub list knows the pull
   request, `first_seen_at_ms` is at most 10 minutes after `created_ms`, and no
   other known session linked or opened it earlier. Undecided `Linked` entries
   re-evaluate when a new GitHub list arrives.
3. **Single owner.** Each `(repository, number)` belongs to at most one story
   (with ASCII case-insensitive repository comparison). `Opened` wins over
   `Linked`, also later, and moves the pull request to the opening story. Two
   `Opened` claims pick the earliest.
4. **Repository required.** Pull requests without a repository are skipped.
5. **Step link.** At join time, if `first_seen_at_ms` is at most 10 minutes
   old and the plan has exactly one `working` step, the pull request records
   that step key. Zero or multiple `working` steps record no step key.
6. **Finished pieces.**
   - A `done` step makes one `step` piece with its text as title and a stable
     random ID. The step key trims whitespace, collapses inner spaces to one
     space and converts to lower case. The same key never makes a second piece.
     When a step stays in the plan and leaves `done`, its piece is removed.
     When a step leaves the plan, its piece stays.
   - A `merged` pull request without a step key makes one `pull_request` piece
     with the pull request title. A `merged` pull request with a step key
     belongs to that step piece.
   - When the 64 pull request cap removes a `merged` pull request, its piece
     stays. When the pull request moves to another story, its piece leaves the
     earlier story.
   - A `closed` pull request that was not merged makes no piece.
   - Pieces sort by `finished_ms`, then plan position, then ID. Multiple steps
     that arrive already `done` share one timestamp and keep plan order.
7. **Story tokens.** Each session row computes `sum + (newest - base)`. The
   first story of a session starts at zero (`base = 0`). A later story of the
   same session starts at the prior story's newest count. A row reports `None`
   ("not known", never zero) until a total arrives. When a total goes down, the
   row adds `(newest - base)` to `sum` and uses the new count as the new start.
8. **Piece tokens.** When a step enters `working` for the first time,
   `story_steps` stores the story's token total at that time. When the step
   becomes `done`, the piece stores the difference. If either end is not known,
   piece tokens stay `None`.

### Worker thread, scope and privacy

- **Single writer thread.** `StoryRecorder` owns one worker thread started with
  `BackgroundWork::spawn_service` under `WorkSource::Stories`. The UI thread
  sends events with non-blocking `try_send` on a bounded channel of 256 slots
  only when a panel's cached value changes, when a panel leaves the board, when
  the board is replaced or when its session ends. The end of a session goes out
  one time, also when the next session of the panel has no ask yet. A session
  that comes back after its end is sent again, so its row opens again.
- **Session work facts.** After `PanelObserved` in the same UI pass, the home
  sends `StoryEvent::SessionWork(Box<SessionWorkFacts>)` with the session's
  `SessionPullRequests`, `Option<TokenTotals>` (main session plus helper
  totals, read from `AttentionState` without re-reading transcripts) and
  completeness flag. It sends immediately when pull requests or the plan
  change, at most once in 60 seconds per panel for token-only changes, and
  sends nothing on an unchanged board. The worker caches the newest
  `SessionWorkFacts` for at most 256 panels and replays them after any
  `PanelObserved` that creates or updates a story.
- **GitHub pull request slot.** `PullRequestsNodeService` queries `createdAt`
  in its home-only GraphQL query (not on the sync wire). When a list finishes
  as `Loaded`, it writes the needed fields into one shared
  `PullRequestListSlot` (newest wins) and wakes the stories worker with an
  empty `StoryEvent::PullRequestsUpdated` event. A full channel loses nothing
  because the slot stays populated and the worker drains it on every wakeup. No
  extra `gh` call starts for stories.
- **Full channel.** When the channel is full, `StoryRecorder` marks that panel
  in memory with its newest state and retries on a later pass. A new
  observation of the panel drops an unsent end that is older than it. No send
  waits on the UI thread.
- **Normal exit.** `StoryRecorder::shutdown` closes the channel and waits at
  most 2 seconds (`STORY_EXIT_FLUSH_TIMEOUT`) for queued events to write. Events
  that do not finish in 2 seconds are not saved.
- **No duplicate writes.** Two equal events produce `StoryDecision::NoChange`
  and perform zero SQLite writes.
- **Home only.** Only a Device Sync home (desktop home or `horizon home`)
  records stories. An away device never starts the worker and never creates
  `stories.sqlite`. A desktop that is not a home returns early from
  `poll_home_mode` in `crates/horizon-ui/src/app/sync/home_ctrl.rs`, never runs
  `refresh_agent_why_for_sync` and starts no conversation read for stories.
- **No story text in logs.** Logs and errors record story IDs and counts only,
  never story words, titles, slugs, folders, plans, wait text, branch names or
  repository names.
- **Read API.** `StoryStore::recent(limit)` returns stories with their linked
  sessions, joined pull requests, finished pieces and token totals ordered by
  newest change first, using a fixed set of 4 SQLite queries.

### Limits

- `stories.sqlite` stores words that the person sent to an agent.
  `docs/review/trust-boundaries/agent-work-ledger.md` records this boundary,
  who can read the file and how to delete it.
- An agent that never reports a session ID has no story.
- Horizon does not redact secrets from user prompts before it writes
  `stories.sqlite`.
- An abrupt process crash can lose events still in the bounded channel.

## Verification

Follow [the stories store test procedure](../testing/procedures/stories-store.md)
on Linux or macOS (no external service or credential is needed):

```bash
cargo nextest run -p horizon-core -- stories
cargo nextest run -p horizon-ui -- stories
cargo nextest run -p horizon-ui --test background_work_guard
```

| ID | Rule and expected result | Regression test |
|---|---|---|
| STR-1 | Every identity rule (1 through 7), title fallback, `finished_ms` set and clear, and plan step marks match the decision table. | `stories::tests::identity::identity_table_covers_every_rule`, `stories::tests::identity::rule_2_preserves_plan_steps_and_marks` |
| STR-2 | An empty or blank session ID returns `NoChange`, writes nothing and creates no duplicate story before the real session ID arrives. | `stories::tests::identity::empty_session_id_returns_no_change`, `stories::tests::store::empty_session_id_writes_nothing`, `app::stories::tests::desktop_home_waits_for_session_id_and_avoids_duplicate_slugless_story` |
| STR-3 | Equal observations produce `NoChange` and zero SQLite writes. | `stories::tests::identity::equal_facts_produce_no_change`, `stories::tests::store::equal_events_write_nothing` |
| STR-4 | When a store opens, stale live session rows end with `ended_ms = last_ms` in one transaction so gone panels can evict; surviving panels reopen their row and keep story text, `updated_ms` and `recent` order unchanged. | `stories::tests::store::open_ends_stale_live_sessions_and_reopening_keeps_story_order`, `stories::tests::identity::reopening_or_attaching_session_without_content_change_keeps_updated_ms` |
| STR-5 | `updated_ms` changes only on content changes; new, reopened or ended session rows alone keep `updated_ms` and `recent` order unchanged and can update `last_ms`. | `stories::tests::store::session_lifecycle_alone_does_not_change_updated_ms_or_recent_order` |
| STR-6 | A slug change in the same session (rule 4) ends the earlier story's live row so it can evict; when the session returns to an earlier slug (rule 3), its row reopens and the other live story row ends. | `stories::tests::identity::returning_to_earlier_slug_ends_active_story_and_reopens_earlier_row`, `stories::tests::store::slug_change_ends_earlier_story_row_and_returning_reopens_it` |
| STR-7 | New store uses mode `0600`, WAL, `user_version = 2` and random 32-hex IDs; field bounds cut on UTF-8 character boundaries and set cut flags. | `stories::tests::store::store_creates_private_wal_v1_database_with_random_32_hex_id`, `stories::tests::store::bounds_cut_text_at_character_boundaries_and_set_cut_flags` |
| STR-8 | A newer schema version is never opened for writing, never deleted, logs once and records nothing; a damaged file moves one time to `stories.sqlite.damaged-<unix seconds>`. | `stories::tests::store::newer_schema_version_is_never_opened_for_writing_or_deleted`, `stories::tests::worker::worker_logs_newer_schema_version_once_and_records_nothing`, `stories::tests::store::damaged_file_is_moved_aside_once_and_replaced_by_empty_store` |
| STR-9 | Eviction above the cap deletes oldest finished stories without a live session first, then oldest unfinished stories without a live session, and never deletes a story with a live session. | `stories::tests::store::eviction_drops_oldest_finished_then_oldest_without_live_session_and_keeps_live_stories` |
| STR-10 | A full bounded channel marks the panel without a UI wait and persists its newest value; normal exit stops after the bounded timeout when the writer blocks. | `stories::tests::worker::full_channel_marks_panel_and_loses_no_last_value`, `stories::tests::worker::full_channel_drops_an_unsent_end_when_the_panel_is_observed_again`, `stories::tests::worker::exit_flush_respects_timeout_limit` |
| STR-11 | A story survives panel close and a store restart; a replaced board ends the live session rows of its panels; a replaced session ends exactly one time before the first ask of the next session, and opens again when it comes back; an away device records nothing and creates no `stories.sqlite`; a non-home desktop does not run `poll_home_mode` or start any conversation read. | `stories::tests::store::story_survives_closed_panel_and_new_start_of_store`, `app::stories::tests::desktop_home_records_story_session_end_and_survives_panel_close`, `app::stories::tests::replacing_the_board_ends_the_live_sessions_of_its_panels`, `app::stories::tests::a_replaced_session_ends_one_time_before_the_first_ask_of_the_next_session`, `app::stories::tests::away_device_records_nothing_and_creates_no_stories_file`, `app::stories::tests::non_home_desktop_does_not_run_home_why_pass_or_start_conversation_read` |
| STR-12 | No story text, PR title, branch name or repository name appears in `tracing` logs across writes, eviction and recovery; worker registration passes the `BackgroundWork` source guard. | `stories::tests::worker::no_story_text_appears_in_tracing_logs`, `background_work_guard` |
| STR-13 | After a clear, a restart or a resume, an ask that comes before the lane leaves exactly one story. The session row keeps the time of the ask, and the pull requests, pieces and tokens move with it. A story of another session or panel does not change. | `stories::tests::store::an_ask_before_the_lane_of_a_new_session_leaves_one_story`, `stories::tests::identity::rule_5_takes_the_early_story_of_the_new_session_and_no_other`, `stories::tests::work::an_absorbed_story_gives_its_pull_requests_pieces_and_tokens_to_the_continued_story` |
| STR-14 | Pure join rules (1 through 5) route PRs by session time span, enforce `Opened` over `Linked`, 10-minute `Linked` freshness, single owner, repository requirement and single `working` step link. | `stories::tests::pieces::rule_1_story_selection_table`, `stories::tests::pieces::rule_2_3_4_pr_join_table`, `stories::tests::pieces::rule_5_step_attachment_table` |
| STR-15 | Pure piece and token rules (6 through 8) derive step and merged-PR pieces, keep stable IDs and plan order, handle decreasing totals and compute piece token deltas or `None`. | `stories::tests::pieces::rule_6_pieces_table`, `stories::tests::pieces::rule_7_story_tokens_table`, `stories::tests::pieces::rule_8_piece_tokens_table`, `stories::tests::pieces::pr_eviction_drops_oldest_finished_first_then_oldest_unfinished` |
| STR-16 | Schema 1 to 2 migration creates a one-time mode `0600` backup `stories.sqlite.v1` through `VACUUM INTO`, preserves all v1 rows and rolls back cleanly on failure while disabling worker writes. | `stories::tests::migration::migration_from_real_schema_v1_creates_private_v1_backup_and_preserves_data`, `stories::tests::migration::migration_failure_leaves_database_at_v1_and_worker_records_nothing` |
| STR-17 | Store enforces case-insensitive PR primary keys, 64-PR and 64-piece bounds, 200-character titles, `ON DELETE CASCADE`, a finished piece that stays when the cap removes its pull request, zero writes on equal work or PR list events, `updated_ms` rules and fixed 4-query `recent` loads. | `stories::tests::work::store_joins_prs_tokens_and_pieces_and_enforces_case_insensitive_pk_and_bounds`, `stories::tests::work::a_pull_request_that_the_cap_removed_keeps_its_piece`, `stories::tests::work::equal_work_and_pr_list_events_write_nothing_and_updated_ms_rules`, `stories::tests::work::recent_loads_stories_with_fixed_number_of_queries` |
| STR-18 | `PullRequestListSlot` applies newest-wins semantics; `PullRequestsNodeService` queries `createdAt` and publishes loaded rows to the slot; full channels lose no PR list update and worker replays cached `SessionWorkFacts` (bounded to 256 panels) after `PanelObserved`. | `stories::tests::work::pull_request_list_slot_newest_wins_and_take_if_newer`, `sync::pull_requests_node::tests::gh_process::sync_pull_requests_node_publishes_loaded_rows_with_created_ms_to_story_slot`, `stories::tests::worker::full_channel_never_loses_pull_request_slot_update`, `stories::tests::worker::worker_caches_session_work_before_story_and_bounds_to_256_panels` |
| STR-19 | UI pass sends `SessionWork` after `PanelObserved` with main and helper tokens, sends immediately on PR or plan change, throttles token-only updates to once in 60 seconds per panel and sends nothing on an unchanged board. | `app::stories::tests::session_work_sends_after_panel_observed_with_helpers_and_throttles_token_only_changes` |
