---
procedure: sync-home-screens
feature: Device Sync home screens (H1, H2, H3)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync home screens test procedure

## 1. Purpose

This procedure checks the **Device Sync** home screens (`H1`, `H2`, and `H3`)
and the home controller (`SYNC-40`, `SYNC-43`, `SYNC-44`, `SYNC-45`, `SYNC-46`).
It covers the flag-off baseline, the isolated desktop visual check, primary
navigation, pairing codes, role switches, device revocation, stop home, and
relaunch persistence.

## 2. Applicability

- Candidate: a Horizon build that changes `crates/horizon-core/src/sync/pairing_qr.rs`,
  `crates/horizon-core/src/sync/home.rs`,
  `crates/horizon-core/src/sync/home/tailnet.rs`,
  `crates/horizon-core/src/sync/home/tailnet/process.rs`,
  `crates/horizon-core/src/sync/home/tailnet/recovery.rs`,
  `crates/horizon-ui/src/app/sync/home_ctrl.rs`,
  `crates/horizon-ui/src/app/sync/home_ctrl/state.rs`,
  `crates/horizon-ui/src/app/sync/home_ctrl/worker.rs`,
  `crates/horizon-ui/src/app/sync/ui/popover/choose_role.rs`,
  `crates/horizon-ui/src/app/sync/ui/popover/home.rs`,
  `crates/horizon-ui/src/app/sync/ui/popover/home/devices.rs`,
  `crates/horizon-ui/src/app/sync/ui/popover/home/qr.rs`,
  `crates/horizon-ui/src/app/sync/ui/popover/widgets.rs`,
  `crates/horizon-ui/src/app/sync/ui/toolbar.rs`, or
  `crates/horizon-ui/src/home_cli/format.rs`.
- Platforms: Linux and macOS.
- Out of scope: away device discovery and home switch screens (`A1`, `A3`).

## 3. Safety

> **CAUTION:** USE A PRIVATE `HORIZON_HOME` AND AN ISOLATED DESKTOP ONLY. If a
> test uses `~/.horizon` or the developer desktop, it can change saved operator
> settings or interrupt Horizon windows.

## 4. Equipment and preconditions

- Rust toolchain version 1.95 or newer and a clean checkout of the candidate
  commit.
- Built candidate `target/debug/horizon` with its SHA-256 hash recorded.
- On Linux: an isolated desktop (`Xvfb` + `openbox` or
  `python3 scripts/device-smoke/serve.py --native-view`).
- Synthetic temporary `HOME` and `HORIZON_HOME` directories with no real host
  names, tailnet names, or credentials.

## 5. Setup

1. Build the candidate and record its SHA-256 hash:

   ```bash
   cargo build --bin horizon
   sha256sum target/debug/horizon
   ```

   Result: `target/debug/horizon` exists and its hash is recorded.

2. Create two empty private homes (`$BASE_HOME` and `$GUIDED_HOME`) with a
   synthetic `config.yaml` that has one `Main` workspace and identity
   `cloud-node`.

   Result: Neither private home contains any `sync-*` database or token file.

## 6. Tasks

### 6.1 SYNC-HOME-BASE — Opt-out baseline (`HORIZON_SYNC_GUIDED_SETUP=0`)

1. Start `target/debug/horizon --ephemeral --config "$BASE_HOME/config.yaml"`
   on the isolated desktop with `HORIZON_HOME="$BASE_HOME"` and
   `HORIZON_SYNC_GUIDED_SETUP=0`.

   Result: Horizon opens with **Sync** in the toolbar and writes no `sync-*`
   file in `$BASE_HOME`.

2. Click **Sync** in the toolbar.

   Result: The separate-hub **Device Sync** popover opens directly with
   **Hub URL**, **Device name**, **Node ID**, **Device ID**, and
   **Save & Reconnect**. No **← Back** button and no `H1` role cards appear.

3. Close the candidate window.

   Result: The process stops cleanly and `$BASE_HOME` stays free of `sync-*`
   files.

### 6.2 SYNC-HOME-H1 — Guided H1 visual check, Advanced/Back, Connect, and Esc

1. Start `target/debug/horizon --ephemeral --config "$GUIDED_HOME/config.yaml"`
   on the isolated desktop with `HORIZON_HOME="$GUIDED_HOME"` and default
   settings (no `HORIZON_SYNC_GUIDED_SETUP` override).

   Result: Horizon opens with **Sync** in the toolbar and writes no `sync-*`
   file in `$GUIDED_HOME`.

2. Click **Sync** in the toolbar and capture a screenshot.

   Result: The `400` pt **Device Sync** (`H1`) popover opens inside the window
   with no clipping. It shows the `Laptop — Home — Desktop` diagram,
   **Not set up**, **Make this the home**, **Connect to a home**,
   `Nothing connects until you choose.`, and **Advanced setup**.

3. Click **Advanced setup**, examine the popover, and click **← Back**.

   Result: **Advanced setup** shows the separate-hub form with **← Back** in
   the header. **← Back** returns to `H1` with no sync worker thread started.

4. Click **Connect to a home**, examine the route switch, and click **← Back**.

   Result: The route leaves `H1` and returns cleanly to `H1` with no errors or
   worker threads.

5. Press `Esc`, reopen **Sync**, and click **×**.

   Result: Both `Esc` and **×** close the popover cleanly.

### 6.3 SYNC-HOME-H2-H3 — Home setup, pairing codes, devices, revoke, and stop home

