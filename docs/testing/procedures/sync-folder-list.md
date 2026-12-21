---
procedure: sync-folder-list
feature: device-sync-folder-list
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync folder listing test procedure

## 1. Purpose

This procedure proves that an away device with the **Full access** role can list
subfolders under a home node's home folder, and that the hub and home node
enforce role, capability, routing, rate, timeout, and home-confinement rules.

## 2. Applicability

- Candidate: a source build of the `horizon-sync-protocol`, `horizon-hub`,
  `horizon-core`, and `horizon-ui` crates.
- Platforms: Linux and macOS.
- Interactive away-device picker UI checks live in task `NWP-16` of
  [the new workspace picker procedure](new-workspace-picker.md).

## 3. Equipment and preconditions

- Rust stable toolchain (1.95 or newer) and `cargo-nextest`.
- A clean checkout of the candidate commit.

## 4. Setup

1. Change to the repository root directory.

   Result: The shell is in the candidate checkout.

## 5. Tasks

### 5.1 `FLIST-01`: Protocol round trip and validation

1. Run the protocol unit tests:

   ```bash
   cargo nextest run -p horizon-sync-protocol -- folder_list
   ```

   Result: All `folder_list` tests pass. `FolderListRequest`, `FolderListReply`,
   and `folder-list-v1` round-trip cleanly and reject zero request IDs, relative
   paths, NUL or control characters, oversized paths, more than 500 entries,
   entry names over 255 bytes or with path separators, more than 12 recent
   folders, and non-empty fields on error replies.

### 5.2 `FLIST-02`: Hub relay role, capability, routing, rate, and timeout checks

1. Run the hub relay integration tests:

   ```bash
   cargo nextest run -p horizon-hub --test folder_list_relay
   ```

   Result: All tests pass. The hub advertises `folder-list-v1`, forwards
   requests from a **Full access** away device to a connected node with the
   capability, routes each reply only to the asking device, drops unknown
   replies, refuses **View & approve** devices with `RoleDenied`, rejects node
   sessions, and returns `Unavailable` for offline nodes, nodes without the
   capability, concurrent requests, rate-limit hits, and timeouts.

### 5.3 `FLIST-03`: Home node listing, confinement, symlinks, and recent folders

1. Run the home node folder-listing unit tests with synthetic folders:

   ```bash
   cargo nextest run -p horizon-core --lib folder_list
   ```

   Result: All tests pass. The home node lists only directories (skipping files
   and invalid UTF-8 names), sorts case-insensitively, marks `.git` folders,
   hides dot folders unless requested, truncates at 500 entries, refuses paths
   outside the home folder and symbolic links that leave the home folder with
   `Denied`, lists symbolic links that stay inside the home folder as their
   canonical target, reports `NotFound` and `NotADirectory`, bounds `recent` to
   at most 12 deduplicated existing directories inside the home folder on
   empty-path requests only, and runs on a worker thread off the publisher loop.

### 5.4 `FLIST-04`: Away subscriber client state, validation, and hub round trip

1. Run the away client unit tests:

   ```bash
   cargo nextest run -p horizon-core --lib folder_list_client
   ```

   Result: All `folder_list_client` tests pass. The client matches replies by
   `node_id` and `request_id`, invokes the wake callback, supersedes an older
   request for the same consumer, enforces the `5` s time limit, resolves open
   handles to `HomeOffline` on disconnect, bounds in-flight requests to `4`,
   frees slots when handles drop, and rejects malformed replies with `Invalid`.

2. Run the away client integration tests with the real hub and publisher:

   ```bash
   cargo nextest run -p horizon-core --test sync -E 'test(folder_list_client::)'
   ```

   Result: All tests pass. A **Full access** away subscriber lists the home
   folder, hidden folders, and a subfolder, gets `NotFound`, `NotADirectory`,
   and `Denied` for missing, file, and outside paths, supersedes a rapid
   request cleanly, returns `HomeTooOld` without a wire frame when a hub omits
   `folder-list-v1`, and a **View & approve** subscriber gets `RoleDenied`.

## 6. Pass criteria

- Every command in Section 5 exits with status `0`.
- Requirements `SYNC-88`, `SYNC-89`, and `SYNC-138` pass.

## 7. Cleanup

1. No persistent state or external resource stays after the tests finish.

   Result: The checkout stays clean.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
