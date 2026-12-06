---
procedure: sync-mirror-input-modes
feature: Device Sync keyboard and paste modes in mirror terminals
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync mirror input modes test procedure

## 1. Purpose

This procedure proves that an away device encodes keys and pastes for a home
terminal with the modes that the home program set (`SYNC-73`). An example is
Ctrl+Enter in an agent that uses the Kitty keyboard protocol.

## 2. Applicability

- Candidate: a Horizon build that has `SYNC-73` on the home and the away
  device. `horizon home run` has the hub in the same process. If you use a
  separate `horizon-hub`, it must also have `SYNC-73`, because an older hub
  drops `ScreenSnapshot.input_modes`.
- Platforms: Linux and macOS.
- This procedure does not test: mouse reporting modes. The mirror keeps mouse
  reporting off.

## 3. Safety

The test home and the away device use private `HORIZON_HOME` folders and a
loopback port. They do not touch the Horizon home of the person. Do the
tasks on an isolated desktop, for example
[the isolated desktop fixture](../../../scripts/device-smoke/README.md) or a
rented Linux machine with Xvfb.

## 4. Equipment and preconditions

- A candidate `horizon` binary at `$CANDIDATE`.
- An X11 display for the away window and `xdotool`.
- No other process on port `18797`.

## 5. Setup

1. Make two private folders, start a headless home and pair the away folder:

   ```sh
   export T="$(mktemp -d)"
   mkdir -p -m 700 "$T/home" "$T/away"
   HORIZON_HOME="$T/home" SHELL=/bin/bash "$CANDIDATE" home run --port 18797 > "$T/home.log" 2>&1 &
   HORIZON_HOME="$T/home" "$CANDIDATE" home code
   HORIZON_HOME="$T/away" "$CANDIDATE" home join --home 127.0.0.1:18797 --code <code> --name away-test
   ```

   Result: The join command prints `Paired away-test with <home> (Full access).`

2. Start the away window on the isolated display:

   ```sh
   HORIZON_HOME="$T/away" "$CANDIDATE" > "$T/away.log" 2>&1 &
   ```

   Result: The away window shows the home board with a shell panel.

## 6. Tasks

### 6.1 KEYS-01 — Kitty keyboard protocol and bracketed paste

In Kitty keyboard mode, Ctrl+D and Ctrl+C are also sent as `CSI u`
sequences. Thus the commands below read a fixed number of bytes in raw mode
and do not wait for Ctrl+D.

1. In the home panel, type this command from the away window and push Enter:

   ```sh
   printf '\033[>1u\033[?2004h'; stty raw -echo; head -c 14 | od -c; stty sane; printf '\033[<u\033[?2004l'
   ```

   Result: The command waits for input.

2. Push Ctrl+Enter, then Shift+Enter.

   Result: `od` shows `033 [ 1 3 ; 5 u 033 [ 1 3 ; 2 u`. It does not show
   `\r` for these keys. The shell prompt comes back, because the command
   turned the mode off at the end.

3. Type this command and push Enter:

   ```sh
   stty raw -echo; head -c 1 | od -c; stty sane
   ```

   Then push Ctrl+Enter.

   Result: `od` shows `\r`. The mirror turned the mode off when the home
   program did.

4. Start an agent that uses the Kitty keyboard protocol, for example Claude
   Code or Codex, in a home panel. Use the key that the agent gives for a new
   line in the prompt, for example Shift+Enter or Ctrl+Enter.

   Result: The agent does the same as in a home window.

## 7. Pass criteria

- KEYS-01 gives the results above.
- `cargo nextest run -p horizon-sync-protocol -p horizon-core -- input_modes keyboard_modes`
  passes.

## 8. Cleanup

1. Stop the away window with its close button.

   Result: The away process exits.

2. Stop the home and delete the private folders:

   ```sh
   HORIZON_HOME="$T/home" "$CANDIDATE" home stop
   rm -rf "$T"
   ```

   Result: No process uses port `18797`.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
