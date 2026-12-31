---
procedure: sync-panel-file-fetch
feature: device-sync-panel-file-fetch
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync panel file fetch test procedure

## 1. Purpose

This procedure proves that an away device with the **Full access** role can
fetch an allowed image, PDF, or negotiated MP4/QuickTime video file named in a
home panel, and that the home and hub refuse all disallowed requests and keep
mixed-version peers working.

## 2. Applicability

- Candidate: a source build of the `horizon-sync-protocol`, `horizon-hub` and
  `horizon-core` crates.
- Platforms: Linux and macOS.
- This procedure does not test: UI preview display or UI settings controls.

## 3. Equipment and preconditions

- Rust stable toolchain (1.95 or newer) and `cargo-nextest`.
- A clean checkout of the candidate commit.

## 4. Setup

1. Change to the repository root directory.

   Result: The shell is in the candidate checkout.

## 5. Tasks

### 5.1 `PFILE-01`: Protocol round trip and validation

1. Run the protocol unit tests:

   ```bash
   cargo nextest run -p horizon-sync-protocol -- panel_file
   ```

   Result: All `panel_file` tests pass. `PanelFileRequest`, `PanelFileChunk`
   (including `PanelFileOutcome::Disabled`), `PanelFileChunkAck`,
   `panel-file-fetch-v1`, `panel-file-fetch-video-v1`, and
   `panel-file-fetch-text-v1` round-trip and reject invalid bounds and magic bytes (including audio-only `M4A `, `heic`, and
   short `ftyp` headers).

### 5.2 `PFILE-02`: Home node path, owner, special file, content, size, and swap rules

1. Run the home node file-service unit tests:

   ```bash
   cargo nextest run -p horizon-core --lib panel_file
   ```

   Result: All `panel_file` unit tests pass. PNG, JPEG, GIF, WebP, and PDF files
   (plus MP4 and QuickTime videos when `panel-file-fetch-video-v1` is
   negotiated) under the home folder or the user temporary folder succeed when
   their exact path occurs as a whole path token in panel output. Without
   `panel-file-fetch-video-v1`, MP4 and QuickTime files are refused cleanly
   with `PanelFileOutcome::Refused` and an empty `media_type`. UTF-8 text files
   succeed only when `panel-file-fetch-text-v1` is negotiated. A sign-in file in
   a hidden folder, a link to it with a Markdown name, `.env`, a file with the
   name or the content of a key, and a binary file with a Markdown name are
   refused also then. A path that occurs only
   as the end part of a longer path or as the start of a longer file name is
   refused. A path that a program wrapped on 2 to 8 rows succeeds in the
   measured shapes of two coding agents; a folder at the end of a row with a
   file name on the next row, a continuation without indentation or with
   more than 16 columns of it, and a path on 9 rows are refused. When the home setting is off, the node returns
   `PanelFileOutcome::Disabled` with an empty detail string and inspects no
   file. A file in a dot folder that the refuse list does not name succeeds.
   Disallowed paths, the folders of the refuse list, escaping symbolic links, FIFOs and other
   special files (refused before open), files not owned by the Horizon user in
   either root, wrong content bytes, files over 20 MiB, and absent paths return
   the same `PanelFileOutcome::Refused` outcome with an empty detail string. A
   file replaced on disk after chunk 0 still delivers the original open file.

### 5.4 `PFILE-04`: Hub relay role, revocation, capability, limit, and timeout checks

1. Run the hub relay integration tests:

   ```bash
   cargo nextest run -p horizon-hub --test panel_file_relay
   ```

   Result: The hub relays chunks (including `PanelFileOutcome::Disabled`) for a
   **Full access** device with zero SQLite growth, relays MP4/QuickTime chunks
   only when both the home and away device declare `panel-file-fetch-video-v1`,
   and text chunks only when both declare `panel-file-fetch-text-v1`
   (converting unnegotiated video and text chunks to `PanelFileOutcome::Refused` without
   dropping either session), refuses **View & approve** and revoked devices,
   refuses requests to an older node without `panel-file-fetch-v1`, enforces
   one active transfer and a rate limit per device, and times out stalled
   transfers.

### 5.5 `PFILE-05`: Subscriber client and end-to-end transfer

1. Run the end-to-end subscriber integration tests:

   ```bash
   cargo nextest run -p horizon-core --test sync -E 'test(panel_file::)'
   ```

   Result: The away device fetches a multi-chunk image and a PDF from a live
   home through the hub, receives a distinct disabled error when the home
   setting is off, and sends no request to a home whose `Welcome` omits
   `panel-file-fetch-v1`.

### 5.6 PFILE-06 Panel upload and preview

