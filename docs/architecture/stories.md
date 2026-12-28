# Persistent story store on a Device Sync home

Accepted on 2026-12-28.

## Context

A person asks an agent for a task, and the agent works on it in one or more
sessions. When the panel closes or Horizon stops, Horizon forgets the request,
the plan and the result. A story is one task that the person asked for. A
Device Sync home must keep each story after the panel, the session and the
process end, so a later message can send recent stories to an away device.

This change stores stories on the home, answers `stories-v1` list requests
(`SYNC-228`), and executes `story-actions-v1` actions (`SYNC-229`..`SYNC-232`)
over Device Sync. No desktop UI view shows stories yet. The automated test
procedures live at
[stories-store.md](../testing/procedures/stories-store.md) and
[sync-stories.md](../testing/procedures/sync-stories.md).

## Decision

The home records stories from `AgentWhy` summaries and turn-ledger session
metadata in `crates/horizon-core/src/stories/` and
`crates/horizon-ui/src/app/stories.rs`.

### Storage, format and recovery

- **Location and permissions.** The store lives at
  `<horizon home>/stories.sqlite` (`HorizonHome::stories_path`). Horizon creates
  the file with mode `0600` in a private directory, enables SQLite WAL mode and
  sets `PRAGMA user_version = 5`.
- **Newer schema version.** If `stories.sqlite` has `user_version > 5`, Horizon
  inspects the file read-only, logs one warning, disables story writes and
  never opens the file for writing or deletes it.
- **Schema migrations.** Schema migrations run as an ordered list of
  version-independent steps from version 1 onward. Before migrating from schema
  1, Horizon writes a one-time backup `stories.sqlite.v1` with mode `0600`
  through SQLite `VACUUM INTO` (never a plain copy of a WAL file). All pending
  steps run in one `Immediate` transaction, and any error rolls back completely.
  The step from schema 2 to 3 (`migrate_add_pr_media_presence`) adds
  `has_film` and `has_picture` (`unknown`, `no`, `yes`) to `story_prs` so
  finished stories keep film and still-picture presence after restarts or after
  a pull request leaves the 14-day GitHub list. A GitHub list that knows more
  (`yes` or `no`) replaces the stored value.
  The step from schema 3 to 4 (`apply_actions_migration`) adds
  `stories.settings`, `story_sessions.lane_slug`, `story_notes` and
  `story_action_results`.
  The step from schema 4 to 5 (`migrate_add_story_shows`) adds table
  `story_shows` and extends `story_pieces` to accept kind `show` with a
  `show_key` column.
- **Damaged file.** If `stories.sqlite` is corrupt or does not match a known
  schema version, Horizon moves the database and its journal files one time to
  `stories.sqlite.damaged-<unix seconds>` and starts an empty store at the
  current schema version.
- **Crash recovery on open.** When `StoryStore::open` opens the database, it
  ends every live session row with `ended_ms = last_ms` in one transaction and
  leaves `stories` untouched. A panel that disappeared during a crash no longer
  blocks eviction. The next observation of a surviving panel reopens its row
  (`ended_ms = NULL`) and does not change story text or story timestamps.
