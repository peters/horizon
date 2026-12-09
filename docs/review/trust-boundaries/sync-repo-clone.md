---
applyTo: "crates/horizon-sync-protocol/src/repo_clone.rs,crates/horizon-hub/src/repo_clone*,crates/horizon-core/src/sync/repo_clone*"
---

# Trust boundary of sync repository clone

Horizon Sync v2 lets an away device with the Full access role search GitHub
repositories on a home node and clone a repository into a folder on that home.
The wire contract lives in `crates/horizon-sync-protocol/src/repo_clone.rs` and
`crates/horizon-sync-protocol/proto/horizon_sync_v2.proto`. Later lanes add the
hub relay (`crates/horizon-hub/src/repo_clone*`), the home service, and the away
client (`crates/horizon-core/src/sync/repo_clone*`). The clone engine notes are
in `docs/architecture/repo-clone.md` and the sync contract row is in
`docs/architecture/sync-contract.md`.

## Untrusted input

- Every field in a request from an away device (`node_id`, `request_id`,
  `query`, `source`, `destination`, `workspace_name`, and `color_idx`).
- All output from `gh` and `git` on the home node, including repository names,
  descriptions, progress lines, and error text.
- Every reply and event that arrives on the away device (`RepoSearchReply`,
  `RepoCloneProbeReply`, and `RepoCloneEvent`), including `error_detail`, which
  is untrusted display text only.

## What this lane implements (wire validation and hub relay)

- **Capability and envelope bounds.** `CAPABILITY_REPO_CLONE_V1`
  (`"repo-clone-v1"`) declares support for `RepoSearchRequest` (field `100`),
  `RepoSearchReply` (field `101`), `RepoCloneProbeRequest` (field `102`),
  `RepoCloneProbeReply` (field `103`), `RepoCloneStart` (field `104`),
  `RepoCloneEvent` (field `105`), and `RepoCloneCancel` (field `106`) under
  `PROTOCOL_VERSION = 2`. An older peer that does not know fields `100` to `106`
  decodes `WireCodecError::EmptyEnvelope`.
- **Identifiers and request IDs.** Receive validation checks `node_id` (and
  non-empty `workspace_id` on `RepoCloneState::Done`) with `validate_sync_id`
  and requires a non-zero `request_id` on all seven messages.
- **Bounded search messages.** `RepoSearchRequest.query` stays at most
  `MAX_REPO_SEARCH_QUERY_BYTES` (`256`) bytes with no control characters.
  `RepoSearchReply` refuses `Unspecified` or unknown `RepoSearchStatus` values,
  caps `rows` at `MAX_REPO_SEARCH_RESULTS` (`50`), validates each
  `name_with_owner` against `MAX_REPO_OWNER_LEN` (`100`) and
  `MAX_REPO_NAME_LEN` (`100`) with the character rules of
  `horizon_core::repo_clone::source`, sanitizes `description` to
  `MAX_REPO_DESCRIPTION_CHARS` (`200`) characters, validates non-empty
  `local_path` as an absolute path without control characters, and requires
  empty `rows` and `truncated = false` on non-`Ok` replies.
- **Bounded probe, start, event, and cancel messages.** Raw `source` input stays
  non-empty and at most `MAX_REPO_SOURCE_INPUT_BYTES` (`512`) bytes with no
  control characters. `RepoCloneProbeReply` refuses `Unspecified` outcomes,
  validates `host` (`MAX_REPO_HOST_LEN = 253`), `name_with_owner`, absolute
  `destination`, and non-`Unspecified` `destination_state` on `Ok`, and requires
  empty fields on non-`Ok` replies. `RepoCloneStart` requires an absolute
  `destination` and a non-empty `workspace_name` sanitized to `MAX_LABEL_CHARS`
  (`128`). `RepoCloneEvent` refuses `Unspecified` states, errors, and refusals,
  caps `percent` at `MAX_REPO_CLONE_PERCENT` (`100`), allows `error_detail`
  sanitized to `MAX_REPO_CLONE_ERROR_DETAIL_CHARS` (`200`) characters only when
  `state` is `Failed` and `error` is `Other`, requires `destination_state` only
  when `refusal` is `Destination`, and forbids unused fields for each state.

## What later lanes implement (home and away)

