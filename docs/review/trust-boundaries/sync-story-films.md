---
applyTo: "crates/horizon-conversation/src/show.rs,crates/horizon-sync-protocol/src/story_films.rs,crates/horizon-sync-protocol/src/stories.rs,crates/horizon-hub/src/repo_clone/story_films.rs,crates/horizon-core/src/agent_work/session_shows.rs,crates/horizon-core/src/stories/film_media.rs,crates/horizon-core/src/stories/film_cache.rs,crates/horizon-core/src/stories/film_source.rs,crates/horizon-core/src/stories/shows.rs,crates/horizon-core/src/stories/store/shows.rs,crates/horizon-core/src/sync/pull_requests_node/description.rs,crates/horizon-core/src/sync/pull_requests_node/film_check.rs,crates/horizon-core/src/sync/story_films_node.rs,crates/horizon-core/src/sync/story_films_node/job.rs"
---

# Trust boundary of story films

An away device with the **Full access** role can ask a home for the moving
picture of a finished story piece (`story-films-v1`). The decisions are in
[the Device Sync ADR](../../architecture/device-sync.md), section 57, and
[the stories store ADR](../../architecture/stories.md). The contract rows are
`SYNC-233` and `SYNC-234`.

## Untrusted input

- Each field of a `StoryFilmRequest` from an away device.
- Each field of a `StoryFilmReply` from a home, at the hub and at the away
  device.
- Rendered `bodyHTML` and media bytes downloaded from GitHub pull requests.
  Media files can have lying box sizes, truncated headers, wrong extensions or
  redirects to foreign hosts.
- Untrusted `[show <slug>]` lines in agent session transcripts. They can carry
  deceptive characters, foreign hosts in `try:`, traversal paths, or symbolic
  links in `film:`.

## Guarantees of the protocol

- `node_id` and `film_key` are valid sync IDs, `request_id` is not zero, `face`
  is a known enum value, `offset` is less than `24 MiB` and `known_sha256` is
  empty or 32 bytes.
- A device never sends a path or an address.
- `StoryPiece.try_address` (field `10`) accepts only `http://` or `https://` on
  `localhost`, `127.0.0.1`, or `[::1]` with an explicit port, optional path and
  query, at most 512 bytes, no user name, and no control character. Both sender
  and receiver replace an invalid address with an empty string.
- `StoryFilmReply` rejects unspecified or unknown statuses.
- Non-`OK` replies carry empty bytes and zeroed fields.
- An `OK` reply carries non-empty `data` of at most `256 KiB`, `offset +
  data.len() <= total_bytes`, 32-byte `sha256`, `mime` equal to `video/mp4`
  (up to `24 MiB`) or `image/gif` (up to `10 MiB`), and non-zero `width` and
  `height`.

## Guarantees of the hub

- The hub names `story-films-v1` in `Welcome` only when `Hello` names both
  `stories-v1` and `story-films-v1`. Peers without `stories-v1` keep the exact
  prior `Welcome` list within `32` entries.
- Only a **Full access** away device with `story-films-v1` can ask a connected
  home with `story-films-v1`. Other requests get `ROLE_DENIED` or `UNAVAILABLE`
  and the home gets nothing.
- Wrong-direction frames and replies for a foreign `node_id` close the session
  with `policy_violation`.
- Each away device holds at most one open film request in a table separate from
  list, picture and story list requests, with a 10-second timeout and its own
  rate window (240 requests per 60 seconds).
- Film replies leave through `BulkLane::StoryFilm` after urgent control frames,
  live screens and visible terminal logs, and data chunks drain only while the
  picture outbound queue has headroom.
- The hub keeps zero film bytes after relay, writes nothing to SQLite and never
  logs `film_key` or media addresses.

## Guarantees of the home

- `film_key` is a process-local 16-byte random hexadecimal token in memory. A
  key from an earlier start returns `NOT_FOUND`.
- Downloads run only when a device asks for a film, never on a story list
  request, with at most 2 concurrent jobs and a 60-second timeout.
- Pull request media addresses must match
  `https://private-user-images.githubusercontent.com/`. Redirects are refused.
  Signed addresses stay inside the worker and never appear in logs, replies or
  error messages.
- File type comes from magic bytes (`ftyp` for MP4, `GIF8` for GIF), never from
  file names. Single-frame GIFs and damaged files with lying sizes return
  `UNSUPPORTED` without panics or full-file memory buffers.
- Cache files live under `<horizon home>/story-films/` with directory mode
  `0700`, file mode `0600`, SHA-256 hex names, atomic temp-file rename and LRU
  limits of `500 MiB` and `200` files.
- `show` lines are read only from agent prose in session transcripts (never
  from tool calls, tool results, person messages, sidechains, quotes, or code
  blocks). Every text field passes the shared sanitizer and bounds before
  storage. No file is opened when a `show` line is parsed or stored.
- Local `show:` files must resolve canonically inside the session folder, be
  regular files owned by the current user, traverse no symbolic link, open with
  `O_NOFOLLOW` and `O_NONBLOCK`, and pass owner and inode checks again after
  open. The home serves a copy, and examines and hashes that copy. When the
  home cannot send the file for any reason, it falls back to the pull request
  film. That film passes the same checks as each pull request film.
- Logs never record a `show` path, title, address, or sentence. A `show` line
  never starts a process, opens a window, or sends a notice.
- A repository name in the GraphQL query of `film_check.rs` is a parsed
  `RepositoryName`. It has letters, digits, `.`, `_` and `-` only, so it cannot
  end its string.
- Only pull requests in the GitHub list or owned by a story of this home can be
  fetched for still pictures or films.

## Not guaranteed

- Transcoding of GIFs larger than `10 MiB`. They return `TOO_LARGE` and the
  device falls back to the still picture.
- Confidentiality of a film from paired **Full access** away devices or from
  the hub during relay.
