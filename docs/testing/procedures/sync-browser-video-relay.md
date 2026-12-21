---
procedure: sync-browser-video-relay
feature: device-sync-browser-video-relay
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync browser H.264 video relay test procedure

## 1. Purpose

This procedure proves that the Sync v2 protocol validates Annex B H.264 browser
frames and key frame epoch fields, that the hub relays browser H.264 frame
groups with bounded memory and ordered per-subscriber cursors, and that
`horizon-core` plumbing keeps JPEG behavior unchanged and refuses H.264 in the
JPEG decoder.

## 2. Applicability

- Candidate: a source build of the `horizon-sync-protocol`, `horizon-hub`, and
  `horizon-core` crates.
- Platforms: Linux and macOS.
- This procedure does not test: H.264 encoding on the home node, H.264 decoding
  on an away device, or UI controls.

## 3. Equipment and preconditions

- Rust stable toolchain (1.95 or newer).
- A clean checkout of the candidate commit.

## 4. Setup

1. Change to the repository root directory.

   Result: The shell is in the candidate checkout.

## 5. Tasks

### 5.1 `BRVID-01`: Protocol round trip and H.264 validation

1. Run the protocol browser tests:

   ```bash
   cargo test -p horizon-sync-protocol --test browser_v2
   ```

   Result: All tests pass. `CAPABILITY_BROWSER_VIDEO_V1` equals
   `browser-video-v1`. H.264 `BrowserFrame` messages with 3-byte (`00 00 01`) or
   4-byte (`00 00 00 01`) Annex B start codes, `stream_id > 0`, and no
   `dirty_rect` round-trip cleanly. Frames with missing start codes,
   `stream_id = 0`, `frame_rev = 0`, `dirty_rect`, oversized data, or invalid
   viewport geometry fail validation. JPEG and WebP frames reject non-default
   `key_frame` or `stream_id`. `BrowserWatchTarget` and `BrowserWatchDemand`
   round-trip `key_frame_epoch`, and `aggregate_browser_watch_demand` selects
   H.264 only when every watcher requests H.264.

### 5.2 `BRVID-02`: Hub H.264 group relay, window pacing, bounds, and fallback

1. Run the hub browser unit and integration tests:

   ```bash
   cargo test -p horizon-hub browser
   ```

   Result: All tests pass. The hub advertises `browser-video-v1` in `Welcome`.
   A new watcher receives the cached key frame followed by its deltas in order.
   The 8-frame in-flight ACK window delivers deltas in order without skipping.
   A lagging subscriber that hits the 3 s ACK timeout resets to wait for a new
   key frame and asks the node at most once per second. A subscriber key frame
   request rewinds only that subscriber when a group exists and asks the node
   only when none exists. Mixed-capability or mixed-format watchers force JPEG
   demand and never send H.264 to JPEG-only watchers. A delta flood drops the
   group when frame count or byte bounds are hit and rate-limits node key frame
   requests with deferred flushing. Panel prune, node disconnect, takeover, and
   subscriber disconnect clear H.264 state. Existing JPEG tests pass with
   unchanged behavior.

### 5.3 `BRVID-03`: Core browser sync and decoder refusal

1. Run the core browser sync tests:

   ```bash
   cargo test -p horizon-core --lib sync::browser::tests
   cargo test -p horizon-core --test sync browser::
   ```

   Result: All tests pass. `decode_browser_frame_rgb` refuses H.264 frames
   cleanly without panicking. Existing JPEG end-to-end streaming and pacing
   tests pass unchanged.

## 6. Pass criteria

- Every command in Section 5 exits with status `0`.
- Requirements `SYNC-112` and `SYNC-115` pass.

## 7. Cleanup

1. No persistent state or external resource stays after the tests finish.

   Result: The checkout stays clean.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
