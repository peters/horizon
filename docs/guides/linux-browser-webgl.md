# Linux browser WebGL on a private X11 display

Headless Firefox on Linux cannot create WebGL contexts in many builds, and
headless Chromium can fall back to SwiftShader instead of using an X11
graphics driver. On a Linux host (including a headless `horizon home`), you
can give local Firefox and/or Chromium panels a private X11 display without
changing Horizon's own `DISPLAY` or saved settings. For Chromium, Horizon
also adds `--enable-unsafe-swiftshader` so that WebGL works on a display
without a usable hardware or Mesa GL driver.

## Prerequisites

- Linux host running Horizon (`horizon home` or desktop Horizon).
- `xvfb`, `xauth`, and a Mesa or hardware OpenGL driver (`libgl1-mesa-dri`
  on Debian/Ubuntu). Without a GL driver, Chromium can still draw WebGL
  with its SwiftShader fallback.

```bash
sudo apt-get update && sudo apt-get install -y xvfb xauth libgl1-mesa-dri
```

## 1. Create a private X11 user service

Create `~/.config/systemd/user/horizon-browser-x11.service` (replace
`/home/<user>` with your home directory, and pick any unused local display
number such as `:97`):

```ini
[Unit]
Description=Private X11 display for Horizon browser WebGL panels
Before=horizon-home.service

[Service]
Type=simple
UMask=0077
ExecStartPre=/bin/sh -c 'mkdir -p /home/<user>/.horizon/runtime && chmod 700 /home/<user>/.horizon/runtime && rm -f /home/<user>/.horizon/runtime/browser-x11.Xauthority && cookie=$$(od -An -N16 -tx1 /dev/urandom | tr -d " \n") && /usr/bin/xauth -f /home/<user>/.horizon/runtime/browser-x11.Xauthority add :97 . "$$cookie"'
ExecStart=/usr/bin/Xvfb :97 -auth /home/<user>/.horizon/runtime/browser-x11.Xauthority -screen 0 1600x1000x24 -nolisten tcp
Restart=on-failure
RestartSec=2

[Install]
WantedBy=default.target
```

> **Security:** Keep `-nolisten tcp`, directory mode `0700`, and file mode
> `0600` (`UMask=0077`). Any client with access to the same X11 server can
> read windows and inject input. Do not share the display across users or
> trust boundaries.

## 2. Configure `horizon-home.service`

Create `~/.config/systemd/user/horizon-home.service.d/20-browser-x11.conf`:

```ini
[Unit]
Wants=horizon-browser-x11.service
After=horizon-browser-x11.service

[Service]
Environment="HORIZON_FIREFOX_X11_DISPLAY=:97"
Environment="HORIZON_CHROMIUM_X11_DISPLAY=:97"
Environment="XAUTHORITY=/home/<user>/.horizon/runtime/browser-x11.Xauthority"
```

Set only `HORIZON_FIREFOX_X11_DISPLAY` or only
`HORIZON_CHROMIUM_X11_DISPLAY` if you want to enable the private display for
just one engine.

## 3. Enable and restart

```bash
systemctl --user daemon-reload
systemctl --user enable --now horizon-browser-x11.service
systemctl --user restart horizon-home.service
```

## Notes and limits

- **Automation disclosure stays intact:** Both Firefox and Chromium keep
  their configured `automation_disclosure` policy (`navigator.webdriver`
  stays `false` by default) and `firefox_system_access` setting.
- **Firefox sign-in disclosure:** By default Firefox uses `preload_fallback`,
  where `navigator.webdriver` is a script getter that returns `false`. Some
  sign-in pages reject that getter. With `geckodriver` 0.37 or newer, set
  `browser.firefox_system_access: true`. Horizon then starts `geckodriver`
  with `--allow-system-access`, clears the native automation flags and
  reports `common_signals_minimized`. This grants local clients that reach
  the driver port Firefox UI privileges, so enable it only when needed.
- **Chromium software fallback:** With `HORIZON_CHROMIUM_X11_DISPLAY`,
  Horizon adds `--enable-unsafe-swiftshader` once to the Chromium launch
  when `browser.extra_args` does not set it. Chromium uses hardware or
  Mesa GL when available, and SwiftShader software WebGL when the display
  has no usable GL driver. SwiftShader is slower and has a larger attack
  surface; enable this mode only for local panels that need WebGL.
- **Conflicting environment or arguments:** Horizon refuses to start the
  browser if `XAUTHORITY` is missing or relative, if `WAYLAND_DISPLAY` or
  `WAYLAND_SOCKET` (or `MOZ_HEADLESS` / non-`x11` `GDK_BACKEND` for Firefox)
  is set, or if `browser.extra_args` contains conflicting display, headless,
  screenshot, `--disable-gpu`, or `--ozone-platform` switches.
- **Verification:** See
  [the architecture decision](../architecture/browser-firefox-display.md),
  [the trust boundary](../review/trust-boundaries/browser-display.md), and
  [the Linux test procedure](../testing/procedures/browser-firefox-display.md).
