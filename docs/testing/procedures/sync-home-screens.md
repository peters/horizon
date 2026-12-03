---
procedure: sync-home-screens
feature: Device Sync home controller and Choose Role screen (H1)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync home screens test procedure

## 1. Purpose

This procedure checks the **Device Sync** first-run role choice (`H1`) and the
off-UI-thread home service controller (`SYNC-40`, `SYNC-43`). It covers the
default flag-off baseline, the isolated-desktop visual check, the primary
navigation flows, active-home edge cases, and relaunch persistence.

## 2. Applicability

- Candidate: a Horizon build that includes `crates/horizon-ui/src/app/sync/home_ctrl.rs`,
  `crates/horizon-ui/src/app/sync/ui/popover/choose_role.rs`, and
  `crates/horizon-ui/src/app/sync/ui/popover/widgets.rs`.
- Platforms: Linux and macOS.
- This procedure does not test: the `H2`/`H3` pairing-code and device-list
  screens (covered in `W10b`) or away-device discovery and home switching
  (`A1`, `A3`).

## 3. Safety

> **CAUTION:** USE A PRIVATE `HORIZON_HOME` AND AN ISOLATED DESKTOP ONLY. If a
> test uses `~/.horizon` or the developer desktop, it can change saved operator
> settings or interrupt running Horizon windows.

## 4. Equipment and preconditions

- Rust toolchain version 1.95 or newer and a clean checkout of the candidate
  commit.
- Built candidate binary `target/debug/horizon` (record its SHA-256 hash).
- On Linux: the isolated desktop fixture (`Xvfb` + `openbox` or
  `python3 scripts/device-smoke/serve.py --native-view`).
- Synthetic temporary `HOME` and `HORIZON_HOME` directories with no real
  hostnames, tailnet names, or operator tokens.

## 5. Setup

1. Build the candidate binary and record its SHA-256 hash.

   ```bash
   cargo build --bin horizon
   sha256sum target/debug/horizon
   ```

   Result: `target/debug/horizon` exists and its hash is recorded.

2. Create two empty private directories (`$BASE_HOME` and `$GUIDED_HOME`) with
   a synthetic `config.yaml` that contains one `Main` workspace and synthetic
   identity `cloud-node`.

   Result: Neither directory contains any `sync-*` database or token file.

## 6. Tasks

### 6.1 SYNC-HOME-BASE — Default flag-off baseline (`guided_setup = false`)

1. Launch `target/debug/horizon --ephemeral --config "$BASE_HOME/config.yaml"`
   on the isolated desktop with `HORIZON_HOME="$BASE_HOME"` and without
   `HORIZON_SYNC_GUIDED_SETUP`.

   Result: Horizon opens with the **Sync** button in the top toolbar and writes
   no `sync-*` file in `$BASE_HOME`.

2. Click **Sync** in the top toolbar.

   Result: The separate-hub **Device Sync** popover opens directly (showing
   **Hub URL**, **Device name**, **Node ID**, **Device ID**, and **Save &
   Reconnect**). No **← Back** button and no `H1` role cards appear.

3. Close the test window.

   Result: The process exits cleanly and `$BASE_HOME` stays free of `sync-*`
   files.

### 6.2 SYNC-HOME-H1 — Guided H1 visual check, Advanced/Back, Connect, and Esc

1. Launch `target/debug/horizon --ephemeral --config "$GUIDED_HOME/config.yaml"`
   on the isolated desktop with `HORIZON_HOME="$GUIDED_HOME"` and
   `HORIZON_SYNC_GUIDED_SETUP=1`.

   Result: Horizon opens with **Sync** in the toolbar and creates no `sync-*`
   files in `$GUIDED_HOME`.

2. Click **Sync** in the toolbar and capture a screenshot.

   Result: The `400` pt **Device Sync** (`H1`) popover opens inside the window
   with no clipping, showing the `Laptop — Home — Desktop` diagram, `Not set up`
   pill, **Make this the home** card, **Connect to a home** card, `Nothing
   connects until you choose.` footer, and **Advanced setup** link.

3. Click **Advanced setup**, inspect the popover, and then click **← Back**.

   Result: **Advanced setup** shows the separate-hub form with **← Back** in the
   top-left header. Clicking **← Back** returns to `H1` without starting any
   sync worker.

4. Click **Connect to a home**, inspect the route transition, and click
   **← Back** to return to `H1`.

   Result: The route switches away from `H1` and returns cleanly to `H1` with no
   errors or worker threads.

5. Press `Esc` (and repeat after reopening with the **×** close button).

   Result: The popover closes cleanly on both `Esc` and **×**.

### 6.3 SYNC-HOME-START — Start Home mode and verify active-home guards

1. Reopen **Sync** on the isolated desktop and click **Make this the home**.

   Result: Horizon writes `sync.mode = home`, starts `SyncHomeService` off the
   UI thread, and updates the toolbar to **Sync · Live** (`Connected`).

2. Inspect the open popover while Home mode is active.

   Result: **← Back** is hidden so the operator cannot return to `H1` or restart
   the live home accidentally. **Save & Reconnect** is disabled and **Unpair**
   is hidden.

### 6.4 SYNC-HOME-PERSIST — Relaunch persistence with `sync.mode = home`

1. Close the isolated Horizon window normally and relaunch `target/debug/horizon`
   against the same private `HORIZON_HOME` (without `--ephemeral`, with
   `HORIZON_SYNC_GUIDED_SETUP=1`).

   Result: Horizon loads `sync.mode = home` from `settings.sqlite`,
   `poll_home_mode` starts `SyncHomeService` automatically off the UI thread,
   and the toolbar returns to **Sync · Live** (`Connected`) without repeating
   `H1`.

### 6.5 SYNC-HOME-AUTO — Automated controller, edge-case, and mutex checks

1. Run the focused `horizon-ui` home-screen and controller suite:

   ```bash
   cargo test --locked -p horizon-ui app::sync::tests::home_screens:: -- --nocapture
   ```

   Result: All tests pass, covering `H1` zero-idle rendering, live
   `SyncHomeService` startup and inbound `CreateWorkspace` execution,
   stale-generation `Started` flag cleanup, hidden **← Back** / disabled
   separate-hub actions during active Home mode, and non-blocking board-action
   completion when the home mutex is contended.

## 7. Pass criteria

- Tasks `6.1` through `6.5` pass with zero errors, zero UI stalls, and zero
  visual clipping or overlap in captured frames.
- Flag-off baseline keeps the separate-hub popover unchanged.
- Active Home mode hides **← Back**, disables separate-hub reconnect/unpair,
  and restarts automatically on relaunch.
- Blocking and strict Clippy tiers pass on the candidate commit.

## 8. Cleanup

1. Stop all isolated Horizon and `Xvfb`/`openbox` processes and delete
   `$BASE_HOME` and `$GUIDED_HOME`.

   Result: No test process or temporary sync database remains.

## 9. Record of results

Put the candidate binary SHA-256 hash, automated test output, and isolated
desktop PR GIF at the top of the pull request body. Keep private host names,
local paths, and credentials out of the repository.
