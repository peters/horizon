---
procedure: sync-latency-metrics
feature: Away-device typing echo, browser response latency, and watched browser frame rate
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync input latency metrics test procedure

## 1. Purpose

This procedure checks that an away device measures typing echo, hub delivery time, browser response, and watched browser frame rate on its local monotonic clock (`SYNC-107`, `SYNC-108`). Typing echo is the time from a keystroke to the first screen change of that panel, sampled only for a keystroke that has no pending sample on that panel and follows a pause of at least the current median echo time, so fast typing gives samples only from the first keystroke after a pause; unrelated output that changes the screen first can shorten a sample. A probe that sees no screen change or frame within 3 seconds ends without a sample. Browser response uses the same one-probe-in-flight rule per browser panel. The procedure checks the empty baseline, both UI rows, the structured log line, reconnect reset, and visual layout on an isolated desktop.

## 2. Applicability

- Candidate: builds that change `crates/horizon-core/src/sync/latency.rs`, `crates/horizon-core/src/sync/latency/input.rs`, `crates/horizon-core/src/sync/output_coalesce.rs`, `crates/horizon-core/src/sync/publisher.rs`, `crates/horizon-core/src/sync/publisher/session.rs`, `crates/horizon-core/src/sync/subscriber.rs`, `crates/horizon-core/src/sync/subscriber/connection.rs`, `crates/horizon-core/src/sync/subscriber/dead_link.rs`, `crates/horizon-core/src/sync/ws_poll.rs`, `crates/horizon-core/src/terminal/wake.rs`, or `crates/horizon-ui/src/app/sync/ui/latency.rs`.
- Platforms: Linux and macOS.
- This procedure does not test: network impairment qualification across packet loss or blackouts (`docs/testing/procedures/sync-v2-qualification.md`).

## 3. Safety

> **CAUTION:** USE A PRIVATE `HORIZON_HOME` AND AN ISOLATED DESKTOP ONLY. If a test uses `~/.horizon` or the developer desktop, it can change saved operator settings or credentials.

## 4. Equipment and preconditions

- Rust toolchain version 1.95 or newer and a clean checkout of the candidate commit.
- Built candidate binary `target/debug/horizon` with its SHA-256 hash recorded.
- On Linux: an isolated desktop (`Xvfb` and `openbox`, or `python3 scripts/device-smoke/serve.py --native-view`).
- Two private `HORIZON_HOME` folders on the same host (one for the home and one for the away device) with synthetic content only.
- Optional: a local delaying TCP relay or `tc netem` on loopback so the round-trip time is above zero (for example, `long-haul`: 150 ms +- 20 ms each way).

## 5. Setup

1. Build `target/debug/horizon` and record its SHA-256 hash.

   ```bash
   cargo build --bin horizon
   sha256sum target/debug/horizon
   ```

   Result: `target/debug/horizon` builds with zero errors and its SHA-256 hash is recorded.

2. Start a synthetic home instance with one shell panel and one browser panel on `about:blank` or a local static page.

   Result: The home listens on loopback and prints a single-use pairing code.

3. Start the away device on the isolated desktop with `RUST_LOG=info` and pair it to the home (through the delaying relay if used).

   Result: The away device connects and shows the mirrored shell panel and mirrored browser panel.

## 6. Tasks

### 6.1 LAT-01: Empty baseline before input

1. Open the Sync popover on the away device before you type in a terminal or interact with a browser panel.

   Result: The popover shows the hub round-trip reading. The **Typing echo** row does not appear.

### 6.2 LAT-02: Typing echo metric

1. Focus the mirrored shell panel and type `echo hello` and press Enter three times.

   Result: Each command echoes in the mirrored shell panel.

2. Open the Sync popover on the away device.

   Result: The **Typing echo** row appears under the hub connection graph with `p50` and `p95` values in milliseconds. When a relay adds delay, `p50` is at least the injected round-trip time.

3. Point at the **Typing echo** row.

   Result: The tooltip shows `p50`, `p95`, `max`, sample count, and hub delivery latency.

### 6.3 LAT-03: Browser response and frame rate

1. Focus the mirrored browser panel, click inside the page, and scroll with the mouse wheel.

   Result: The mirrored browser panel receives updated frames from the home.

