---
procedure: sync-away-screens
feature: Device Sync away pairing, Connected Away home switcher, and away toolbar (A1, A2, A3)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync away screens test procedure

## 1. Purpose

This procedure checks the away controller (`away_ctrl.rs`), the guided
**Connect to a home** (`A1`) screen, the dynamic `<home>` away toolbar (`A2`),
and the **Connected away device** (`A3`) popover (`SYNC-47`, `SYNC-48`,
`SYNC-49`, and `SYNC-85`). It covers the default flag-off baseline, the
isolated-desktop visual check, pairing-link confirmation, real multi-home pairing
and switching, the **Show in this window** board list, **Use this computer as a
home**, per-home `0600` token isolation, **Unpair**, and relaunch persistence.

## 2. Applicability

- Candidate: builds that change `crates/horizon-ui/src/app/sync/away_ctrl.rs`,
  `crates/horizon-ui/src/app/sync/ui.rs`,
  `crates/horizon-ui/src/app/sync/ui/health.rs`,
  `crates/horizon-ui/src/app/sync/ui/popover/connect_home.rs`,
  `crates/horizon-ui/src/app/sync/ui/popover/connected_away.rs`,
  `crates/horizon-ui/src/app/actions/interaction.rs`,
  `crates/horizon-ui/src/app/panels/body.rs`,
  `crates/horizon-ui/src/device_widget/mirror.rs`, or
  `crates/horizon-ui/src/device_widget/mod.rs`.
- Platforms: Linux and macOS.
- This procedure does not test: `horizon home` user-service persistence across
  operating system reboots (`docs/testing/procedures/sync-contract.md`).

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

### 6.1 AWAY-BASE — Opt-out baseline (`HORIZON_SYNC_GUIDED_SETUP=0`)

1. Launch `target/debug/horizon --ephemeral --config "$BASE_HOME/config.yaml"`
   on the isolated desktop with `HORIZON_SYNC_GUIDED_SETUP=0` and click
   **Sync**.

   Result: The existing separate-hub popover opens unchanged, with no `A1` or
   `A3` screen and no `sync-*` files written.

### 6.2 AWAY-A1-A3-VISUAL — Isolated desktop visual check (`A1`, `A2`, `A3`)

1. Launch `target/debug/horizon --ephemeral --config "$GUIDED_HOME/config.yaml"`
   on the isolated desktop with default settings (no `HORIZON_SYNC_GUIDED_SETUP`
   override).

   Result: Horizon opens with **Sync** in the toolbar and creates no `sync-*`
   files.

2. Click **Sync**, then click **Connect to a home**.

   Result: The `400` pt `A1` (**Connect to a home**) popover opens cleanly with
   no clipping. It displays **Pairing code or pairing link**, **Home**, **Type
   an address instead**, **Name of this device**, and a disabled **Pair &
   Connect** button, with no **Hub URL**, **Node ID**, **Device ID**, role
   switch, or publish/mirror checkboxes.

> **CAUTION:** Use only a link for the test home. Check the address before
> you send the code and the device name.

3. Paste a `horizon://pair` link for the test home (`cloud-node`) into
   **Pairing code or pairing link**. Check **Pair with this home?** and click
   **Pair & Connect**.

   Result: The confirmation shows the address and hides the code. The green
   **Connected to cloud-node** message appears on the live board. The
   toolbar button switches to `cloud-node` (`A2`). When you open the popover,
   screen `A3` shows **SHOW IN THIS WINDOW** and the state pill on the first
   row, with no `Device Sync` title and no close button. Below it are the row of
   the active home (workspace and panel count, hub latency, selection mark), the
   **Local** row, **Add a home**, **Use this computer as a home**, **HOME
   HEALTH** (when the online home publishes home health), the compact
   **CONNECTION TO `<HOME>`** section with its sparkline and **2m** / **15m**
   switch, the row **Other devices** (only with **Full access**, and only when
   the home has other away devices; see `SETUP-13` in
   [the setup procedure](device-sync-setup.md)), the row of this device, and
   **Unpair**. The toolbar shows no separate
   board switch, and the frame-rate reading stands at the left, after the
   tagline.

