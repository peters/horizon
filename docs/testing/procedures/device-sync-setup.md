---
procedure: device-sync-setup
feature: Device Sync guided setup, cross-machine Tailscale pairing, headless home, and upgrade continuity
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync guided setup test procedure

## 1. Purpose

This procedure checks the complete **Device Sync** guided setup flow with
`SyncConfig::guided_setup` enabled by default (`SYNC-43` through `SYNC-53`,
`SYNC-68`, and `SYNC-85`). It covers zero-idle startup, the **Welcome** start
page entry, Tailscale state recovery, three-step Linux-to-Linux and timed
Linux-to-macOS **Copy link** pairing with zero terminal commands, physical
iPhone QR scan checks, headless `horizon home` CLI and user-service operation,
all `A4` status states, immediate **Revoke** and **Stop being home**,
separate-hub upgrade continuity (`SYNC-53`), and `horizon home join` (`SYNC-47`).

## 2. Applicability

- Candidate: builds that enable `SyncConfig::guided_setup = true` by default
  or modify guided Device Sync setup, `SyncHomeService`, `horizon home`,
  `away_ctrl`, `home_ctrl`, or `SyncConfig` upgrade routing.
- Platforms: Linux (x86_64) and macOS (ARM64).
- Out of scope: non-tailnet internet relays and OS URL-scheme registration.

## 3. Safety

> **CAUTION:** USE ISOLATED `HORIZON_HOME` DIRECTORIES AND SYNTHETIC WORKSPACES
> FOR EVERY TEST RUN. Never modify `~/.horizon` or real operator sessions, and
> stop every temporary user service before cleanup.

## 4. Equipment and preconditions

- Candidate `horizon` binary built from the same candidate commit on each test
  machine (Linux x86_64 and macOS ARM64), with SHA-256 hashes recorded.
- Two Linux computers and one macOS computer connected to the same tailnet with
  `tailscale status --json` reporting `BackendState == "Running"`.
- One physical iPhone with the Horizon iOS app on the same tailnet for Task
  `6.11`.
- Isolated desktop fixture (`Xvfb` + `openbox`) for synthetic PR GIF capture.
- Separate temporary `HORIZON_HOME` directories (`chmod 700`) on each machine.

## 5. Setup

1. Build `target/debug/horizon` on each test machine and record its SHA-256
   hash.

   ```bash
   cargo build --bin horizon
   sha256sum target/debug/horizon
   ```

   Result: Each candidate binary builds cleanly and its hash is recorded.

2. Create a private `HORIZON_HOME` directory (`chmod 700`) with a synthetic
   `config.yaml` on each test machine.

   Result: No `sync-*` database or token file exists in any private home.

## 6. Tasks

### 6.1 SETUP-01 — Default guided setup, zero-idle startup, and opt-out

1. Launch `target/debug/horizon --ephemeral` with a fresh private
   `HORIZON_HOME` and no `HORIZON_SYNC_GUIDED_SETUP` environment variable.

   Result: The toolbar shows **Sync** with a muted dot. Horizon spawns zero
   `horizon-sync-*` threads and writes zero `sync-*` files.

2. Examine the **Welcome** start page on the empty board.

   Result: The **Welcome** start page shows **Use this computer as a home**
   with the hint `Access your local workspaces from your phone or another
   computer.`.

3. Click **Sync** in the toolbar.

   Result: Screen `H1` (**Device Sync**, **Not set up**, **Use this computer as
   a home**, **Connect to a home**, **Advanced setup**) opens directly by
   default. **Advanced setup** opens the separate-hub form with **← Back**.
   When `HORIZON_SYNC_GUIDED_SETUP=0` is set, Horizon opens the separate-hub
   form directly.

4. Close the popover and click **Use this computer as a home** on the
   **Welcome** start page.

   Result: Horizon starts the local home and opens screen `H2` directly.

### 6.2 SETUP-02 — Two Linux computers in one tailnet (three guided steps)

1. On the home Linux machine, click **Sync** and then click **Use this computer
   as a home**.

   Result: The toolbar switches to **Home**. Screen `H2` shows the tailnet name
   and address, the **Tailscale** pill, the **Full access** / **View & approve**
   switch, **Scan with Horizon on iPhone** above a dark-on-light QR code,
   **Copy link**, and an eight-character single-use pairing code with a
   10-minute countdown.

