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

This procedure proves that an away desktop decodes inbound Annex B H.264 browser
frames through the verified runtime OpenH264 library off the UI thread by default
(`BROWSER_VIDEO_ADVERTISED = true`), enforces viewport bounds before pixel allocation,
handles stream gaps and key frame requests, keeps `browser-video-v1` off when
`video_codec` is `jpeg`, when the library is not ready, or when the kill switch is
`false`, and falls back to JPEG after three consecutive decode failures.

## 2. Applicability

- Candidate: a source build of `horizon-sync-protocol`, `horizon-hub`, `horizon-core`,
  and `horizon-ui`.
- Platforms: Linux (`x86_64`, `aarch64`) and macOS (`aarch64`, `x86_64`).
- This procedure does not test: away-device H.264 decoding for VNC device panels or
  the away desktop view menu (see
  [`sync-mirror-browser-view`](sync-mirror-browser-view.md)).

## 3. Safety

> **CAUTION:** DO NOT RUN `BRDEC-04` OR `BRDEC-06` IN AN OFFLINE ENVIRONMENT OR WITHOUT
> APPROVING AN OUTBOUND HTTPS DOWNLOAD. Steps `BRDEC-04` and `BRDEC-06` download the
> vendor prebuilt OpenH264 `2.7.0` archive from `https://ciscobinary.openh264.org/` into
> a temporary folder and load the verified shared library into the test process.

## 4. Equipment and preconditions

- Rust stable toolchain (1.95 or newer).
- A clean checkout of the candidate commit.
- For `BRDEC-04` and `BRDEC-06`: outbound HTTPS access to `ciscobinary.openh264.org`.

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

### 6.2 `BRDEC-02`: Subscriber capability gate, watch demand, epoch rate limit, and fallback

1. Run the subscriber browser video unit tests:

   ```bash
   cargo test -p horizon-core --lib sync::subscriber::browser_video::tests::subscriber_hello_includes_browser_video_with_shipped_constant_and_omits_when_disabled
   cargo test -p horizon-core --lib sync::subscriber::browser_video::tests::h264_key_delta_gap_epoch_rate_limit_new_stream_and_jpeg_fallback_work
   cargo test -p horizon-core --lib sync::subscriber::browser_video::tests::three_consecutive_decode_failures_mark_library_failed_and_make_capability_stale
   cargo test -p horizon-core --lib sync::subscriber::browser_video::tests::h264_frame_without_decoder_drops_cleanly_without_panic
   cargo test -p horizon-core --lib sync::subscriber::browser_video::tests::jpeg_frame_ends_an_open_key_frame_request
   ```

   Result: All five tests pass. With the shipped `BROWSER_VIDEO_ADVERTISED = true`,
   default config, and a ready library, `Hello` includes `browser-video-v1` and
   watches ask for H.264. With `video_codec = jpeg`, a non-ready library, or the kill
   switch set to `false`, `Hello` omits `browser-video-v1` and watches ask for JPEG.
   `frame_rev` gaps keep the last picture and raise `key_frame_epoch` at most once
   per second, new `stream_id` key frames start fresh, JPEG still works after H.264,
   three consecutive decode failures mark the library failed, and H.264 frames
   without a decoder drop without panicking. A JPEG frame ends an open key frame
   request.

### 6.3 `BRDEC-03`: End-to-end hub relay, late join, and reconnect JPEG fallback

1. Run the in-process real-hub browser H.264 tests:

   ```bash
   cargo test -p horizon-core --lib sync::subscriber::browser_video::tests::real_hub_browser_h264_streams_key_delta_and_late_join_receives_cached_group
   cargo test -p horizon-core --lib sync::subscriber::browser_video::tests::real_hub_three_decode_failures_reconnect_without_capability_and_fall_back_to_jpeg
   ```

   Result: Both tests pass against a real in-process `horizon-hub`. The first watcher
   receives a decoded key frame and delta, and a late-joining second watcher receives
   the cached group from the hub and shows the picture without a new home frame.
   Three consecutive decode failures mark the library failed, trigger one reconnect
   without `browser-video-v1`, and deliver a decoded JPEG picture.

