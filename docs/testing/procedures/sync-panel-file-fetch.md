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
fetch an allowed image or PDF file named in a home panel, and that the home and
hub refuse all disallowed requests.

## 2. Applicability

- Candidate: a source build of the `horizon-sync-protocol`, `horizon-hub`,
  `horizon-core`, and `horizon-ui` crates.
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
   (including `PanelFileOutcome::Disabled`), `PanelFileChunkAck`, and
   `panel-file-fetch-v1` round-trip and reject invalid bounds and magic bytes.

### 5.2 `PFILE-02`: Home node path, owner, special file, content, size, and swap rules

1. Run the home node file-service unit tests:

   ```bash
   cargo nextest run -p horizon-core --lib panel_file
   ```

   Result: All `panel_file` unit tests pass. PNG, JPEG, GIF, WebP, and PDF files
   under the home folder or the user temporary folder succeed when their exact
   path occurs in panel output. When the home setting is off, the node returns
   `PanelFileOutcome::Disabled` with an empty detail string and inspects no
   file. Disallowed paths, dot folders, escaping symbolic links, FIFOs and other
   special files (refused before open), files not owned by the Horizon user in
   either root, wrong content bytes, files over 20 MiB, and absent paths return
   the same `PanelFileOutcome::Refused` outcome with an empty detail string. A
   file replaced on disk after chunk 0 still delivers the original open file.

### 5.3 `PFILE-03`: Default-off setting and `horizon home files`

1. Run the home CLI unit tests:

   ```bash
   cargo nextest run -p horizon-ui -- home_cli
   ```

   Result: `SyncConfig.allow_panel_file_fetch` defaults to `false` for new and
   existing stores. `horizon home files on` and `horizon home files off` save
   the setting to `settings.sqlite` and update a live home through local IPC.

### 5.4 `PFILE-04`: Hub relay role, revocation, capability, limit, and timeout checks

1. Run the hub relay integration tests:

   ```bash
   cargo nextest run -p horizon-hub --test panel_file_relay
   ```

   Result: The hub relays chunks (including `PanelFileOutcome::Disabled`) for a
   **Full access** device with zero SQLite growth, refuses **View & approve**
   and revoked devices, refuses requests to an older node without
   `panel-file-fetch-v1`, enforces one active transfer and a rate limit per
   device, and times out stalled transfers.

### 5.5 `PFILE-05`: Subscriber client and end-to-end transfer

1. Run the end-to-end subscriber integration tests:

   ```bash
   cargo nextest run -p horizon-core --test sync_panel_file
   ```

   Result: The away device fetches a multi-chunk image and a PDF from a live
   home through the hub, receives a distinct disabled error when the home
   setting is off, and sends no request to a home whose `Welcome` omits
   `panel-file-fetch-v1`.

## 6. Pass criteria

- Every command in Section 5 exits with status `0`.
- All requirements `SYNC-54` through `SYNC-57` pass.

## 7. Cleanup

1. No persistent state or external resource stays after the tests finish.

   Result: The checkout stays clean.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