2. Examine listener scope on the home machine with `ss -ltnp` or
   `lsof -iTCP -sTCP:LISTEN`.

   Result: The in-process hub listens only on `127.0.0.1` and the tailnet
   address of the computer, never on `0.0.0.0` or `::` (`SYNC-52`).

3. On the away Linux machine, click **Sync** and then click **Connect to a
   home**.

   Result: The home appears under **Home** through tailnet discovery.

> **CAUTION:** Check the address before you send the code to the test home.

4. Type the eight-character pairing code (or paste the `horizon://pair` link)
   and click **Pair & Connect**.

   Result: The away window mirrors the home board live over Tailscale, shows
   the home name in the toolbar (`A2`), and lets a **Full access** device run
   terminal input and remote board actions with zero terminal setup commands.

### 6.3 SETUP-03 — Cross-platform macOS and Linux timed Copy link pairing (both directions)

1. On the macOS ARM64 home, start a timer and click **Use this computer as a
   home**.

   Result: Screen `H2` opens with **Scan with Horizon on iPhone**, the QR code,
   **Copy link**, and the eight-character pairing code.

2. Select **View & approve** on the macOS home and click **Copy link**.

   Result: The clipboard holds a fresh `horizon://pair` pairing link for the
   **View & approve** role.

3. On the Linux x86_64 away device, click **Sync** and select **Connect to a
   home**.

> **CAUTION:** Check the full address. Continue only with the test home.

4. Paste the link into **Pairing code or pairing link**. Check **Pair with
   this home?** and click **Pair & Connect**.

   Result: The green **Connected to _home name_** message appears on the new
   home board. The confirmation does not show the code.

5. Stop the timer when the home board appears and record the elapsed time.

   Result: Linux pairs with the macOS home, mirrors its board, adopts **View &
   approve** automatically, and saves `<home>` token and cache files
   separately.

6. Repeat steps 1 through 5 with Linux x86_64 as the home (**Full access**) and
   macOS ARM64 as the away device, and record the elapsed time.

   Result: macOS pairs with the Linux home, mirrors its board, and connects
   again cleanly after relaunch with the same private `HORIZON_HOME`.

### 6.4 SETUP-04 — Headless `horizon home` CLI and user-service operation

1. On a Linux node with no GUI display, run `horizon home` in an isolated
   `HORIZON_HOME`.

   ```bash
   HORIZON_HOME="$HOME_DIR" target/debug/horizon home --port 19110
   ```

   Result: `horizon home` prints the tailnet address, an eight-character code,
   and a `horizon://pair` link (`SYNC-51`). On systemd Linux, it installs and
   starts a per-instance user service; if no user bus is present, `--no-service`
   runs cleanly in the background.

2. Run `horizon home code --view-and-approve`, pair an away device over
   Tailscale, run `horizon home devices`, revoke the device with
   `horizon home revoke <device>`, and stop the home with `horizon home stop`.

   Result: `horizon home code` prints the pairing code, the `horizon://pair`
   link, and a QR code as text blocks. Each subcommand succeeds, **revoke**
   disconnects the away device at once, and **stop** stops the daemon and
   removes the test user service cleanly.

### 6.5 SETUP-05 — All A4 control states, Revoke, and Stop being home

1. Exercise wrong code (`Sync · Error` + refused-code copy), revoked device
   (`Sync · Error` + removed-device copy), unreachable home (`Cannot reach
   <home>` + **Retry**), offline home (`<home> · Offline` with cached board
   retained), and Tailscale-off home banner (`SYNC-50`).

   Result: Every state renders the expected toolbar dot, label, popover pill,
   and banner.

2. From `H3` on the home, click **Revoke** on a live away device, then click
   **Stop being home** -> **Stop home**.

   Result: **Revoke** disconnects the chosen away device immediately.
   **Stop home** disconnects all online devices, returns `H3` to `H1`, and keeps
   paired records in `sync-home.sqlite` (`SYNC-46`).

