---
procedure: sync-predictive-echo
feature: Away-device predictive local echo for mirrored terminal panels
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync predictive local echo test procedure

## 1. Purpose

This procedure checks opt-in predictive local echo for mirrored terminal panels on an away device (`SYNC-110`). When `sync.predictive_echo` is on and latency is 40 ms or higher, the away device draws printable typed characters with a theme accent underline before the home echo arrives. After Enter, Tab, Escape, a control or modifier key, a paste, a cursor move, or a focus change, the first character stays hidden until the real echo confirms it, so password prompts stay invisible.

## 2. Applicability

- Candidate: builds that change `crates/horizon-core/src/sync/predict.rs`, `crates/horizon-core/src/config/sync.rs`, `crates/horizon-core/src/terminal/mirror.rs`, `crates/horizon-ui/src/terminal_widget/`, or `crates/horizon-ui/src/app/sync/ui/popover/connected_away.rs`.
- Platforms: Linux and macOS.
- This procedure does not test: network blackout recovery or scrollback paging (`docs/testing/procedures/sync-v2-qualification.md`).

## 3. Safety

> **CAUTION:** USE A PRIVATE `HORIZON_HOME` AND AN ISOLATED DESKTOP ONLY. If a test uses `~/.horizon` or the developer desktop, it can change saved operator settings or credentials.

## 4. Equipment and preconditions

- Rust toolchain version 1.95 or newer and a clean checkout of the candidate commit.
- Built candidate binaries `target/debug/horizon` and `target/debug/horizon-netsim` with the SHA-256 hash of `horizon` recorded.
- On Linux: an isolated desktop (`Xvfb` and `openbox`, or `scripts/device-smoke/serve.py`).
- Two private `HORIZON_HOME` folders on the same host (one for the home and one for the away device) with synthetic content only.

## 5. Setup

1. Build `horizon` and `horizon-netsim` and record the SHA-256 hash of `horizon`.

   ```bash
   cargo build --bin horizon -p horizon-ui
   cargo build --bin horizon-netsim -p horizon-netsim
   sha256sum target/debug/horizon
   ```

   Result: Both binaries build with zero errors and the SHA-256 hash is recorded.

2. Start a synthetic home instance with one shell panel on loopback.

   Result: The home listens on loopback and prints a single-use pairing code.

3. Start `horizon-netsim --profile long-haul` between the away device and the home hub (`long-haul`: 150 ms +- 20 ms each way).

   Result: The relay forwards WebSocket traffic with about 300 ms round-trip delay.

4. Start the away device on the isolated desktop and pair it to the home through the relay.

   Result: The away device connects and shows the mirrored shell panel.

## 6. Tasks

### 6.1 PRED-01: Baseline with setting off

1. Open the Sync popover on the away device.

   Result: The **Predict typing** toggle is off by default.

2. Close the popover, focus the mirrored shell panel, and type `echo baseline`.

   Result: Each character appears only after the round trip from the home. No character shows an accent underline.

### 6.2 PRED-02: Turn on setting over long-haul

1. Open the Sync popover and point at **Predict typing**.

   Result: The tooltip explains that typed characters appear underlined until the home confirms them and that password prompts stay hidden.

2. Click **Predict typing** to turn it on, then close the popover.

   Result: The toggle turns on without disconnecting the away device.

### 6.3 PRED-03: Hidden first key and underlined predictions

1. Focus the mirrored shell panel and press Enter to get a fresh prompt.

   Result: A new shell prompt appears.

2. Type `echo hello` at a steady pace.

   Result: The first letter `e` does not appear until the home echoes it. After `e` confirms, the remaining letters appear immediately with a theme accent underline, the cursor moves after the last prediction, and each underline disappears as the home echo arrives.

### 6.4 PRED-04: Password prompt stays hidden

1. Run `read -s secret` in the mirrored shell panel and press Enter.

   Result: The shell waits for no-echo input.

2. Type `mysecret` and press Enter.

   Result: No characters and no accent underlines appear on screen at any time.

### 6.5 PRED-05: Mismatch drops all predictions

1. At the shell prompt, trigger a command or program whose output differs from typed keys (for example, `stty -echo` followed by a script that echoes `*` for each key, or press Tab during completion).

   Result: When the home grid disagrees with a predicted character or changes the cursor row, all pending predictions disappear at once and the predictor returns to the hidden state.

### 6.6 PRED-06: Alternate screen suppresses predictions

1. Run `less /etc/hosts` (or any synthetic text file) in the mirrored shell panel.

   Result: The home enters the alternate screen.

2. Press `/` and type `local`.

   Result: No accent-underlined predictions appear while the alternate screen is active. Press `q` to exit `less`.

### 6.7 PRED-07: Expiry clears unconfirmed predictions

1. Run the focused unit tests for expiry, Backspace, latency threshold, and UI overlay.

   ```bash
   cargo nextest run -p horizon-core -p horizon-ui -- predict predictive_echo
   ```

   Result: All tests pass. Predictions older than `max(2 x typing echo p95, 1 s)` drop and return to the hidden state.

### 6.8 PRED-08: Persistence after restart

1. Close the away device window normally and start it again with the same private `HORIZON_HOME`.

   Result: The away device reconnects and **Predict typing** in the Sync popover stays on.

### 6.9 PRED-09: Visual check

1. Record a 20 to 40 second clip on the isolated desktop over `long-haul` showing typing with the setting off, turning **Predict typing** on in the Sync popover, typing again with underlined predictions turning normal, and a `read -s` prompt where nothing appears.

   Result: Underlined predictions use the theme foreground and accent color, align cleanly with grid cells, and show no clipping or stale cursor artifacts.

## 7. Pass criteria

- Tasks `PRED-01` through `PRED-09` pass with zero errors and zero visual regressions.
- Requirement `SYNC-110` passes.
- Blocking and strict Clippy tiers, `./scripts/check-maintainability.sh`, and `python3 scripts/check-horizon-mcp-skills.py` pass.
