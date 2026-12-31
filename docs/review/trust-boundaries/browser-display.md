---
applyTo: "crates/horizon-core/src/browser/x11_display.rs,crates/horizon-core/src/browser/mod.rs"
---

# Trust boundary of local browser display and Linux GPU selection

[The display and GPU decision](../../architecture/browser-firefox-display.md)
applies to a Linux host with local browser panels.

## What is untrusted

A page and a browser tool caller can request a URL or a browser engine.
Neither one selects an X11 server, a GPU device node, or a Vulkan ICD path.
The host operator controls an explicit X11 server, the browser binaries, the
X authority file, the host GPU drivers, and the Vulkan loader configuration.
An incorrect host display setting can send windows to an unintended display.
For an automatic Firefox display, the configuration and the `Xvfb` binary on
the host determine the server.

## What the code guarantees

- Only a matching local engine launch reads its explicit display setting
  (`HORIZON_FIREFOX_X11_DISPLAY` for Firefox, `HORIZON_CHROMIUM_X11_DISPLAY`
  for Chromium). Each accepts a colon and one to five decimal digits with a
  value at most 65535. Launches pass arguments and child environment directly
  without a shell, and never mutate the host process `DISPLAY`.
- Horizon requires an absolute authority path for an explicit display. It
  does not open the file, copy its contents, or include the input in a
  validation error.
- Without `HORIZON_FIREFOX_X11_DISPLAY`, a local Linux Firefox launch asks
  `browserctl-core` for a private display when no conflicting launch option
  is present. `browserctl-core` starts Xvfb with `-displayfd`,
  `-nolisten tcp`, and a private wildcard cookie file with mode `0600` in
  the private runtime directory. It passes the display and authority only to
  the spawned WebDriver and browser child and removes inherited Wayland and
  headless variables from that child. It never mutates the host environment.
  A parent-death watchdog stops Xvfb when the parent process dies.
- An explicit display, an automatic Firefox display, and automatic headless
  Chromium GPU switches keep the configured automation disclosure policy.
  Horizon's default `firefox_system_access` is `true`; the migration from
  version 18 sets it once for an existing store, and a version 19 or later
  store can opt out with `false`. With geckodriver 0.37 or newer, the true
  setting starts geckodriver with `--allow-system-access`, clears the native
  automation flags, and grants Firefox UI privileges to local clients that
  reach that driver port. Remote sessions keep their own configuration.
- Every local Chromium launch on Linux adds `--enable-unsafe-swiftshader`
  once unless `browser.extra_args` already sets it or sets `--disable-gpu`.
  This permits SwiftShader software WebGL when no usable hardware or Mesa
  driver is available. Remote Chromium, Firefox, Safari, and non-Linux
  launches do not get the switch from this path.
- For a local headless Chromium launch on Linux, `browserctl-core` runs GPU
  and Vulkan checks on the `"browser-driver"` worker thread, never on the UI
  thread. It enables `--use-gl=angle`, `--use-angle=vulkan`, `Vulkan` in
  `--enable-features`, `--disable-vulkan-surface`, and
  `--ignore-gpu-blocklist` only when an accessible non-virtual GPU device
  node (`/dev/dri/renderD*` excluding `vgem` and `vkms`, or `/dev/nvidiactl`
  with `/dev/nvidia[0-9]*`), `libvulkan.so.1`, and a regular non-software
  Vulkan ICD manifest (`<= 64 KiB`) with an existing library file are all
  present and `browser.extra_args` sets no conflicting GPU, ANGLE, GL,
  Vulkan, Ozone, or headless switch. It never adds `--no-sandbox`. If
  startup fails or the startup WebGL probe reports `unavailable`, the driver
  disables automatic Vulkan for the process and retries once with the
  SwiftShader fallback.
- A local Chromium launch on an explicit X11 display adds
  `--ignore-gpu-blocklist` once and does not add the headless Vulkan
  switches.
- The startup WebGL renderer probe runs once on `about:blank` before caller
  navigation, releases its WebGL context at once with `WEBGL_lose_context`,
  fails open to `unreported`, strips control characters, and caps `vendor`
  and `renderer` at 256 Unicode scalar values before `browser_panel` and
  `browser_list` expose `graphics_renderer`.
- Display and GPU selection do not change the browser profile or its network
  route.

## What the code does not guarantee

Horizon does not check the owner of an explicit X server, the file
permissions, the X cookie, or the safety of the host graphics driver. Other
clients with access to the same X server can read windows and send input.
Use a private display and a private authority file, and do not share them
across trust boundaries. Both an explicit Chromium X11 display and automatic
headless Chromium Vulkan acceleration pass `--ignore-gpu-blocklist`, so a
host GL or Vulkan driver on Chrome's GPU blocklist processes page content
unless the operator sets `--disable-gpu` or an explicit ANGLE backend in
`browser.extra_args`. SwiftShader software rendering is slower and has a
larger attack surface than a supported hardware driver. A local client that
reaches the geckodriver port can use the system access granted by the default
Firefox setting. Set `firefox_system_access: false` to refuse that privilege.