### 6.6 SETUP-06 — Separate-hub upgrade continuity (`SYNC-53`)

1. Populate a private `HORIZON_HOME` with a legacy separate-hub `settings.sqlite`
   row (`hub_url` set, no `mode`, `homes`, or `guided_setup` keys) and a `0600`
   `sync-bearer-token` file against a running standalone `horizon-hub`.

2. Start `target/debug/horizon` with default settings (no
   `HORIZON_SYNC_GUIDED_SETUP` override).

   Result: Horizon loads `guided_setup == true`, keeps `mode == SyncMode::Off`
   with `is_advanced_hub_configured() == true`, connects to the separate hub
   automatically using `sync-bearer-token`, and opens **Advanced setup** when
   **Sync** is clicked, with zero user action.

### 6.7 SETUP-08 — Pair an away device from a shell with `horizon home join`

> **CAUTION:** DO NOT RUN THIS TASK ON A COMPUTER WHERE A HORIZON WINDOW OR A
> HOME USES THE SAME `HORIZON_HOME`. Use a private `HORIZON_HOME` on the away
> computer.

1. On the home computer, run `horizon home code` in the test `HORIZON_HOME`.

   Result: The command prints a pairing code and a `horizon://pair` link.

2. Open an SSH session to the away computer. Do not open a Horizon window on
   it. Run this command with the link from step 1. Put the link in single
   quotes.

   ```bash
   HORIZON_HOME="$AWAY_DIR" target/debug/horizon home join '<pairing link>' --name ssh-laptop
   ```

   Result: The command prints `Paired ssh-laptop with <home> (Full access).` in
   less than 30 seconds. The output does not show the code or the token. On the
   home, `horizon home devices` shows `ssh-laptop`.

3. Run the command from step 2 again.

   Result: The command stops with `this computer is already paired with
   <home>`. The home does not record a failed code attempt.

4. Run `horizon home join --home <host>:<port> --code ABCD-EFGH` on a second
   private away `HORIZON_HOME`.

   Result: The command stops with `This code does not work. Make a new code on
   the home.` It writes no `settings.sqlite` and no home token.

5. Run `horizon home join` with a new code in the `HORIZON_HOME` of a running
   `horizon home`, and in a `HORIZON_HOME` where a Horizon window is open.

   Result: The command stops before it uses the code. It tells you to stop the
   home or to close Horizon.

6. Start Horizon on the away computer of step 2.

   Result: Horizon connects to the home without a pairing step and shows the
   home board, as after **Pair & Connect** (`SYNC-47`). Do this step on Linux
   and on macOS.

7. Do steps 1 and 2 again with a third private away `HORIZON_HOME` and a link
   where an answer takes more than 300 ms. To make the link on one computer, run `cargo nextest run -p horizon-ui -- weak_link join_keeps_the_address`
   instead.

   Result: The command prints `Paired ssh-laptop with <address> (Full access).`
   It then prints `The name of the home is <name>.` in less than five seconds.
   The settings contain the name. When the home gives no name, the command
   succeeds and the address stays as the name.

### 6.8 SETUP-09 — Pair a device again that the home holds (`SYNC-68`)

> **CAUTION:** THIS TASK REVOKES A DEVICE AND READS A TOKEN FILE. Use only the
> test home and the private away `HORIZON_HOME` (`$AWAY_DIR`) of SETUP-08. Do
> not print the token.

1. Do steps 1 and 2 of SETUP-08. Do not open a Horizon window on the away
   computer. Make a copy of the away `HORIZON_HOME`:

   ```bash
   cp -a "$AWAY_DIR" "$AWAY_DIR.first"
   ```

   Result: On the home, `horizon home devices` shows one row for `ssh-laptop`
   with **Full access**. `$AWAY_DIR.first` holds the token of the first
   pairing.

2. On the home, run `horizon home code --view-and-approve`. On the away
   computer, run the join command with the new link and `--replace`:

   ```bash
   HORIZON_HOME="$AWAY_DIR" target/debug/horizon home join '<pairing link>' --name ssh-laptop --replace
   ```

   Result: The command prints `Paired ssh-laptop with <home> (View & approve).`
   On the home, `horizon home devices` shows one row for `ssh-laptop`, with
   **View & approve**. There is no second row for the device.

