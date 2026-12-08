---
procedure: settings-panel
feature: Settings panel layout
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Settings panel test procedure

## 1. Purpose

This procedure checks that the Settings panel opens in its wide form with a
side menu and switches to its narrow form in a small window. It also checks
search filtering, section navigation, the footer bar, both themes, and that
wide YAML content scrolls inside the panel without covering the canvas.

## 2. Applicability

- Candidate: any build of Horizon with the wide Settings panel.
- Platforms: Linux and macOS. Step 6.5 also needs X11 to send key and pointer
  events from a terminal.
- This procedure does not test the settings store or config export. Use
  [the settings store procedure](settings-store.md) for those.

## 3. Safety

None of the steps deletes data, rents compute, or changes access.

## 4. Equipment and preconditions

- A Horizon build that starts with `--ephemeral`.
- A synthetic configuration file. Do not use the configuration of a real person:
  a report and a recording of this procedure can become public. Give the file
  `version: 11`, a window of 1600 x 1000 pixels, and at least one line of 100
  characters or more, for example
  `default_workspace: 'a-very-long-workspace-name-a-very-long-workspace-name-...'`
  under `remote_hosts`. Use words that name no real host, person, or path.
- A free X display number. This procedure uses `:93`. Step 6.5 needs `Xvfb`,
  `openbox`, and `xdotool`.

## 5. Setup

1. Start a private desktop and a private home for the run.

   Result: A display at 2560 x 1300 pixels (or 1600 x 1000 pixels) and a home
   that holds only the synthetic configuration file, with an empty `sessions`
   folder.

2. Start the candidate with `--ephemeral` and the private home.

   Result: The Horizon window opens at the full size of the display.

## 6. Tasks

### 6.1 S1 - The panel opens in wide form beside the canvas

1. Press the Settings shortcut. The default is `Ctrl+Shift+Comma`.

   Result: The Settings panel opens on the right side. The canvas stays visible
   on the left with its dot grid and glow. The panel width is 60 percent of the
   viewport width, clamped between 444 and 1680 points.

2. Check the side menu and content header.

   Result: When the panel content width is 760 points or more, a 248 point side
   menu appears on the left of the panel with the title `Settings`, the Toggle
   Settings shortcut label, the `Search settings` field, and four groups: `APP`
   (`General`, `Workspaces`, `Shortcuts`), `PANELS` (`Agents`, `Presets`,
   `Secrets`), `REMOTE` (`Browsers`, `Devices`), and `MORE` (`Advanced`). The
   content header shows `General`, its lead line, and a 32 x 32 close button
   with an `X` at the top right.

### 6.2 S2 - Search filters the navigation items

1. Type `tmux` in `Search settings`.

   Result: Group labels hide and only `Agents` stays visible.

2. Replace the search text with `no-such-setting`.

   Result: The menu shows `No setting matches that search.`. Clear the search
   field to restore all groups and items.

### 6.3 S3 - Sections and controls update live

1. Open `General`, `Workspaces`, `Agents`, `Shortcuts`, `Presets`, `Secrets`,
   `Browsers`, `Devices`, and `Advanced` in turn.

   Result: `General` shows `APPEARANCE`, `NOTIFICATIONS`, and `WINDOW` cards in
   a responsive grid. `Workspaces` shows `LAYOUT` and `MINIMAP`. `Agents` shows
   `LOCAL AGENTS` and `REMOTE MACHINES`. `Shortcuts` shows `GLOBAL`, `VIEW`,
   and `BUILT IN` (with a `Not editable` tag). `Presets` shows one full-width
   `PANEL PRESETS` card (max 1100 points) with `New preset` in its heading.
   `Secrets` shows `NAMED SECRETS` and `ADD A SECRET`. `Browsers` shows
   `PROVIDERS`, one card per configured provider, `CREDENTIAL STORES`,
   `PORTABLE PROFILE`, and `BROWSER NETWORK ROUTES` (plus `REMOTE ALLOCATIONS`
   when unresolved allocations exist). `Devices` shows one `PAIRED DEVICES`
   card (max 760 points) with `Refresh` in its heading on Linux, or a Linux
   availability note on other platforms. `Advanced` shows `CONFIG FILE` with a
   `Valid` tag and `RESET` with `Reset defaults`.

2. In `Shortcuts`, edit one binding chip to a valid binding and then to a
   duplicate binding, and check the `BUILT IN` card in both `Dark` and `Light`
   themes.

   Result: Each editable binding sits on a compact row with a monospace key
   chip on the right edge. A duplicate or invalid binding shows a red error
   message. `BUILT IN` shows `Copy Selection`, `Paste`, and `Reconnect SSH
   Panel` with its availability note.

3. In `Presets`, click `New preset`, rename the new row, change its `Kind`, and
   click `Delete`.

   Result: Each preset appears as one row inside `PANEL PRESETS` with name,
   alias, `Kind`, `Resume`, any kind-specific fields (such as `VNC address`),
   and a red `Delete` button. In the narrow form (800 x 600 pixels), fields
   wrap under the preset name without horizontal overflow.