- **Tables and identifier.** Table `stories` holds `id`, `title`, `words`,
  `newest_words`, `words_cut`, `newest_words_cut`, `slug`, `folder`, `state`,
  `next`, `waits`, `plan`, `created_ms`, `updated_ms`, `finished_ms` and
  `settings` (JSON). Table `story_sessions` holds `story_id`, `agent`,
  `session_id`, `panel`, `first_ms`, `last_ms`, `ended_ms`, token counters
  (`base_*`, `newest_*`, `sum_*` with suffixes `input`, `cache_write`,
  `cache_read`, `output`), `tokens_complete` and `lane_slug`. Table `story_prs`
  holds `story_id`, `repository` (`COLLATE NOCASE`), `number`, `source`,
  `step_key`, `first_ms`, `title`, `branch`, `state`, `created_ms`,
  `updated_ms`, `finished_ms`, `has_film` and `has_picture`, with primary key
  `(repository, number)`.
  Table `story_pieces` holds `id`, `story_id`, `kind` (`step`,
  `pull_request` or `show`), `step_key`, `repository`, `number`, `show_key`,
  `title`, `finished_ms`, `tokens_*`, `tokens_known` and `position`. Table `story_steps` holds
  `story_id`, `step_key`, `started_ms` and `started_*` token columns. Table
  `story_notes` holds `panel`, `story_id`, `agent`, `state` (`waiting`, `sent`,
  `not_sent`), `note_text`, `queued_ms` and `updated_ms`. Table
  `story_action_results` holds `action_id` (16-byte BLOB primary key), `status`,
  `story_id`, `panel_id` and `created_ms`. Table `story_shows` holds
  `story_id`, `show_key`, `title`, `kind`, `value`, `sentence`, `step_key`,
  `repository`, `number`, `session_id`, `folder` and `shown_ms`, with primary
  key `(story_id, show_key)`. All child tables with `story_id` use
  `ON DELETE CASCADE`. Column `plan` stores the steps and marks as JSON. Each
  story `id` and piece `id` is 32 random lowercase hexadecimal characters made
  by the home.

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
   story without a slug and without another session goes in. A slug that an
   earlier session of the panel recorded (rule 8) counts as well, and the
   story then keeps its own slug.
6. The same slug in a different panel never joins. A slug is free text, so a
   wrong join is worse than two stories.
7. A gone lane or an empty `AgentWhy` changes nothing and does not end a story.
8. **Action-started panels.** A panel opened by `start` or `hand_over` links to
   its story through `story_notes` before its first session ID arrives. The
   first ask and first lane of that new session join that story by its session,
   even when the lane slug differs from `stories.slug`. The session row records
   that slug in `story_sessions.lane_slug` so earlier panels keep matching
   `stories.slug` while a later slug change in the new session still splits
   under rule 4. The link is for the first work of the panel only. When a
   session of the panel has a recorded slug, a later session joins by its slug
   (rule 5) or not at all. New work after a clear thus does not go into the
   old story.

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
  sessions (including per-session token totals and `lane_slug`), joined pull
  requests, finished pieces, show entries, stored settings, queued note states
  and token totals ordered by newest change first, using a fixed set of 6
  SQLite queries.

### Agent `show` lines

An agent can write one plain `show` line, alone in its paragraph, to tell a
story what a finished piece shows:

```text
[show <slug>] <title> | <kind>: <value> | says: <one sentence> | step: <n> | pr: #123
```

- **Pure parser.** `crates/horizon-conversation/src/show.rs` shares the slug
  check and ` | ` field splitter of `lane.rs`. A valid line is at most 4,096
  bytes, has a valid slug, a title of 1 to 120 characters, and one kind field
  (`film: <path>`, `number: <before> -> <after> <unit>`, `try: <address>`,
  `question: <one sentence>`, or `pictures` with no value). Optional fields are
  `says`, `step`, and `pr`. Unknown fields are ignored. A line with no kind,
  two kinds, a bad slug, or an invalid kind value stays normal prose.
- **Address and field limits.** Every text field passes the shared sanitizer
  and character limits before storage (title 120, sentence 240, each number
  part 32, path 1,024 bytes). A `try:` address must use `http://` or `https://`
  on host `localhost`, `127.0.0.1`, or `[::1]` with an explicit port, optional
  path and query, at most 512 bytes, no user name, and no control character.
- **Lines directly below each other.** An agent can write a `show` line
  directly above the lane line or above one more `show` line, without a blank
  row. The reader joins these rows to one paragraph. `split_adjacent_lines`
  gives each line its own paragraph again, but only when the last paragraph
  starts with a `show` line, each part is a valid line, and there are at most 8
  parts. Without the split, the lane of the session would disappear. A `show`
  line that wraps at the window edge stays one line, also when the next row
  starts with `|`.
