---
procedure: browser-firefox-display
feature: Local X11 display, headless GPU acceleration, and WebGL renderer reporting on Linux
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Linux browser WebGL and GPU renderer test procedure

## 1. Purpose

This procedure proves that local Firefox and Chromium panels on Linux draw
WebGL 1 and WebGL 2 with automatic headless Chromium Vulkan hardware
acceleration, with the Chromium SwiftShader fallback, with the automatic
private Firefox display, and with an operator-supplied private X11 display.
It also proves that `graphics_renderer` and `automation_disclosure` report
accurate values, that invalid explicit display settings are refused, and that
a missing `Xvfb` leaves the configured Firefox launch mode.

## 2. Applicability

- Candidate: Linux builds of `horizon` from the branch under test.
- Platforms: Linux hosts with local Firefox, `geckodriver`, local Chromium or
  Google Chrome, `Xvfb`, and either a hardware GPU with a Vulkan ICD, a Mesa
  OpenGL driver, or no usable GPU driver to exercise the SwiftShader fallback.
- This procedure does not test: macOS, Windows, or remote browser targets.

## 3. Safety

> **CAUTION:** USE A PRIVATE X11 DISPLAY AND A PRIVATE `XAUTHORITY` FILE FOR AN EXPLICIT DISPLAY. Other clients that reach the same X11 server can read windows and send input.
>
> **CAUTION:** THE DEFAULT `firefox_system_access` IS TRUE. A LOCAL CLIENT THAT REACHES THE DRIVER PORT CAN USE FIREFOX UI PRIVILEGES. RUN THE PANELS ONLY IN THE ISOLATED TEST SESSION.

## 4. Equipment and preconditions

- Candidate `horizon` executable built from the branch under test.
- Local Firefox and `geckodriver` on `PATH` (`geckodriver` 0.37 or newer
  for `common_signals_minimized`).
- Local Chromium or Google Chrome on `PATH` for GL-04.
- Hardware GPU device node, `libvulkan.so.1`, and a non-software Vulkan ICD on
  the host for the GL-04 hardware GPU check.
- `Xvfb` and `xauth` on `PATH` for GL-01, GL-02, and GL-04.
- Local HTTP fixture that serves `scripts/browser-smoke/fixtures/webgl.html`
  on `127.0.0.1`.

## 5. Setup

1. Create a temporary directory with mode `0700` and start a private `Xvfb`
   display (for example `:97`) with an absolute `XAUTHORITY` path.

   Result: `Xvfb` listens on the display number and the `XAUTHORITY` file
   exists at an absolute path.

2. Serve `scripts/browser-smoke/fixtures/webgl.html` on `127.0.0.1` over
   HTTP.

   Result: The HTTP fixture responds with status 200 on loopback.

3. Unset `DISPLAY`, `MOZ_HEADLESS`, `WAYLAND_DISPLAY`, `WAYLAND_SOCKET`, and
   `GDK_BACKEND` in the Horizon host environment.

   Result: None of those variables are set in the host launch environment.

## 6. Tasks

### 6.1 GL-01 — Automatic private display for local Firefox

1. Start the Horizon host without `HORIZON_FIREFOX_X11_DISPLAY` and with
   `Xvfb` on `PATH`.

   Result: The host starts and accepts browser tool calls.

2. Open a local Firefox panel to `webgl.html` with `browser_create`.

   Result: The navigation commits and `browser_panel` reports the ready
   Firefox panel.

3. Read `#result1`, `#result2`, `navigator.webdriver`, the descriptor of
   `navigator.webdriver`, `automation_disclosure`, and `graphics_renderer`.

   Result: `#result1` and `#result2` both report `Pass`.
   `navigator.webdriver` is `false`. With `geckodriver` 0.37 or newer,
   `automation_disclosure` is `common_signals_minimized` and the descriptor
   is `undefined`. With an older `geckodriver`, `automation_disclosure` is
   `preload_fallback`.

4. While the panel is open, run `pgrep -a Xvfb`.

   Result: One `Xvfb` process with `-displayfd` and `-nolisten tcp` belongs
   to the Horizon host process group, with mode `0600` on its authority file.

5. Close the panel and stop the Horizon host.

   Result: The panel closes cleanly, and no `-displayfd` `Xvfb` process
   remains.

### 6.2 GL-02 — Explicit X11 display and disclosure opt-out

1. Start the Horizon host with `HORIZON_FIREFOX_X11_DISPLAY=:<num>` and
   `XAUTHORITY=<absolute-path>`.

   Result: The host starts and accepts browser tool calls.

2. Open a local Firefox panel to `webgl.html` with `browser_create`.

   Result: The navigation commits and `browser_panel` reports the active
   Firefox panel.

3. Read `#result1`, `#result2`, `navigator.webdriver`, and
   `automation_disclosure`.

   Result: `#result1` and `#result2` both report `Pass`.
   `navigator.webdriver` is `false`. With `geckodriver` 0.37 or newer,
   `automation_disclosure` is `common_signals_minimized`.

4. Take a screenshot, reload the page, wait for `#result2`, read `#result1`
   and `#result2` again, and close the panel.

   Result: Both `#result1` and `#result2` report `Pass` after reload, and the
   panel closes cleanly.

5. Set `browser.firefox_system_access: false` in the settings store, restart
   the host with the same explicit display, and repeat steps 2 through 4.

   Result: `#result1` and `#result2` both report `Pass`,
   `automation_disclosure` is `preload_fallback`, and `navigator.webdriver`
   is `false`.

### 6.3 GL-03 — Invalid or unauthorized explicit Firefox display is refused

