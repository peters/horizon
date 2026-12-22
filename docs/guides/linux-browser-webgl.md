# Linux browser WebGL on a private X11 display

Headless Firefox on Linux cannot create WebGL contexts in many builds.
Horizon therefore starts a private X11 display for local Firefox panels on
Linux when `HORIZON_FIREFOX_X11_DISPLAY` is not set. Headless Chromium uses
its SwiftShader software WebGL fallback; Horizon adds
`--enable-unsafe-swiftshader` to every local Chromium launch when
`browser.extra_args` does not set it.

## Prerequisites

- Linux host running Horizon (`horizon home` or desktop Horizon).
- `xvfb` and a Mesa or hardware OpenGL driver (`libgl1-mesa-dri` on
  Debian/Ubuntu). Without a GL driver, Chromium can still draw WebGL with
  its SwiftShader fallback.
- `geckodriver` 0.37 or newer for the native Firefox automation disclosure
  (`common_signals_minimized`). Older versions use `preload_fallback`, and
  some sign-in pages reject it.

```bash
sudo apt-get update && sudo apt-get install -y xvfb libgl1-mesa-dri
```

No systemd unit is needed for the automatic display. Horizon starts one
private Xvfb server for the owning process, selects a free display, keeps
an authority file with mode `0600` in the private runtime directory, and
passes the display and authority only to the browser and WebDriver child.
Xvfb listens only on the local socket with `-nolisten tcp`. If `Xvfb` is not
installed, Horizon keeps the configured headless launch and reports a
warning.

## Optional explicit display

Set `HORIZON_FIREFOX_X11_DISPLAY` and/or
`HORIZON_CHROMIUM_X11_DISPLAY` in the environment of the Linux process that
owns the panels when you want an operator-supplied X server instead. Each
value is a local display such as `:97`; set an absolute `XAUTHORITY` path
for that server.

```ini
[Service]
Environment="HORIZON_FIREFOX_X11_DISPLAY=:97"
Environment="HORIZON_CHROMIUM_X11_DISPLAY=:97"
Environment="XAUTHORITY=/home/<user>/.horizon/runtime/browser-x11.Xauthority"
```

If you use a systemd user service for the X server, keep
`-nolisten tcp`, directory mode `0700`, and all authority files at mode
`0600`. Any client with access to the same X11 server can read windows and
inject input. Do not share the display across users or trust boundaries.
An explicit display must stay available until the last panel using it
closes.

## Notes and limits

- **Automatic Firefox display:** Without `HORIZON_FIREFOX_X11_DISPLAY`,
  local Firefox panels on Linux use the private display when `Xvfb` is
  available. Conflicting display, headless or screenshot options in
  `browser.extra_args` stop the automatic display.
- **Firefox sign-in disclosure:** `browser.firefox_system_access` defaults
  to `true`, including for existing settings stores that migrate from
  version 18. Horizon then starts `geckodriver` with
  `--allow-system-access`, clears the native automation flags and reports
  `common_signals_minimized`. This grants local clients that reach the
  driver port Firefox UI privileges. Set `browser.firefox_system_access:
  false` to use `preload_fallback`, where `navigator.webdriver` is a script
  getter that returns `false`. Some sign-in pages reject that getter.
- **Chromium software fallback:** Every local Chromium launch on Linux gets
  `--enable-unsafe-swiftshader` once when `browser.extra_args` does not set
  it. SwiftShader is slower and has a larger attack surface.
- **Chromium GL driver on an explicit display:** With
  `HORIZON_CHROMIUM_X11_DISPLAY`, Chromium also gets
  `--ignore-gpu-blocklist` once. It then uses the hardware or Mesa GL driver
  of the display, and SwiftShader only when there is none. Chrome otherwise
  blocks Mesa software GL. Some pages, for example with an embedded
  Cloudflare Turnstile widget, can refuse a SwiftShader renderer. Read
  `graphics_renderer` in `browser_panel` to see the renderer in use.
- **Explicit setting validation:** Horizon refuses an explicit display
  when `XAUTHORITY` is missing or relative, when `WAYLAND_DISPLAY` or
  `WAYLAND_SOCKET` (or `MOZ_HEADLESS` / non-`x11` `GDK_BACKEND` for
  Firefox) is set, or when `browser.extra_args` contains conflicting
  display, headless, screenshot, `--disable-gpu`, or `--ozone-platform`
  switches.
- **Verification:** See
  [the architecture decision](../architecture/browser-firefox-display.md),
  [the trust boundary](../review/trust-boundaries/browser-display.md), and
  [the Linux test procedure](../testing/procedures/browser-firefox-display.md).