2. Open the Sync popover on the away device.

   Result: The **Browser response** row appears with `p50` and `p95` in milliseconds and the watched frame rate in `fps`.

3. Point at the **Browser response** row.

   Result: The tooltip shows `p50`, `p95`, `max`, sample count, and the watched panel frame rate.

### 6.4 LAT-04: Structured latency log line

1. Inspect the away device log output for target `horizon::sync::latency`.

   Result: At most one info line appears each 30 seconds while samples arrive. The line contains stable fields:
   - `typing_echo_p50_ms`, `typing_echo_p95_ms`, `typing_echo_max_ms`, `typing_echo_count`
   - `typing_delivery_p50_ms`, `typing_delivery_p95_ms`, `typing_delivery_max_ms`, `typing_delivery_count`
   - `browser_response_p50_ms`, `browser_response_p95_ms`, `browser_response_max_ms`, `browser_response_count`
   - `browser_fps`, `browser_watched_panels`

### 6.5 LAT-05: Reconnect reset and automated suite

1. Run the focused unit and integration tests for input latency.

   ```bash
   cargo nextest run -p horizon-core -p horizon-ui -- sync_input_latency latency
   ```

   Result: All tests pass. They prove one-probe-in-flight matching for typing echo and browser response (so a burst of keystrokes or browser actions produces one sample without queueing inflation), per-input delivery tracking, expiry and rejection handling, pending reset on disconnect and reconnect, the 60-second and 200-sample rolling window, percentile calculation, watched browser frame rate pruning, 30-second log rate limits, and real delaying-relay typing echo measurement for both single keystrokes and fast bursts.

### 6.6 LAT-06: Visual check

1. Capture a 20 to 40 second clip on the isolated desktop that shows typing in the mirrored terminal, clicks in the mirrored browser panel, and the open Sync popover with the new rows.

   Result: Both **Typing echo** and **Browser response** rows align cleanly with the existing theme colors and font sizes without clipping or overlap.

### 6.7 LAT-07: Stage latency and idle wakeup measurement

1. Run the ignored stage-latency and `long-haul` measurement tests.

   ```bash
   cargo test -p horizon-core --test sync echo_latency_profile:: -- --ignored --nocapture --test-threads=1
   ```

   Result: Both tests pass. On the fixed 75 ms one-way link (150 ms round trip), `horizon_overhead_above_150ms_rtt` `p50_ms` is below `20.0`, and `IDLE_WAKEUPS` for `horizon-sync-sub` and `horizon-sync-pub` are at or below `2.0` per second. On the `long-haul` profile (150 ms +- 20 ms each way, 0.5% loss), `LONG_HAUL typing_echo_p50_ms` and `typing_echo_p95_ms` print with `count=20`.

### 6.8 LAT-08: Dead-link probe and fast reconnect during typed input

1. Run the unit and integration tests of the dead link rule.

   ```bash
   cargo nextest run -p horizon-core -- dead_link sync_dead_link_probe
   ```

   Result: All tests pass. Under a silent blackhole with default 10-second `Ping` and 25-second silence timers, the away device ends the dead session in at most 13 seconds with reason `"no answer from the hub"`, records the outage in hub latency history, reconnects automatically, and delivers every typed line to the home PTY once and in order.

   When a fast link becomes slower and the hub needs 2 or 3.2 seconds for an answer, the away device keeps the connection. The home PTY gets each line one time and in order. When a link dies directly after a connect, the session ends at most 3 seconds after the input. When the hub needed 2 seconds for its answers, the session ends at most 6 seconds after the input.

## 7. Pass criteria

- Tasks `LAT-01` through `LAT-08` pass with zero errors and zero visual regressions.
- Requirements `SYNC-107`, `SYNC-108`, `SYNC-109`, and `SYNC-113` pass.
- Blocking and strict Clippy tiers and `./scripts/check-maintainability.sh` pass.

## 8. Cleanup

1. Close the away and home Horizon windows normally and stop any relay, `Xvfb`, and `openbox` processes.

   Result: No test process remains running.

2. Delete both private `HORIZON_HOME` directories.

   Result: No temporary sync file remains on disk.

## 9. Record of results

Put the candidate binary SHA-256 hash, automated test results, measured numbers, and the isolated desktop GIF in the pull request body. Keep private host names, local paths, and credentials out of the repository.
