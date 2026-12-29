---
procedure: sync-story-films
feature: Device Sync story films wire contract, hub relay and home cache (story-films-v1)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync story films test procedure

This feature was removed on 29 December 2026. The procedure is a historical document.

## 1. Purpose

This procedure proves four behaviors of `story-films-v1`:

- The wire contract accepts only valid chunk requests and replies on fields
  `135` and `136`.
- The hub relays chunks in RAM only, isolates two devices, keeps terminal
  output ahead of film chunks and respects the picture output queue limit.
- The home inspects MP4 and GIF bytes safely, rejects damaged files, still
  GIFs, foreign hosts, redirects and unsafe `show:` paths, and bounds its disk
  cache.
- The store migrates from schema 2 to 3 and from schema 4 to 5, keeps film,
  picture and `show` records across restarts, and answers film and
  still-picture requests for story pull requests.
- Agent `show` lines parse safely, draw as quiet rows in the desktop view, join
  finished story pieces in priority order, fall back to pull request films when
  the home cannot send a local file, and carry validated `try_address` fields.

## 2. Applicability

- Candidate: any build that changes `story-films-v1` in
  `crates/horizon-sync-protocol/`, `crates/horizon-hub/` or
  `crates/horizon-core/`.
- Platforms: Linux and macOS, automated checks only.
- This procedure does not test: a desktop UI video player or two-face film
  sources.

## 3. Safety

This procedure runs automated tests only. The tests use synthetic MP4 and GIF
files, a temporary SQLite database, a temporary cache folder and loopback
sockets. They do not connect to a real tailnet or GitHub.

## 4. Equipment and preconditions

- One computer with the candidate checkout and the Rust toolchain.
- `cargo-nextest` is installed.

## 5. Setup

1. Open a shell in the candidate checkout.

   Result: `git rev-parse HEAD` shows the candidate commit.

## 6. Tasks

### 6.1 FILMS-01: Protocol wire format and invariants

1. Run the `story-films-v1` protocol tests:

   ```bash
   cargo nextest run --locked -p horizon-sync-protocol --test story_films_v1
   ```

   Result: All 4 tests pass. They prove these results:

   - Fields `135` and `136` encode and decode with fixed wire bytes.
   - All statuses and faces round trip cleanly.
   - Invalid keys, paths, offsets above `24 MiB`, bad hash lengths, oversized
     chunks, oversized MP4 or GIF totals, bad MIME types, zero dimensions and
     non-empty error replies fail validation.

### 6.2 FILMS-02: Hub relay, capability negotiation and terminal priority

1. Run the hub `story-films-v1` relay integration tests:

   ```bash
   cargo nextest run --locked -p horizon-hub --test story_films_relay
   ```

   Result: All 6 tests pass. They prove these results:

   - Two away devices with the same request ID each receive their own chunks
     with zero SQLite writes.
   - Film requests coexist with open story list and pull request picture
     requests without replacement.
   - Non-`Full` roles get `ROLE_DENIED`, missing capabilities or absent homes
     get `UNAVAILABLE`, and wrong-direction or foreign-node frames close with
     `policy_violation`.
   - A device that disconnects in the middle leaves no stuck state, newer
     requests replace older ones, unanswered requests time out, the film rate
     limit stays separate from story lists, and logs omit `film_key`.

2. Run the hub capability and outbound priority unit tests:

   ```bash
   cargo nextest run --locked -p horizon-hub --lib longest_welcome legacy_bytes story_film_waits_for_picture_headroom
   ```

   Result: All 3 tests pass. They prove that peers without `stories-v1` get the
   exact legacy `Welcome` bytes, urgent terminal output leaves before film
   chunks, and film chunks wait while the picture queue is at its limit.

### 6.3 FILMS-03: Reader, cache, source rules and store migration