1. Start the Horizon host with each of these environments in turn:
   - `HORIZON_FIREFOX_X11_DISPLAY=nonlocal.invalid:84`
   - `HORIZON_FIREFOX_X11_DISPLAY=:<num>` with `XAUTHORITY` unset
   - `HORIZON_FIREFOX_X11_DISPLAY=:61240` (no X server on that display)

   Result: The host starts for each case.

2. Call `browser_create` with `backend: firefox` for each case and then call
   `browser_list`.

   Result: Each launch fails with `backend_start_failed`, no error echoes
   `nonlocal.invalid`, and `browser_list` shows zero open panels.

### 6.4 GL-04 — Chromium headless hardware GPU, SwiftShader fallback, and explicit X11 display

1. On a Linux host with an accessible hardware GPU and hardware Vulkan ICD,
   set `HORIZON_FIREFOX_X11_DISPLAY=nonlocal.invalid:84`, leave
   `HORIZON_CHROMIUM_X11_DISPLAY` unset, and open a local Chromium panel to
   `webgl.html`.

   Result: Chromium ignores `HORIZON_FIREFOX_X11_DISPLAY` and opens `webgl.html`.

2. Read `#result1`, `#result2`, `navigator.webdriver`, the unmasked WebGL
   vendor and renderer strings, `automation_disclosure`, and
   `graphics_renderer` from `browser_panel`, then close the panel.

   Result: `#result1` and `#result2` report `Pass`. `graphics_renderer.kind`
   is `hardware`, and `graphics_renderer.renderer` names the host hardware GPU
   rather than SwiftShader. `navigator.webdriver` is `false`, and
   `automation_disclosure` is `common_signals_minimized`.

3. Start an isolated Horizon host without accessible hardware GPU device nodes
   (for example on a GPU-less host or as an unprivileged user without access
   to `/dev/dri/renderD*` and `/dev/nvidia*`) and without
   `HORIZON_CHROMIUM_X11_DISPLAY`, then open a local Chromium panel to
   `webgl.html`.

   Result: The Chromium panel starts cleanly and commits `webgl.html`.

4. Read `#result1`, `#result2`, `navigator.webdriver`,
   `automation_disclosure`, and `graphics_renderer` from `browser_panel`, then
   close the panel.

   Result: `#result1` and `#result2` report `Pass` through the SwiftShader
   fallback. `graphics_renderer.kind` is `software` with SwiftShader in
   `graphics_renderer.renderer`. `navigator.webdriver` is `false`, and
   `automation_disclosure` is `common_signals_minimized`.

5. Start the Horizon host with `HORIZON_CHROMIUM_X11_DISPLAY=:<num>` and
   `XAUTHORITY=<absolute-path>`, open a local Chromium panel to `webgl.html`,
   read `#result1`, `#result2`, `navigator.webdriver`,
   `automation_disclosure`, and `graphics_renderer`, and close the panel.

   Result: `#result1` and `#result2` report `Pass` on the private X11 display.
   `graphics_renderer` names the hardware or Mesa (`llvmpipe`) GL driver of
   the display, or SwiftShader only when the display has no usable GL driver.
   `navigator.webdriver` is `false`, and `automation_disclosure` is
   `common_signals_minimized`.

6. Repeat the three failure environments (`nonlocal.invalid:84`, missing
   `XAUTHORITY`, `:61240`) with `HORIZON_CHROMIUM_X11_DISPLAY` and call
   `browser_create` with `backend: chromium`.

   Result: Each launch fails with `backend_start_failed`, no error echoes
   `nonlocal.invalid`, and `browser_list` shows zero open panels.

### 6.5 GL-05 — Automatic Firefox display falls back when Xvfb is absent

1. Start the Horizon host without `HORIZON_FIREFOX_X11_DISPLAY` and with a
   `PATH` that omits `Xvfb` while Firefox and `geckodriver` stay on `PATH`.

   Result: The host starts and accepts browser tool calls.

2. Open a local Firefox panel to `webgl.html` and read the panel status.

   Result: The panel starts in its configured headless mode, the host reports
   a warning that the private X11 display is unavailable, and no panel stays
   open after close.

## 7. Pass criteria

- GL-01: Without explicit display settings, Firefox draws WebGL 1 and WebGL 2
  (`Pass`/`Pass`) on the automatic private display, keeps `navigator.webdriver`
  `false`, reports `common_signals_minimized` (or `preload_fallback` on older
  `geckodriver`), and leaves no automatic `Xvfb` process after the host stops.
- GL-02: Both WebGL 1 and WebGL 2 report `Pass` before and after reload. The
  default reports `common_signals_minimized` with `geckodriver` 0.37 or newer;
  `firefox_system_access: false` reports `preload_fallback`.
- GL-03: All three explicit failure cases (`invalid`, `noauth`, `absent`)
  return `backend_start_failed`, never echo `nonlocal.invalid`, and leave zero
  panels open.
- GL-04: Headless Chromium ignores `HORIZON_FIREFOX_X11_DISPLAY`, reports
  `Pass`/`Pass` with `graphics_renderer.kind: hardware` on a Linux host with a
  hardware GPU and hardware Vulkan ICD, falls back to SwiftShader (`Pass`/`Pass`
  with `graphics_renderer.kind: software`) when no usable hardware GPU or
  Vulkan ICD is available, uses the display's hardware or Mesa GL driver with
  `HORIZON_CHROMIUM_X11_DISPLAY`, keeps `navigator.webdriver` `false` and
  `automation_disclosure: common_signals_minimized`, refuses all three invalid
  explicit cases with `backend_start_failed`, and leaves zero panels open.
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