- **Transcript scan.** `crates/horizon-core/src/agent_work/session_shows.rs`
  scans agent prose only in Claude Code, Codex, and Pi `.jsonl` session files
  at the same pass as `apply_jsonl_pull_requests` in `repository.rs`. A `[show `
  byte gate runs before JSON decode. Tool calls, tool results, person messages,
  sidechains, quotes, and code blocks are ignored. Each session keeps at most
  the newest 32 entries with their record time. Equal lines collapse to one.
  `SessionWorkFacts` carries `shows` and `folder` with zero allocation when
  empty.
- **Desktop view row.** The desktop conversation view draws a valid `show`
  paragraph as one quiet row (`Shows <title> <kind>`), reusing the lane-row
  layout cache, copy walk, and literal find path.
- **Store and join order.** `story_shows` keeps at most 64 rows per story
  (oldest `shown_ms` out first) and replaces an earlier row with the same
  normalized title (`show_key`). A line counts only for the story of that
  session whose recorded lane slug equals the slug of the line. A show joins a
  finished piece in this order: `step: n` (the plan step at that time), a step
  piece with the same normalized title, the piece of `pr`, or else its own
  `show` piece with `shown_ms` as its time. A line for an unfinished step waits
  and joins when that step finishes. If that step leaves the plan, the line does
  not wait for it, and the next rules apply. The step keeps its title and time
  while the show sets kind, sentence, and value.
- **First context.** The scanner reads the same transcript many times. A line
  that did not change keeps the step, the folder, and the time of its first
  read. A new plan with the same step numbers thus does not move an old line to
  a different step, and a new folder does not change where its file is.
- **Snapshot and film fallback.** `StorySnapshot` maps `StoryPiece.kind`
  (`FILM`, `PICTURES`, `NUMBER`, `TRY`, `QUESTION`), `sentence`, `number`,
  `try_address` (wire field `10`, checked by sender and receiver; bad becomes
  empty), and `film` (a random home key for `StoryFilmSource::ShowFile`; paths
  never leave the home). A `film:` line wins over a pull request film; when the
  home cannot send the local file for any reason (missing, refused, too large,
  or no film), it falls back to the pull request film. A `question:` line sets
  `sentence` to the question and does not change story state. A `show` line
  starts no process, opens no file on parse, sends no notice, and writes no
  path, title, address, or sentence to logs.

### In-memory feed, live facts and home publisher (`SYNC-228`)

- **Single writer feed.** `StoryFeed` in
  `crates/horizon-core/src/stories/feed.rs` holds `StoryFeedState` (`Loading`,
  `Off`, or `Ready(Arc<StorySnapshot>)`). The stories worker is the only
  writer. `StoriesNodeService` in `crates/horizon-core/src/sync/stories_node.rs`
  holds a `StoryFeedReader` and clones the `Arc<StorySnapshot>` in memory
  without opening `stories.sqlite` or waiting on disk I/O.
- **No reader, no snapshot.** While no `StoryFeedReader` is active (no home
  publishes), the worker builds no snapshot. Dropping the last reader resets
  `Ready` back to `Loading` while keeping `Off`. When a home starts and the
  first `StoryListRequest` arrives in `Loading`, `StoriesNodeService` answers
  `LOADING` and wakes the worker to build the initial snapshot.
- **Rate limit and revision.** The worker builds snapshots through
  `build_story_snapshot_content` in
  `crates/horizon-core/src/stories/snapshot.rs` from
  `StoryStore::recent(MAX_STORY_ROWS)` plus in-memory `LivePanelFacts`, passing
  every row through `sanitize_story_row` with bounds imported from
  `horizon-sync-protocol`. Rebuilds run at most once each second through
  `PeriodicGate` after a write or live-fact change. `RevisionCounter` starts
  each process at a random 63-bit value plus a monotonic counter and advances
  only when wire snapshot content changes, so `last_ms`-only updates and clock
  ticks do not change `revision`.