1. Reopen **Sync** on the isolated desktop and click **Make this the home**.

   Result: Horizon writes `sync.mode = home` and starts `SyncHomeService` on
   `horizon-sync-ctrl`. The toolbar shows **Home** and the `H2` popover shows
   the home identity card, **Full access** / **View & approve**, an
   eight-character pairing code in eight cells, a dark-on-light pairing QR code
   (at least 180 px with a 4-module quiet zone) and caption `Scan with another
   device with a camera`, **Copy link**, **New code**, **No devices yet**, and
   **Stop being home**.

2. Click **New code**, then click **View & approve**, then click **Copy link**.

   Result: **New code** and **View & approve** replace the eight-character
   pairing code and its pairing QR code and update the role hint. **Copy link**
   changes to **Copied** and puts a `horizon://pair` pairing link on the
   clipboard.

3. Click **Stop being home** and examine the prompt, then click **Cancel**.

   Result: The inline red confirmation asks once before disconnect. **Cancel**
   dismisses the prompt and keeps the home online.

4. Click **Stop being home**, then click **Stop home**.

   Result: Horizon writes `sync.mode = off`, stops `SyncHomeService`, clears
   the pairing code and pairing QR code, returns the popover to `H1`, and keeps
   `sync-home.sqlite` on disk.

### 6.4 SYNC-HOME-PERSIST — Relaunch persistence with `sync.mode = home`

1. Click **Make this the home**, close the candidate window normally, and start
   `target/debug/horizon` again against the same private home (without
   `--ephemeral`, with `HORIZON_SYNC_GUIDED_SETUP=1`).

   Result: Horizon loads `sync.mode = home` from `settings.sqlite`, starts
   `SyncHomeService` automatically off the UI thread, and restores the **Home**
   toolbar badge without `H1`.

### 6.5 SYNC-HOME-AUTO — Automated home screen, revocation, and edge-case tests

1. Run the focused `horizon-core` QR matrix tests and `horizon-ui` home-screen
   and CLI suites:

   ```bash
   cargo test --locked -p horizon-core --lib sync::pairing_qr:: -- --nocapture
   cargo test --locked -p horizon-ui app::sync::tests::home_screens:: -- --nocapture
   cargo test --locked -p horizon-ui home_cli::tests:: -- --nocapture
   ```

   Result: All tests pass with these outcomes:
   - `PairingQrMatrix` decodes back to the exact `horizon://pair` link at error
     correction level M with a 4-module quiet zone, fits links up to 512 bytes,
     and renders readable terminal text blocks.
   - `H1` renders exact copy with zero worker threads and zero `sync-*` files.
   - **Make this the home** starts `SyncHomeService` on `horizon-sync-ctrl`,
     shows an eight-character pairing code in eight cells, and paints a cached
     dark-on-light pairing QR code of at least 180 px.
   - **New code** and **View & approve** issue fresh codes, replace the cached
     pairing QR texture, and cancel older codes on the hub, while **Copy link**
     copies a `horizon://pair` link.
   - When the pairing code expires, is redeemed, or is cleared, the UI drops the
     pairing QR matrix and cached texture and stops painting the QR code.
   - `horizon home code` prints the QR code as text blocks after the pairing
     code and pairing link.
   - After an away device pairs, `H2` collapses into `H3` with **Home · 1**,
     **Home · 1 online**, **DEVICES  1**, **Add a device**, and **Revoke**,
     and home executes inbound `CreateWorkspace` actions.
   - **Revoke** disconnects the chosen away device at once and removes its row.
   - **Stop being home** -> **Stop home** disconnects online away devices,
     returns to `H1`, and keeps paired away devices in `sync-home.sqlite`.
   - When Tailscale is off, the popover shows **Tailscale is not on** and hides
     the **Tailscale** tag.
   - Stale-generation events clear in-flight flags, active Home mode hides
     **← Back** and disables separate-hub actions, and contended board-action
     completion offloads without UI stalls.
   - `horizon-core` classifies Tailscale as `Ready`, `Missing`, `Stopped`,
     `SignedOut`, or `LoopbackOnly`, validates `AuthURL` values to `https://`
     within bounds, and returns bounded non-shell recovery outcomes.
   - Repeated `open_or_start_local_home` keeps the same home service and valid
     pairing code; starting a local home from away mode preserves saved homes
     and rolls back on failure; background Tailscale probes rebind to a newly
     available tailnet address without a Horizon restart and avoid loops when
     the same unbindable IP repeats until an explicit retry runs.

## 7. Pass criteria

- Tasks `6.1` through `6.5` pass with zero errors, zero UI stalls, and zero
  visual clipping or overlap in captured frames.
- Flag-off baseline keeps the separate-hub popover unchanged.
- Active Home mode shows the **Home** / **Home · N** toolbar badge, hides
  **← Back**, disables separate-hub reconnect/unpair, and restarts on relaunch.
- Blocking and strict Clippy tiers pass on the candidate commit.

## 8. Cleanup

1. Stop all isolated Horizon, `Xvfb`, and `openbox` processes and delete
   `$BASE_HOME` and `$GUIDED_HOME`.

   Result: No test process or temporary sync database stays on disk.

## 9. Record of results

Put the candidate SHA-256 hash, automated test output, and isolated desktop GIF
at the top of the pull request body. Keep private host names, local paths, and
credentials out of the repository.
