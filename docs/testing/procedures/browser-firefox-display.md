---
procedure: browser-firefox-display
feature: Local X11 display for Firefox WebGL on Linux
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Linux Firefox X11 display setup and test procedure

## 1. Purpose

This procedure verifies that a local Firefox panel on Linux can render
WebGL 1 and WebGL 2 on an operator-supplied private X11 display via
`HORIZON_FIREFOX_X11_DISPLAY`, while keeping the configured automation
disclosure policy (`navigator.webdriver === false`), refusing invalid
display settings, and leaving Chromium and headless Firefox unchanged.

## 2. Applicability

- Linux hosts with local Firefox, `geckodriver`, `Xvfb`, `xauth`, and a
  Mesa or hardware OpenGL driver.
- Does not apply to macOS, Windows, or remote browser targets.

## 3. Equipment and preconditions

- Candidate `horizon` binary built from the branch under test.
- Local Firefox and `geckodriver` (0.37 or newer when verifying
  `firefox_system_access: true`).
- `Xvfb` and `xauth` to start a private X11 display with an absolute
  `XAUTHORITY` file.
- Local HTTP server serving `scripts/browser-smoke/fixtures/webgl.html`.

## 4. Setup

1. Create a temporary directory with mode `0700` and start a private
   `Xvfb` display (for example `:97`) with a private `XAUTHORITY` cookie
   file at an absolute path.
2. Serve `scripts/browser-smoke/fixtures/webgl.html` on `127.0.0.1` over
   HTTP.
3. Ensure `DISPLAY`, `MOZ_HEADLESS`, `WAYLAND_DISPLAY`,
   `WAYLAND_SOCKET`, and `GDK_BACKEND` are unset in the Horizon host
   environment.

## 5. Tasks

### 5.1 GL-01 — Control launch without the setting

1. Start the Horizon host without `HORIZON_FIREFOX_X11_DISPLAY`.
2. Open a local Firefox panel to `webgl.html` via `browser_create`.
3. Inspect the WebGL 1 and WebGL 2 `<output>` values and
   `navigator.webdriver`, then close the panel.

   Result: Firefox launches in its existing headless mode. `navigator.webdriver`
   is `false`.

### 5.2 GL-02 — Local X11 display draws WebGL 1 and WebGL 2 without exposing automation

1. Start the Horizon host with `HORIZON_FIREFOX_X11_DISPLAY=:<num>` and
   `XAUTHORITY=<absolute-path>`.
2. Open a local Firefox panel to `webgl.html`.
3. Read `#result1`, `#result2`, `navigator.webdriver`, and the panel's
   `automation_disclosure` field.
4. Capture a screenshot, reload the page, and re-read `#result1` and
   `#result2`.
5. Repeat with `browser.firefox_system_access: true` when `geckodriver`
   0.37 or newer is installed.

   Result: `#result1` and `#result2` both report `Pass` before and after
   reload. `navigator.webdriver` is `false`. `automation_disclosure` is
   `preload_fallback` by default and `common_signals_minimized` when
   `firefox_system_access` is enabled.

### 5.3 GL-03 — Invalid, unauthorized, or absent display is refused

1. Start the Horizon host with each of:
   - `HORIZON_FIREFOX_X11_DISPLAY=nonlocal.invalid:84`
   - `HORIZON_FIREFOX_X11_DISPLAY=:<num>` with `XAUTHORITY` unset
   - `HORIZON_FIREFOX_X11_DISPLAY=:61240` (no X server listening)
2. Call `browser_create` with `backend: firefox`.

   Result: Each launch fails with `backend_start_failed`, no panel is
   left open, and the error does not echo `nonlocal.invalid`.

### 5.4 GL-04 — Other engines and restart without the setting stay unaffected

1. With `HORIZON_FIREFOX_X11_DISPLAY=nonlocal.invalid:84` still set,
   verify that a local Chromium panel starts normally (in an environment
   where Chromium can start).
2. Restart the Horizon host without `HORIZON_FIREFOX_X11_DISPLAY` and
   open a local Firefox panel.

   Result: Chromium ignores `HORIZON_FIREFOX_X11_DISPLAY`, and Firefox
   returns to its previous headless launch behavior.

## 6. Cleanup

1. Close all panels and stop the Horizon host.
2. Stop the private `Xvfb` process and remove the temporary directory
   and authority file.