- **Live facts in memory only.** `crates/horizon-ui/src/app/stories/live.rs`
  reads attention state, context tokens, model, effort, helpers and loose open
  agent panels from already-populated board and attention caches (no new file
  reads, no per-frame scan across all panels) and sends
  `StoryEvent::LivePanels` only when a value changed and at most once each
  second for all panels together. Live facts stay in worker memory and never
  write to `stories.sqlite` because they change faster than durable story state
  and have no meaning after a process stops.
- **Wire mapping and capability gating.** A home declares `stories-v1`,
  `story-films-v1` and `story-actions-v1` last in `Hello` only when `SyncPublisherConfig.story_feed`
  is present (splitting names above 32 into `Hello.more_capabilities`). `place`
  sends only `sanitize_story_place(&story.folder)` (last path segment). A live
  agent with board attention `NeedsYou` sets the row state to `NEEDS_YOU` even
  when its lane says `working`. An open agent keeps its `panel_id`, an ended
  agent carries an empty `panel_id`, panels with attention `Exited` are omitted
  from `loose` while each story row keeps the state of its lane, unknown token
  totals set `known = false`, and `StoriesNodeService` logs only operation,
  status, counts and encoded byte size.
- **Pull request facts.** The state, moving-picture presence (`has_film`) and
  still-picture presence (`has_picture`) of a pull request live in
  `stories.sqlite`. Checks, review, merge state, summary and fresh media flags
  come from the newest GitHub list that the home holds in memory. The list
  arrives before the home knows if each uploaded picture moves, so `has_film`
  can become known a short time later. An unknown value does not replace a known
  one. `has_picture` falls back to the store when the list does not hold the
  row. `StoryPiece.film` carries a process-local 16-byte random hexadecimal key for
  a moving picture (`has_closed = false`, `has_open = false`). The story list
  starts no `gh` call and downloads no film. A pull request that no list named
  has an unspecified state on the wire. The home does not send "open" for it,
  because a pull request that is older than the list can be merged. A list that
  changes only one of these facts gives a new revision and no SQLite write.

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
and [the Device Sync story list test procedure](../testing/procedures/sync-stories.md)
on Linux or macOS (no external service or credential is needed):