> **CAUTION:** Use a second test home and a test device for this step.

4. Pair a second synthetic home (`office-desktop`) through **Add a home**,
   click the row of each home in `A3`, click the **Local** row and then the row
   of the active home, and click **Unpair** on one home.

   Result: A click on the row of a home replaces mirrored panels and the
   toolbar control shows the name of that home. A click on **Local** shows only
   the local workspace without deleting it, and the control shows **Local**
   and the name of the home. **Unpair** removes only the chosen home and its
   token file while keeping the remaining home paired.

5. On a **View & approve** away device (a **Full access** device closes the
   panel on the home, `SYNC-78`), close one mirrored panel on the away board,
   open **Device Sync**
   (`A3`), click the row **Dismissed mirrors** to open its list, and click
   **Reopen** (or **Reopen all**).

   Result: `A3` shows **Dismissed mirrors**, a count pill, **Reopen all**, and a
   chevron button only while at least one mirror is dismissed. The list stays
   closed until you click **Dismissed mirrors**, the count pill, or the chevron.
   Clicking **Reopen** restores the mirror panel live on the home board, and the
   row hides again once empty.

6. Press `Esc`, then open the popover again and click outside the popover, then
   open it again and click the toolbar control.

   Result: Each action stops discovery and probe polling cleanly and closes the
   popover with no errors.

### 6.3 AWAY-AUTO — Automated multi-home pairing, switching, unpair, and reload suite

1. Run the focused automated away-screen suite:

   ```bash
   cargo test --locked -p horizon-ui app::sync::tests::away_screens:: -- --nocapture
   ```

   Result: All tests pass, proving:
   - `A1` confirms the address of a `horizon://pair` link and omits all legacy hub fields;
   - Pairing against a real `SyncHomeService` redeems an eight-character short
     code on `horizon-sync-ctrl`, adopts the granted `ViewAndApprove` role,
     saves `<HORIZON_HOME>/sync-home-token-<home_id>` (`0600`) without creating
     or modifying `sync-bearer-token`, and creates the per-home cache
     `<HORIZON_HOME>/sync-cache-<device_id>-<home_id>.sqlite`;
   - Rebuilding a fresh `HorizonApp` from the saved configuration and the same
     `HORIZON_HOME` reconnects automatically through
     `start_away_configured_pair` with the saved `ViewAndApprove` role and all
     mirrored panels without re-pairing;
   - Multi-home `A3` pairing adds a second home via a `horizon://pair` link,
     switches cleanly between both homes without mixing panels, toggles **Local**
     board mode, and **Unpair** deletes only the selected home's token while
     activating the remaining saved home;
   - Unpairing the last home returns `sync.mode` to `off`, clears mirrors, and
     routes the popover back to `H1`;
   - On a **View & approve** device, closing mirrored panels lists them under **Dismissed mirrors** in
     `A3`, **Reopen** and **Reopen all** restore them live, and revoking the
     away device switches `A3` to the **Error** pill and **Device removed**
     status without an inapplicable **Retry** button;
   - On a **Full access** device with a saved home, each start through
     `start_away_configured_pair` shows the mirrors again that were hidden on
     that device (`SYNC-78`). A **View & approve** device keeps them hidden;
   - Dynamic toolbar sizing clamps cleanly across short, medium, and long home
     names, and relative time labels format deterministically;
   - **Use this computer as a home** in `A3` **Homes** asks inline about the
     local board first, leaves the previous board untouched on **Cancel**,
     shares only the local board when accepted, keeps saved homes intact, and
     returns to `A3` `Not connected` after **Stop being home** so a saved home
     can connect again.

