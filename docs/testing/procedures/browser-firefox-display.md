---
procedure: browser-firefox-display
feature: Local X11 display for Firefox and Chromium WebGL on Linux
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Linux browser X11 display test procedure

## 1. Purpose

This procedure proves that local Firefox and Chromium panels on Linux draw
WebGL 1 and WebGL 2 with the automatic private Firefox display and with an
operator-supplied private X11 display. It proves that the configured
automation disclosure policy stays intact, that invalid explicit display
settings are refused, and that a missing `Xvfb` leaves the configured launch
mode.

## 2. Applicability

- Candidate: Linux builds of `horizon` from the branch under test.
- Platforms: Linux hosts with local Firefox, `geckodriver`, `Xvfb`, and a
  Mesa or hardware OpenGL driver, or no usable GL driver to exercise the
  Chromium SwiftShader fallback.
- This procedure does not test: macOS, Windows, or remote browser targets.

## 3. Safety

> **CAUTION:** USE A PRIVATE X11 DISPLAY AND A PRIVATE `XAUTHORITY` FILE FOR AN EXPLICIT DISPLAY. Other clients that reach the same X11 server can read windows and send input.
>
> **CAUTION:** THE DEFAULT `firefox_system_access` IS TRUE. A LOCAL CLIENT THAT REACHES THE DRIVER PORT CAN USE FIREFOX UI PRIVILEGES. RUN THE PANELS ONLY IN THE ISOLATED TEST SESSION.

## 4. Equipment and preconditions

- Candidate `horizon` binary built from the branch under test.
- Local Firefox and `geckodriver` on `PATH` (`geckodriver` 0.37 or newer
  for `common_signals_minimized`).
- Local Chromium or Google Chrome on `PATH` for GL-04.
- `Xvfb` and `xauth` on `PATH` for GL-01, GL-02 and GL-04.
- Local HTTP server serving `scripts/browser-smoke/fixtures/webgl.html` on
  `127.0.0.1`.

## 5. Setup

1. Create a temporary directory with mode `0700` and start a private `Xvfb`
   display (for example `:97`) with a private `XAUTHORITY` file at an
   absolute path.

   Result: `Xvfb` listens on the display number and the `XAUTHORITY` file
   exists at an absolute path.

2. Serve `scripts/browser-smoke/fixtures/webgl.html` on `127.0.0.1` over
   HTTP.

   Result: The fixture page responds with HTTP 200 on loopback.

3. Unset `DISPLAY`, `MOZ_HEADLESS`, `WAYLAND_DISPLAY`, `WAYLAND_SOCKET`, and
   `GDK_BACKEND` in the Horizon host environment.

   Result: None of those variables are present in the host launch environment.

## 6. Tasks

### 6.1 GL-01 — Automatic private display for local Firefox

1. Start the Horizon host without `HORIZON_FIREFOX_X11_DISPLAY` and with
   `Xvfb` on `PATH`.

   Result: The host starts and accepts browser tool calls.

2. Open a local Firefox panel to `webgl.html` with `browser_create`. Read
   `#result1`, `#result2`, `navigator.webdriver`, the descriptor of
   `navigator.webdriver`, and the panel's `automation_disclosure` field.

   Result: `#result1` and `#result2` both report `Pass`.
   `navigator.webdriver` is `false`. With `geckodriver` 0.37 or newer,
   `automation_disclosure` is `common_signals_minimized` and the descriptor
   is `undefined`. With an older `geckodriver`, `automation_disclosure` is
   `preload_fallback`.

3. While the panel is open, run `pgrep -a Xvfb`.

   Result: One Xvfb process with `-displayfd` and `-nolisten tcp` belongs to
   the Horizon host process group. The authority file is mode `0600` in the
   private runtime directory.

4. Close the panel and stop the Horizon host.

   Result: The panel closes cleanly. No `Xvfb` process with `-displayfd`
   remains after the host stops.

### 6.2 GL-02 — Explicit X11 display and disclosure opt-out

1. Start the Horizon host with `HORIZON_FIREFOX_X11_DISPLAY=:<num>` and
   `XAUTHORITY=<absolute-path>`.

   Result: The host starts and accepts browser tool calls.

2. Open a local Firefox panel to `webgl.html` with `browser_create`.

   Result: The navigation commits and `browser_panel` reports the active
   Firefox panel.

3. Read `#result1`, `#result2`, `navigator.webdriver`, and the panel's
   `automation_disclosure` field.

   Result: `#result1` and `#result2` both report `Pass`.
   `navigator.webdriver` is `false`. With `geckodriver` 0.37 or newer,
   `automation_disclosure` is `common_signals_minimized`.

4. Capture a screenshot, reload the page, wait for `#result2`, and read
   `#result1` and `#result2` again, then close the panel.

   Result: Both `#result1` and `#result2` still report `Pass` after reload,
   and the panel closes cleanly.