```bash
cargo nextest run -p horizon-core -- stories
cargo nextest run -p horizon-core --test sync stories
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
| STR-7 | New store uses mode `0600`, WAL, `user_version = 5` and random 32-hex IDs; field bounds cut on UTF-8 character boundaries and set cut flags. | `stories::tests::store::store_creates_private_wal_v1_database_with_random_32_hex_id`, `stories::tests::store::bounds_cut_text_at_character_boundaries_and_set_cut_flags` |
| STR-8 | A newer schema version is never opened for writing, never deleted, logs once and records nothing; a damaged file moves one time to `stories.sqlite.damaged-<unix seconds>`. | `stories::tests::store::newer_schema_version_is_never_opened_for_writing_or_deleted`, `stories::tests::worker::worker_logs_newer_schema_version_once_and_records_nothing`, `stories::tests::store::damaged_file_is_moved_aside_once_and_replaced_by_empty_store` |
| STR-9 | Eviction above the cap deletes oldest finished stories without a live session first, then oldest unfinished stories without a live session, and never deletes a story with a live session. | `stories::tests::store::eviction_drops_oldest_finished_then_oldest_without_live_session_and_keeps_live_stories` |
| STR-10 | A full bounded channel marks the panel without a UI wait and persists its newest value; normal exit stops after the bounded timeout when the writer blocks. | `stories::tests::worker::full_channel_marks_panel_and_loses_no_last_value`, `stories::tests::worker::full_channel_drops_an_unsent_end_when_the_panel_is_observed_again`, `stories::tests::worker::exit_flush_respects_timeout_limit` |
| STR-11 | A story survives panel close and a store restart; a replaced board ends the live session rows of its panels; a replaced session ends exactly one time before the first ask of the next session, and opens again when it comes back; an away device records nothing and creates no `stories.sqlite`; a non-home desktop does not run `poll_home_mode` or start any conversation read. | `stories::tests::store::story_survives_closed_panel_and_new_start_of_store`, `app::stories::tests::desktop_home_records_story_session_end_and_survives_panel_close`, `app::stories::tests::replacing_the_board_ends_the_live_sessions_of_its_panels`, `app::stories::tests::a_replaced_session_ends_one_time_before_the_first_ask_of_the_next_session`, `app::stories::tests::away_device_records_nothing_and_creates_no_stories_file`, `app::stories::tests::non_home_desktop_does_not_run_home_why_pass_or_start_conversation_read` |
| STR-12 | No story text, PR title, branch name or repository name appears in `tracing` logs across writes, eviction and recovery; worker registration passes the `BackgroundWork` source guard. | `stories::tests::worker::no_story_text_appears_in_tracing_logs`, `background_work_guard` |
| STR-13 | After a clear, a restart or a resume, an ask that comes before the lane leaves exactly one story. The session row keeps the time of the ask, and the pull requests, pieces and tokens move with it. A story of another session or panel does not change. | `stories::tests::store::an_ask_before_the_lane_of_a_new_session_leaves_one_story`, `stories::tests::identity::rule_5_takes_the_early_story_of_the_new_session_and_no_other`, `stories::tests::work::an_absorbed_story_gives_its_pull_requests_pieces_and_tokens_to_the_continued_story` |
| STR-14 | Pure join rules (1 through 5) route PRs by session time span, enforce `Opened` over `Linked`, 10-minute `Linked` freshness, single owner, repository requirement and single `working` step link. | `stories::tests::pieces::rule_1_story_selection_table`, `stories::tests::pieces::rule_2_3_4_pr_join_table`, `stories::tests::pieces::rule_5_step_attachment_table` |
| STR-15 | Pure piece and token rules (6 through 8) derive step and merged-PR pieces, keep stable IDs and plan order, handle decreasing totals and compute piece token deltas or `None`. | `stories::tests::pieces::rule_6_pieces_table`, `stories::tests::pieces::rule_7_story_tokens_table`, `stories::tests::pieces::rule_8_piece_tokens_table`, `stories::tests::pieces::pr_eviction_drops_oldest_finished_first_then_oldest_unfinished` |
| STR-16 | Schema 1 to 2 migration creates a one-time mode `0600` backup `stories.sqlite.v1` through `VACUUM INTO`, preserves all v1 rows and rolls back cleanly on failure while disabling worker writes. | `stories::tests::migration::migration_from_real_schema_v1_creates_private_v1_backup_and_preserves_data`, `stories::tests::migration::migration_failure_leaves_database_at_v1_and_worker_records_nothing` |
| STR-17 | Store enforces case-insensitive PR primary keys, 64-PR and 64-piece bounds, 200-character titles, `ON DELETE CASCADE`, a finished piece that stays when the cap removes its pull request, zero writes on equal work or PR list events, `updated_ms` rules and fixed 5-query `recent` loads. | `stories::tests::work::store_joins_prs_tokens_and_pieces_and_enforces_case_insensitive_pk_and_bounds`, `stories::tests::work::a_pull_request_that_the_cap_removed_keeps_its_piece`, `stories::tests::work::equal_work_and_pr_list_events_write_nothing_and_updated_ms_rules`, `stories::tests::work::recent_loads_stories_with_fixed_number_of_queries` |
| STR-18 | `PullRequestListSlot` applies newest-wins semantics; `PullRequestsNodeService` queries `createdAt` and publishes loaded rows to the slot; full channels lose no PR list update and worker replays cached `SessionWorkFacts` (bounded to 256 panels) after `PanelObserved`. | `stories::tests::work::pull_request_list_slot_newest_wins_and_take_if_newer`, `sync::pull_requests_node::tests::gh_process::sync_pull_requests_node_publishes_loaded_rows_with_created_ms_to_story_slot`, `stories::tests::worker::full_channel_never_loses_pull_request_slot_update`, `stories::tests::worker::worker_caches_session_work_before_story_and_bounds_to_256_panels` |
| STR-19 | UI pass sends `SessionWork` after `PanelObserved` with main and helper tokens, sends immediately on PR or plan change, throttles token-only updates to once in 60 seconds per panel and sends nothing on an unchanged board. | `app::stories::tests::session_work_sends_after_panel_observed_with_helpers_and_throttles_token_only_changes` |
| STR-20 | Pure snapshot mapping sets `place` to the last path segment, maps `OPENED`/`LINKED` PRs and piece `pr_keys`, leaves piece `kind` unspecified and `film` empty, sets `tokens.known = false` when absent, clears `panel_id` on ended agents, omits `Exited` panels from `loose` while keeping each story row's lane state, overrides lane state with live board `NeedsYou`, respects protocol list bounds, and derives distinct 63-bit start revisions per process. | `stories::tests::snapshot::snapshot_maps_full_story_place_prs_pieces_tokens_live_facts_and_loose_agents`, `stories::tests::snapshot::live_needs_you_overrides_working_lane_state_but_ended_agent_does_not`, `stories::tests::snapshot::exited_panels_are_omitted_from_loose_agents_and_story_keeps_lane_state`, `stories::tests::snapshot::snapshot_respects_protocol_list_bounds_without_rejecting_story`, `stories::tests::snapshot::revision_counter_uses_distinct_63_bit_start_values_per_process_and_never_zero` |
| STR-21 | Worker builds zero snapshots with no reader, builds on the first request after `Loading`, transitions newer-schema stores to `Off`, rate-limits rebuilds to once per second, keeps `revision` stable on unchanged content, keeps live facts in RAM only, and starts a restarted process at a new revision while keeping closed panel stories. | `stories::tests::feed::no_reader_builds_no_snapshot_and_first_request_builds_one`, `stories::tests::feed::off_store_publishes_off_state_on_newer_schema_version`, `stories::tests::feed::snapshot_rate_limits_to_once_per_second_and_unchanged_content_keeps_revision`, `stories::tests::feed::restart_gives_different_revision_and_keeps_closed_panel_story` |
| STR-22 | `StoriesNodeService` answers `None`/`Off` with `UNAVAILABLE`, `Loading` with `LOADING` plus a wake, `Ready` with `OK` and `home_now_ms`, matching `known_revision` with `unchanged = true`, fits 200 largest-size stories in under 50 ms, and logs only operation, status, counts and encoded size. | `sync::stories_node::tests::sync_stories_node_handles_none_loading_off_ready_and_unchanged`, `sync::stories_node::tests::sync_stories_node_fits_200_largest_stories_within_50ms_budget`, `sync::stories_node::tests::sync_stories_node_logs_only_operation_status_counts_and_size` |
| STR-23 | UI live-facts pass sends zero `LivePanels` updates on an unchanged board, throttles changes to at most once each second across all panels, and populates `StoryFeed` with live `NeedsYou` state, context tokens, model, effort, helpers and loose agents. | `app::stories::tests::live_panels_sends_zero_on_unchanged_board_throttles_to_one_second_and_populates_feed` |
| STR-24 | End-to-end hub, publisher and `StoriesNodeService` serve `stories-v1` only when a feed is present, return `LOADING`, `OK` and `unchanged`, keep closed panel stories across a home restart with a new revision, and keep old peers without `stories-v1` within 32 capabilities with `UNAVAILABLE`. | `sync::stories::sync_stories_end_to_end_through_hub_publisher_and_service`, `sync::capabilities::tests::node_hello_capabilities_retains_every_baseline_and_optional_token` |
| STR-25 | Schema 2 to 3 migration step (`migrate_add_pr_media_presence`) adds `has_film` and `has_picture` (`unknown`, `no`, `yes`) to `story_prs`, rolls back cleanly on error, merges newer GitHub list facts without erasing known values with `unknown`, populates `StoryPiece.film` with process-local random 16-byte keys, and falls back to stored `has_picture` when the list does not hold the pull request. | `stories::tests::migration::migration_step_adds_pr_media_presence_and_list_replaces_when_it_knows_more`, `stories::tests::snapshot::snapshot_fills_piece_film_key_and_falls_back_to_store_media_presence` |
| STR-26 | Pure action rules check presets, catalog models and efforts, `NORMAL` speed, `runpod_usd`, raw folder grant tracking with worker-thread canonicalization and connection expiry, note formatting (all user word lines up to 2,000 chars plus at most 7 metadata lines within 4,000 chars, switches, sanitization), 256/1-day action result memory, concurrent deduplication, per-device start rate limits (6/min, 30/hr), and `apply_agent_model_args` argument replacement. | `agent_model_args::tests::*`, `stories::tests::actions::*`, `sync::stories_node::tests::sync_stories_node_drops_folder_grants_when_connection_ends` |
| STR-27 | Rule 8 joins the first ask and first lane of `start` and `hand_over` panels to their story even with a different slug; `hand_over` stores `newest_words` (with `newest_words_cut`) so words stay after `NOT_SENT`; `StorySnapshot` populates `StoryRow.settings` and `StoryAgent.note`. After a session of the panel named its work, a later session with other work gets its own story, and a session with the recorded slug stays. `make_from_panel` answers `NOT_FOUND` for a panel that has a live session or a note in any state (`waiting`, `sent`, `not_sent`), because that panel belongs to the story that opened it. | `stories::tests::actions::make_from_panel_refuses_a_panel_that_a_story_action_opened_in_every_note_state`, `stories::tests::actions::rule_8_joins_first_lane_of_action_and_hand_over_sessions_even_with_other_slug`, `stories::tests::identity::rule_8_takes_only_the_first_work_of_the_panel`, `stories::tests::identity::rule_5_joins_the_recorded_slug_of_an_earlier_session_and_keeps_the_slug_of_the_story`, `stories::tests::actions::store_actions_persist_settings_notes_once_waits_results_and_rule_8_identity` |
| STR-28 | `StoryNoteDeliverer` waits through trust-folder prompts, commits `SENT` and clears `note_text` before writing Enter, resumes persisted waiting notes across home restart, asks again when the stories worker is busy, and marks `NOT_SENT` with `waits` on timeout, on an unreadable agent, and when Enter did not go out after the commit; end-to-end hub, publisher and UI caller handle all action statuses and shared panel creation. | `story_note::*`, `stories::tests::actions::a_sent_note_without_its_enter_becomes_not_sent_in_both_orders`, `sync::stories::sync_stories_actions_end_to_end_statuses_dedup_rate_and_restart`, `app::stories::tests::story_action_start_opens_panel_replaces_model_args_and_preserves_permission_flags`, `app::stories::tests::story_action_failed_open_keeps_story_waits_and_make_from_panel_uses_panel_name_and_newest_ask` |
| STR-29 | Schema 3 to 4 migration step (`apply_actions_migration`) preserves all rows and the film and picture presence of schema 3, adds `settings`, `lane_slug`, `story_notes` and `story_action_results`, and rolls back cleanly on error. | `stories::tests::migration::migration_from_real_schema_v3_to_v4_preserves_all_rows_and_rolls_back_on_error` |
| STR-30 | Pure `show` line parser accepts all five kinds (`film`, `number`, `try`, `question`, `pictures`), ignores unknown fields, rejects missing or duplicate kinds, bad slugs, foreign `try:` hosts, and over-4096-byte lines, and sanitizes untrusted text within lane limits. | `show::tests::parses_all_five_kinds_and_optional_fields`, `show::tests::rejects_missing_kind_two_kinds_bad_slug_empty_title_and_oversized_line`, `show::tests::validates_try_addresses_strictly`, `show::tests::bounds_and_sanitizes_untrusted_show_fields`, `a_show_line_that_wraps_before_a_field_stays_one_line` |
| STR-31 | Desktop conversation view draws valid `show` lines (including directly before a lane line) as quiet `Shows <title> <kind>` rows while copy and find match the drawn text and keep quotes, person messages, and invalid lines raw. Lines without a blank row between them stay separate lines, and the lane of the session stays. | `show::tests::quiet_row_at_handles_show_before_lane_and_rejects_styled_or_inline_show`, `show::tests::split_adjacent_lines_gives_each_valid_line_its_own_paragraph`, `show::tests::split_adjacent_lines_leaves_other_paragraphs_as_they_are`, `a_show_line_directly_above_the_lane_line_keeps_both_lines`, `panel::conversation::tests::copy_text::show_rows_copy_as_the_view_shows_them`, `panel::conversation::tests::find::show_row_find_uses_drawn_text_and_ignores_quotes_and_person_messages`, `conversation_view::lane_row::tests::show_row_tests::show_row_renders_quietly_before_lane_row_copies_drawn_text_and_keeps_invalid_raw` |
| STR-32 | Session transcript scanner extracts `show` lines only from Claude Code, Codex, and Pi agent prose through a `[show ` byte gate, ignores quotes, code blocks, tool calls, tool results, person messages, and sidechains, deduplicates equal lines, and caps at 32 newest entries. | `agent_work::session_shows::tests::extracts_shows_from_claude_codex_and_pi_agent_text_only`, `agent_work::session_shows::tests::ignores_quotes_code_blocks_tool_results_person_messages_and_sidechains`, `agent_work::session_shows::tests::deduplicates_repeated_lines_and_keeps_newest_32`, `agent_work::session_shows::tests::a_show_line_can_have_a_show_line_or_the_lane_line_directly_below_it` |
| STR-33 | Schema 4 to 5 migration (`migrate_add_story_shows`) adds `story_shows` and extends `story_pieces` for kind `show` while preserving existing rows and rolling back cleanly on error; store ignores wrong slugs, joins pieces in the 4-way priority order, waits for unfinished steps in the plan, keeps the first step, folder and time of a line, replaces by normalized title, enforces the 64-show cap, and cascades deletes. | `stories::tests::migration::migration_step_adds_story_shows_preserves_pieces_and_rolls_back_on_error`, `stories::tests::shows::shows_ignore_wrong_slug_join_four_ways_wait_for_step_and_replace_by_title`, `stories::tests::shows::a_show_keeps_its_step_and_folder_when_the_plan_and_the_folder_change_later`, `stories::tests::shows::story_shows_enforce_64_cap_oldest_out_and_cascade_on_delete` |
| STR-34 | Snapshot maps all five show kinds and `StoryPiece.try_address` (field 10, fixed wire bytes, loopback-only validation), never leaks file paths, prefers `show:` film over pull request film, and falls back to the pull request film when a `show:` file is missing, outside the session folder, a symbolic link, or no film. | `stories::tests::shows::show_film_wins_over_pr_film_and_registers_pr_fallback`, `sync::story_films_node::tests::pr_fetch::sync_story_films_node_falls_back_to_pr_when_show_file_missing_outside_or_symlink`, `sync_stories_v1_wire_bytes_are_fixed`, `sync_stories_v1_validates_piece_try_address_and_clears_invalid_hosts` |
