---
procedure: sync-ui-v2
feature: Sync v2 toolbar popover, pairing, zero-idle startup, and mirror panels
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync v2 popover, pairing, and mirror panels test procedure

## 1. Purpose

This procedure proves that Sync v2 shows the toolbar **Sync** control by default while spawning zero sync worker threads or disk files when `sync.hub_url` is empty, pairs a Horizon desktop window with `horizon-hub` through a single-use pairing code, shows per-node online and offline status in the **Device Sync** popover, renders live remote panels with an `On <device>` header chip, and preserves cached terminal output when a remote node disconnects.

## 2. Applicability

- Candidate: builds that include `crates/horizon-core/src/config/sync.rs` and `crates/horizon-ui/src/app/sync.rs`.
- Platforms: Linux (isolated `Xvfb` desktop) and macOS.
- Related procedure: `docs/testing/procedures/sync-v2-qualification.md` covers `300 ms` RTT, `2%` loss, and `5 s` blackout qualification plus Hub deployment scripts.

## 3. Safety

> **CAUTION:** DO NOT POINT ISOLATED TEST RUNS AT `~/.horizon`. Always set an isolated `HOME` directory so test pairing tokens, SQLite caches, and settings never touch a live workstation profile.

## 4. Equipment and preconditions

- Built `horizon` (`horizon-ui`) and `horizon-hub` binaries from the candidate commit.
- On Linux headless hosts: `Xvfb`, `openbox` (or equivalent window manager), `xdotool`, and `ffmpeg`.
- Isolated home directories under `/tmp` (`pub-home` and `ui-home`) with synthetic terminal output only.

## 5. Setup

1. Record the SHA-256 digest of the candidate `horizon` binary with `sha256sum`.

   Result: The digest is recorded for comparison with `/proc/<pid>/exe`.

2. Initialize a fresh hub store and start `horizon-hub`:

   ```bash
   horizon-hub init --db /tmp/hz-sync-smoke/hub.sqlite
   NODE_TOK=$(horizon-hub issue-token --db /tmp/hz-sync-smoke/hub.sqlite --role full --node-id studio-box --device-id dev-studio --name "studio-box" | sed -n 's/^token=//p')
   PAIR_CODE=$(horizon-hub create-pairing-code --db /tmp/hz-sync-smoke/hub.sqlite --role full --name "desk-viewer" | sed -n 's/^pairing_code=//p')
   horizon-hub serve --db /tmp/hz-sync-smoke/hub.sqlite --bind 127.0.0.1:18787
   ```

   Result: `horizon-hub` listens on `127.0.0.1:18787`, prints one node token, and prints one single-use pairing code.

3. Start an isolated `Xvfb` display and start a synthetic publishing `horizon --ephemeral --blank` node in `/tmp/hz-sync-smoke/pub-home` with `HORIZON_SYNC_HUB_URL=ws://127.0.0.1:18787/sync`, `HORIZON_SYNC_NODE_ID=studio-box`, `HORIZON_SYNC_DEVICE_ID=dev-studio`, `HORIZON_SYNC_DISPLAY_NAME=studio-box`, and `HORIZON_SYNC_NODE_TOKEN="$NODE_TOK"`, then open a shell panel (`Ctrl+Shift+N` and confirm the directory prompt).

   Result: The synthetic node publishes one terminal panel streaming generic build lines to `horizon-hub`.

## 6. Tasks

### 6.1 `SYNC-UI-01` — Default-enabled toolbar pill with zero idle overhead

1. Start the candidate `horizon` binary in `/tmp/hz-sync-smoke/ui-home` with no `HORIZON_SYNC_*` environment variables and default settings (`sync.enabled = true`, `sync.hub_url = ""`), and verify `readlink -f /proc/<pid>/exe` matches the candidate binary digest.

   Result: The root toolbar shows the `Sync` button, `/proc/<pid>/task/*/comm` contains zero `horizon-sync-*` threads, and `/tmp/hz-sync-smoke/ui-home/.horizon` contains zero `sync-bearer-token`, `sync-node-token`, or `sync-cache-*.sqlite` files (and setting `HORIZON_SYNC_V2=0` hides the button completely).

### 6.2 `SYNC-UI-02` — Toolbar Sync popover and single-use pairing

1. Click `Sync`, verify that opening the popover alone still spawns zero `horizon-sync-*` threads while **Hub URL** is empty, then enter `ws://127.0.0.1:18787/sync` in **Hub URL**, enter `desk-viewer` in **Device name**, paste `$PAIR_CODE` into **Single-use pairing code**, and click **Pair & Connect**.

   Result: The popover header badge changes to `Connected`, `studio-box` appears under **Synced Devices** as `Online · 1 panel`, and `/tmp/hz-sync-smoke/ui-home/.horizon/sync-bearer-token` exists with mode `0600` while `settings.sqlite` contains no token or pairing code.

### 6.3 `SYNC-UI-03` — Live mirror panel and `On <device>` chip

1. Close or move aside the popover and inspect the synced workspace on the canvas.

   Result: A transient mirror panel renders the live ANSI color output from `studio-box` and displays the green `On studio-box` chip in its titlebar without spawning a local shell process.

### 6.4 `SYNC-UI-04` — Offline node transition and cached output retention

1. Terminate the synthetic `studio-box` publisher process while keeping `horizon` and `horizon-hub` running.

   Result: The mirror panel titlebar chip updates to `On studio-box · Offline`, the **Sync** popover updates `studio-box` to `Offline · 1 panel`, and the previously rendered terminal lines remain readable in the mirror panel.

## 7. Pass criteria

- Automated tests in `crates/horizon-core/src/config/sync.rs`, `crates/horizon-core/src/config_store/sections.rs`, `crates/horizon-core/tests/sync_netem_qualification.rs`, and `crates/horizon-ui/src/app/sync.rs` pass.
- Default `SyncConfig` (`enabled = true`, `hub_url = ""`) spawns zero sync threads and creates zero sync files until a Hub URL is configured.
- Redeemed bearer tokens are stored only in `0600` `<horizon_root>/sync-bearer-token` and never in `settings.sqlite` or `runtime_state.yaml`.
- Tasks `SYNC-UI-01` through `SYNC-UI-04` match all expected results on the frozen candidate binary.

## 8. Cleanup

1. Stop both `horizon` processes, `horizon-hub`, `openbox`, and `Xvfb`, then remove `/tmp/hz-sync-smoke`.

   Result: No background test processes or temporary sync directories remain.

## 9. Record of results

Put the candidate binary SHA-256 digest, automated check results, and isolated desktop GIF in the pull request body. Keep private evidence out of the repository.