1. Run `cargo nextest run -p horizon-sync-protocol -- sync_upload_any_capability_media_type_and_2gib_bounds`.
2. Run `cargo nextest run -p horizon-core --test sync panel_file::sync_transfer_uploads_in_order_and_previews_only_panel_files`.
3. Run `cargo nextest run -p horizon-core --lib sync_scope_rejects_a_sibling_upload_and_relative_parent sync_upload_saves_any_type_with_extension_rule_mode_0600_and_streaming_part_cleanup sync_upload_refuses_when_free_space_after_file_is_below_1gib sync_upload_client_`.
4. Run `cargo nextest run -p horizon-core --lib sync_preview_serves_sibling_worktree_and_temp_files_for_working_folder_panel sync_preview_and_fetch_share_root_matrix`.
5. Run `cargo nextest run -p horizon-hub --test panel_file_relay hub_allows_long_active_upload_past_old_total_timeout_and_times_out_idle_upload`.
6. Check that the home returns an empty path before the last chunk and the correct file after it. Check the file and folder permissions (`0700` folder, `0600` saved file, never executable). Check that an MP4, a ZIP, and a file with no extension upload under generated names with the original extension rule (`1..=10` ASCII alphanumeric lowercased, else none), that a file over `2 GiB` is refused with `TooLarge`, that an older home without `panel-file-upload-any-v1` returns `HomeTooOld`, and that a file that changes length during transfer stops with `FileChanged`. A device with **View & approve** gets a refusal. A disabled home returns `Disabled`.
7. Check that the working-folder file, a sibling file below the home folder, a file in the user temporary folder, and the uploaded file open. A file outside the allowed roots, a path on the refuse list, a path with `..`, an escaping symbolic link, and the private upload of another panel must give a uniform refusal. Fetch and preview keep their `20 MiB` limit and their list of types.
8. Check that the saved path is below `horizon/panel-files` in the cache folder of the test home user, and that the test home folder has no `.horizon-panel-files` folder.

### 5.7 PFILE-07 Upload folder and refuse list

1. Run `cargo nextest run -p horizon-core -- sync_upload sync_file_refuse_list sync_file_text_rule serves_dot_folders`.

   Result: All tests pass. The upload folder is private and in the cache folder of the user. An upload older than 7 days leaves the folder when the next upload arrives, and a newer file stays. A file that does not fit in the `4 GiB` size limit, the `1024` entry limit, or the `1 GiB` free-space reserve is refused with `RateLimited`. The folder of a panel that left the home goes away after the grace time, and a folder with a foreign file stays. The folder of earlier versions empties itself by age. Each group of the refuse list refuses its paths, and a different dot folder is served. A picture in the folder of a coding agent is served, and a JSON file there is refused by the rule for text. A request gets a complete upload of its own panel only.

For a cross-machine run, use the candidate home and an away device that declares the transfer capability. Use a test panel and a sample image or PDF.

CAUTION: Enabling panel files gives an away device with Full access permission to save files and request eligible files from a panel.

Enable `sync.allow_panel_file_fetch` in the home settings and restart the test home. Repeat the upload and preview with a file larger than 256 KiB. Record the outcome and the byte count. Keep paths and file contents private.

### 5.8 `PFILE-08`: Pipelined upload window, hub wake, and loopback latency

1. Run the upload window, session wake, and latency tests:

   ```bash
   cargo nextest run -p horizon-core --lib sync_upload_client_pipelines_up_to_window_and_refills_in_order
   cargo nextest run -p horizon-core --test sync -E 'test(panel_file_window::)'
   cargo test -p horizon-core --test sync panel_file_window::sync_upload_latency_measurement -- --nocapture
   ```

   Result: All tests pass. A device with `panel-file-upload-window-v1` pipelines up to 8 chunks in order, a 9th unacknowledged chunk or out-of-order chunk is refused, a legacy device without the capability is limited to 1 chunk in flight, and a legacy home node without the capability receives chunks paced 1-in-flight. The hub session loop drains frames already buffered in `tungstenite` without waiting for a new readiness event, handles a waker and a readable socket in the same turn, and notices peer close promptly. The measurement prints loopback timing for 4 MiB and 16 MiB uploads.

### 5.9 `PFILE-09`: Upload discard and in-progress cancellation

