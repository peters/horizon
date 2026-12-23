---
procedure: sync-ui-v2
feature: Sync v2 toolbar popover, pairing, v13-to-v14 store upgrade, zero-idle startup, and mirror panels
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync v2 popover, pairing, and mirror panels test procedure

## 1. Purpose

This procedure proves that Sync v2 shows the toolbar **Sync** control by default on fresh homes and upgraded `v13` `settings.sqlite` stores while preserving configured or `v14` opt-outs, spawns zero sync worker threads or disk files when `sync.hub_url` is empty, pairs a Horizon desktop window with `horizon-hub` through a single-use pairing code, shows per-node online and offline status in the **Device Sync** popover, renders live remote panels with a plain device glyph and origin name in the panel head, and preserves cached terminal output when a remote node disconnects.

## 2. Applicability

- Candidate: builds that include `crates/horizon-core/src/config/sync.rs`, `crates/horizon-core/src/config/sync/**`, `crates/horizon-core/src/config_migration.rs`, and `crates/horizon-ui/src/app/sync.rs`.
- Platforms: Linux (isolated `Xvfb` desktop) and macOS.
- Related procedure: `docs/testing/procedures/sync-v2-qualification.md` covers `300 ms` RTT, `2%` loss, and `5 s` blackout qualification plus Hub deployment scripts.
- Related procedure: [the sync contract procedure](sync-contract.md) compares a home board with its mirror for [the sync contract](../../architecture/sync-contract.md).

## 3. Safety

> **CAUTION:** DO NOT POINT ISOLATED TEST RUNS AT `~/.horizon`. Always set an isolated `HOME` directory so test pairing tokens, SQLite caches, and settings never touch a live workstation profile.

## 4. Equipment and preconditions

- Built `horizon` (`horizon-ui`) and `horizon-hub` binaries from the candidate commit, plus `sqlite3`.
- On Linux headless hosts: `Xvfb`, `openbox` (or equivalent window manager), `xdotool`, and `ffmpeg`.
- Isolated home directories under `/tmp` (`pub-home`, `ui-home`, and `v13-home`) with synthetic terminal output only.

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

### 6.3 `SYNC-UI-03` - Live mirror panels (terminal and browser) and origin label

1. Close or move aside the popover and inspect the synced workspace on the canvas.

   Result: Transient mirror panels render the live ANSI color output and live mirrored browser frames from `studio-box` and display a plain device glyph with `studio-box` (and full `On studio-box` tooltip and accessible name) in their title bar without spawning a local shell or local Chromium process. Mirrored browser panels hide the local engine picker, forward pointer, scroll, keyboard, and URL navigation actions to `studio-box`, and send zero `BrowserWatch` targets when scrolled off-screen.

2. Scroll the mirrored browser panel out of the viewport, then scroll it back into view, and verify that remote browser panels stay out of terminal `SetSubscription` slots even when the viewer also configures a local `browser_host`.

   Result: Horizon stops sending `BrowserWatch` targets while the panel is off-screen, resumes streaming when visible, keeps browser panels in Mode B frame mirroring without opening a competing `PANEL_ACTOR` SSH session, and does not consume terminal subscription slots.

### 6.4 `SYNC-UI-04` — Offline node transition and cached output retention

1. Terminate the synthetic `studio-box` publisher process while keeping `horizon` and `horizon-hub` running.

   Result: The mirror panel title bar origin label updates to `studio-box · Offline` (with full `On studio-box · Offline` tooltip and accessible name), the **Sync** popover updates `studio-box` to `Offline · 1 panel`, and the previously rendered terminal lines remain readable in the mirror panel.

### 6.5 `SYNC-UI-05` — Upgrade from a `v13` store