### 6.4 AWAY-PERSIST — Manual relaunch persistence check

1. After pairing one or more homes on the isolated desktop (using a persistent
   private `HORIZON_HOME` without `--ephemeral`), close the Horizon window
   normally.

   Result: `<HORIZON_HOME>/sync-home-token-<home_id>` (`0600`) and
   `<HORIZON_HOME>/sync-cache-<device_id>-<home_id>.sqlite` remain on disk for
   each saved home, and no `sync-bearer-token` file exists.

2. Launch `target/debug/horizon` again against the same private `HORIZON_HOME`.

   Result: Horizon loads `sync.mode = away` and the active saved home from
   `settings.sqlite`, reconnects automatically with the saved per-home token
   and granted role, shows the active home name in the toolbar (`A2`), and
   opens `A3` when clicked without prompting for a new pairing code.

### 6.5 AWAY-LATENCY — Hub round-trip time and history

1. Connect the isolated away device to a test home as in task 6.2.

   Result: The toolbar shows the home name and a round-trip time in milliseconds.

2. Open the popover and point at a dot on the sparkline under **CONNECTION TO
   `<HOME>`**.

   Result: The tooltip shows the round-trip time and age of that observation.

3. Close the popover for at least 20 seconds.

4. Open **Device Sync** again.

   Result: The graph includes the pings from when the popover was closed.

5. Pause only the test hub process for 21 seconds, then resume it.

   Result: An unanswered ping makes a cross and breaks the line. The miss count increases.

6. Stop the test hub and wait for the away device to show **Offline**.

   Result: The graph shows a hatched band. The toolbar shows the home name and **Offline**.

7. Start the same test hub with its original private state.

   Result: A new dot gives a fresh round-trip time. The hatched band stays visible between the two connections.

8. Narrow the test window and open **Device Sync** again.

   Result: The latency value stays visible beside the home name. The graph fits inside the popover.

9. Select **15m** and then **2m**.

   Result: Each view shows the selected time scale. The outage stays at the correct time.

10. Switch to a second saved test home.

   Result: Its graph starts with its own samples. The previous outage belongs to the first home.

### 6.6 AWAY-TO-HOME — Switch to a local home from Homes and connect again

1. On a connected away device with at least one saved home and a local
   workspace, open **Device Sync** (`A3`).

   Result: The **Homes** list shows **Use this computer as a home** with the
   hint `Access your local workspaces from your phone or another computer.`.

2. Click **Use this computer as a home**.

   Result: The prompt identifies the local board. **Cancel** and **Start local
   home** appear on one row directly below the description. The connection
   section follows the prompt.

3. Click **Cancel** on the inline prompt.

   Result: Horizon closes the prompt, stays connected to the away home, and
   leaves the previous board untouched.

4. Increase the window height. Click **Use this computer as a home** again.

   Result: The prompt has the same height. Both buttons stay directly below
   the description.

5. Accept the inline prompt to switch to local home mode.

   Result: Horizon switches to local home mode, shares only the local board
   (and never panels from the previous away home), and keeps the saved homes in
   settings.

6. Click **Stop being home**.

   Result: Horizon shows the stop prompt.

7. Click **Stop home**.

   Result: Horizon stops the local home service and returns **Device Sync** to
   screen `A3` with the `Not connected` pill and the saved homes still listed.

8. Select a saved home in **Homes**.

   Result: Horizon connects again with the saved token and shows the home board
   with no new pairing code.

### 6.7 AWAY-SWITCH: Switch between saved homes without a Local board flash

1. Pair the isolated away desktop with two synthetic homes (`alpha-home` with one
   workspace and a terminal, and `beta-home` with zero workspaces). Keep one
   local workspace on the away desktop. Open **Device Sync** (`A3`) while
   `alpha-home` shows on the canvas.

   Result: The toolbar control shows `alpha-home` and a round-trip time. The
   `alpha-home` row is selected in **SHOW IN THIS WINDOW**.

