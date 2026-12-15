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

This procedure proves that local Firefox and Chromium panels on Linux draw WebGL 1 and WebGL 2 on an operator-supplied private X11 display through `HORIZON_FIREFOX_X11_DISPLAY` and `HORIZON_CHROMIUM_X11_DISPLAY`, keep the configured automation disclosure policy (`navigator.webdriver` is `false`), refuse invalid display settings, and leave headless launches and the other engine unchanged.

## 2. Applicability

- Candidate: Linux builds of `horizon` from the branch under test.
- Platforms: Linux hosts with local Firefox, `geckodriver`, `Xvfb`, `xauth`, and a Mesa or hardware OpenGL driver, or no usable GL driver to exercise the Chromium SwiftShader fallback.
- This procedure does not test: macOS, Windows, or remote browser targets.

## 3. Safety

> **CAUTION:** USE A PRIVATE X11 DISPLAY AND A PRIVATE `XAUTHORITY` FILE. Other clients that reach the same X11 server can read windows and send input.
>
> **CAUTION:** GL-02 STEP 5 SETS `firefox_system_access` TO `true`. A local client that reaches that driver port can use Firefox UI privileges. Run that step only in the isolated test session.

## 4. Equipment and preconditions

- Candidate `horizon` binary built from the branch under test.
- Local Firefox and `geckodriver` on `PATH` (`geckodriver` 0.37 or newer for GL-02 step 5).
- Local Chromium or Google Chrome on `PATH` for GL-04.
- `Xvfb` and `xauth` to run a private X11 server with a private `XAUTHORITY` cookie file.
- Local HTTP server serving `scripts/browser-smoke/fixtures/webgl.html` on `127.0.0.1`.

## 5. Setup

1. Create a temporary directory with mode `0700` and start a private `Xvfb` display (for example `:97`) with a private `XAUTHORITY` file at an absolute path.

   Result: `Xvfb` listens on the display number and the `XAUTHORITY` file exists at an absolute path.

2. Serve `scripts/browser-smoke/fixtures/webgl.html` on `127.0.0.1` over HTTP.

   Result: The fixture page responds with HTTP 200 on loopback.

3. Unset `DISPLAY`, `MOZ_HEADLESS`, `WAYLAND_DISPLAY`, `WAYLAND_SOCKET`, and `GDK_BACKEND` in the Horizon host environment.

   Result: None of those variables are present in the host launch environment.

## 6. Tasks

### 6.1 GL-01 — Control launch without the setting

1. Start the Horizon host without `HORIZON_FIREFOX_X11_DISPLAY`.

   Result: The host starts and accepts browser tool calls.

2. Open a local Firefox panel to `webgl.html` with `browser_create`, read `#result1`, `#result2`, and `navigator.webdriver`, then close the panel.

   Result: Firefox launches in its existing headless mode. `navigator.webdriver` is `false`. The panel closes cleanly.

### 6.2 GL-02 — Local X11 display draws WebGL 1 and WebGL 2 without exposing automation

1. Start the Horizon host with `HORIZON_FIREFOX_X11_DISPLAY=:<num>` and `XAUTHORITY=<absolute-path>`.

   Result: The host starts and accepts browser tool calls.

2. Open a local Firefox panel to `webgl.html` with `browser_create`.

   Result: The navigation commits and `browser_panel` reports the active Firefox panel.

3. Read `#result1`, `#result2`, `navigator.webdriver`, and the panel's `automation_disclosure` field.

   Result: `#result1` and `#result2` both report `Pass`. `navigator.webdriver` is `false`. `automation_disclosure` is `preload_fallback`.

4. Capture a screenshot, reload the page, wait for `#result2`, and read `#result1` and `#result2` again, then close the panel.

   Result: Both `#result1` and `#result2` still report `Pass` after reload, and the panel closes cleanly.

5. When `geckodriver` 0.37 or newer is installed, repeat steps 1 through 4 with `browser.firefox_system_access: true` and also check `Object.getOwnPropertyDescriptor(navigator, "webdriver")`.

   Result: `#result1` and `#result2` both report `Pass` before and after reload. `navigator.webdriver` is `false`, `Object.getOwnPropertyDescriptor(navigator, "webdriver")` is `undefined`, and `automation_disclosure` is `common_signals_minimized`.

### 6.3 GL-03 — Invalid, unauthorized, or absent display is refused