1. Create an isolated store in `/tmp/hz-sync-smoke/v13-home/.horizon/settings.sqlite` (either by starting a pre-migration `v13` build in `HOME=/tmp/hz-sync-smoke/v13-home` and saving one setting, or by importing a minimal `config.yaml` once with the candidate binary and stopping `horizon`), then set `settings.sqlite` to the untouched `v13` `sync` row:

   ```bash
   mkdir -p /tmp/hz-sync-smoke/v13-home/.horizon
   printf 'version: 14\nappearance:\n  theme: dark\n' >/tmp/hz-sync-smoke/v13-home/.horizon/config.yaml
   # Start candidate horizon --ephemeral once in HOME=/tmp/hz-sync-smoke/v13-home so it creates settings.sqlite, then stop it.
   sqlite3 /tmp/hz-sync-smoke/v13-home/.horizon/settings.sqlite <<'SQL'
   UPDATE settings SET data = '13' WHERE section = 'version';
   UPDATE settings SET data = '{"enabled":false,"hub_url":"","node_id":"","device_id":"","display_name":"","role":"full","publish_local":true,"subscribe_remote":true}' WHERE section = 'sync';
   SQL
   ```

   Start the candidate `horizon --ephemeral` in `HOME=/tmp/hz-sync-smoke/v13-home` with no `HORIZON_SYNC_*` environment variables.

   Result: The root toolbar shows the **Sync** button (clicking it opens **Device Sync**), `sqlite3 /tmp/hz-sync-smoke/v13-home/.horizon/settings.sqlite "SELECT section, data FROM settings WHERE section IN ('version', 'sync') ORDER BY section;"` shows `version|14` and `"enabled":true` in `sync`, `/proc/<pid>/task/*/comm` contains zero `horizon-sync-*` threads, and `/tmp/hz-sync-smoke/v13-home/.horizon` contains zero `sync-*` files. Stop `horizon`.

2. Seed `settings.sqlite` as a `v13` store whose `sync` row has `enabled: false` and a configured `hub_url`:

   ```bash
   sqlite3 /tmp/hz-sync-smoke/v13-home/.horizon/settings.sqlite <<'SQL'
   UPDATE settings SET data = '13' WHERE section = 'version';
   UPDATE settings SET data = '{"enabled":false,"hub_url":"ws://127.0.0.1:18787/sync","node_id":"","device_id":"","display_name":"","role":"full","publish_local":true,"subscribe_remote":true}' WHERE section = 'sync';
   SQL
   ```

   Start the candidate `horizon --ephemeral` in `HOME=/tmp/hz-sync-smoke/v13-home` with no `HORIZON_SYNC_*` environment variables.

   Result: `settings.sqlite` migrates `version` to `14` while preserving `"enabled":false` and `"hub_url":"ws://127.0.0.1:18787/sync"` in `sync`, the root toolbar does not show the **Sync** button, and `/proc/<pid>/task/*/comm` contains zero `horizon-sync-*` threads. Stop `horizon`.

3. Set the `v14` store to explicit opt-out (`enabled: false` with empty `hub_url`):

   ```bash
   sqlite3 /tmp/hz-sync-smoke/v13-home/.horizon/settings.sqlite <<'SQL'
   UPDATE settings SET data = '14' WHERE section = 'version';
   UPDATE settings SET data = '{"enabled":false,"hub_url":"","node_id":"","device_id":"","display_name":"","role":"full","publish_local":true,"subscribe_remote":true}' WHERE section = 'sync';
   SQL
   ```

   Start the candidate `horizon --ephemeral` in `HOME=/tmp/hz-sync-smoke/v13-home` with no `HORIZON_SYNC_*` environment variables, then stop and restart it once more.

   Result: Across both starts, `settings.sqlite` keeps `version` at `14` and `"enabled":false` in `sync`, the root toolbar does not show the **Sync** button, `/proc/<pid>/task/*/comm` contains zero `horizon-sync-*` threads, and zero `sync-*` files exist in `/tmp/hz-sync-smoke/v13-home/.horizon`.

### 6.6 `SYNC-UI-06` — Single-step UI pairing for publishing and mirroring (`SYNC-36`)

1. Create an unbound `full` pairing code on the hub with no `--node-id` flag:

   ```bash
   HOME_PAIR_CODE=$(horizon-hub create-pairing-code --db /tmp/hz-sync-smoke/hub.sqlite --role full | sed -n 's/^pairing_code=//p')
   ```

   Result: `horizon-hub` prints one single-use `full` pairing code.

2. Start a fresh candidate `horizon --ephemeral` in `/tmp/hz-sync-smoke/home-ui` with no `HORIZON_SYNC_*` environment variables and open one local shell panel.

   Result: Horizon starts with one local terminal panel and shows the `Sync` button in the toolbar.