2. Click `beta-home` in **SHOW IN THIS WINDOW**.

   Result: The old mirrors of `alpha-home` go away. While the connection runs,
   the toolbar control shows `beta-home` with `Connecting…` and never shows
   `Local`. The `beta-home` row stays selected with `Connecting…`, and the
   **Local** row is not selected. The canvas shows no local workspace and shows
   one centered line `Connecting to beta-home…`. When the first live board
   summary arrives, the window shows the empty board of `beta-home` and the
   toolbar control shows `beta-home` with a round-trip time.

3. Open **Device Sync** (`A3`) and click `alpha-home` in **SHOW IN THIS WINDOW**.

   Result: The toolbar control shows `alpha-home` with `Connecting…` and never
   shows `Local`. The canvas shows `Connecting to alpha-home…` and no local
   workspace until the first live board summary arrives, then shows the
   workspace and terminal of `alpha-home`.

4. Stop `beta-home`, open **Device Sync** (`A3`), and click `beta-home`.

   Result: The toolbar control shows `beta-home` with `Connecting…`, then the
   error or offline status for `beta-home`. The window does not fall back to
   **Local**, the `beta-home` row stays selected, and the canvas shows the
   status text for `beta-home` (such as `Cannot reach beta-home` or
   `beta-home is offline`).

5. Start a switch to `beta-home` while it is offline or connecting, then click
   **Local** in **SHOW IN THIS WINDOW** before a live board summary arrives.

   Result: The window switches to the **Local** board at once, clears the
   waiting state, and shows the local workspace.

### 6.8 AWAY-LINK — Confirm a link and open the correct board

Use an isolated away desktop with guided setup. Use two test homes with
different names. Start with one terminal on each home. Keep the codes out
of logs and recordings. On macOS, use Command-click for each Ctrl-click.
Repeat the visual checks in the dark and light themes at `800 × 600`
and at the normal window size.

1. Ctrl-click a full pairing link in a local terminal.

   Result: **Pair with this home?** shows the full address and the device
   name. The code is hidden. No file preview or other application opens.
   The home has no new device.

2. Click **Cancel**. Repeat step 1 and press Escape.

   Result: The local board stays open. The same code is still valid.

> **CAUTION:** **Pair & Connect** sends the code and device name. Check
> that the address belongs to the first test home.

3. Open the link again and click **Pair & Connect**.

   Result: The toolbar and the board show the first home. A green
   **Connected to _home name_** message appears once. Click **Dismiss** to
   close it. The first workspace fits the window without a sidebar click.

4. In the mirror panel, Ctrl-click an OSC 8 label for the second home.
   Repeat with a link that has an encoded address and a link that wraps.

   Result: Each confirmation shows the actual address. There is no new
   device on the second home. Click **Cancel** after each check.

5. Ctrl-click a link with a duplicate `home` field. Paste the same link
   into **Pairing code or pairing link**.

   Result: **Invalid pairing link** appears without a code. The first
   board stays open. No green message appears. Close the popover.

> **CAUTION:** Use a code that the second test home has replaced.

6. Ctrl-click the old link and click **Pair & Connect**.

   Result: The second home refuses the code. No green message appears.
   The first home connects again. Close the popover.

7. Select **Local**. Click **Add a home**. Type part of a code and paste
   the new link for the second home over it. Wait for a discovery refresh.

   Result: The same confirmation as in step 1 shows the second address.
   No other address replaces it. The code stays hidden.

> **CAUTION:** Check the second address. The role of the code sets the
> access of this device.

8. Click **Pair & Connect**. Repeat on a fresh away device with a link
   from the first mirror panel. Repeat with a second home that has no
   workspaces. Use a display name of 128 characters for the last check.
   Keep the sidebar open.

   Result: The second board opens. The list shows both homes and selects
   the second home. A home without workspaces shows its own welcome page.
   Only the new live board shows a green message after the token is saved.
   The message replaces a notice from the previous board. The full name
   and **Dismiss** fit next to the sidebar. The message closes after five
   seconds. A reconnect does not repeat it.

