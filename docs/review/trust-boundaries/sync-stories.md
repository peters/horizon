---
applyTo: "crates/horizon-sync-protocol/src/stories.rs,crates/horizon-sync-protocol/src/stories/fit.rs,crates/horizon-sync-protocol/src/stories/actions.rs,crates/horizon-hub/src/repo_clone/pull_requests.rs,crates/horizon-core/src/agent_model_args.rs,crates/horizon-core/src/stories/action_bridge.rs,crates/horizon-core/src/stories/actions/**,crates/horizon-core/src/stories/feed.rs,crates/horizon-core/src/stories/snapshot.rs,crates/horizon-core/src/stories/worker_actions.rs,crates/horizon-core/src/sync/stories_node.rs,crates/horizon-core/src/sync/publisher/panel_input/story_note.rs,crates/horizon-ui/src/app/stories/actions.rs,crates/horizon-ui/src/app/stories/live.rs"
---

# Trust boundary of stories and story actions

An away device with the **Full access** role can ask a home for its story list
(`stories-v1`) and send story actions (`story-actions-v1`). The decisions are in
[the Device Sync ADR](../../architecture/device-sync.md), sections 56 and 58,
and [the stories store ADR](../../architecture/stories.md). The contract rows
are `SYNC-225` through `SYNC-232`.

A **Full access** away device can already start an agent panel on a home with
`CreatePanelAction` (`SYNC-25`). What is new with `SYNC-229` through
`SYNC-232` is that user text goes in with the start: the home creates or
updates a story, opens the agent panel through the shared `CreatePanelAction`
path with catalog-validated model and effort flags, and delivers the formatted
initial note as PTY input once the new agent waits for input.

Before `SYNC-228`, stories stayed only in `<horizon home>/stories.sqlite` on
the home workstation and never crossed Device Sync. Starting with `SYNC-228`, a
home with an attached `StoryFeed` sends sanitized wire snapshots of up to `200`
recent stories and `64` loose open agent panels to authenticated **Full
access** away devices that declare `stories-v1`.

## Untrusted input

- Each field of a `StoryListRequest` and `StoryActionRequest` from an away
  device (including `action_id`, `words`, `cwd`, `settings`, `story_id`,
  `panel_id`, `piece_id` and `step`).
- Each field of a `StoryListReply` and `StoryActionReply` from a home, at the
  hub and at the away device.
- Story titles, user words, plan steps, piece titles, pull request titles,
  helper names and place labels. These strings come from agent transcripts,
  terminal output or GitHub and can contain control characters, ANSI escape
  sequences, direction controls or instructions for an agent.

## Guarantees of the protocol

- `node_id` is a valid sync ID and `request_id` is not zero.
- A `Hello` keeps `MAX_CAPABILITIES` (`32`) in `capabilities` and accepts up to
  `32` additional names in `more_capabilities` (field `13`) with the same name
  rules and no duplicate across both lists. A `Welcome` accepts up to
  `MAX_WELCOME_CAPABILITIES` (`64`).
- A `StoryListReply` has an encoded size of at most `768 KiB`, at most `200`
  rows and at most `64` loose agents.
- Each `StoryRow` has at most `10` steps, `64` pieces, `64` pull requests,
  `16` agents and `32` total helpers.
- `words` and `newest_words` keep line breaks, strip ANSI escapes, control
  characters and deceptive display characters, and cap at `2,000` characters
  (setting `words_cut` when cut). All other text labels pass through
  single-line sanitization with their fixed character caps.
- `place` keeps only the last path segment so a full folder path never crosses
  the wire.
- `StoryTokens` clears numeric counts and `complete` when `known` is `false`.
- Unknown enum values inside rows and loose agents map to their unspecified
  variant without rejecting the row. A `StoryListStatus` of unspecified or
  unknown is rejected.
- A reply with status other than `OK` has no rows, no loose agents,
  `truncated = false` and `unchanged = false`. An `unchanged` reply has no
  rows, no loose agents and `truncated = false`.
- Every nested `PullRequestRow` obeys the rules of
  `docs/review/trust-boundaries/sync-pull-requests.md`.
- `StoryActionRequest` (field `133`) and `StoryActionReply` (field `134`)
  require an exact 16-byte `action_id`, 1 to 2,000 sanitized multi-line `words`
  characters, `runpod_usd` from 0 to 1,000, and valid IDs, absolute folder
  paths, model IDs, effort levels and speed tokens. Unknown `StoryAgentNote`
  values map to `NONE`.

## Guarantees of the hub

- The hub names `stories-v1` in `Welcome` only when `Hello` names it, names
  `story-actions-v1` in `Welcome` only when `Hello` names both `stories-v1` and
  `story-actions-v1`, and raises the `Welcome` capability cap to `64` only for
  peers naming `stories-v1`. Older peers receive their exact prior capability
  list within `32` entries.
