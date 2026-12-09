---
applyTo: "crates/horizon-sync-protocol/src/folder_list.rs,crates/horizon-hub/src/folder_list.rs,crates/horizon-core/src/sync/folder_list.rs,crates/horizon-core/src/sync/folder_list_client.rs,crates/horizon-core/src/sync/subscriber/folder_list.rs,crates/horizon-core/src/dir_search/home_browse.rs,crates/horizon-ui/src/dir_picker/home.rs"
---

# Trust boundary of sync folder listing

Horizon Sync v2 lets an away device with the Full access role list subfolders
under the home folder of a connected home node so the person can choose a folder
for a new workspace. The files live in
`crates/horizon-sync-protocol/src/folder_list.rs`,
`crates/horizon-hub/src/folder_list.rs`,
`crates/horizon-core/src/sync/folder_list.rs`,
`crates/horizon-core/src/sync/folder_list_client.rs`,
`crates/horizon-core/src/sync/subscriber/folder_list.rs`,
`crates/horizon-core/src/dir_search/home_browse.rs`, and
`crates/horizon-ui/src/dir_picker/home.rs`. The architecture notes are in
`docs/architecture/device-sync.md` and the contract rows are in
`docs/architecture/sync-contract.md`.

## Untrusted: `FolderListRequest` from a device, relayed by the hub

Every `FolderListRequest` from an away device (its `node_id`, `request_id`,
`path`, and `show_hidden` flag), every `FolderListReply` from a node, and every
directory entry read from the home filesystem is untrusted input.

- **Protocol bounds run before routing or filesystem access.**
  `CAPABILITY_FOLDER_LIST_V1` (`"folder-list-v1"`) declares support for
  `FolderListRequest` (field `60`) and `FolderListReply` (field `61`).
  `sanitize_folder_list_request` validates `node_id` with `validate_sync_id`,
  requires a non-zero `request_id`, and checks that `path` is empty or absolute,
  at most `MAX_PATH_BYTES` (`1_024`) bytes, and free of NUL and control
  characters. `sanitize_folder_list_reply` validates `node_id` and non-zero
  `request_id`, maps unknown `FolderListOutcome` values to `Unspecified`, caps
  `entries` at `MAX_FOLDER_LIST_ENTRIES` (`500`), requires each entry name to be
  non-empty valid UTF-8 of at most `MAX_FOLDER_NAME_BYTES` (`255`) bytes with no
  slash, NUL, or control characters, caps `recent` at `MAX_FOLDER_LIST_RECENT`
  (`12`) absolute paths within `MAX_PATH_BYTES`, and enforces empty `path`,
  `parent`, `entries`, `recent`, and `truncated = false` on non-`Ok` replies.
- **The hub enforces role, capability, routing, concurrency, rate, and timeout rules.**
  `FolderListRelayState` (`crates/horizon-hub/src/folder_list.rs`) keeps all
  state in RAM and writes zero bytes to SQLite. `handle_folder_list_request`
  forwards a request only from a connected away device with `DeviceRole::Full`
  (never `DeviceRole::ViewAndApprove`, never a node session, and never a revoked
  device) to a connected target node that advertised `CAPABILITY_FOLDER_LIST_V1`.
  It refuses `DeviceRole::ViewAndApprove` with `FolderListOutcome::RoleDenied`.
  It answers `FolderListOutcome::Unavailable` when the target node is offline,
  lacks the capability, disconnects while a request is in flight, or when the
  device already has a request in flight or exceeds its rate window
  (`DEFAULT_FOLDER_LIST_MAX_REQUESTS_PER_WINDOW` = `30` per
  `DEFAULT_FOLDER_LIST_RATE_WINDOW_MS` = `60_000` ms). The hub replaces
  `request_id` on the node leg, routes `FolderListReply` only to the device
  connection that asked (matched by device connection and relay request id),
  drops unknown or mismatched replies, and expires stalled requests after
  `folder_list_timeout` (`DEFAULT_FOLDER_LIST_TIMEOUT_MS` = `5_000` ms) with
  `FolderListOutcome::Unavailable`.
