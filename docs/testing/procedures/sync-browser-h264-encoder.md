---
procedure: sync-browser-h264-encoder
feature: browser-sync-h264-encoder
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync browser H.264 home encoder test procedure

## 1. Purpose

This procedure proves that `BrowserFrameExporter` encodes watched browser panels as
bounded Annex B H.264 access units through the shared `H264PanelStream`,
`EncodeBudgetController`, and `DeviceVideoLibraryManager` by default (`BROWSER_VIDEO_ADVERTISED = true`), keeps JPEG
when `video_codec` is `jpeg`, when the kill switch is `false`, or when the library is
unavailable, and falls back to JPEG after three consecutive encode failures.

## 2. Applicability

- Candidate: a source build of `horizon-sync-protocol`, `horizon-hub`, `horizon-core`,
  and `horizon-ui`.
- Platforms: Linux (`x86_64`, `aarch64`) and macOS (`aarch64`, `x86_64`).
- This procedure does not test: H.264 decoding on an away device (see
  [`sync-browser-h264-decoder`](sync-browser-h264-decoder.md)) or the away desktop
  view menu (see [`sync-mirror-browser-view`](sync-mirror-browser-view.md)).

## 3. Safety

> **CAUTION:** DO NOT RUN `BRENC-04` IN AN OFFLINE ENVIRONMENT OR WITHOUT APPROVING AN
> OUTBOUND HTTPS DOWNLOAD. Step `BRENC-04` downloads the vendor prebuilt OpenH264
> `2.7.0` archive from `https://ciscobinary.openh264.org/` into a temporary folder and
> loads the verified shared library into the test process.

## 4. Equipment and preconditions

- Rust stable toolchain (1.95 or newer).
- A clean checkout of the candidate commit.
- For `BRENC-04`: outbound HTTPS access to `ciscobinary.openh264.org`.

## 5. Setup

1. Change to the repository root directory.

   Result: The shell is in the candidate checkout.

## 6. Tasks

### 6.1 `BRENC-01`: Browser bitrate mapping, RGB scaling, and `Hello` gate

1. Run the encoder and `Hello` capability unit tests:

   ```bash
   cargo test -p horizon-core --lib browser_quality_to_bitrate_maps_presets_clamps_and_stays_bounded
   cargo test -p horizon-core --lib scale_rgb_for_h264_borrows_unchanged_and_scales_when_needed
   cargo test -p horizon-core --lib node_hello_includes_browser_video_with_shipped_constant_and_omits_when_disabled
   ```

   Result: All three tests pass with zero network calls. `browser_quality_to_bitrate_bps`
   maps every `MirrorPictureQuality` preset and focus state to its browser target
   bitrate (`350` to `1,250` kbit/s), clamps below `30` (`300` kbit/s) and above `85`
   (`1,250` kbit/s), is monotonic over `0..=100`, stays at or above
   `MIN_H264_BITRATE_BPS`, and stays at or below `quality_to_bitrate_bps`.
   `Scaler::scale_pixels_into` borrows the source at the same size and scales other
   sizes. With the shipped `BROWSER_VIDEO_ADVERTISED = true`, default config, and a
   ready library, `Hello` includes `browser-video-v1`; with `video_codec = jpeg`, a
   non-ready library, or the kill switch set to `false`, `Hello` omits
   `browser-video-v1`.

2. Compare the shared RGB and RGBA filter with the four-sample reference.

   ```bash
   cargo test -p horizon-core --lib sync::device_video::encoder::scaler
   ```

   Result: Each byte matches for odd sizes, small sizes and changes of pixel
   layout. A short source cannot return pixels from an earlier frame.

3. For a performance comparison, run the release test on an idle CPU.

   ```bash
   cargo test --release -p horizon-core --lib benchmark_h264_scaling -- --ignored --nocapture
   ```

   Result: Each size gives identical bytes before the timer starts.
   The test alternates the order of the two filters. It prints the median
   time per frame from nine samples. The test excludes capture, video
   compression and transport. Record the CPU and the results for both layouts.

### 6.2 `BRENC-02`: Browser exporter H.264 state machine, byte cap, and JPEG fallback

1. Run the browser exporter unit tests:

   ```bash
   cargo test -p horizon-core --lib sync::browser::exporter
   ```

   Result: All tests pass. The exporter sends JPEG when the demand is JPEG, when the
   compile-time or run-time gate is off, or when the library is not ready. With the fake
   encoder, it sends a key frame first, deltas on changes, nothing on an unchanged page,
   a forced key frame on a rising `key_frame_epoch` even on an unchanged page, a periodic
   key frame every 90 frames, a new `stream_id` on size changes, even encoded dimensions
   not above odd source sizes, step-down or drop at `524_288` bytes, and JPEG fallback
   after three consecutive failures (marking the shared library manager failed).

### 6.3 `BRENC-03`: Shared CPU budget across device and browser panels

1. Run the device exporter and shared budget tests:

   ```bash
   cargo test -p horizon-core --lib shared_encode_budget_lowers_both_device_and_browser_panels_when_over_budget
   cargo test -p horizon-core --lib sync::device
   ```

   Result: All tests pass. One `EncodeBudgetController` lowers both a watched device
   panel and a watched H.264 browser panel when their combined load exceeds the budget.
   Existing device panel RGBA tests pass unchanged.

### 6.4 `BRENC-04`: Real OpenH264 library RGB browser encode at 720p

1. Run the ignored real-library RGB browser test once:

   ```bash
   cargo test -p horizon-core --lib real_openh264_library_downloads_and_encodes_60_rgb_browser_frames_at_720p -- --ignored --nocapture
   ```

   Result: The test passes. The downloaded archive and decompressed library match the
   pinned SHA-256 digests. All 60 synthetic scrolling-page RGB8 frames at 1280x720 start
   with an Annex B start code, frame 0 sets `key_frame = true`, and every frame stays at
   or below `524_288` bytes. Record the printed average milliseconds per frame, average
   bytes per frame, and bitrate.

## 7. Pass criteria

- Every command in Sections 6.1 through 6.4 exits with status `0`.
- Requirement `SYNC-116` passes.

## 8. Cleanup

1. No cleanup is necessary; `BRENC-04` removes its temporary directory on exit.

   Result: No test artifacts remain in the checkout.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