1. Run the home film reader, cache, source, description, picture, migration and
   snapshot unit tests:

   ```bash
   cargo nextest run --locked -p horizon-core --lib film_media film_cache film_source description pictures film_check story_films_node migration snapshot
   ```

   Result: All tests pass. They prove these results:

   - MP4 (`mvhd`/`tkhd`) and multi-frame GIF headers parse cleanly, while still
     GIFs, oversized files and damaged files with lying sizes return
     `UNSUPPORTED` or `TOO_LARGE` without panics.
   - `film.gif` with MP4 bytes identifies as `video/mp4`.
   - A still GIF before a video in the description does not hide the video:
     the home tries at most 4 files in document order.
   - Cache folders use mode `0700`, files use mode `0600` with atomic rename,
     LRU eviction drops the longest-unused file first, and cache deletion is
     safe. Only old temporary files of a stopped download go away.
   - `show:` files reject traversal, outside paths, symlinks, directories and
     other users, and open with `O_NOFOLLOW`.
   - Host rules accept only the allowed origin, refuse redirects, and leak no
     signed address into errors or logs.
   - Schema 2 migrates to 3 with tri-state `has_film` and `has_picture`,
     `StoryPiece.film` carries a random key, `has_picture` falls back to the
     store, at most 2 downloads run at one time, and `handle_picture` answers
     for story pull requests outside the GitHub list.
   - The list query does not ask for rendered descriptions. The home asks one
     time for each uploaded picture that can move, and again only after the pull
     request changed.
   - A changed pull request gives the new film. The same film is not downloaded
     again, and the kept film stays when GitHub does not answer.

### 6.4 FILMS-04: End-to-end publisher and hub flow

1. Run the end-to-end `story-films-v1` test:

   ```bash
   cargo nextest run --locked -p horizon-core --test sync story_films
   ```

   Result: The test passes. It proves that `StoryListReply` carries the random
   `film.key` with zero eager downloads, a multi-chunk MP4 transfers with exact
   SHA-256 verification, a changed hash returns `CHANGED`, a wrong offset
   returns `NOT_FOUND`, and a restarted home refuses the old key while issuing
   a new key in the next story list.

### 6.5 FILMS-05: Agent `show` lines, store migration, fallback and view row

1. Run the `show` parser and wire contract tests:

   ```bash
   cargo nextest run --locked -p horizon-conversation -- show lane
   cargo nextest run --locked -p horizon-sync-protocol --test stories_v1
   ```

   Result: All tests pass. They prove these results:

   - All five `show` kinds parse with shared field splitting and lane bounds.
   - Missing or duplicate kinds, bad slugs, foreign `try:` hosts, and
     over-4096-byte lines stay normal text.
   - A `show` line directly above the lane line, without a blank row, keeps
     both lines. A `show` line that wraps stays one line.
   - `StoryPiece.try_address` (field `10`) encodes fixed wire bytes and clears
     invalid hosts on decode.

2. Run the transcript scanner, store migration, piece join, and fallback tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- session_shows stories::tests::shows stories::tests::migration sync::story_films_node::tests::pr_fetch::sync_story_films_node_falls_back_to_pr
   ```

   Result: All tests pass. They prove these results:

   - Only agent prose in Claude Code, Codex, and Pi transcripts produces
     `SessionShows` (at most 32 newest entries, deduplicated).
   - Schema 4 migrates to 5 cleanly and rolls back on SQL error.
   - Wrong slugs are ignored, pieces join in the four-step order, unfinished
     steps wait, duplicate titles replace, and the 64-show cap evicts oldest
     entries first.
   - A line keeps its first step and folder when the plan or the folder changes
     later. A line whose step left the plan becomes its own piece.
   - Missing, outside, and symlinked `show:` files, and files that are no
     film, fall back to the pull request film while a valid `show:` file wins.

3. Run the desktop conversation view, copy, find, and background-thread guard
   tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- copy_text find
   cargo nextest run --locked -p horizon-ui -- lane_row
   cargo nextest run --locked -p horizon-ui --test background_work_guard
   ```

   Result: All tests pass. They prove that valid `show` lines draw as quiet
   `Shows <title> <kind>` rows before lane rows, copy and find match the drawn
   text, and no new background thread starts.