3. Open **Device Sync**, enter `ws://127.0.0.1:18787/sync` in **Hub URL**, enter `home-ui` in **Node ID**, enter `dev-home-ui` in **Device ID**, keep **Full access**, **Publish local**, and **Mirror remote** enabled, paste `$HOME_PAIR_CODE` into **Single-use pairing code**, and click **Pair & Connect**.

   Result: Horizon writes only `0600` `sync-bearer-token`, connects both its subscriber and publisher sessions with no manual `issue-token` step and no environment variable, lists `home-ui (this device)` as `Online · 1 panel` in **Device Sync**, and shows its published panel on a second paired device.

### 6.7 `SYNC-UI-07` — Unique default workstation identity (`SYNC-37`)

1. Start the candidate `horizon --ephemeral` on a workstation with no `HORIZON_SYNC_*` environment variables and default settings, then click **Sync** to open **Device Sync**.

   Result: **Node ID** shows the OS hostname slug instead of the generic `workstation` fallback (unless the host is named `workstation`), **Device ID** includes the deterministic per-machine suffix, and zero `sync-*` files are written while **Hub URL** is empty.

2. Compare default identities from two machines with different machine IDs (or run `default_identity_uses_hostname_and_unique_machine_suffix` in `horizon-core`).

   Result: Two workstations produce distinct default `device_id` values even when both have the same hostname.

3. Seed an already-paired isolated home with an existing `0600` `sync-bearer-token`, a configured `hub_url`, and empty `sync.node_id` and `sync.device_id` (matching a pre-upgrade installation), then start the candidate `horizon --ephemeral` with no `HORIZON_SYNC_*` environment variables.

   Result: Horizon preserves the legacy default identity (`workstation` / `dev-workstation` or `HOSTNAME` / `dev-<HOSTNAME>`), keeps the existing `sync-cache-<device_id>.sqlite` store, persists the pinned identity to `settings.sqlite`, and reconnects without `identity_mismatch`.

### 6.8 `SYNC-UI-08` — Edit sync identity in Device Sync with no restart (`SYNC-38`)

1. In an open **Device Sync** popover with an active hub connection, enter an invalid **Node ID** containing spaces (`bad node`) and click **Save & Reconnect**.

   Result: **Device Sync** shows a red validation error banner and does not overwrite the saved `sync` settings.

2. Change **Node ID** and **Device ID** to valid identifiers (for example `workstation-renamed` and `dev-renamed-1`) and click **Save & Reconnect** without restarting Horizon.

   Result: Horizon persists the new `node_id` and `device_id` to `settings.sqlite` and immediately dispatches a live reconnect with the updated identity.

3. Repeat the identity edit while **Hub URL** is empty.

   Result: Horizon persists the new `node_id` and `device_id` to `settings.sqlite` and spawns zero `horizon-sync-*` threads (`SYNC-40`).

### 6.9 `SYNC-UI-09` — Toolbar and popover error status on refused connection (`SYNC-39`)

1. Configure **Hub URL** in **Device Sync** to a reachable hub with an invalid or revoked token (or a stopped hub listener) so the hub refuses the connection.

   Result: Within one poll cycle, the toolbar button displays a red dot and `Sync · Error` with a hover tooltip describing the refusal, and opening **Device Sync** shows the red `Error` status pill and a wrapped red error banner without clearing the error on click.

2. Re-pair or restore a valid connection to the hub.

   Result: After `Welcome` succeeds, the error clears and the toolbar returns to the green connected status (`Sync · Live` or `Sync · <N>`).

### 6.10 `SYNC-UI-10` — Mirrored agent sidebar rows and attention states (`SYNC-41`, `SYNC-42`)

1. On `studio-box`, open two agent panels (for example Claude and Codex) so one panel enters `Working` and one panel enters `Needs you`.

   Result: `studio-box` publishes both agent panels with `attention`, `attention_updated_at_ms`, and an active prompt on the `Needs you` panel.

2. On `desk-viewer`, examine the mirror panel titlebars, borders, and Workspaces sidebar rows.

   Result: The Workspaces sidebar lists the mirrored workspace and both agent panels; the `Needs you` mirror panel shows a yellow border accent, a filled `Needs you` chip in row 1 of the panel head, and a `Needs you` sidebar indicator; the `Working` mirror panel shows the turning `Working` ring and label in row 1. No mirror panel shows two attention badges.

3. Resolve the `Needs you` turn on `studio-box` so the panel transitions to `Done` or `Idle`.

   Result: On `desk-viewer`, the mirror panel badge, border accent, and Workspaces sidebar row update to the new state.

4. On `desk-viewer`, switch the board view to **Local**.

   Result: The Workspaces sidebar hides the mirrored workspace and agent panels.

