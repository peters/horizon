---
procedure: sync-away-screens
feature: Device Sync away pairing controller and Connect to a home screen (A1)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync away screens test procedure

## 1. Purpose

This procedure checks the away controller (`away_ctrl.rs`) and the guided
**Connect to a home** (`A1`) screen (`SYNC-47`, `SYNC-48`). It covers the
default flag-off baseline, the isolated-desktop visual check, pairing-link
auto-fill, real home pairing with granted-role adoption, per-home `0600` token
isolation, and relaunch persistence.

## 2. Applicability

- Candidate: builds that include `crates/horizon-ui/src/app/sync/away_ctrl.rs`
  and `crates/horizon-ui/src/app/sync/ui/popover/connect_home.rs`.
- Platforms: Linux and macOS.
- This procedure does not test: the `A3` multi-home switcher popover or dynamic
  `<home>` toolbar width (covered in follow-up `W11b`).

## 3. Safety

> **CAUTION:** USE A PRIVATE `HORIZON_HOME` AND AN ISOLATED DESKTOP ONLY. If a
> test uses `~/.horizon` or the developer desktop, it can change saved operator
> settings or credentials.

## 4. Equipment and preconditions

- Rust toolchain version 1.95 or newer and a clean checkout of the candidate
  commit.
- Built candidate binary `target/debug/horizon` (record its SHA-256 hash).
- On Linux: the isolated desktop fixture (`Xvfb` + `openbox` or
  `python3 scripts/device-smoke/serve.py --native-view`).
- Synthetic temporary `HOME` and `HORIZON_HOME` directories with synthetic
  identity `work-laptop`.

## 5. Setup

1. Build `target/debug/horizon` and record its SHA-256 hash.

   ```bash
   cargo build --bin horizon
   sha256sum target/debug/horizon
   ```

   Result: `target/debug/horizon` builds cleanly and its hash is recorded.

2. Create private `$BASE_HOME` and `$GUIDED_HOME` directories with a synthetic
   `config.yaml` containing one `Local` workspace and `display_name: "work-laptop"`.

   Result: No `sync-*` file exists in either directory.

## 6. Tasks

### 6.1 AWAY-BASE — Default flag-off baseline (`guided_setup = false`)

1. Launch `target/debug/horizon --ephemeral --config "$BASE_HOME/config.yaml"`
   on the isolated desktop without `HORIZON_SYNC_GUIDED_SETUP` and click
   **Sync**.

   Result: The existing separate-hub popover opens unchanged, with no `A1`
   screen and no `sync-*` files written.

### 6.2 AWAY-A1-VISUAL — Isolated desktop visual check and link auto-fill

1. Launch `target/debug/horizon --ephemeral --config "$GUIDED_HOME/config.yaml"`
   on the isolated desktop with `HORIZON_SYNC_GUIDED_SETUP=1`.

   Result: Horizon opens with **Sync** in the toolbar and creates no `sync-*`
   files.

2. Click **Sync**, then click **Connect to a home**.

   Result: The `400` pt `A1` (**Connect to a home**) popover opens cleanly with
   no clipping. It displays **Pairing code or pairing link**, **Home**, **Type
   an address instead**, **Name of this device**, and a disabled **Pair &
   Connect** button, with no **Hub URL**, **Node ID**, **Device ID**, role
   switch, or publish/mirror checkboxes.

3. Focus **Pairing code or pairing link** and enter
   `horizon://pair?home=cloud-node&code=2345-6789`.

   Result: The input updates to `2345-6789`, the manual home address field opens
   with `cloud-node`, and **Pair & Connect** becomes enabled.

4. Press `Esc` (and repeat after reopening with the **×** close button and `<`
   back button).

   Result: Discovery polling stops cleanly and the popover closes or returns to
   the role choice with no errors.

### 6.3 AWAY-A1-PAIR — Automated real home pairing, role adoption, cache, and reload

1. Run the focused automated away-screen and pairing suite:

   ```bash
   cargo test --locked -p horizon-ui app::sync::tests::away_screens:: -- --nocapture
   ```

   Result: All tests pass, proving:
   - `A1` auto-fills a `horizon://pair` link and omits all legacy hub fields;
   - Pairing against a real `SyncHomeService` redeems an eight-character short
     code on `horizon-sync-ctrl`, adopts the granted `ViewAndApprove` role,
     saves `<HORIZON_HOME>/sync-home-token-<home_id>` (`0600`) without creating
     or modifying `sync-bearer-token`, and creates the per-home cache
     `<HORIZON_HOME>/sync-cache-<device_id>-<home_id>.sqlite`;
   - Rebuilding a fresh `HorizonApp` from the saved configuration and the same
     `HORIZON_HOME` reconnects automatically through
     `start_away_configured_pair` with the saved `ViewAndApprove` role and all
     three mirrored panels without re-pairing.

### 6.4 AWAY-A1-PERSIST — Manual relaunch persistence check

1. After pairing on the isolated desktop (using a persistent private
   `HORIZON_HOME` without `--ephemeral` and with `HORIZON_SYNC_GUIDED_SETUP=1`),
   close the Horizon window normally.

   Result: `<HORIZON_HOME>/sync-home-token-<home_id>` (`0600`) and
   `<HORIZON_HOME>/sync-cache-<device_id>-<home_id>.sqlite` remain on disk, and
   no `sync-bearer-token` file exists.

2. Launch `target/debug/horizon` again against the same private `HORIZON_HOME`
   with `HORIZON_SYNC_GUIDED_SETUP=1`.

   Result: Horizon loads `sync.mode = away` and the saved home from
   `settings.sqlite`, reconnects automatically with the saved per-home token
   and granted role, and restores the remote board mirrors without prompting
   for a new pairing code.

## 7. Pass criteria

- Tasks `6.1` through `6.4` pass with zero errors, zero visual regressions, and
  zero legacy `sync-bearer-token` writes during away pairing or relaunch.
- Blocking and strict Clippy tiers pass on the candidate commit.

## 8. Cleanup

1. Stop all isolated Horizon and `Xvfb`/`openbox` processes and remove
   `$BASE_HOME` and `$GUIDED_HOME`.

   Result: No test process or temporary sync file remains.

## 9. Record of results

Put the candidate binary SHA-256 hash, automated test output, and isolated
desktop PR GIF at the top of the pull request body. Keep private host names,
local paths, and credentials out of the repository.
