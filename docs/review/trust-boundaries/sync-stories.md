---
applyTo: "crates/horizon-sync-protocol/src/stories.rs,crates/horizon-sync-protocol/src/stories/fit.rs,crates/horizon-hub/src/repo_clone/pull_requests.rs,crates/horizon-core/src/stories/feed.rs,crates/horizon-core/src/stories/snapshot.rs,crates/horizon-core/src/sync/stories_node.rs,crates/horizon-ui/src/app/stories/live.rs"
---

# Trust boundary of the story list

An away device with the **Full access** role can ask a home for its story list
(`stories-v1`). The decisions are in
[the Device Sync ADR](../../architecture/device-sync.md), section 56, and
[the stories store ADR](../../architecture/stories.md). The contract rows are
`SYNC-225`, `SYNC-226`, `SYNC-227` and `SYNC-228`.

Before `SYNC-228`, stories stayed only in `<horizon home>/stories.sqlite` on
the home workstation and never crossed Device Sync. Starting with `SYNC-228`, a
home with an attached `StoryFeed` sends sanitized wire snapshots of up to `200`
recent stories and `64` loose open agent panels to authenticated **Full
access** away devices that declare `stories-v1`.

## Untrusted input

- Each field of a `StoryListRequest` from an away device.
- Each field of a `StoryListReply` from a home, at the hub and at the away
  device.
- Story titles, user words, plan steps, piece titles, pull request titles,
  helper names and place labels. These strings come from agent transcripts,
  terminal output or GitHub and can contain control characters, ANSI escape
  sequences, direction controls or instructions for an agent.

## Guarantees of the protocol

- `node_id` is a valid sync ID and `request_id` is not zero.
- A `Hello` keeps `MAX_CAPABILITIES` (`32`). A `Welcome` accepts up to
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

## Guarantees of the hub

- The hub names `stories-v1` in `Welcome` only when `Hello` names it, and
  raises the `Welcome` capability cap to `64` only for such a peer. Older peers
  receive their exact prior capability list within `32` entries.
- Only a **Full access** away device that declared `stories-v1` can ask. The
  hub sends the request only to a connected home that declared `stories-v1`.
  Other requests receive `ROLE_DENIED` or `UNAVAILABLE`, and the home receives
  nothing.
- The hub assigns a fresh relay ID for each forwarded request and routes the
  reply only to the requesting session. Late, duplicate or unmatched replies
  are dropped.
- A request from a node session, a reply from an away session or a reply for a
  foreign `node_id` closes the session with `policy_violation`.
- Each away device holds at most one open story list request (a newer request
  replaces the older one), with a 10-second timeout and the shared per-device
  repository clone rate window.
- The hub keeps story replies in memory only, writes nothing to SQLite and
  never writes story text or folder names to its log.

## Guarantees of the home

- A home declares `stories-v1` in `Hello` only when `SyncPublisherConfig` has a
  `StoryFeed`. Without a feed, requests receive `UNAVAILABLE`.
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

## Not guaranteed

- Redaction of secrets that the person typed into an agent prompt. Those words
  are persisted in `stories.sqlite` and leave the home in `StoryRow.words` and
  `StoryRow.newest_words` to paired **Full access** away devices.
- That story titles, words, step texts or helper names are safe instructions.
  Show them as plain text only and never execute them or pass them as command
  arguments.
- Privacy of story text from the hub or from other **Full access** away devices
  paired with the same home.