1. Run the discard unit and end-to-end tests:

   ```bash
   cargo nextest run -p horizon-sync-protocol -- sync_discard
   cargo nextest run -p horizon-core --lib sync_discard
   cargo nextest run -p horizon-core --test sync -E 'test(panel_file_discard::)'
   ```

   Result: All tests pass. A **Full access** device deletes a saved upload in that panel's private upload folder below `horizon/panel-files/node-<digest>/` in the user cache folder (or the legacy `~/.horizon-panel-files/panel-<digest>/` folder of the same panel) and receives `Deleted`; a second discard returns `NotFound`. Symlinks, `..`, other panels' folders, directories, outside paths, `.part` files, and non-upload filenames return `Refused`. A **View & approve** device receives `Refused`. A home with `sync.allow_panel_file_fetch` off returns `Disabled`. Discarding an in-progress upload cancels it and frees the transfer slot (including with several chunks in flight in the upload window or buffered for an older home). If a cancel or device disconnect races the final chunk after it is forwarded, the hub keeps the relay cancel-pending, swallows upload replies, deletes the saved file on the home when the final reply returns `saved_path`, and replies `Deleted` (or the mapped non-OK outcome / `TimedOut` / `Unavailable`). Disconnecting mid-upload causes the hub to notify a capable home node to drop the partial upload. A home without `panel-file-discard-v1` receives no `PanelFileDiscard` frame and the hub returns `Unavailable`.

### 5.10 `PFILE-10`: Handshake client metadata and refusal diagnostics

1. Run the protocol validation, hub decision-invariance, and refusal log tests:

   ```bash
   cargo nextest run -p horizon-sync-protocol -- client_info
   cargo nextest run -p horizon-hub --test client_software_hello --test session_end_log
   cargo nextest run -p horizon-core --lib client_info sync_refusal_logs_distinguish_preview_and_fetch_path_scope_and_client_metadata
   ```

   Result: All tests pass. `Hello.client_software` (field `9`, max `32` bytes) and
   `Hello.client_version` (field `10`, max `64` bytes) accept ASCII
   `[A-Za-z0-9._+-]`, map empty values to `"unknown"`, and replace invalid values
   with `"invalid"`. Old `Hello` bytes decode cleanly on a new home, and new
   `Hello` bytes decode cleanly on an old home. Build-commit resolution reports
   the updated commit after a new commit in a normal checkout, a Git worktree, a
   detached `HEAD`, or a packed-refs branch, accepts only short hex in
   `HORIZON_BUILD_COMMIT`, and reports `<version>` only without `.git` or `git`.
   Sessions that differ only in these fields receive identical access and
   capability decisions. Panel file refusal logs record `path_scope="working_folder"`
   for `PanelFilePreview` and `path_scope="home_wide"` for `PanelFileRequest`,
   with `client_software` and `client_version` and no file path.

2. Start a test home with `horizon home run` and connect an away client. Send a
   panel file preview request that the home refuses (for example, a path outside
   the allowed roots or on the refuse list). Read the home log output.

   Result: The connect log line and the refusal log line include
   `client_software` and `client_version` (`"unknown"` for an older client that
   omits them). The panel file refusal log line includes `path_scope="working_folder"`
   for `PanelFilePreview` (or `path_scope="home_wide"` for `PanelFileRequest`)
   and `reason`, and does not contain the requested file path. Both request paths
   allow the same roots through `resolve_panel_file_location`; `path_scope` tells
   which request the client sent.

3. Close the away client. Read the home log output.

   Result: The log has one `sync session ended` line for the session, with the same
   `device_id`, `client_software` and `client_version` as the connect line.
   `reason` is `closed_by_peer` or `connection_lost`, and `duration_ms` agrees
   with the time that the client was connected (`SYNC-248`).

4. Connect the away client again. Revoke the device on the home. Read the home log
   output.

   Result: The log has one more `sync session ended` line, and its `reason` is
   `access_ended`.

### 5.11 `PFILE-11`: Start an upload again after a dead link

1. Run the replacement tests:

   ```bash
   cargo nextest run -p horizon-hub -E 'test(replace::) + test(an_input_in_the_old_connection)'
   cargo nextest run -p horizon-core --test sync --success-output final -E 'test(session_replace::)'
   ```

   Result: All tests pass. The upload test prints
   `upload complete at try 1` and a time below 1 second. The old connection stays
   open during the test, so the hub cannot see that it is dead.

2. Do this step on two machines. Start a test home with panel files enabled and
   connect an away client that sends `Hello.client_instance`. Start the upload of
   a file of at least 20 MiB.

   Result: The away client shows the progress of the upload.

3. Before the upload is complete, cut the link of the away client without a
   normal close. For example, turn off its network adapter. Wait 5 seconds and
   turn it on again.

   Result: The away client connects again.

4. Start the same upload again immediately.

   Result: The upload starts at the first try and does not show a
   rate limit message. The home saves the complete file.

5. Read the home log output.

   Result: The log does not contain the value of `client_instance`.

## 6. Pass criteria

- Every command in Section 5 exits with status `0`.
- Requirements `SYNC-54`, `SYNC-56`, `SYNC-57`, `SYNC-59`, `SYNC-60`, `SYNC-99`, `SYNC-102`, `SYNC-105`, `SYNC-149`, and `SYNC-187` pass.

## 7. Cleanup

1. No persistent state or external resource stays after the tests finish.

   Result: The checkout stays clean.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
