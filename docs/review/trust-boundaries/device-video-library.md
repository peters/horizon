---
applyTo: "crates/horizon-core/src/sync/device_video/library.rs,crates/horizon-core/src/sync/device_video/mod.rs"
---

# Trust boundary of the runtime H.264 encoder library loader

A home loads the vendor prebuilt OpenH264 shared library at run time through `crates/horizon-core/src/sync/device_video/library.rs`. Horizon does not compile OpenH264 from source.

## Untrusted: network transport, vendor host, and cached disk file

All bytes from the network, from `ciscobinary.openh264.org`, and from the local cache path before verification are untrusted input.

- **Pinned targets and digests.** `PINNED_LIBRARIES` compiles in the exact file name, version (`2.7.0`), archive SHA-256, and decompressed library SHA-256 for four targets: Linux `x86_64`, Linux `aarch64`, macOS `aarch64`, and macOS `x86_64`. Unsupported targets fail with `OpenH264LibraryError::UnsupportedTarget` and never download or load a file.
- **Bounded HTTPS download with zero redirects.** `fetch_pinned_archive` connects only to `https://ciscobinary.openh264.org/<archive_name>` with `max_redirects(0)`, a `30` s global timeout (`FETCH_TIMEOUT`), and a `2 MiB` response cap (`MAX_ARCHIVE_BYTES`).
- **Two-stage SHA-256 verification before write.** `install_verified_archive` verifies the archive SHA-256 before decompression, decompresses with a `4 MiB` cap (`MAX_LIBRARY_BYTES`), and verifies the decompressed library SHA-256 before writing.
- **Private atomic install with no symlinks.** `write_library_atomically` stores the library under `<horizon_root>/codecs/openh264/<file_name>` inside a `0700` folder with file mode `0600`, refuses symlinks at the folder or destination path, calls `sync_all`, and renames atomically into place.
- **Re-verification on every load and no unpinned fallback.** `load_verified_api` calls `verify_library_file` before each load through `openh264`'s safe `OpenH264API::from_blob_path`. A file that fails the SHA-256 or size check is deleted and returns a typed error. Horizon never falls back to an unpinned file or a system shared library.
- **Off the UI thread, on request.** `DeviceVideoLibraryManager` does no file or network work at start. The first `request_ready` call starts one `horizon-openh264-fetch` worker thread and returns at once. `state` reports `Disabled`, `Idle`, `Downloading`, `Ready`, `UnsupportedTarget` or `Failed`. A disabled manager never starts the worker.

## What the guarantees do not cover

- **Behaviour of the vendor binary once loaded.** After the pinned SHA-256 matches and the library is loaded into the process, Horizon relies on the vendor prebuilt library for H.264 encoding.
- **A process of the same user.** The check and the load are two reads of the same path. A process that runs as the user of the home, and can write in the private folder, can replace the file between them. The folder mode `0700` keeps other users out.
- **Vendor host availability.** If `ciscobinary.openh264.org` is offline, blocked or slow, the worker logs a warning and records `DeviceVideoLibraryState::Failed`. It does not try again until the home starts again.
