---
procedure: sync-relay
feature: Authenticated WebSocket sync relay, terminal and attention mirror, and browser session bridge
platforms: [linux, macos]
cost: none
destructive: yes
secrets: [HORIZON_RELAY_TOKEN, HORIZON_SYNC_TOKEN]
owner: peters
---

# Sync relay test procedure

## 1. Purpose

This procedure proves that a sync relay, a sync host, and a sync client
authenticate with a shared relay token. It also proves that the sync client
mirrors workspaces, ANSI terminal scrollback, attention states, and browser
frames, sends input when online, and stays read-only when offline.

## 2. Applicability

- Candidate: a source build of `horizon` and `horizon-relay`.
- Platforms: Linux and macOS for loopback tests; Linux isolated desktop for
  visual checks.
- This procedure does not test: external TLS reverse proxies or mobile clients.

## 3. Safety

> **CAUTION:** USE ONLY A DISPOSABLE SYNTHETIC RELAY TOKEN IN THIS RUN. Never
> put a real relay token in logs, screenshots, or a pull request.

> **CAUTION:** DELETE ONLY THE TASK-OWNED STATE PATHS FROM THIS RUN. If you
> delete the operator home directory, you destroy live sessions and settings.

## 4. Equipment and preconditions

- A frozen candidate directory `$SMOKE_BIN` that holds `horizon`,
  `horizon-relay`, and `SHA256SUMS`.
- An isolated desktop display (`Xvfb` and `openbox` on Linux) with three
  task-owned paths: `/tmp/hz-sync-relay`, `/tmp/hz-sync-host`, and
  `/tmp/hz-sync-client`.
- Python 3 and `xdotool` on Linux for window checks.

## 5. Setup

1. Create `/tmp/hz-sync-relay`, `/tmp/hz-sync-host`, and `/tmp/hz-sync-client`
   with mode `0700`.

   Result: The three task-owned directories exist with mode `0700`.

2. Write a disposable 32-byte ASCII relay token to
   `/tmp/hz-sync-relay/relay.token` with mode `0600`.

   Result: `/tmp/hz-sync-relay/relay.token` exists with mode `0600`.

3. Start the sync relay on loopback:

   ```sh
   "$SMOKE_BIN/horizon-relay" \
     --listen 127.0.0.1:17878 \
     --db /tmp/hz-sync-relay/relay.sqlite \
     --token-file /tmp/hz-sync-relay/relay.token
   ```

   Result: The sync relay logs `horizon-relay listening` on `127.0.0.1:17878`.

## 6. Tasks

### 6.1 `SYNC-AUTH` — Unauthenticated and non-loopback refusal

1. Run the sync relay on `0.0.0.0:17879` without an existing token file:

   ```sh
   "$SMOKE_BIN/horizon-relay" \
     --listen 0.0.0.0:17879 \
     --db /tmp/hz-sync-relay/bad.sqlite \
     --token-file /tmp/hz-sync-relay/missing.token
   ```

   Result: The sync relay exits with code `2` and refuses the non-loopback
   address.

2. Send a WebSocket request to `ws://127.0.0.1:17878/ws` without an
   `Authorization` header.

   Result: The HTTP handshake fails with status `401`.

3. Send a WebSocket request to `ws://127.0.0.1:17878/ws` with a wrong bearer
   token.

   Result: The HTTP handshake fails with status `401`.

### 6.2 `SYNC-MIRROR` — Live terminal scrollback and attention state mirror

> **CAUTION:** PASS THE SYNTHETIC RELAY TOKEN ONLY THROUGH TASK-OWNED PRIVATE
> FILES. Do not print the relay token to shared logs.

1. Write `/tmp/hz-sync-host/.horizon/sync.json` with `"role": "host"`,
   `"url": "ws://127.0.0.1:17878/ws"`, and `"token_file"` set to
   `/tmp/hz-sync-relay/relay.token`.

   Result: The sync host file exists in `/tmp/hz-sync-host/.horizon/`.

2. Start the sync host candidate on the isolated desktop with
   `HOME=/tmp/hz-sync-host` and an agent panel that prints ANSI text and `[y/n]`.

   Result: The sync status pill shows `Sync Host ● ... (Online)`, and the
   sidebar shows **Needs you**.

3. Write `/tmp/hz-sync-client/.horizon/sync.json` with `"role": "client"`,
   `"url": "ws://127.0.0.1:17878/ws"`, and `"token_file"` set to
   `/tmp/hz-sync-relay/relay.token`.

   Result: The sync client file exists in `/tmp/hz-sync-client/.horizon/`.

4. Start the sync client candidate on the isolated desktop with
   `HOME=/tmp/hz-sync-client`.

   Result: The sync status pill shows `Sync Mirror ● ... (Online)`, the board
   mirrors the ANSI lines, and the sidebar shows **Needs you**.

### 6.3 `SYNC-INPUT-OFFLINE` — Client input and offline read-only mode

1. Click the mirrored panel in the sync client window.

   Result: The mirrored panel has keyboard focus.

2. Type `y` and press Return in the sync client window.

   Result: The sync host PTY receives `y`, and both windows show the new
   terminal output and **Done** badge.

3. Stop the sync host process.

   Result: The sync status pill on the sync client changes to
   `Offline — Read-Only`, scrollback stays visible, and new input is ignored.

4. Stop the sync relay, then start a new sync client candidate with
   `HOME=/tmp/hz-sync-client`.

   Result: The sync client loads the cached workspace and scrollback from
   `sync-client-cache.json` without UI-thread stalls.

### 6.4 `SYNC-SUITE` — Automated loopback and browser bridge checks

1. Run the automated sync relay and loopback tests:

   ```sh
   cargo nextest run -p horizon-sync-protocol -p horizon-relay
   cargo nextest run -p horizon-core --test sync_relay_loopback
   ```

   Result: Every unit test and loopback test passes.

## 7. Pass criteria

- The sync relay refuses unauthenticated HTTP upgrades with status `401` and
  drops WebSocket messages above `8 MiB`.
- The sync client mirrors workspaces, ANSI terminal lines, and attention badges
  (**Working**, **Needs you**, **Done**) from the sync host.
- Online input and safe `http://` or `https://` browser actions reach the sync
  host, while `javascript:` URLs fail validation.
- When the sync host stops, the sync client enters read-only mode and keeps
  cached scrollback readable.
- Every candidate child PID matches the hash in `SHA256SUMS`.

## 8. Cleanup

> **CAUTION:** STOP ONLY THE CANDIDATE AND RELAY PIDS FROM THIS RUN, AND DELETE
> ONLY `/tmp/hz-sync-*` AND `$SMOKE_BIN`.

1. Stop the sync client, sync host, sync relay, and isolated desktop processes
   from this run.

   Result: None of the PIDs from this run remain in `ps`.

2. Remove `/tmp/hz-sync-relay`, `/tmp/hz-sync-host`, `/tmp/hz-sync-client`, and
   `$SMOKE_BIN`.

   Result: All temporary directories from this run are gone.

## 9. Record of results

If you must keep the run, write a report in `docs/testing/reports/` from
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