- **No shell execution and rebuilt URLs.** The home parses `source` with
  `horizon_core::repo_clone::parse_clone_source` and passes rebuilt targets as
  separate arguments to `git` or `gh`, never to a shell.
- **Destination safety.** The home checks every destination with
  `horizon_core::repo_clone::check_destination` and removes a partial folder
  only when that clone job created it.
- **Home concurrency and completion.** The home runs at most two clones at one
  time, continues a clone if the away device disconnects, and creates the
  workspace when the clone ends.
- **No credentials on the wire.** The home uses its own `gh` and `git`
  credentials; no token or password crosses the wire.

## Hub relay (`crates/horizon-hub/src/repo_clone/mod.rs`, `outbound.rs`)

- **Capability and direction.** The hub declares `CAPABILITY_REPO_CLONE_V1`
  (`"repo-clone-v1"`) in `Welcome.capabilities`. `RepoSearchRequest`,
  `RepoCloneProbeRequest`, `RepoCloneStart`, and `RepoCloneCancel` come only
  from an away device session; `RepoSearchReply`, `RepoCloneProbeReply`, and
  `RepoCloneEvent` come only from the home node that owns `node_id`. Wrong
  direction or a foreign `node_id` closes the session with fatal
  `policy_violation`.
- **Full access role and capability gating.** Only an away device with
  `DeviceRole::Full` can send repository clone requests. Another role receives
  a typed `ROLE_DENIED` reply or `REFUSED` (`ROLE_DENIED`) event and nothing
  reaches the home. If either the away device or the target home node lacks
  `repo-clone-v1`, or if the target home is unknown or offline, the away device
  receives `UNAVAILABLE` and nothing reaches the home.
- **Relay ID isolation.** The hub replaces each away `request_id` with a unique
  hub relay ID toward the home and restores the original `request_id` toward
  the away device. `RepoCloneCancel` forwards only for a running clone owned by
  that `device_id` with a matching `node_id` and `request_id`.
- **Search and probe bounds.** Each device can hold at most one in-flight
  search and one in-flight probe at a time. A newer search or probe replaces
  the older in-flight request of the same kind, and the older request gets no
  reply. Unanswered searches time out after `10` s
  (`DEFAULT_REPO_SEARCH_TIMEOUT_MS`) and unanswered probes time out after `5` s
  (`DEFAULT_REPO_CLONE_PROBE_TIMEOUT_MS`) with `UNAVAILABLE`. Per-device
  requests share a rate window across sessions (`30` requests per `10` s by
  default, `UNAVAILABLE` above the limit, capped at `MAX_REGISTERED_DEVICES`
  buckets).
- **Clone concurrency, backpressure, disconnect, revoke, and RAM-only state.**
  The hub allows at most `1` running clone per `device_id` and `2` running
  clones per `node_id`, refusing excess starts with `REFUSED` (`BUSY`). Clone
  events go only to the session that started the clone. `PROGRESS` events drop
  when the session control queue or progress buffer is full, while terminal
  events (`DONE`, `FAILED`, `CANCELLED`, `REFUSED`) supersede queued progress
  and stay queued for delivery. If the away device disconnects, the clone entry
  stays active so per-device and per-home limits remain true, later events for
  that session are dropped, and the terminal event from the home frees the
  entry. If the away device is revoked (connected or already disconnected), the
  hub removes the entries and sends `RepoCloneCancel` to the home (deferring if
  the home control queue is full). If the home node disconnects, open searches
  and probes receive `UNAVAILABLE`, and connected away sessions with running
  clones receive `REFUSED` (`UNAVAILABLE`), because the clone may still run on
  the home. The hub keeps all relay state in bounded RAM maps and writes zero
  SQLite transactions.

## What the guarantees do not cover

- **No new privilege for Full access devices.** A Full access away device can
  already type commands in a terminal panel of the home.
- **Scope of the repository list.** The `gh` account on the home decides which
  repositories appear in `RepoSearchReply`.
- **URL parsing or disk checks at the protocol layer.** Protocol validation
  bounds raw `source` length and strips control characters, and does not parse
  URLs or inspect the home filesystem.
- **Truth of display text.** `RepoSearchRow.description` and
  `RepoCloneEvent.error_detail` are untrusted display text only; an away device
  must never parse them as paths, commands, or URLs.
