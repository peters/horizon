---
applyTo: "crates/horizon-sync-protocol/src/repo_clone.rs,crates/horizon-hub/src/repo_clone*,crates/horizon-core/src/sync/repo_clone*"
---

# Trust boundary of sync repository clone

Horizon Sync v2 lets an away device with the Full access role search GitHub
repositories on a home node and clone a repository into a folder on that home.
The wire contract lives in `crates/horizon-sync-protocol/src/repo_clone.rs` and
`crates/horizon-sync-protocol/proto/horizon_sync_v2.proto`. The home service
lives in `crates/horizon-core/src/sync/repo_clone_node.rs` and
`crates/horizon-core/src/sync/repo_clone_node/mapping.rs`. Other lanes add the
hub relay (`crates/horizon-hub/src/repo_clone*`) and the away client. The clone
engine notes are in `docs/architecture/repo-clone.md` and the sync contract
rows are in `docs/architecture/sync-contract.md`.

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

## What the home service implements

- **Capability advertisement.** The home publisher advertises
  `CAPABILITY_REPO_CLONE_V1` (`"repo-clone-v1"`) in its `Hello` alongside
  `CAPABILITY_FOLDER_LIST_V1`.
- **Bounded off-thread search and checkout index.** `RepoCloneNodeService`
  keeps one repository list from `gh` (`repo_clone::github::spawn_repo_list` on
  a worker thread, never on the publisher loop or the UI thread), loaded on the
  first request and refreshed when older than 5 minutes. While it loads, the
  home returns `LOADING`. Missing, signed-out, or failed `gh` runs map to
  `GH_MISSING`, `GH_SIGNED_OUT`, or `GH_FAILED`. Ready replies rank locally
  with `match_repos`, cap at 50 rows with `truncated`, and attach an indexed
  local checkout path (`dir_search::spawn_checkout_search_in`, off-thread and
  bounded) when a checkout of the same repository exists on the home.
- **No shell execution and rebuilt URLs.** Both probe and start parse `source`
  with `parse_clone_source_with_shorthand` and refuse invalid input with
  `INVALID_SOURCE`. `CloneJob` passes rebuilt targets as separate arguments to
  `git`, never to a shell.
- **Destination safety and re-check on start.** Probe checks at most 8
  destinations concurrently on worker threads with a 3-second limit, suggests
  `<clone_root>/<repo>` from the home's own folders when `destination` is
  empty, and maps `DestinationState` through one exhaustive function shared
  with start. Start never trusts a prior probe: it parses `source` and runs
  `check_destination` on a worker thread again, refuses non-free/non-empty
  destinations with `DESTINATION` and the mapped state, and removes a partial
  folder only when that `CloneJob` created it.
- **A running clone is not a checkout.** `git` writes the origin of a
  repository early in a clone, so the folder of a running clone looks like a
  complete checkout. While a clone runs, a probe of its destination answers
  `OCCUPIED`. The home compares the destination resolved against the disk, so
  a symlink or another letter case on macOS names the same folder. The away
  device must not open a workspace in that folder before the clone ends.
- **Concurrency, rate limits, workspace creation, cancel, and shutdown.** The
  home allows at most 2 active clones (`MAX_ACTIVE_CLONES = 2`) and refuses a
  third clone or a second clone to the same destination with `BUSY`. A
  destination with a `..` part is refused with `DESTINATION` and `INVALID_PATH`
  before any check. On the start-check worker the home also resolves the
  destination against the disk (`resolved_dest_key`: the nearest existing
  ancestor made canonical, lower case on macOS) and refuses it with `BUSY` when
  a running clone has the same resolved key, so a symlink or another letter
  case cannot name the folder of a running clone. Not detected: a path through
  a symlink whose target does not exist yet, and on a macOS volume that keeps
  letter case two folders that differ only in case count as one (`BUSY`). `PROGRESS`
  events emit at most 4 times per second per clone (newest wins). `error_detail`
  is sent only on `FAILED` with `OTHER`, sanitized to one line of at most 200
  characters via `clone_error_line`. On `Done`, the home creates the workspace
  through the same path as `CreateWorkspaceAction` (desktop and headless home),
  records the recent folder, and sends `DONE` with `workspace_id` (or an empty
  `workspace_id` if workspace creation does not complete within 5 seconds).
  Running clones continue across away disconnect or hub reconnect so the
  workspace is still created. `RepoCloneCancel` cancels the `CloneJob` and
  sends `CANCELLED` after process-group kill and cleanup. Home stop cancels all
  running clones with a bounded 2-second wait (`cancel_all_and_wait`) so no
  `git` process remains.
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

## Away client (`crates/horizon-core/src/sync/repo_clone_client.rs`, `subscriber/repo_clone.rs`)

- **Capability, role, and input gating.** `SyncSubscriber` declares
  `CAPABILITY_REPO_CLONE_V1` in `Hello` and records it from
  `Welcome.capabilities` (`supports_repo_clone`). `request_repo_search`,
  `request_repo_clone_probe`, and `start_repo_clone` check online state,
  `repo-clone-v1` capability, `DeviceRole::Full`, and protocol input bounds in
  memory and return `HomeOffline`, `HomeTooOld`, `RoleDenied`, or `Invalid`
  without sending a frame.

- **Bounds, coalescing, and reconnect.** Searches and probes supersede older
  requests for the same node (`Superseded`), enforce `12` s and `7` s timeouts
  (`TimedOut`), and resolve to `HomeOffline` on disconnect. At most one active
  clone runs on the device (`Refused` + `Busy` locally without sending).
  `Progress` updates coalesce in bounded memory (newest wins). On disconnect, a
  running clone emits `ConnectionLost` once (non-terminal) and stays open; after
  reconnect `RepoCloneJobHandle::needs_probe()` is `true` so the caller can
  probe for `ExistingSameRepo` while any relayed events for that `request_id`
  continue to be accepted.
- **Defense-in-depth validation and zero local disk access.** Every inbound
  `RepoSearchReply`, `RepoCloneProbeReply`, and `RepoCloneEvent` is matched on
  `(node_id, request_id)` and validated again with protocol validators and
  limits. Unmatched frames are dropped with a `tracing` warning, malformed
  replies resolve to `Invalid` without a panic, `error_detail` is sanitized to
  one line of at most `200` characters, zero bytes are written to
  `SyncSubscriberCache`, and no path from the home touches the local filesystem.

## Picker (`crates/horizon-ui/src/dir_picker/{home,home_clone,clone_step,clone_step_driver}.rs`)

- **Untrusted display text only.** Every repository name, description,
  destination path, status, and `error_detail` from the home is treated as
  untrusted plain text, sanitized and bounded to at most 200 characters on a
  single line (`error_detail` is shown only for `RepoCloneErrorKind::Other`),
  and never parsed as a command or used to touch the local filesystem.
- **No local path expansion.** `~` abbreviation and expansion in the home
  picker and remote clone step use only the `known_home` path reported by the
  home node, never the local `$HOME` environment variable. A typed folder name
  without a leading `/` or `~` resolves below the folder of the destination
  that the home suggested (or `known_home` before that reply) with
  `resolve_destination_input`. The home still runs `check_destination` on the
  result, so `..`, `.git`, and more than `MAX_NEW_PARENT_FOLDERS` new folders
  are refused there.
- **Non-blocking UI loop and non-cancelling close.** The frame loop only polls
  handles (`try_recv`, `try_next`) with repaint wakes. Closing the picker or
  dropping the controller detaches without sending `RepoCloneCancel`; only
  explicit `Escape` or **Cancel** during a clone sends a cancel request.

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