- **The home node lists one confined directory level off the UI thread and off the publisher loop.**
  `FolderListNodeService` (`crates/horizon-core/src/sync/folder_list.rs`) runs
  each listing on a dedicated worker thread with a time limit
  (`DEFAULT_FOLDER_LIST_NODE_TIMEOUT` = `3` s) so a slow disk cannot stall sync
  or the UI. It lists one level of one directory and returns directory names
  only: no file names, no file content, no sizes, no times, no owners, and no
  recursion. It returns at most `500` entries sorted case-insensitively by name
  (setting `truncated = true` when more directories exist), skips names longer
  than `255` bytes or not valid UTF-8, and includes hidden (dot) folders only
  when `show_hidden` is `true`. It sets `is_git_repo` by checking whether a
  `.git` entry exists inside the subfolder without reading its content.
- **Listing stays strictly inside the home folder of the Horizon user.**
  The node canonicalizes the home folder and the requested path (treating an
  empty `path` as the home folder) and refuses any path that resolves outside
  the canonical home folder with `FolderListOutcome::Denied`. A symbolic link
  that leaves the home folder is refused; a symbolic link that stays inside the
  home folder is listed as its canonical target. Distinct outcomes (`Ok`,
  `NotFound`, `NotADirectory`, `Denied`, `Invalid`, `Unavailable`) are used, and
  the node never returns a path outside the home folder. On an empty-path
  request, `recent` contains at most `12` deduplicated canonical paths from the
  publisher's known workspace folders and open panel working folders, newest
  first, filtered to existing directories inside the canonical home folder.
- **The away subscriber client re-validates untrusted replies and bounds in-flight state (`SYNC-138`).**
  `SyncSubscriber::request_folder_list` and
  `SyncSubscriber::request_folder_list_with_wake`
  (`crates/horizon-core/src/sync/subscriber/folder_list.rs`) refuse invalid
  arguments, offline sessions, hubs without `folder-list-v1` (`HomeTooOld`),
  and non-`Full` roles (`RoleDenied`) before sending a frame.
  `SubscriberFolderListState`
  (`crates/horizon-core/src/sync/folder_list_client.rs`) matches each inbound
  `FolderListReply` by `node_id` and `request_id` against an open request,
  supersedes older requests for the same consumer (`Superseded`), caps open
  requests at `4`, enforces a `5` s time limit (`TimedOut`), resolves open
  handles to `HomeOffline` on disconnect or reconnect, re-validates every
  path, entry name, and count with the protocol validators (`Invalid` and a
  warning on bad replies), writes nothing to SQLite, and never touches the
  local filesystem with a path from a reply.
- **The home workspace picker treats listing text as untrusted plain display text.**
  The pure browse model (`crates/horizon-core/src/dir_search/home_browse.rs`)
  and the away picker controller (`crates/horizon-ui/src/dir_picker/home.rs`)
  consume validated `FolderListing` values, paint folder names and paths as
  plain text only, expand `~` strictly against the home's reported `home` path
  (never sending `~` to the home), and never pass any home path or entry name
  to local filesystem APIs (`std::fs`, `Path::exists`, or local `dir_search`
  walks).

## What the guarantees do not cover

- **Secrecy of folder names inside the home folder from a Full access device.**
  An away device with the Full access role can already open a shell panel on the
  home.
- **Confinement of a typed path for a new workspace.** The folder listing does
  not restrict `CreateWorkspaceAction.cwd`; the existing check in
  `crates/horizon-core/src/sync/publisher/workspace_folder.rs` applies to it.
- **Race-free listing when folders change during a read.** Directory entries,
  symbolic links, or `.git` markers that change while `read_dir` runs can
  produce a point-in-time snapshot that differs from later state.
- **One uniform refusal outcome.** The node returns distinct outcomes for
  `NotFound`, `NotADirectory`, and `Denied`, while never returning a path
  outside the home folder.
