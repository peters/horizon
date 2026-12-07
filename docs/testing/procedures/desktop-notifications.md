---
procedure: desktop-notifications
feature: Desktop notifications for unfocused agent transitions and Settings controls
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Desktop notification test procedure

## 1. Purpose

This procedure tests that Horizon sends one desktop notification when an agent
panel needs the person or finishes a turn while no Horizon window has focus. It
also tests focus suppression, the two-second group window, markup and option
safety, and the three values of `features.notifications` in Settings.

## 2. Applicability

- Candidate: a build with `horizon_core::notify`, `app::notify`, and
  `app::undrawn`.
- Platforms: Linux (`notify-send`) and macOS (`osascript`). The steps below use
  an isolated X11 desktop on Linux with a stand-in `notify-send` script that
  records each argument list as one JSON line.

## 3. Safety

> **CAUTION:** REMOVE ONLY THE PRIVATE TEST FOLDER THAT YOU CREATED FOR THIS
> RUN. `rm -rf` deletes every file in that folder and nothing can restore it.

## 4. Equipment and preconditions

- A Linux computer with `Xvfb`, `openbox`, `xdotool`, and Python 3.
- A frozen candidate `horizon` binary and its SHA-256 digest.
- A new private folder `/tmp/hz-notify-smoke` that this run owns.

## 5. Setup

1. Create `/tmp/hz-notify-smoke/bin/notify-send` as an executable script that
   appends its argument list as JSON to `/tmp/hz-notify-smoke/notifications.log`.

   Result: `/tmp/hz-notify-smoke/bin/notify-send` exists with mode `0755`.

2. Start `Xvfb :99 -screen 0 1600x1000x24` and `openbox` on `DISPLAY=:99`.

   Result: The isolated X11 desktop runs on `:99`.

3. Start a plain terminal or message window on `:99`, then start `horizon` with
   `HOME=/tmp/hz-notify-smoke/home`, `PATH=/tmp/hz-notify-smoke/bin:$PATH`, and
   `--config /tmp/hz-notify-smoke/horizon.yaml --ephemeral` with two agent
   panels (`Agent alpha` and `Agent beta`).

   Result: Horizon opens on `:99` with `Agent alpha` and `Agent beta`, and a
   second non-Horizon window is available to take focus.

## 6. Tasks

### 6.1 DN-1 — Settings radio values

1. Click `Menu`, then click `Settings`.

   Result: Under `General > Notifications`, `Desktop notifications` shows three
   options (`When an agent needs me or is done`, `When an agent needs me`, and
   `Off`), with `When an agent needs me or is done` selected by default.

### 6.2 DN-2 — Suppression while Horizon has focus

1. Keep focus on the Horizon window. Trigger a completed turn in `Agent alpha`
   and wait four seconds.

   Result: `/tmp/hz-notify-smoke/notifications.log` has zero agent lines.

### 6.3 DN-3 — Notification while another window has focus

1. Trigger a turn in `Agent alpha` that finishes after four seconds, then click
   the plain non-Horizon window at once. Wait seven seconds.

   Result: `notifications.log` adds one JSON line with `--app-name=Horizon`,
   `--`, `Horizon`, and `Agent alpha is done`.

### 6.4 DN-4 — Group of two changes into one line

1. Trigger prompt-wait events in `Agent alpha` and `Agent beta` within one
   second while the plain window has focus. Wait four seconds.

   Result: `notifications.log` adds one JSON line whose body is
   `2 agents need you`.

### 6.5 DN-5 — `When an agent needs me` and `Off`

1. Select `When an agent needs me` in Settings and click `Save`. Trigger a
   completed turn while the plain window has focus and wait seven seconds.

   Result: No new line appears for the completed turn.

2. Trigger a prompt-wait event in `Agent alpha` while the plain window has
   focus and wait four seconds.

   Result: One new line appears with `Agent alpha needs you`.

3. Select `Off` in Settings and click `Save`. Trigger another prompt-wait event
   while the plain window has focus and wait four seconds.

   Result: No new line appears in `notifications.log`.

### 6.6 DN-6 — Option-like title and markup characters

1. Select `When an agent needs me or is done` and click `Save`. Rename
   `Agent alpha` to `--urgency=critical <b>tag</b> & more`.

   Result: The panel title updates.

2. Trigger a prompt-wait event in that panel while the plain window has focus
   and wait four seconds.

   Result: `notifications.log` shows `--` before `Horizon` and the escaped body
   `--urgency=critical &lt;b&gt;tag&lt;/b&gt; &amp; more needs you`.

## 7. Pass criteria

- Every task from 6.1 through 6.6 produces its stated result.
- Zero agent notifications leave while a Horizon window has focus.
- Every recorded call places `--` before title and body text.
- No recorded call contains prompt text, tool arguments, or file paths.

## 8. Cleanup

1. Stop `horizon`, the plain window, `openbox`, and `Xvfb` on `:99`.

   Result: All processes of the isolated desktop exit.

> **CAUTION:** REMOVE ONLY `/tmp/hz-notify-smoke`. `rm -rf` deletes every file
> in that folder and nothing can restore it.

2. Run `rm -rf /tmp/hz-notify-smoke`.

   Result: `/tmp/hz-notify-smoke` is gone.

## 9. Record of results

Record the results and candidate SHA-256 in the pull request body, or write a
report in `docs/testing/reports/` when the run must be kept.
