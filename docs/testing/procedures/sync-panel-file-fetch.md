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

This procedure proves that the panel file fetch messages are valid, and that the
home refuses all disallowed requests for a file named in a home panel.

## 2. Applicability

- Candidate: a source build of the `horizon-sync-protocol` and `horizon-core`
  crates.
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
   path occurs as a whole path token in panel output. A path that occurs only
   as the end part of a longer path or as the start of a longer file name is
   refused. When the home setting is off, the node returns
   `PanelFileOutcome::Disabled` with an empty detail string and inspects no
   file. Disallowed paths, dot folders, escaping symbolic links, FIFOs and other
   special files (refused before open), files not owned by the Horizon user in
   either root, wrong content bytes, files over 20 MiB, and absent paths return
   the same `PanelFileOutcome::Refused` outcome with an empty detail string. A
   file replaced on disk after chunk 0 still delivers the original open file.

## 6. Pass criteria

- Every command in Section 5 exits with status `0`.
- Requirement `SYNC-56` passes.

## 7. Cleanup

1. No persistent state or external resource stays after the tests finish.

   Result: The checkout stays clean.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
