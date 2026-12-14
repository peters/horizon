---
procedure: toolbar-menu
feature: The toolbar Menu
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Toolbar Menu test procedure

## 1. Purpose

This procedure makes sure that the toolbar shows **Menu** at the right without
cloud controls, and that **Menu** stays in a narrow window.
It also makes sure that each Menu row shows a title and a one-line description
and does its action.
In addition, it tests the toolbar frame-rate reading during idle frames, short
bursts and continuous frames in both themes.

## 2. Applicability

- Candidate: a build with the toolbar **Menu** button.
- Platforms: Linux. The toolbar is the same on macOS.
- This procedure does not test these functions:
  - The Welcome start page on an empty board. The fixture starts with a
    workspace, and [welcome-page](welcome-page.md) tests the empty board.
  - The words that a screen reader speaks. The unit tests of the menu rows
    check that a row gives its title, description and shortcut.

## 3. Safety

> **CAUTION:** USE ONLY SYNTHETIC CONTENT AND GENERIC WORKSPACE NAMES.
> Screenshots and recordings show the toolbar, the sidebar and the panels.

## 4. Equipment and preconditions

- A frozen candidate and its SHA-256.
- The [local device smoke fixture](../../../scripts/device-smoke/README.md),
  `scripts/device-smoke/serve.py`, with `--native-view`, and a Horizon host
  with a VNC viewer for the fixture.
- `xdotool` and `import` (ImageMagick) for the fixture display.

## 5. Setup

1. Start the fixture with the candidate. Open a VNC viewer for its
   `vnc_address`.

   Result: The VNC viewer shows the fixture desktop. The Horizon window shows
   the toolbar with **Horizon**, the frame-rate reading (a dot, a number and
   `fps`) at the left, the search field and **Menu**.

2. Set the Horizon window to 1600 × 1000 pixels or the size of the fixture
   desktop.

   Result: The toolbar also shows the tagline after **Horizon**. The frame-rate
   reading stands after the tagline, without a button frame.

## 6. Tasks

Give each result to the report with the task ID.

### 6.1 NEW — New workspace in the sidebar

1. Click **New** in the sidebar header.

   Result: No menu opens. One more empty workspace shows under **This PC**.
   The toolbar has no button for an empty workspace or a cloud workspace.

### 6.2 MENU — The toolbar Menu

1. Click **Menu**.

   Result: A menu opens under the button. It shows these captions and rows, each
   row with a one-line description:
   - **GO TO**: **Quick Nav**, **Sessions**, **Recent agent sessions** and
     **Remote Hosts**.
   - **HORIZON**: **Settings**.

   The rows of Quick Nav, Sessions, Remote Hosts and Settings show their
   keyboard shortcut at the right. No Cloud section appears.

2. Click **Quick Nav**.

   Result: The menu closes and Quick Nav opens. Press Escape.

3. Open **Menu** and click **Sessions**.

   Result: The Sessions window opens. Close it.

4. Open **Menu** and click **Remote Hosts**.

   Result: The Remote Hosts chooser opens. Press Escape.

5. Open **Menu** and click **Settings**.

   Result: The Settings panel opens with sections for General, Workspaces,
   Shortcuts, Agents, Presets, Secrets, Browsers, Devices, and Advanced (no
   Browser VM or Tailnets sections). Close it.

### 6.3 NARROW — A narrow window

1. Set the Horizon window to its minimum width of 800 pixels.

   ```sh
   DISPLAY=<display> xdotool search --pid <child-pid> --name '^Horizon$' windowsize %1 800 900
   ```

   Result: The tagline stays after **Horizon**. The frame-rate reading and
   **Menu** stay.
   The search field gets narrower and cuts its placeholder text. No control
   overlaps the search field.

2. Open **Menu**.

   Result: The menu opens in the window and shows all its rows. Press Escape.

3. Set the window back to its first size.

   Result: The toolbar shows the tagline again.

### 6.4 KEYS — Keyboard focus

1. Click an empty part of the toolbar.

   Result: No control has the focus.

2. Press Tab.

   Result: A focus ring shows around **Menu**.

3. Press Enter.

   Result: The Menu opens. Press Escape. Only the menu closes.

4. Focus an agent panel that records input in a synthetic fixture. Open
   **Menu** with the pointer. Hold Escape for a second and release it.

   Result: The menu closes. The program receives no press, repeat or release.
   Press Escape again with the menu closed. The program receives one tap.
   Repeat with **Conversation** and **Terminal** and in both themes.

### 6.5 FPS: Top bar frame-rate reading

1. Leave the candidate window idle with no input for 2 seconds.

   Result: The frame-rate dot is dim gray. The number shows actual paints per
   second (for example `0` or `1`).

2. Move the pointer over the frame-rate reading.

   Result: The tooltip shows `Idle (<N> paints/s). Render pace is shown during
   continuous rendering (panning, animation, or streaming output).`

3. Click an empty part of the board one time and wait 1 second.

   Result: This short reactive burst keeps the dot dim gray. The number shows
   actual paints per second, not a red render pace. The tooltip keeps the idle
   wording.

4. Drag the board with the middle mouse button for 2 seconds to paint 3 or more
   continuous frames.

   Result: The reading switches to continuous render pace. The dot is green at
   100 `fps` or more, accent color from 60 to 99 `fps`, or red below 60 `fps`.

5. Move the pointer over the frame-rate reading during continuous output in a
   terminal panel (for example `yes | head -n 50000`).

   Result: The tooltip shows `<N> fps render pace over <K> continuous frames
   (<avg> ms average, <slowest> ms slowest; <P> paints/s)`.

6. Stop all input and output and wait 2 seconds.

   Result: The dot returns to dim gray and the number returns to actual paints
   per second.

### 6.6 LIGHT: Light theme

1. Open **Menu › Settings**. Under **Appearance**, choose **Light**.

   Result: The board uses the light theme.

2. Open **Menu**.

   Result: The menu uses light colors. All titles, descriptions and shortcut
   chips are readable.

3. Press Escape and wait 2 seconds, then move the pointer over the frame-rate
   reading.

   Result: The idle dim gray dot, the number, and the idle tooltip are readable
   in the light theme.

4. Drag the board with the middle mouse button for 2 seconds.

   Result: The continuous pace dot and number are readable in the light theme.

5. Open **Menu › Settings**, choose the first theme under **Appearance**, and
   close Settings.

   Result: The board uses the first theme.

## 7. Pass criteria

- NEW makes an empty workspace on this computer from **New** in the sidebar.
- MENU opens each action from its row and shows the captions, descriptions and
  shortcuts as written, with no cloud entries.
- KEYS moves a focus ring to **Menu**, and Enter opens the Menu.
- FPS shows dim gray paints per second during idle frames and short bursts,
  shows continuous render pace only after 3 or more continuous frames, and
  shows both tooltips clearly in dark and light themes.
- LIGHT shows readable controls, menus and frame-rate readings in the light
  theme.
- NARROW keeps **Menu** in the toolbar in a narrow window.

## 8. Cleanup

1. Close the Horizon window of the fixture. Stop the fixture with SIGTERM on the
   process ID of its `serve.py`. Close the VNC viewer.

   Result: The fixture processes stop. Your own Horizon and terminals are not
   changed.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