4. In `Secrets`, type a synthetic name (for example `EXAMPLE_AGENT_TOKEN`) and
   a synthetic value in `ADD A SECRET`, click `Store`, then test `Replace
   value` and `Delete` with `Confirm delete` / `Cancel` in `NAMED SECRETS`.

   Result: The stored row shows its monospace name and masked state (or a
   yellow `No value on this computer` tag when no value exists), never displays
   the typed value, and keeps both cards readable in wide and narrow forms and
   in both themes.

5. In `Browsers`, check `PROVIDERS`, a provider card (with authentication tags
   and shared usage), `CREDENTIAL STORES`, `PORTABLE PROFILE`, and `BROWSER
   NETWORK ROUTES` in both wide (1600 x 900 pixels) and narrow (800 x 600
   pixels) forms, and in both `Dark` and `Light` themes. Click `Add route` in
   the `BROWSER NETWORK ROUTES` heading, edit the row, and click `Delete`.

   Result: Cards lay out in a responsive grid without horizontal overflow.
   `Add route` adds a route row, edits update the live config, and `Delete`
   removes the row.

6. In `Devices`, check `PAIRED DEVICES` in wide and narrow forms and in both
   themes. On Linux with a paired Apple TV, click `Forget pairing` and verify
   the confirmation step (`Forget pairing` and `Cancel`). When no TV is paired,
   verify the empty state.

   Result: `PAIRED DEVICES` stays within 760 points, shows `Apple TV · Paired`
   and availability tags for each TV, requires confirmation before forgetting a
   pairing, and disables `Forget pairing` with a note while a session is active.

7. In `General`, click `Light` in the `Theme` segmented control, then switch
   back to `Dark`.

   Result: Panel surfaces, cards, switches, segmented controls, and inputs all
   switch in one frame with no mixed dark and light widgets.

8. Change a switch in `Workspaces` or `Agents`, then click `Revert` in the
   footer bar.

   Result: While unsaved, the footer bar shows a yellow dot with `Unsaved
   changes, previewing live`, `Revert` appears to the left of `Save`, and
   `Save` does not move. After `Revert`, the change resets and the bar shows a
   green dot with `Saved`.

9. Change a setting again and click `Save`.

   Result: The footer bar shows `Saving` and then a green dot with `Saved`.

### 6.4 S4 - Long lines in Advanced scroll inside the panel

1. Select `Advanced`. Point at the YAML text and keep `Shift` down while you
   turn the wheel down three or more times.

   Result: The text scrolls horizontally and shows the end of the long lines.
   The panel width does not change and the canvas stays visible.

2. Turn the wheel up without `Shift`.

   Result: The text scrolls vertically. The panel width does not change.

### 6.5 S5 - Narrow form and close behavior

1. Resize the window to 800 x 600 pixels.

   Result: The panel content width drops below 760 points. The side menu
   switches to a compact top header with the title row, search field, and a
   single horizontal scrolling row of section chips. Cards take the full width.
   Wheel scrolling over the Settings pane scrolls Settings rather than any
   panel behind it.

2. Change a field, click the `X` close button at the top right, and reopen
   Settings.

   Result: The `X` button closes Settings and discards the unsaved draft.

3. Change a field, press `Escape`, and reopen Settings.

   Result: `Escape` closes Settings and discards the unsaved draft. When a
   popup, Command Palette, inline rename field, text input, or focused terminal
   or browser panel owns keyboard focus, `Escape` goes to that target first and
   keeps Settings open with its unsaved draft intact.

### 6.6 S6 - Visible terminal text stays readable through live theme switches

1. Open a board in the dark theme with a shell panel and an agent panel in
   Terminal view so that at least one terminal panel stays visible beside the
   Settings drawer, and one panel stays behind it.

2. Open Settings, select `Light` under `Theme`, click `Save`, and close
   Settings.

   Result: Every visible terminal line, shell prompt, agent output, panel head,
   sidebar row, toolbar control, and minimap label stays readable with no wrong
   or missing glyphs.

3. Open Settings, select `Dark` under `Theme`, click `Save`, and close
   Settings. Then switch between `Light` and `Dark` three times in a row.

   Result: Every visible terminal panel and every surrounding control stays
   readable after each switch, with no garbled glyphs.

## 7. Cleanup

1. Close the Horizon window through its normal close path.

   Result: The process exits.

2. Stop the private desktop and remove the private home.

   Result: No fixture process and no fixture file remain.

## 8. Pass criteria

- The panel takes 60 percent of the viewport width between 444 and 1680 points
  and keeps one width across every section, including long lines in `Advanced`.
- Wide form (>= 760 points) shows the 248 point side menu; narrow form (< 760
  points) shows the horizontal scrolling chip bar.
- Search filters items by label and keywords and shows the empty message when
  nothing matches.
- Theme changes update panel surfaces and controls in one frame, and keep text
  in visible terminal panels readable after each live switch.
- `Save` keeps a fixed position when `Revert` appears, and both `Escape` and
  the header `X` button close Settings and discard unsaved edits.