9. With a notice on the board, Ctrl-click a link for a saved home.
   Click **Cancel**.

   Result: **Pair with this home again?** explains the effect on saved
   access. The notice stays out of view during confirmation. Cancel keeps
   the current board and both saved pairings. A notice that is still
   current appears again.

> **CAUTION:** Pairing again replaces the access for this device at the
> selected home. Use only a test pairing.

10. Pair again with a fresh code for the other role. Switch homes and
    restart the away desktop.

    Result: The selected home has one entry and the new role. Its board
    opens again without another code. The other saved home still works.

### 6.9 AWAY-DEVICE-MIRROR — Mirrored Device panel interaction, fullscreen Escape capture, HiDPI watch resolution, and hide release

Use an isolated away desktop connected with **Full access** to a synthetic
loopback test home that shares a writable VNC Device panel displaying clean
synthetic content (no private paths, hostnames, or credentials).

1. View the mirrored Device panel on the away board.

   Result: The panel renders live frames from the home and opens in **View
   only** mode by default.

2. Toggle **Interact** on, then click inside the mirrored desktop image.

   Result: The status bar transitions from `Interactive: click the image to type
   into it` to `Keyboard captured, Escape included; click outside the image to
   release`.

3. Move the pointer smoothly across the mirrored desktop image and click a
   target inside the remote desktop.

   Result: Pointer movement tracks cleanly without saturating the subscriber
   outbox (adjacent `PointerMoved` events coalesce to at most one move per frame
   with a `0.5` logical pixel distance dedup, and button presses flush the
   latest cursor position).

4. Enter fullscreen on the mirrored Device panel (and repeat on a HiDPI scale
   factor when available).

   Result: Fullscreen rendering updates `panel_screen_rects` to the fullscreen
   panel rect and `quantized_watch_size` scales logical dimensions by
   `pixels_per_point` (clamped to `1.0..=4.0`) so the fullscreen mirror requests
   crisp native resolution within protocol caps instead of staying stuck at a
   stale canvas thumbnail size.

5. Click inside the fullscreen mirrored Device panel so keyboard capture is
   active (`Keyboard captured, Escape included; click outside the image to
   release`), then press `Escape`.

   Result: The panel stays in fullscreen mode and forwards `Escape` to the
   remote VNC session instead of exiting fullscreen.

6. Release keyboard capture by clicking outside the mirrored image (or toggling
   **Interact** off), then press `Escape` (or press the explicit fullscreen
   toggle shortcut).

   Result: With keyboard capture off, `Escape` exits fullscreen cleanly back to
   the away board.

7. Re-enable **Interact**, hold a key or pointer button on the mirrored Device
   panel, and switch away from or hide the panel (for example by switching
   workspaces or collapsing/hiding the board view).

   Result: `DeviceUiState::finish_frame` detects that the panel did not render
   and calls `release_mirror_input`, releasing held remote keys and pointer
   buttons so the remote desktop does not stay stuck.

## 7. Pass criteria

- Tasks `6.1` through `6.9` pass with zero errors, zero visual regressions, and
  zero legacy `sync-bearer-token` writes during away pairing, switching,
  unpairing, or relaunch.
- Blocking and strict Clippy tiers pass on the candidate commit.

## 8. Cleanup

1. Stop all isolated Horizon and `Xvfb`/`openbox` processes and remove
   `$BASE_HOME` and `$GUIDED_HOME`.

   Result: No test process or temporary sync file remains.

## 9. Record of results

Put the candidate binary SHA-256 hash, automated test output, and isolated
desktop PR GIF at the top of the pull request body. Keep private host names,
local paths, and credentials out of the repository.