5. Set `browser.firefox_system_access: false` in the settings store, restart
   the host with the same explicit display, and repeat steps 2 through 4.

   Result: `#result1` and `#result2` both report `Pass`.
   `automation_disclosure` is `preload_fallback` and `navigator.webdriver`
   is `false`.

### 6.3 GL-03 — Invalid or unauthorized explicit display is refused

1. Start the Horizon host with each of these environments in turn:
   - `HORIZON_FIREFOX_X11_DISPLAY=nonlocal.invalid:84`
   - `HORIZON_FIREFOX_X11_DISPLAY=:<num>` with `XAUTHORITY` unset
   - `HORIZON_FIREFOX_X11_DISPLAY=:61240` (no X server listening)

   Result: The host starts for each case.

2. Call `browser_create` with `backend: firefox` for each case and then call
   `browser_list`.

   Result: Each launch fails with `backend_start_failed`, no error echoes
   `nonlocal.invalid`, and `browser_list` shows zero open panels.

### 6.4 GL-04 — Chromium SwiftShader fallback and cross-engine isolation

1. With `HORIZON_FIREFOX_X11_DISPLAY=nonlocal.invalid:84` set and
   `HORIZON_CHROMIUM_X11_DISPLAY` unset, open a local Chromium panel to
   `webgl.html`, read `#result1`, `#result2`, `navigator.webdriver`, and
   `automation_disclosure`, then close the panel.

   Result: Chromium ignores `HORIZON_FIREFOX_X11_DISPLAY`. `#result1` and
   `#result2` report `Pass` through headless SwiftShader. `navigator.webdriver`
   is `false`, and `automation_disclosure` is `common_signals_minimized`.

2. Start the Horizon host with `HORIZON_CHROMIUM_X11_DISPLAY=:<num>` and
   `XAUTHORITY=<absolute-path>`, open a local Chromium panel to `webgl.html`,
   read `#result1`, `#result2`, `navigator.webdriver`,
   `automation_disclosure`, and `graphics_renderer` from `browser_panel`,
   then close the panel.

   Result: Chromium renders WebGL 1 and WebGL 2 (`Pass`/`Pass`) on the
   private X11 display. `graphics_renderer` names the Mesa (`llvmpipe`) or
   hardware GL driver when the display has one, and SwiftShader only when
   the display has no usable GL driver. `navigator.webdriver` is `false`, and
   `automation_disclosure` is `common_signals_minimized`.

3. Repeat the three failure environments (`nonlocal.invalid:84`, missing
   `XAUTHORITY`, `:61240`) with `HORIZON_CHROMIUM_X11_DISPLAY` and call
   `browser_create` with `backend: chromium`.

   Result: Each launch fails with `backend_start_failed`, no error echoes
   `nonlocal.invalid`, and `browser_list` shows zero open panels.

### 6.5 GL-05 — Automatic display falls back when Xvfb is missing

1. Start the Horizon host without `HORIZON_FIREFOX_X11_DISPLAY` and with a
   `PATH` that omits the directory of `Xvfb` but keeps Firefox and
   `geckodriver`.

   Result: The host starts and accepts browser tool calls.

2. Open a local Firefox panel to `webgl.html` and inspect the panel status.

   Result: The panel starts in its configured headless mode. The host
   reports a warning that the private X11 display is unavailable. No panel
   stays open after it is closed.

## 7. Pass criteria

- GL-01: Without explicit display settings, Firefox draws WebGL 1 and WebGL 2
  (`Pass`/`Pass`) on the automatic private display, keeps `navigator.webdriver`
  `false`, reports `common_signals_minimized` (or `preload_fallback` on older
  `geckodriver`), and leaves no automatic `Xvfb` process after the host stops.
- GL-02: Both WebGL 1 and WebGL 2 report `Pass` before and after reload. The
  default reports `common_signals_minimized` with geckodriver 0.37 or newer;
  `firefox_system_access: false` reports `preload_fallback`.
- GL-03: All three explicit failure cases (`invalid`, `noauth`, `absent`)
  return `backend_start_failed`, never echo `nonlocal.invalid`, and leave zero
  panels open.
- GL-04: A Chromium panel without explicit display settings reports
  `Pass`/`Pass` through headless SwiftShader. An explicit display reports
  `Pass`/`Pass` through the GL driver of the display, or through SwiftShader
  when it has none, keeps `navigator.webdriver` `false`
  and `automation_disclosure: common_signals_minimized`, refuses all three
  invalid cases with `backend_start_failed`, and leaves zero panels open.
- GL-05: Without `Xvfb`, Firefox keeps the configured headless mode and the
  host reports a warning.

## 8. Cleanup

1. Close all browser panels and stop the Horizon host.

   Result: The host process exits cleanly with zero open panels.

2. Stop the private `Xvfb` process and remove the temporary directory and
   `XAUTHORITY` file. Remove any `xauth_browserctl-*` file that the host left
   in its runtime directory.

   Result: No test `Xvfb` process or temporary authority file remains.

## 9. Record of results

Put the results in the pull request. Keep private evidence out of the
repository.