### 6.4 `BRDEC-04`: Real OpenH264 library 60-frame round trip and dropped-delta recovery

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

### 6.5 `BRDEC-05`: Property tests for protocol validation, decode stream state, and subscriber session

1. Run the protocol, decode-stream, and subscriber property tests:

   ```bash
   cargo test -p horizon-sync-protocol --lib browser::tests::sanitize_browser_frame
   cargo test -p horizon-core --lib sync::device_video::decoder_hostile_input_tests::h264_panel_decode_stream_property_invariants
   cargo test -p horizon-core --lib sync::subscriber::browser_video::tests::session_browser_video_property_invariants
   ```

   Result: All three tests pass in the normal test suite with zero network calls.
   `sanitize_browser_frame` never panics on arbitrary fields and refuses every H.264
   frame that is larger than `MAX_BROWSER_FRAME_BYTES`, has no Annex B start code, has
   `stream_id == 0`, or has a dirty rectangle. `H264PanelDecodeStream` matches its
   reference model on arbitrary access-unit sequences and never emits a picture for a
   delta after `NeedsKeyFrame` or `DecodeError` until a key frame is accepted.
   `SessionBrowserVideo` never panics on mixed JPEG, invalid JPEG, H.264, and unknown
   formats across two panels, keeps `key_frame_epoch` non-decreasing with at most one
   rise per second, and marks the library failed with no further decoder creation after
   three decode errors in a row.

   Limits: `BRDEC-05` uses fake decoders and does not run the native vendor library.

### 6.6 `BRDEC-06`: Bounded seeded hostile-input test against the real OpenH264 library

1. Run the ignored hostile-input test once:

   ```bash
   cargo test -p horizon-core --lib real_openh264_library_survives_20000_hostile_inputs_and_recovers -- --ignored --nocapture
   ```

   Result: The test passes without a process crash. It encodes 30 real frames across
   `1280x720` and `170x98`, then feeds at least 20,000 seeded mutated inputs (bit
   flips, byte overwrites, truncations at every NAL boundary and at random points, NAL
   reordering, duplicated and dropped NAL units, spliced SPS/PPS from the other size,
   random bytes behind an Annex B start code, and oversized SPS NAL units) to the
   decoder. Inputs that are empty or have no Annex B start code are refused by
   `OpenH264DeviceDecoder::decode` with `DeviceVideoError::InvalidBitstream` before
   the native library and are counted separately. All other inputs reach the native
   library directly through `OpenH264DeviceDecoder`. The test requires at least
   90 percent of all inputs to reach the native library directly and at least
   85 percent of all inputs to reach the native library through
   `H264PanelDecodeStream` (with a separate share exercising wrong `stream_id` and
   `frame_rev` gap refusals). Every decoded picture has
   dimensions inside `1..=MAX_BROWSER_VIEWPORT_WIDTH` by
   `1..=MAX_BROWSER_VIEWPORT_HEIGHT` and `rgb.len() == width * height * 3`. After the
   hostile inputs, a clean key frame decodes within tolerance on both the direct decoder
   and the panel stream. Record the printed seed and outcome counts. To repeat a run
   with a specific seed, set `HORIZON_H264_HOSTILE_INPUT_SEED`.

   Limits: `BRDEC-05` and `BRDEC-06` do not perform coverage-guided fuzzing, do not use
   a sanitizer build, test a bounded input count, and do not instrument the native
   vendor library.

## 7. Pass criteria

- Every command in Sections 6.1 through 6.6 exits with status `0`.
- Requirements `SYNC-117` and `SYNC-118` pass.

## 8. Cleanup

1. No cleanup is necessary; `BRDEC-04` and `BRDEC-06` remove their temporary
   directories on exit.

   Result: No test artifacts remain in the checkout.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