3. On the away computer, send one upgrade request to the home with the token
   of a `HORIZON_HOME`. Do this for `$AWAY_DIR.first` and for `$AWAY_DIR`:

   ```bash
   printf 'header = "Authorization: Bearer %s"\n' "$(cat "$AWAY_DIR.first"/sync-home-token-*)" |
     curl -K - -s -o /dev/null -w '%{http_code}\n' --max-time 5 \
       -H 'Connection: Upgrade' -H 'Upgrade: websocket' \
       -H 'Sec-WebSocket-Version: 13' -H 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==' \
       "http://<host>:<port>/sync"
   ```

   Result: The token of `$AWAY_DIR.first` gives `401`: the first token does
   not work. The token of `$AWAY_DIR` gives `101`.

4. On the home, run `horizon home revoke ssh-laptop`. Do step 3 again for
   `$AWAY_DIR`.

   Result: `horizon home devices` shows no row for `ssh-laptop`, and the token
   gives `401`.

5. On the home, run `horizon home code`. On the away computer, run the join
   command of step 2 with the new link.

   Result: The command prints `Paired ssh-laptop with <home> (Full access).`
   `horizon home devices` shows one row for `ssh-laptop`, with **Full
   access**. The token of `$AWAY_DIR` gives `101`, and the token of
   `$AWAY_DIR.first` gives `401`.

6. On the away computer, run the join command with `--replace`, the address of
   the home and a code that the home did not make:

   ```bash
   HORIZON_HOME="$AWAY_DIR" target/debug/horizon home join --home <host>:<port> --code ABCD-EFGH --name ssh-laptop --replace
   ```

   Result: The command stops with `This code does not work. Make a new code on
   the home.` The row of step 5 does not change, and the token of `$AWAY_DIR`
   gives `101`.

7. Start Horizon on the away computer with `$AWAY_DIR`.

   Result: Horizon connects to the home without a pairing step and shows the
   home board. Do this step on Linux and on macOS.

### 6.9 SETUP-07 — Automated workspace verification

1. Run the sync unit, integration, and UI suites across all sync crates:

   ```bash
   cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- sync
   ```

   Result: Every sync test passes, including default `guided_setup == true`
   routing, separate-hub SQLite/YAML upgrade continuity, `H1`/`H2`/`H3`,
   `A1`/`A2`/`A3`/`A4`, `horizon home` CLI/service tests, the
   `horizon home join` tests, the second-pairing tests of `SYNC-68`
   (`sync_pairing_code_*`), and `SYNC-01..42`.

### 6.10 SETUP-10 — Tailscale state recovery on a desktop home (`SYNC-85`)

1. Start the candidate on an isolated desktop in a private home for each
   non-ready Tailscale state: `Missing`, `Stopped`, `SignedOut`, and
   `LoopbackOnly`.
2. Click **Use this computer as a home** in each state.

   Result: Horizon shows the Tailscale guidance for that state and hides the
   invitation card (QR code, pairing code, and **Copy link**) until a usable
   tailnet address exists.

3. Restore Tailscale to `Ready` while the candidate stays open, with no Horizon
   restart.

   Result: Horizon detects the tailnet address in the background, rebinds the
   home listeners automatically, and shows the invitation card with **Scan with
   Horizon on iPhone** above the QR code.

4. Examine listener scope with `ss -ltnp` on Linux or `lsof -iTCP -sTCP:LISTEN`
   on macOS.

   Result: The hub listens only on `127.0.0.1` and the tailnet address, never
   on `0.0.0.0` or `::`.

### 6.11 SETUP-11 — Physical iPhone QR scan (in-app scanner and iPhone Camera app)

1. On the desktop home, click **Use this computer as a home**.

   Result: The invitation card shows **Scan with Horizon on iPhone** above a
   dark-on-light QR code with its quiet zone intact.

2. Open Horizon on the physical iPhone on the same tailnet.
3. Scan the QR code with the in-app Horizon scanner.

   Result: Horizon on the iPhone fills the home address and the pairing code
   automatically.