### 6.11 `SYNC-UI-11` — Detached mirror workspaces and casting

1. On `desk-viewer`, detach a synced mirror workspace into its own window.

   Result: The detached window paints the `studio-box` origin glyph and name and the attention status, and receives live output while visible.

2. On Linux, open the **Cast** control on an attached mirror panel in the main window, then compare with a detached mirror workspace.

   Result: The attached mirror panel and workspace appear as available cast sources; the detached mirror workspace refuses casting with a main-window message.

3. Close a mirror panel inside the detached mirror window.

   Result: On a **View & approve** device, the mirror closes, stays dismissed, drops its hub subscription, and removes its stale detached screen rectangle. On a **Full access** device, the home closes the panel (`SYNC-78`), and the mirror leaves the detached window.

### 6.12 `SYNC-UI-12` — View & approve role and prompt approval bar (`SYNC-28`)

1. Issue a pairing code with `--role view-and-approve` and pair `desk-viewer`.

   Result: `desk-viewer` connects and renders the mirrored board from `studio-box`.

2. Focus a mirror panel on `desk-viewer`, type characters, paste text, and press `Shift+PageUp`.

   Result: No raw terminal input reaches `studio-box`. The dismissible notice `View & approve mode: terminal input is disabled; use the prompt controls to answer.` shows, and scrollback plus local text selection still work.

3. Open an agent panel on `studio-box` that enters `Needs you` with a permission prompt, then a question prompt.

   Result: On `desk-viewer`, the panel shows a bar at its bottom edge. For the permission prompt, the bar shows the request text, **Deny** and **Allow**, and no **Reply** field. For the question prompt, the bar shows the question text, a **Reply** field and **Send**, and no **Deny** or **Allow**.

4. Click **Allow** and **Deny** on a permission prompt. Type a reply and click **Send** on a question prompt. (Also run `view_and_approve_role_denies_raw_bytes_and_delivers_all_prompt_decisions` in `horizon-core`).

   Result: The hub rejects raw terminal bytes with `RoleDenied` and delivers `Approve`, `Reject`, and `ReplyText` prompt decisions to `studio-box`.

5. Do this step with Claude Code and with Codex, and with permission hooks on `studio-box`. Ask the agent to create the empty file `deny-check.txt` with a command. Click **Deny** on `desk-viewer`. Ask again and click **Allow**. For Claude Code, do the step again with a file that its edit tool writes.

   Result: After **Deny**, the file does not exist and the agent shows the request as refused. After **Allow**, the file exists. The agent has no new rule that always allows the command.

6. Start Claude Code in plan mode on `studio-box` and ask for a plan. When the plan prompt opens, click **Allow** on `desk-viewer`. Do the step again and click **Deny**.

   Result: After **Allow**, Claude Code starts the work and asks before each edit. Auto mode is off. After **Deny**, Claude Code stays in plan mode and changes no file.

   Do the step again with a plan that is longer than the panel. Ask for 40 numbered steps, and make each step longer than one terminal row.

   Result: The results are the same. The option **Yes, and use auto mode** is not selected.

7. Do this step when Claude Code cannot do its safety check in auto mode. Start Claude Code with `--permission-mode auto` on `studio-box` and ask for a command that makes the empty file `auto-check.txt`. If the notice `Auto mode can't check actions in this session` shows, open Conversation view on `studio-box`.

   Result: The card has no answer buttons. It has **Open terminal view**.

   Push `Enter` in Terminal view. The prompt with the options **No** and **Yes** without numbers opens. Look at the card in Conversation view.

   Result: The card shows the tool and the command. It has no answer buttons. The file does not exist.

   Push `Escape` in Terminal view.

   Result: The prompt closes and the file does not exist.

### 6.13 `SYNC-UI-13` — Non-ASCII UTF-8 input across mirrors (`SYNC-24`)

1. On `desk-viewer` paired with `full` role, focus a mirror terminal and type `æøå ÆØÅ → 日本語 한글`.

   Result: The home terminal on `studio-box` receives the exact UTF-8 byte sequence without loss or duplication.

### 6.14 `SYNC-UI-14` — Dual-publishing workstations (`SYNC-35`, `SYNC-37`)

1. Pair `studio-box` and `desk-viewer` to the same hub with distinct identities and `publish_local = true` on both.

   Result: Each instance shows the other node's panels under `On <peer>`, and neither re-publishes received mirror panels back to the hub.

