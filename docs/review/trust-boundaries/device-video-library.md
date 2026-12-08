---
applyTo: "crates/horizon-core/src/sync/device_video/library.rs,crates/horizon-core/src/sync/device_video/mod.rs,crates/horizon-core/src/sync/device_video/decoder.rs"
---

# Trust boundary of the runtime H.264 codec library loader

A home or an away desktop loads the vendor prebuilt OpenH264 shared library at run time through `crates/horizon-core/src/sync/device_video/library.rs`. Horizon does not compile OpenH264 from source. Because `BROWSER_VIDEO_ADVERTISED` is `true` by default, an away desktop now downloads and loads the verified vendor library off the UI thread by default when it watches a browser panel of a home while `sync.device_mirror.video_codec` is `auto`. Setting `sync.device_mirror.video_codec` to `jpeg` prevents the download and load on that side.

## Untrusted: network transport, vendor host, and cached disk file

All bytes from the network, from `ciscobinary.openh264.org`, and from the local cache path before verification are untrusted input.

- **Pinned targets and digests.** `PINNED_LIBRARIES` compiles in the exact file name, version (`2.7.0`), archive SHA-256, and decompressed library SHA-256 for four targets: Linux `x86_64`, Linux `aarch64`, macOS `aarch64`, and macOS `x86_64`. Unsupported targets fail with `OpenH264LibraryError::UnsupportedTarget` and never download or load a file.
- **Bounded HTTPS download with zero redirects.** `fetch_pinned_archive` connects only to `https://ciscobinary.openh264.org/<archive_name>` with `max_redirects(0)`, a `30` s global timeout (`FETCH_TIMEOUT`), and a `2 MiB` response cap (`MAX_ARCHIVE_BYTES`).
- **Two-stage SHA-256 verification before write.** `install_verified_archive` verifies the archive SHA-256 before decompression, decompresses with a `4 MiB` cap (`MAX_LIBRARY_BYTES`), and verifies the decompressed library SHA-256 before writing.
- **Private atomic install with no symlinks.** `write_library_atomically` stores the library under `<horizon_root>/codecs/openh264/<file_name>` inside a `0700` folder with file mode `0600`, refuses symlinks at the folder or destination path, calls `sync_all`, and renames atomically into place.
- **Re-verification on every load and no unpinned fallback.** `load_verified_api` calls `verify_library_file` before each load through `openh264`'s safe `OpenH264API::from_blob_path`. A file that fails the SHA-256 or size check is deleted and returns a typed error. Horizon never falls back to an unpinned file or a system shared library.
- **Off the UI thread, on request.** `DeviceVideoLibraryManager` does no file or network work at start. The first `request_ready` call starts one `horizon-openh264-fetch` worker thread and returns at once. `state` reports `Disabled`, `Idle`, `Downloading`, `Ready`, `UnsupportedTarget` or `Failed`. A disabled manager never starts the worker.

## Untrusted: H.264 access units given to the decoder

`crates/horizon-core/src/sync/device_video/decoder.rs` decodes Annex B H.264 access units into RGB8 pictures. The bytes come from a paired home through the hub and are untrusted input. The subscriber of an away desktop calls it for browser panels; `docs/review/trust-boundaries/sync-subscriber.md` states that boundary.

- **Input checks before the library.** `OpenH264DeviceDecoder::decode` refuses an empty access unit, an access unit that does not start with an Annex B start code, and a length that does not fit in `i32`. It returns `DeviceVideoError::InvalidBitstream`.
- **Bounded picture size before allocation.** `checked_rgb_len` accepts a decoded picture only when its width and height are in `1..=MAX_BROWSER_VIEWPORT_WIDTH` and `1..=MAX_BROWSER_VIEWPORT_HEIGHT`. The decoder allocates one RGB8 buffer of `width * height * 3` bytes only after this check.
- **Errors are values.** Each library error becomes `DeviceVideoError::DecodeFailed`. The decoder code has no panic path for input data.
- **Stream rules.** `H264PanelDecodeStream` starts a new decoder on each key frame. It gives no picture and reports that a key frame is necessary for a delta frame before a key frame, for a delta frame of a different `stream_id`, for a `frame_rev` that is not the last one plus one, and after a decode error.

The decoder does not guarantee the behaviour of the vendor library while it parses hostile bytes. The library is native code, and the pin and the SHA-256 check are the mitigation, as for the encoder. The library allocates its own picture buffers before `checked_rgb_len` sees the size.

Bounded property tests and hostile-input tests (`BRDEC-05` and `BRDEC-06` in `docs/testing/procedures/sync-browser-h264-decoder.md`) check these rules:

- **Protocol and state-machine property tests (`BRDEC-05`).** Property tests check that `sanitize_browser_frame` never panics on arbitrary fields and rejects oversized H.264 frames, frames without an Annex B start code, frames with `stream_id == 0`, and H.264 frames with a dirty rectangle. Property tests with a fake decoder check `H264PanelDecodeStream` against a reference model and check `SessionBrowserVideo` over two panels for monotonic `key_frame_epoch` rate limiting and library failure after three decode errors in a row.
- **Seeded hostile-input test against the pinned library (`BRDEC-06`).** A bounded, seeded ignored test in `crates/horizon-core/src/sync/device_video/decoder_hostile_input_tests.rs` (repeatable with `HORIZON_H264_HOSTILE_INPUT_SEED`) encodes 30 real frames across two sizes (`1280x720` and `170x98`) and feeds at least 20,000 mutated inputs (bit flips, byte overwrites, NAL-boundary and random truncations, NAL reorder, duplicated and dropped NAL units, spliced SPS/PPS across sizes, random bytes behind a start code, and oversized SPS NAL units) to the decoder. Inputs that are empty or have no Annex B start code are refused by `OpenH264DeviceDecoder::decode` with `DeviceVideoError::InvalidBitstream` before the native library and are counted separately. All other inputs reach the native library directly through `OpenH264DeviceDecoder`. The test requires at least 90 percent of all inputs to reach the native library directly and at least 85 percent of all inputs to reach the native library through `H264PanelDecodeStream` (with a separate share exercising wrong `stream_id` and `frame_rev` gap refusals). The test then checks clean key-frame recovery.
- **What these tests do not cover.** These tests are not coverage-guided fuzzing, do not run under a sanitizer build (such as ASan, UBSan, or MSan), use a bounded input count, and exercise an uninstrumented native vendor library.

## What the guarantees do not cover

- **Behaviour of the vendor binary once loaded.** After the pinned SHA-256 matches and the library is loaded into the process, Horizon relies on the vendor prebuilt library for H.264 encoding and decoding.
- **A process of the same user.** The check and the load are two reads of the same path. A process that runs as the same user, and can write in the private folder, can replace the file between them. The folder mode `0700` keeps other users out.
- **Vendor host availability.** If `ciscobinary.openh264.org` is offline, blocked or slow, the worker logs a warning and records `DeviceVideoLibraryState::Failed`. It does not try again until Horizon starts again.
