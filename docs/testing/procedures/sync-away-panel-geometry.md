---
procedure: sync-away-panel-geometry
feature: Device Sync drag and resize of home panels on an away device
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync away panel geometry test procedure

## 1. Purpose

This procedure proves that a person on an away device can drag and resize a
home panel, that the home keeps the new layout, and that a headless home gives
a shell terminal the rows and columns of the new panel size (`SYNC-74`,
`SYNC-75`). With `features.conversation_pty_width` set to `fixed` and
`features.conversation_view` on, an agent panel that entered Conversation view
keeps at least 120 columns by 30 rows instead; see
[conversation-pty-width](conversation-pty-width.md).

## 2. Applicability

- Candidate: a Horizon build that has `SYNC-74` and `SYNC-75`.
- Platforms: Linux. Do GEOM-03 on macOS as the away device when the change
  touches screen scaling.
- This procedure does not test: **Fit to this device** (see
  [the sync contract procedure](sync-contract.md)), or arranged workspace slot
  order (`SYNC-66`).

## 3. Safety

The test home and the away device use private `HORIZON_HOME` folders and a
loopback port. They do not touch the Horizon home of the person. Do the
tasks on an isolated desktop, for example
[the isolated desktop fixture](../../../scripts/device-smoke/README.md) or a
rented Linux machine with Xvfb.

## 4. Equipment and preconditions

- A candidate `horizon` binary at `$CANDIDATE`.
- An X11 display for the away window, `xdotool` and a screenshot tool.
- No other process on port `18797`.

## 5. Setup

1. Make two private folders and start a headless home with one shell panel:

   ```sh
   export T="$(mktemp -d)"
   mkdir -p -m 700 "$T/home" "$T/away"
   HORIZON_HOME="$T/home" SHELL=/bin/bash "$CANDIDATE" home run --port 18797 > "$T/home.log" 2>&1 &
   ```

   Result: `curl -fsS http://127.0.0.1:18797/sync/probe` gives JSON.

2. Make a pairing code and pair the away folder:

   ```sh
   HORIZON_HOME="$T/home" "$CANDIDATE" home code
   HORIZON_HOME="$T/away" "$CANDIDATE" home join --home 127.0.0.1:18797 --code <code> --name away-test
   ```

   Result: The join command prints `Paired away-test with <home> (Full access).`

3. Start the away window on the isolated display:

   ```sh
   HORIZON_HOME="$T/away" "$CANDIDATE" > "$T/away.log" 2>&1 &
   ```

   Result: The away window shows the home board with a shell panel.

4. In the home panel, run `watch -n1 'stty size'` from the away window.

   Result: The panel shows the rows and columns of the home terminal.

## 6. Tasks

### 6.1 GEOM-01 — Drag a home panel

1. Drag the title bar of the mirror panel 300 pixels to the right and hold the
   pointer for 3 seconds before you release it.

   Result: The panel follows the pointer. It does not jump back while you hold
   it, also when the terminal output changes.

2. Release the pointer.

   Result: The panel stays at the drop position. It does not jump back and
   forward.

3. Stop the away window and start it again.

   Result: The panel shows at the drop position, because the home keeps it.

### 6.2 GEOM-02 — Resize a home panel

1. Drag the resize corner of the mirror panel to make the panel about half as
   wide, and release it.

   Result: The panel keeps the new size. Within 2 seconds, `stty size` in the
   panel shows fewer columns, and the text fills the panel at the normal font
   size.

2. Make the panel wider than at the start, and release it.

   Result: `stty size` shows more columns than at the start. The panel shows
   no large empty area and no small text.

3. Stop the away window and start it again.

   Result: The panel has the size of step 2.

### 6.3 GEOM-03 — Same grid on different screen resolutions

1. Pair a second away device that has another screen resolution or scale, for
   example a 5K screen and a 1080p screen.

   Result: Both away devices show the home board.

2. Resize the mirror panel on the first away device and release it.

   Result: The second away device shows the same panel size, and `stty size`
   shows the same rows and columns on both devices.

## 7. Pass criteria

- GEOM-01, GEOM-02 and GEOM-03 give the results above.
- `cargo nextest run -p horizon-ui -- geometry grid_fit` passes.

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