### 6.15 `SYNC-UI-15` — Slow and broken networks

1. Run [the Sync v2 qualification procedure](sync-v2-qualification.md) with `scripts/qualify-sync-netem.sh` or `sync` (`netem_qualification::`).

   Result: Reconnect, screen recovery, input deduplication, and scrollback paging pass at `300 ms` RTT, `2%` loss, and `5 s` blackout.

### 6.16 `SYNC-UI-16` — Agent-to-browser and device ownership links (`SYNC-58`)

1. Run the ownership link tests in `horizon-sync-protocol`, `horizon-core`, and `horizon-ui`.

   ```bash
   cargo test --locked -p horizon-sync-protocol panel_summary_owner_fields_
   cargo test --locked -p horizon-core summaries_preserve_sort_order_and_layout_and_detect_mutations
   cargo test --locked -p horizon-ui ownership
   ```

   Result: The home catalog publishes `owner_panel_id` and `owner_updated_at_ms` for live owned browser and device panels, clears external or closed owners, isolates nodes on the away device, and paints clickable linked title bar tools.

2. On `studio-box`, let an agent panel claim a browser or device panel, then click the linked title bar tool on `desk-viewer`.

   Result: The away device shows the plain directional link glyph and label on both mirrors, focuses and reveals the counterpart mirror on click, and clears the tool when ownership ends.

### 6.17 Epic #2147 acceptance coverage map

| Epic item | Contract / area | Procedure task | Automated coverage |
|---|---|---|---|
| 1. Setup & pairing | `SYNC-36`..`SYNC-40` | `SYNC-UI-01`, `SYNC-UI-06`..`09`, `RIG-11` | `horizon-hub/tests/auth_and_inputs.rs`, `horizon-core/src/config/sync/tests.rs` |
| 2. Board & workspace layout | `SYNC-01`..`SYNC-07` | `SYNC-UI-02`, `RIG-01`, `RIG-02` | `horizon-ui/src/app/sync/tests.rs` |
| 3. Live terminal mirroring | `SYNC-10`..`SYNC-16` | `SYNC-UI-02`, `RIG-03`..`RIG-05` | `horizon-core/tests/sync/subscriber_e2e.rs` |
| 4. Scrollback & history paging | `SYNC-17`, `SYNC-18` | `SYNC-UI-03`, `RIG-06` | `horizon-core/tests/sync/subscriber_e2e.rs` |
| 5. Global search in mirrors | `SYNC-19` | `RIG-07` | `horizon-ui/src/app/search.rs` |
| 6. Non-ASCII & interactive input | `SYNC-21`..`SYNC-24` | `SYNC-UI-13`, `RIG-08` | `horizon-ui/src/terminal_widget/input/keyboard.rs`, `horizon-core/tests/sync/subscriber_e2e.rs` |
| 7. Mirrored agent sidebar rows | `SYNC-41` | `SYNC-UI-10` | `horizon-ui/src/app/sync/prompt_tests.rs` |
| 8. Agent attention badges | `SYNC-42` | `SYNC-UI-10` | `horizon-ui/src/app/sync/prompt_tests.rs` |
| 9. View & approve role | `SYNC-28` | `SYNC-UI-12` | `horizon-core/tests/sync/subscriber_e2e.rs`, `prompt_tests.rs`, `keyboard.rs` |
| 10. Detached mirrors & casting | Detached + Cast | `SYNC-UI-11` | `horizon-ui/src/app/sync/prompt_tests.rs` |
| 11. Panel & workspace lifecycle | `SYNC-29`..`SYNC-34` | `SYNC-UI-04`, `RIG-10`..`RIG-13` | `horizon-ui/src/app/sync/tests.rs` |
| 12. Dual-publishing echo loop guard | `SYNC-35`, `SYNC-37` | `SYNC-UI-14`, `RIG-09` | `horizon-ui/src/app/sync/tests.rs` |
| 13. Browser mirroring | Browser panels | `SYNC-UI-05` | `horizon-hub/src/browser.rs` |
| 14. Offline & reconnect recovery | `SYNC-31`, `SYNC-32` | `SYNC-UI-04`, `RIG-11` | `horizon-core/tests/sync/subscriber_e2e.rs` |
| 15. Slow & broken networks | Netem `300 ms` / `2%` / `5 s` | `SYNC-UI-15`, `sync-v2-qualification.md` | `horizon-core/tests/sync/netem_qualification.rs` |
| 16. Revoke & unpair cleanup | `SYNC-36`, `SYNC-40` | `SYNC-UI-04`, `SYNC-UI-06` | `horizon-hub/tests/auth_and_inputs.rs`, `horizon-ui/src/app/sync/tests.rs` |
| 17. Panel ownership links | `SYNC-58` | `SYNC-UI-16` | `horizon-sync-protocol/tests/protocol_v2.rs`, `horizon-core/src/sync/publisher.rs`, `horizon-ui/src/app/sync/tests/ownership.rs` |
| 18. VNC device mirroring | `SYNC-61`..`SYNC-63` | `SYNC-UI-17`, `QUAL-02` | `horizon-ui/src/device_widget/mirror.rs`, `horizon-ui/src/app/sync/tests/lifecycle.rs`, `horizon-core/tests/sync/netem_qualification.rs` |