- Only a **Full access** away device that declared `stories-v1` can ask for the
  story list, and only one that declared `story-actions-v1` (with `stories-v1`)
  can send a `StoryActionRequest`. The hub sends each request only to a
  connected home that declared the matching capability. Other requests receive
  `ROLE_DENIED` or `UNAVAILABLE`, and the home receives nothing.
- The hub assigns a fresh relay ID for each forwarded request and routes the
  reply only to the requesting session. Late, duplicate or unmatched replies
  are dropped.
- A request from a node session, a reply from an away session or a reply for a
  foreign `node_id` closes the session with `policy_violation`.
- Each away device holds at most one open story list request (a newer request
  replaces the older one), with a 10-second timeout and the shared per-device
  repository clone rate window.
- The hub keeps story list and story action replies in memory only, writes
  nothing to SQLite, validates `StoryActionRequest` bounds with `INVALID`
  before rate counting or relay, never resends an action when the home
  reconnects, and never writes story text or folder names to its log.

## Guarantees of the home

- A home declares `stories-v1` and `story-actions-v1` last in `Hello` only when
  `SyncPublisherConfig` has a `StoryFeed`. Without a feed, requests receive
  `UNAVAILABLE`.
- Only the single stories worker thread reads `stories.sqlite` and writes
  `StoryFeed`. `StoriesNodeService` serves requests from an in-memory
  `Arc<StorySnapshot>` and never opens files or starts `gh` calls.
- What leaves the home: at most `200` recent sanitized `StoryRow` entries
  (title, words, newest words, state, plan steps, finished pieces, joined pull
  request summaries, agent sessions, live context tokens, model, effort,
  helpers, token totals and last-segment `place`) plus up to `64` loose open
  agent panels (`panel_id`, sanitized name, agent kind and activity time).
- Full working folder paths never leave the home (`place` keeps only the last
  path segment through `sanitize_story_place`).
- Live panel facts stay in memory only and never write to `stories.sqlite`.
- While no publisher holds a `StoryFeedReader`, the worker builds no snapshots.
- When `stories.sqlite` is disabled (for example a newer schema version or
  unreadable disk), the feed transitions to `Off` and the home replies
  `UNAVAILABLE`.
- Home logs for `stories-v1` record only operation, status, flags, row/loose
  counts and encoded byte size. They never log titles, words, folder paths or
  panel names.
- Story actions start only agent kinds present in the home presets, validate
  `model` and `effort` against the home's live `AgentModelReader` catalog,
  reject `speed = FAST` until supported, and pass arguments as an explicit list
  from `apply_agent_model_args` without invoking a shell or modifying
  permission flags.
- `FolderGrantTracker` records raw `folder-list-v1` paths per connection with
  no filesystem calls and drops them when that connection ends. On the
  `horizon-stories` worker thread, `cwd` must match the text of an active
  workspace or panel folder or a grant of that active connection, and its
  canonical path must equal the canonical form of that matched path; unnamed
  paths, paths outside and escaping symlinks return `BAD_FOLDER`.
- User words and note text never enter command-line arguments, temporary files
  or environment variables. `build_story_note` keeps all lines of the person's
  sanitized words (up to 2,000 characters) followed by at most 7 metadata lines
  within 4,000 characters total. `start` stores `words` and `hand_over` stores
  `newest_words` when accepted so user words remain even after `note_text`
  clears on `SENT` or `NOT_SENT`. `StoryNoteDeliverer` writes the formatted note
  strictly as PTY input through `SYNC-183` and `plan_composer_submit_rule`
  checks, waits through trust-folder prompts and other open cards, commits
  `waiting -> sent` and clears `note_text` in SQLite before writing Enter, and
  marks `NOT_SENT` after 3 minutes or panel exit, and when Enter did not go
  out after the commit.
- Permission switches (`may_merge`, `runpod_usd`, `may_install_phone`,
  `may_restart_home`) are advisory note text only. The home never changes the
  permission mode of an agent because of a switch and never merges, pays or
  installs by itself.
- `ActionResultMemory` and `story_action_results` cache the last 256
  `action_id` answers for 1 day so retries never duplicate a start;
  `StartRateLimiter` caps starts at 6 per minute and 30 per hour per device.

## Not guaranteed

- Redaction of secrets that the person typed into an agent prompt. Those words
  are persisted in `stories.sqlite` and leave the home in `StoryRow.words` and
  `StoryRow.newest_words` to paired **Full access** away devices.
- That story titles, words, step texts or helper names are safe instructions.
  Show them as plain text only and never execute them or pass them as command
  arguments.
- Privacy of story text from the hub or from other **Full access** away devices
  paired with the same home.