1. Start the Horizon host with each of these environments in turn:
   - `HORIZON_FIREFOX_X11_DISPLAY=nonlocal.invalid:84`
   - `HORIZON_FIREFOX_X11_DISPLAY=:<num>` with `XAUTHORITY` unset
   - `HORIZON_FIREFOX_X11_DISPLAY=:61240` (no X server listening)

   Result: The host starts for each case.

2. Call `browser_create` with `backend: firefox` for each case and then call `browser_list`.

   Result: Each launch fails with `backend_start_failed`, no error echoes `nonlocal.invalid`, and `browser_list` shows zero open panels.

### 6.4 GL-04 — Chromium X11 display, cross-engine isolation, and restart without the setting

1. With `HORIZON_FIREFOX_X11_DISPLAY=nonlocal.invalid:84` set (and `HORIZON_CHROMIUM_X11_DISPLAY` unset), open a local Chromium panel to `webgl.html`, read `#result1`, `#result2`, `navigator.webdriver`, and `automation_disclosure`, then close the panel.

   Result: Chromium ignores `HORIZON_FIREFOX_X11_DISPLAY`, `#result1` and `#result2` report `Pass`, `navigator.webdriver` is `false`, and `automation_disclosure` is `common_signals_minimized`.

2. Start the Horizon host with `HORIZON_CHROMIUM_X11_DISPLAY=:<num>` and `XAUTHORITY=<absolute-path>`, open a local Chromium panel to `webgl.html`, read `#result1`, `#result2`, `navigator.webdriver`, and `automation_disclosure`, then close the panel.

   Result: Chromium renders WebGL 1 and WebGL 2 (`Pass`/`Pass`) on the private X11 display, through the Mesa or hardware GL driver when available or the SwiftShader fallback when the display has no usable GL driver. `navigator.webdriver` is `false`, and `automation_disclosure` is `common_signals_minimized`.

3. Repeat the three failure environments (`nonlocal.invalid:84`, missing `XAUTHORITY`, `:61240`) with `HORIZON_CHROMIUM_X11_DISPLAY` and call `browser_create` with `backend: chromium`.

   Result: Each launch fails with `backend_start_failed`, no error echoes `nonlocal.invalid`, and `browser_list` shows zero open panels.

4. Restart the Horizon host without `HORIZON_FIREFOX_X11_DISPLAY` or `HORIZON_CHROMIUM_X11_DISPLAY` and open a local Firefox panel to `webgl.html`.

   Result: Firefox returns to its previous headless launch behavior.

## 7. Pass criteria

- GL-01: Firefox launches headless without `HORIZON_FIREFOX_X11_DISPLAY`, `navigator.webdriver` is `false`, and no panel remains open after close.
- GL-02: Both WebGL 1 (`#result1`) and WebGL 2 (`#result2`) report `Pass` before and after reload (a run where only one context reports `Pass` fails). `navigator.webdriver` is `false` and `automation_disclosure` is `preload_fallback` with default settings. Step 5 (`firefox_system_access: true`, `automation_disclosure: common_signals_minimized`, native getter) is required when `geckodriver` 0.37 or newer is installed and is skipped only on older `geckodriver`.
- GL-03: All three failure cases (`invalid`, `noauth`, `absent`) for `HORIZON_FIREFOX_X11_DISPLAY` return `backend_start_failed`, never echo `nonlocal.invalid`, and leave zero panels open.
- GL-04: Chromium ignores an invalid `HORIZON_FIREFOX_X11_DISPLAY`, renders WebGL 1 and WebGL 2 (`Pass`/`Pass`) with `navigator.webdriver` equal to `false` and `automation_disclosure: common_signals_minimized` on a valid `HORIZON_CHROMIUM_X11_DISPLAY` (with hardware or Mesa GL, or with the SwiftShader fallback on a display without a usable GL driver), refuses all three invalid/unauthorized/absent `HORIZON_CHROMIUM_X11_DISPLAY` cases with `backend_start_failed` and zero open panels, and a restart without either variable restores headless launch behavior.

## 8. Cleanup

1. Close all browser panels and stop the Horizon host.

   Result: The host process exits cleanly with zero open panels.

2. Stop the private `Xvfb` process and remove the temporary directory and `XAUTHORITY` file.

   Result: No test `Xvfb` process or temporary authority file remains.

## 9. Record of results

Put the results in the pull request. Keep private evidence out of the repository.