### 6.18 `SYNC-UI-17` — Mirrored VNC device panels, safe View only default, and visibility watches (`SYNC-61`, `SYNC-62`, `SYNC-63`)

1. On `studio-box`, open one local VNC device panel and verify that `studio-box` publishes `DevicePanelMeta` (`framebuffer_width`, `framebuffer_height`, `connected`, `desktop_name`, `view_only`) without any VNC host address, port, password, or SSH target.

   Result: On `desk-viewer` paired with a hub advertising `device-frames-v1`, the remote panel reconciles as a live mirrored VNC device panel with `On studio-box` in its titlebar, opens in **View only** mode by default, hides local VNC endpoint and SSH details, and sends zero `DeviceAction` messages on clicks or typing while **View only** is active.

2. Scroll the mirrored device panel off-screen, then back into view, and compare focused and unfocused watch rates.

   Result: Horizon sends zero `DeviceWatch` targets while off-screen, sends 16 px quantized targets at `4` FPS / quality `55` while unfocused and `10` FPS / quality `75` while focused, writes zero frame bytes to hub or subscriber SQLite stores, and keeps the panel out of terminal `SetSubscription` slots.

3. On a **Full access** away device with a non-`view_only` home device panel, turn **Interact** on, move and click the pointer, scroll, press control keys, and type text; then turn **Interact** off and repeat on a **View & approve** away device or a `view_only` home device panel.

   Result: Pointer, scroll, key, and text actions reach the home VNC session only while **Interact** is on; turning **Interact** off releases held keys and buttons and blocks further actions; **View & approve** viewers and read-only home device panels keep **Interact** disabled.

4. Connect `desk-viewer` to a hub that does not advertise `device-frames-v1`.

   Result: Remote device panels render the safe placeholder fallback without error.

## 7. Pass criteria

- Automated tests in `crates/horizon-core/src/config/sync/tests.rs`, `crates/horizon-core/src/config_migration.rs`, `crates/horizon-core/src/config_store/sections.rs`, `crates/horizon-core/tests/sync/subscriber_e2e.rs`, `crates/horizon-core/tests/sync/netem_qualification.rs`, `crates/horizon-hub/tests/auth_and_inputs.rs`, `crates/horizon-ui/src/app/sync.rs`, `crates/horizon-ui/src/app/sync/prompt_tests.rs`, and `crates/horizon-ui/src/terminal_widget/input/keyboard.rs` pass.
- Default `SyncConfig` (`enabled = true`, `hub_url = ""`) and upgraded untouched `v13` stores enable the toolbar **Sync** control at `version = 14` while spawning zero `horizon-sync-*` threads and creating zero `sync-*` files until a Hub URL is configured, whereas configured `v13` paused stores and `v14` opt-outs keep `sync.enabled = false`.
- Redeemed bearer tokens are stored only in `0600` `<horizon_root>/sync-bearer-token` and never in `settings.sqlite` or `runtime_state.yaml`.
- Tasks `SYNC-UI-01` through `SYNC-UI-17` match all expected results on the frozen candidate binary.

## 8. Cleanup

1. Stop all `horizon` processes, `horizon-hub`, `openbox`, and `Xvfb`, then remove `/tmp/hz-sync-smoke`.

   Result: No background test processes or temporary sync directories remain.

## 9. Record of results

Put the candidate binary SHA-256 digest, automated check results, and isolated desktop GIF in the pull request body. Keep private evidence out of the repository.
