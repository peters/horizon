---
procedure: sync-device-h264-encoder
feature: device-sync-h264-encoder
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync device H.264 home encoder test procedure

## 1. Purpose

This procedure proves that the home node verifies and loads the pinned vendor OpenH264
`2.7.0` shared library off the UI thread, encodes watched VNC device panels to bounded
Annex B H.264 access units, obeys the shared CPU encode budget and `sync.device_mirror`
settings, advertises `device-video-v1` only when ready, and falls back to JPEG when the
library is absent or a watcher does not support H.264.

## 2. Applicability

- Candidate: a source build of `horizon-sync-protocol`, `horizon-hub`, `horizon-core`,
  and `horizon-ui`.
- Platforms: Linux (`x86_64`, `aarch64`) and macOS (`aarch64`, `x86_64`).
- This procedure does not test: H.264 decoding on an away device or settings UI rows.

## 3. Equipment and preconditions

- Rust stable toolchain (1.95 or newer).
- A clean checkout of the candidate commit.
- For `DEVENC-04` and `DEVENC-05`: outbound HTTPS access to `ciscobinary.openh264.org`.
- For `DEVENC-05`: one Linux home, one macOS home, one VNC device panel on each home,
  and an away device that requests H.264 with `device-video-v1` (plus a JPEG-only
  watcher for fallback).

## 4. Setup

1. Change to the repository root directory.

   Result: The shell is in the candidate checkout.

## 5. Tasks

### 5.1 `DEVENC-01`: Pinned library table and hash verification

1. Run the library unit tests:

   ```bash
   cargo test -p horizon-core --lib sync::device_video::library
   ```

   Result: All tests pass with zero network calls. The pinned table covers Linux
   `x86_64`, Linux `aarch64`, macOS `aarch64`, and macOS `x86_64` with both archive
   and decompressed SHA-256 digests. A file with a wrong hash fails verification and
   is deleted.

### 5.2 `DEVENC-02`: Exporter state machine, JPEG fallback, and byte cap

1. Run the device exporter and encoder unit tests:

   ```bash
   cargo test -p horizon-core --lib sync::device
   ```

   Result: All tests pass. When no H.264 encoder is ready, the exporter produces JPEG.
   With the fake encoder, the exporter emits a key frame first, forces a key frame on
   rising `key_frame_epoch` and at least every 90 frames, bumps `stream_id` on size
   changes, and never emits a frame above `524_288` bytes.

2. Use [BRENC-01, steps 2 and 3](sync-browser-h264-encoder.md) for the shared H.264 filter.

   Result: The RGBA bytes match the reference at each size, including a
   reduction from 3840 × 2160 to 320 × 180.

### 5.3 `DEVENC-03`: Settings validation, protocol FPS caps, and CPU budget

1. Run the settings, protocol, and budget tests:

   ```bash
   cargo test -p horizon-sync-protocol -p horizon-hub
   cargo test -p horizon-core --lib config::sync
   cargo test -p horizon-core --lib sync::device_video::budget
   ```

   Result: All tests pass. `sync.device_mirror` defaults (`auto`, `30` fps, `1080`
   max height, `50` percent budget) validate and round-trip in `settings.sqlite`.
   Protocol clamping allows up to `60` fps for H.264 and keeps JPEG capped at `15` fps.
   The budget controller scales all watched panels down equally (never below `5` fps)
   and holds the reduced scale until load falls below `80%` of the budget.

### 5.4 `DEVENC-04`: Real vendor library download and 720p encode integration test

> [!CAUTION]
> This step downloads the prebuilt OpenH264 `2.7.0` archive from
> `https://ciscobinary.openh264.org/` into a temporary directory and loads the
> verified shared library into the test process.

1. Run the ignored integration test once:

   ```bash
   cargo test -p horizon-core --lib real_openh264_library_downloads_and_encodes_60_frames_at_720p -- --ignored --nocapture
   ```

   Result: The test passes. The downloaded archive and decompressed library match the
   pinned SHA-256 digests. All 60 synthetic 1280x720 frames start with an Annex B start
   code, frame 0 sets `key_frame = true`, and every frame stays at or below `524_288`
   bytes. Record the printed average milliseconds per frame and bitrate.

### 5.5 `DEVENC-05`: Cross-machine Linux and macOS home verification

> [!CAUTION]
> This step lets the home node download the prebuilt OpenH264 `2.7.0` archive from
> `https://ciscobinary.openh264.org/` into `<HORIZON_HOME>/codecs/openh264/` when the
> first device panel is watched.

1. Start an isolated home on Linux and on macOS with `sync.device_mirror.video_codec`
   set to `auto` and one live VNC device panel.

   Result: Before any away device watches the panel, `<HORIZON_HOME>/codecs/openh264/`
   does not exist and the home uses zero encoder CPU.

2. Connect an away device that advertises `device-video-v1` and watches the device
   panel with `preferred_format = H264`.

   Result: The home initially serves JPEG while `horizon-openh264-fetch` downloads and
   verifies the library, then reconnects once with `device-video-v1` and switches to
   H.264 starting with a key frame.

3. Join a second away device that asks for H.264, then request a key frame.

   Result: The joining away device receives a key frame followed by ordered deltas.

4. Connect the device panel to a VNC source that changes 60 times each second
   with the default settings (`sync.device_mirror.max_fps = 30`, panel `Maximum
   fps = 20`), watch the panel for 30 seconds with an H.264 watcher that asks
   for 30 fps, and count the H.264 frames that the away device receives.

   Result: The away device receives 25 or more frames each second on average.
   The panel's **Maximum fps** control stays at `20`. When the watcher leaves,
   the VNC session returns to the panel's own rate (`20` fps).

5. Connect a watcher that does not advertise `device-video-v1` or asks for JPEG.

   Result: The hub switches demand to JPEG and the home falls back to JPEG frames.

6. Stop the home, set `sync.device_mirror.video_codec` to `jpeg` (or remove the library
   and block outbound HTTPS), and watch the panel again.

   Result: The home does not advertise `device-video-v1` and serves JPEG frames.

## 6. Pass criteria

- Every command in Sections 5.1 through 5.4 exits with status `0`.
- Cross-machine checks in Section 5.5 pass on both Linux and macOS homes.
- Requirements `SYNC-102` and `SYNC-103` pass.

## 7. Cleanup

1. Remove any temporary `HORIZON_HOME` directories created during Section 5.5.

   Result: No test artifacts stay on the machines.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
