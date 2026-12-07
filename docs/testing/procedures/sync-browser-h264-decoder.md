---
procedure: sync-browser-h264-decoder
feature: browser-sync-h264-decoder
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync browser H.264 away decoder test procedure

## 1. Purpose

This procedure proves that the H.264 decoder for mirrored browser panels decodes
Annex B H.264 access units through the verified runtime OpenH264 library, enforces
viewport bounds before pixel allocation, and handles stream gaps. The tasks
`BRDEC-02` and `BRDEC-03` come with the change that connects the decoder to the
subscriber of an away desktop.

## 2. Applicability

- Candidate: a source build of `horizon-core`.
- Platforms: Linux (`x86_64`, `aarch64`) and macOS (`aarch64`, `x86_64`).
- This procedure does not test: enabling `BROWSER_VIDEO_ADVERTISED` for production
  users or away-device H.264 decoding for VNC device panels.

## 3. Safety

> **CAUTION:** DO NOT RUN `BRDEC-04` IN AN OFFLINE ENVIRONMENT OR WITHOUT APPROVING AN
> OUTBOUND HTTPS DOWNLOAD. Step `BRDEC-04` downloads the vendor prebuilt OpenH264
> `2.7.0` archive from `https://ciscobinary.openh264.org/` into a temporary folder and
> loads the verified shared library into the test process.

## 4. Equipment and preconditions

- Rust stable toolchain (1.95 or newer).
- A clean checkout of the candidate commit.
- For `BRDEC-04`: outbound HTTPS access to `ciscobinary.openh264.org`.

## 5. Setup

1. Change to the repository root directory.

   Result: The shell is in the candidate checkout.

## 6. Tasks

### 6.1 `BRDEC-01`: Decoder viewport bounds and stream state rules

1. Run the H.264 decoder unit tests:

   ```bash
   cargo test -p horizon-core --lib sync::device_video::decoder
   ```

   Result: All tests pass with zero network calls. `checked_rgb_len` rejects zero,
   negative, and oversized dimensions before allocating RGB8 memory.
   `H264PanelDecodeStream` starts a fresh decoder on key frames, accepts `Ok(None)`
   without error, and resets to wait for a key frame on a delta before a key frame,
   a `frame_rev` gap, a new `stream_id` delta, or a decode or init error.

### 6.2 `BRDEC-04`: Real OpenH264 library 60-frame round trip and dropped-delta recovery

1. Run the ignored real-library round-trip test once:

   ```bash
   cargo test -p horizon-core --lib real_openh264_library_round_trips_60_browser_frames_and_recovers_after_dropped_delta -- --ignored --nocapture
   ```

   Result: The test passes. The downloaded archive and decompressed library match the
   pinned SHA-256 digests. All 60 encoded 1280x720 synthetic scrolling-page frames
   decode to `1280 * 720 * 3` RGB8 bytes within the per-channel mean absolute
   difference tolerance. Dropping one delta triggers `NeedsKeyFrame`, and the next
   key frame decodes cleanly within tolerance. Record the printed average and maximum
   decode milliseconds per frame and per-channel MAD values.

## 7. Pass criteria

- Every command in Sections 6.1 and 6.2 exits with status `0`.
- Requirement `SYNC-117` passes.

## 8. Cleanup

1. No cleanup is necessary; `BRDEC-04` removes its temporary directory on exit.

   Result: No test artifacts remain in the checkout.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
