---
procedure: sync-device-video-library
feature: device-sync-video-library
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync device video library loader test procedure

## 1. Purpose

This procedure proves that a home loads the H.264 encoder library only from a
file that matches its pinned SHA-256, and that the download is bounded.

## 2. Applicability

- Candidate: a source build of `horizon-core`.
- Platforms: Linux (`x86_64`, `aarch64`) and macOS (`aarch64`, `x86_64`).
- This procedure does not test: the H.264 encoder, the frame exporter or an
  away device.

## 3. Equipment and preconditions

- Rust stable toolchain (1.95 or newer).
- A clean checkout of the candidate commit.
- For `DEVLIB-02`: outbound HTTPS access to `ciscobinary.openh264.org`.

## 4. Setup

1. Change to the repository root directory.

   Result: The shell is in the candidate checkout.

## 5. Tasks

### 5.1 `DEVLIB-01`: Pinned table and digest checks

1. Run the loader unit tests:

   ```bash
   cargo test -p horizon-core --lib sync::device_video::library
   ```

   Result: All tests pass and use no network. The pinned table has an entry for
   Linux `x86_64`, Linux `aarch64`, macOS `aarch64` and macOS `x86_64`, each
   with the SHA-256 of the archive and of the library. A stored file with a
   wrong digest fails the check and is deleted. An archive with a wrong digest
   is refused and no file is written. A new manager starts no worker.

### 5.2 `DEVLIB-02`: Download, check and load of the real library

> [!CAUTION]
> This step downloads the prebuilt OpenH264 `2.7.0` archive for the target of
> the machine from `https://ciscobinary.openh264.org/` into a temporary folder.

1. Run the ignored test on each supported target that is available:

   ```bash
   cargo test -p horizon-core --lib real_library_downloads_verifies_and_loads_for_this_target -- --ignored
   ```

   Result: The test passes. The archive and the library match their pinned
   SHA-256, the library loads, the file has mode `0600`, and a second call uses
   the stored file.

## 6. Pass criteria

- Each command in Section 5 exits with status `0`.
- Requirement `SYNC-101` passes.

## 7. Cleanup

The tests use temporary folders that they remove. No cleanup is necessary.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