4. Tap **Connect** on the iPhone.

   Result: Horizon on the iPhone opens Inbox. The desktop home lists the iPhone
   as `Online` under **Devices** and removes the used QR code.

5. On the desktop home, click **Add a device**.

   Result: A fresh single-use QR code appears under **Scan with Horizon on
   iPhone**.

6. Open the iPhone Camera app and point it at the QR code.

   Result: The iPhone Camera app detects the `horizon://pair` link and shows a
   banner to open Horizon.

7. Tap the banner on the iPhone.

   Result: Horizon opens with the home address and the fresh pairing code
   filled in, ready for **Connect**.

### 6.12 SETUP-12 — Away device revokes its own pairing (`SYNC-95`)

> **CAUTION:** THIS TASK REVOKES TEST DEVICES. Run it only against temporary
> test stores and private test homes.

1. Run the protocol and hub tests for away-device self-revoke:

   ```bash
   cargo nextest run -p horizon-sync-protocol -p horizon-hub -- device_self_revoke
   ```

   Result: All tests pass. The tests show that:

   - `Welcome.capabilities` contains `device-self-revoke-v1`.
   - A **Full access** away device and a **View & approve** away device each
     revoke their own pairing, receive `DeviceSelfRevokeResult { revoked: true }`,
     lose every open session, and get HTTP `401` with their old token.
   - A sibling away device stays connected and active.
   - A node publisher session, a publisher device on a subscriber session, and
     the internal home publisher device receive a fatal `ProtocolError` and
     stay active.
   - A self-revoked away device pairs again with a new pairing code (`SYNC-68`).
   - A repeated request or a request after a home revoke causes no error.

2. Check that an older peer skips unknown field `70` and rejects the empty
   envelope with `WireCodecError::EmptyEnvelope` (covered by
   `device_self_revoke_messages_roundtrip_and_capability_validates`).

   Result: The test passes.

### 6.13 SETUP-13 — Remove another away device from an away device (`SYNC-235`)

> **CAUTION:** THIS TASK REMOVES TEST DEVICES. Run it only against a temporary
> home with synthetic device names.

1. Run the automated checks:

   ```bash
   cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- paired_devices a3_removes a3_shows_no_other
   ```

   Result: All tests pass.

2. Pair three away devices with a test home: **A** and **B** with
   **Full access**, and **C** with **View & approve**. Close Horizon on **B**.

   Result: The home shows three devices. **B** is not online.

3. On **A**, click the Sync chip.

   Result: The row **Other devices** shows the number `2`. The list is closed.

4. Click **Other devices**.

   Result: The list shows **B** with the time when it was last seen, and **C** as
   **Online**. It does not show **A** or the home.

5. Click **Remove** in the row of **B**. Then click **Cancel**.

   Result: A confirmation shows the names of **B** and of the home. After
   **Cancel**, **B** stays in the list.

6. Click **Remove** in the row of **B**. Then click **Remove device**.

   Result: **B** goes out of the list, and the number is `1`. **A** and **C** stay
   connected. `horizon home devices` on the home does not show **B**.

7. Open Horizon on **B**.

   Result: **B** shows that the home removed the device. It pairs again only with
   a new code.

8. Click the Sync chip on **C**.

   Result: The row **Other devices** does not show.

## 7. Pass criteria

- Tasks `6.1` through `6.13` pass with zero errors and zero regressions across
  `SYNC-01` through `SYNC-53`, `SYNC-68`, `SYNC-85`, `SYNC-95`, and
  `SYNC-235`.
- Blocking and strict Clippy tiers and `./scripts/check-maintainability.sh`
  pass on the candidate commit.

## 8. Cleanup

1. Stop all temporary `horizon home` daemons, user services, Horizon windows,
   and `Xvfb`/`openbox` processes, and remove every temporary `HORIZON_HOME`
   directory on every test machine.

   Result: No test process, temporary service unit, or temporary sync database
   remains on any host.

## 9. Record of results

Put the candidate binary SHA-256 hash, automated test summary, cross-machine
verification summary (without private host names, tailnet names, IP addresses,
or local paths), and isolated synthetic desktop PR GIF at the top of the pull
request body.
