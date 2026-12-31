# Linux browser WebGL, hardware GPU acceleration, and private X11 displays

Headless Firefox on Linux cannot create WebGL contexts in many builds, and
stock headless Chromium on Linux selects SwiftShader software WebGL by default
even when a hardware GPU is installed. Horizon starts a private X11 display
for local Firefox panels on Linux when `HORIZON_FIREFOX_X11_DISPLAY` is not
set. On a Linux host with an accessible hardware GPU and a hardware Vulkan
driver, Horizon also enables Vulkan ANGLE hardware acceleration for local
headless Chromium panels automatically and keeps `--enable-unsafe-swiftshader`
as a fallback when no usable hardware GPU or Vulkan driver exists.

## Automatic hardware GPU for headless Chromium

When `HORIZON_CHROMIUM_X11_DISPLAY` is not set, the browser driver thread
checks whether the Linux host exposes:

- an accessible hardware GPU device (`/dev/dri/renderD*` excluding virtual
  `vgem` and `vkms`, or `/dev/nvidiactl` with `/dev/nvidia*`);
- `libvulkan.so.1` in the dynamic library search paths; and
- a non-software Vulkan ICD manifest (for example NVIDIA, AMD RADV, or Intel
  ANV, not Mesa `lvp` / `lavapipe` or SwiftShader) whose library file exists.

When all three items are present and `browser.extra_args` sets no conflicting
GPU, ANGLE, GL, Vulkan, Ozone, or headless switch, the launch adds
`--use-gl=angle`, `--use-angle=vulkan`, `Vulkan` in `--enable-features`,
`--disable-vulkan-surface`, and `--ignore-gpu-blocklist`.

- Read `graphics_renderer` next to `automation_disclosure` in `browser_panel`
  or `browser_list` to examine whether a panel uses `hardware`, `software`
  (such as SwiftShader or Mesa `llvmpipe`), `unavailable`, or `unreported`.
- To opt out of automatic headless Vulkan switches for a host, add an explicit
  switch such as `--use-angle=swiftshader` or `--disable-gpu` to
  `browser.extra_args`.
- If the host has no hardware GPU or Vulkan ICD, or if Vulkan startup reports
  WebGL unavailable, Chromium falls back to SwiftShader software WebGL.

## Prerequisites

- Linux host with Horizon (`horizon home` or desktop Horizon).
- `libvulkan1`, `libgl1` (which provides `libGLX.so.0` for NVIDIA's
  `libGLX_nvidia.so.0` Vulkan ICD), and the host's hardware Vulkan ICD package
  (for example the NVIDIA driver userspace libraries or `mesa-vulkan-drivers`
  for AMD and Intel GPUs) for hardware-accelerated headless Chromium.
- `xvfb` and a Mesa or hardware OpenGL driver (`libgl1-mesa-dri` on
  Debian and Ubuntu) for local Firefox WebGL. Without a GL or Vulkan driver,
  Chromium can still draw WebGL with its SwiftShader fallback.
- `geckodriver` 0.37 or newer for native Firefox automation disclosure
  (`common_signals_minimized`). Older versions use `preload_fallback`, and
  some sign-in pages reject it.

```bash
sudo apt-get update && sudo apt-get install -y xvfb libgl1 libgl1-mesa-dri libvulkan1 mesa-vulkan-drivers
```

No systemd unit is needed for the automatic Firefox display or for headless
Chromium hardware Vulkan. Horizon starts one private Xvfb server for local
Firefox panels in the process, selects a free display, keeps an authority file
with mode `0600` in the private runtime directory, and passes the display and
authority only to the browser and WebDriver child. Xvfb listens only on the
local socket with `-nolisten tcp`. If `Xvfb` is not installed, Firefox keeps
its configured headless launch and reports a warning.

## Optional explicit display

Set `HORIZON_FIREFOX_X11_DISPLAY` and/or `HORIZON_CHROMIUM_X11_DISPLAY` in the
environment of the Linux process that owns the panels when you want an
operator-supplied X server instead. Each value is a local display such as
`:97`; set an absolute `XAUTHORITY` path for that server.

```ini
[Service]
Environment="HORIZON_FIREFOX_X11_DISPLAY=:97"
Environment="HORIZON_CHROMIUM_X11_DISPLAY=:97"
Environment="XAUTHORITY=/home/<user>/.horizon/runtime/browser-x11.Xauthority"
```

If you use a systemd user service for the X server, keep `-nolisten tcp`,
directory mode `0700`, and all authority files at mode `0600`. Any client with
access to the same X11 server can read windows and send input. Do not share
the display across users or trust boundaries. An explicit display must stay
available until the last panel that uses it closes.

## Notes and limits

- **Automatic Firefox display:** Without `HORIZON_FIREFOX_X11_DISPLAY`, local
  Firefox panels on Linux use the private display when `Xvfb` is available.
  Conflicting display, headless, or screenshot options in `browser.extra_args`
  stop the automatic display.
- **Firefox sign-in disclosure:** `browser.firefox_system_access` defaults to
  `true`, also for settings stores that migrate from version 18. Horizon then
  starts `geckodriver` with `--allow-system-access`, clears the native
  automation flags, and reports `common_signals_minimized`. This grants local
  clients that reach the driver port Firefox UI privileges. Set
  `browser.firefox_system_access: false` to use `preload_fallback`, where
  `navigator.webdriver` is a script getter that returns `false`. Some sign-in
  pages reject that getter.
- **Chromium software fallback:** Every local Chromium launch on Linux gets
  `--enable-unsafe-swiftshader` once unless `browser.extra_args` sets it or
  sets `--disable-gpu`. SwiftShader is slower and has a larger attack surface.
- **Chromium GL driver on an explicit display:** With
  `HORIZON_CHROMIUM_X11_DISPLAY`, Chromium runs on that X11 display and gets
  `--ignore-gpu-blocklist` once instead of the headless Vulkan switches. It
  uses the hardware or Mesa GL driver of the display, and SwiftShader only
  when there is none. Some pages, for example pages with an embedded
  Cloudflare Turnstile widget, can refuse a SwiftShader renderer. Read
  `graphics_renderer` in `browser_panel` to see the active renderer.
- **Explicit setting validation:** Horizon refuses an explicit display when
  `XAUTHORITY` is missing or relative, when `WAYLAND_DISPLAY` or
  `WAYLAND_SOCKET` (or `MOZ_HEADLESS` or a non-`x11` `GDK_BACKEND` for
  Firefox) is set, or when `browser.extra_args` contains conflicting display,
  headless, screenshot, `--disable-gpu`, or `--ozone-platform` switches.
- **Verification:** See
  [the architecture decision](../architecture/browser-firefox-display.md),
  [the trust boundary](../review/trust-boundaries/browser-display.md), and
  [the Linux test procedure](../testing/procedures/browser-firefox-display.md).
