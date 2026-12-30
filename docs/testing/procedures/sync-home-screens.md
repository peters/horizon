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

This procedure checks the **Device Sync** home screens (`H1`, `H2`, and `H3`),
the **Welcome** start page entry, and the home controller (`SYNC-40`, `SYNC-43`,
`SYNC-44`, `SYNC-45`, `SYNC-46`, and `SYNC-85`). It covers the flag-off
baseline, the isolated desktop visual check, primary navigation, repeated
activation idempotency, Tailscale non-ready state checks, pairing codes, role
switches, device revocation, stop home, and relaunch persistence.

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
  `crates/horizon-ui/src/app/sync/ui/health.rs`,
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

2. Examine the **Welcome** start page on the empty board and capture a
   screenshot.

   Result: The **Welcome** start page shows the **Use this computer as a home**
   card with the hint **Access your local workspaces from your phone or another
   computer.**.

3. Click **Sync** in the toolbar and capture a screenshot.

   Result: The `400` pt **Device Sync** (`H1`) popover opens inside the window
   with no clipping. It shows the `Laptop — Home — Desktop` diagram,
   **Not set up**, **Use this computer as a home** with the hint **Access your
   local workspaces from your phone or another computer.**, **Connect to a
   home**, `Nothing connects until you choose.`, and **Advanced setup**.

4. Click **Advanced setup**, examine the popover, and click **← Back**.

   Result: **Advanced setup** shows the separate-hub form with **← Back** in
   the header. **← Back** returns to `H1` with no sync worker thread started.

5. Click **Connect to a home**, examine the route switch, and click **← Back**.

   Result: The route leaves `H1` and returns cleanly to `H1` with no errors or
   worker threads.

6. Press `Esc`, reopen **Sync**, and click **×**.

   Result: Both `Esc` and **×** close the popover cleanly.

### 6.3 SYNC-HOME-H2-H3 — Home setup, repeated click, pairing codes, devices, revoke, and stop home

1. Reopen **Sync** on the isolated desktop and click **Use this computer as a
   home**.

   Result: Horizon writes `sync.mode = home` and starts `SyncHomeService` on
   `horizon-sync-ctrl`. The toolbar shows **Home**. When Tailscale is ready,
   the `H2` popover shows the home identity card, **Full access** / **View &
   approve**, **Scan with Horizon on iPhone** above a dark-on-light pairing QR
   code (at least 180 px with a 4-module quiet zone), **Copy link**, **New
   code**, an eight-character pairing code in eight cells, **HOME HEALTH**
   (once the first host sample arrives), **No devices yet**, and a pinned
   **Stop being home** footer.

2. Record the active eight-character pairing code, close the popover, and click
   **Use this computer as a home** again on the **Welcome** start page.

   Result: Horizon opens the active `H2` popover with the same home service and
   the same valid pairing code and QR code.

3. Click **New code**, then click **View & approve**, then click **Copy link**.

   Result: **New code** and **View & approve** replace the eight-character
   pairing code and its pairing QR code and update the role hint. **Copy link**
   changes to **Copied** and puts a `horizon://pair` pairing link on the
   clipboard.

4. Click **Stop being home** and examine the prompt, then click **Cancel**.

   Result: The inline red confirmation asks once before disconnect. **Cancel**
   dismisses the prompt and keeps the home online.

5. With a paired **View & approve** device that was last online 10 to 59
   minutes ago, open the `H2` popover and examine the row of the device.

   Result: The row shows **View & approve** and, on the next line, the time, for
   example `Last seen 59 minutes ago`. No text touches or goes behind
   **Revoke**. A row with a short time shows the role and the time on one line.

6. Click **Stop being home**, then click **Stop home**.

   Result: Horizon writes `sync.mode = off`, stops `SyncHomeService`, clears
   the pairing code and pairing QR code, returns the popover to `H1`, and keeps
   `sync-home.sqlite` on disk.

### 6.4 SYNC-HOME-PERSIST — Relaunch persistence with `sync.mode = home`

1. Click **Use this computer as a home**, close the candidate window normally,
   and start `target/debug/horizon` again against the same private home
   (without `--ephemeral`, with `HORIZON_SYNC_GUIDED_SETUP=1`).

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
   - `H1` and the **Welcome** start page render **Use this computer as a home**
     with **Access your local workspaces from your phone or another computer.**,
     with zero worker threads and zero `sync-*` files.
   - **Use this computer as a home** starts `SyncHomeService` on
     `horizon-sync-ctrl`, shows **Scan with Horizon on iPhone** above a cached
     dark-on-light pairing QR code of at least 180 px, and shows an
     eight-character pairing code in eight cells.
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
     returns to `H1` (or `A3` `Not connected` when saved homes exist), and keeps
     paired away devices in `sync-home.sqlite`.
   - When Tailscale is `Missing`, `Stopped`, `SignedOut`, or `LoopbackOnly`,
     the popover shows the `Tailscale needed` pill and Tailscale guidance,
     hides the **Tailscale** tag, and hides the invitation card until the home
     is tailnet-reachable.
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

### 6.6 SYNC-HOME-TAILSCALE — Tailscale non-ready state checks on desktop

1. Start the candidate on an isolated desktop in a private home where Tailscale
   is `Missing`, `Stopped`, `SignedOut`, or `LoopbackOnly`.
2. Click **Use this computer as a home**.

   Result: The popover shows the `Tailscale needed` pill and Tailscale
   guidance for that state, and hides the invitation card (QR code, pairing
   code, and **Copy link**) while the home is not tailnet-reachable.

3. Make Tailscale `Ready` on the computer while the candidate stays open.

   Result: Horizon detects the tailnet address in the background, rebinds the
   home listeners automatically with no Horizon restart, shows the
   **Tailscale** tag, and reveals the invitation card with **Scan with Horizon
   on iPhone** above the QR code.

## 7. Pass criteria

- Tasks `6.1` through `6.6` pass with zero errors, zero UI stalls, and zero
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
