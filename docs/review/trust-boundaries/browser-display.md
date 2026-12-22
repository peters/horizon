---
applyTo: "crates/horizon-core/src/browser/x11_display.rs,crates/horizon-core/src/browser/mod.rs"
---

# Trust boundary of the local browser X11 display

[The display decision](../../architecture/browser-firefox-display.md)
applies to a Linux host with local browser panels.

## What is untrusted

A page and a browser tool caller can request a page or a browser engine.
Neither one selects an X11 server. The host operator controls an explicit
X11 server, the browser binaries and the X authority file. An incorrect
host setting can send windows to an unintended display. For an automatic
Firefox display, the configuration and the `Xvfb` binary on the host
determine the server.

## What the code guarantees

- Only a matching local engine launch reads its explicit display setting
  (`HORIZON_FIREFOX_X11_DISPLAY` for Firefox, `HORIZON_CHROMIUM_X11_DISPLAY`
  for Chromium). Each accepts a colon and one to five decimal digits with a
  value at most 65535. Launches pass arguments and child environment directly
  without a shell, and never mutate the host process `DISPLAY`.
- Horizon requires an absolute authority path for an explicit display. It
  does not open the file, copy its contents or include the input in a
  validation error.
- Without `HORIZON_FIREFOX_X11_DISPLAY`, a local Linux Firefox launch asks
  `browserctl-core` for a private display when no conflicting launch option
  is present. `browserctl-core` starts Xvfb with `-displayfd`,
  `-nolisten tcp` and a private wildcard cookie file with mode `0600` that
  it creates in the private runtime directory. It passes the display and
  authority only to the spawned WebDriver and browser child and removes
  inherited Wayland and headless variables from that child. It never
  mutates the host environment. A parent-death watchdog stops Xvfb when
  the owning process dies.
- An explicit display does not change the automation disclosure policy.
  The automatic display also keeps that policy. Horizon's default
  `firefox_system_access` is `true`; the migration from version 18 sets it
  once for an existing store, and a version 19 or later store can opt out
  with `false`. With geckodriver 0.37 or newer, the true setting starts
  geckodriver with `--allow-system-access`, clears the native automation
  flags and grants Firefox UI privileges to local clients that reach that
  driver port. Remote sessions keep their own configuration.
- Every local Chromium launch on Linux adds `--enable-unsafe-swiftshader`
  once when `browser.extra_args` does not contain it, with or without an
  X11 display. This permits SwiftShader software WebGL when no usable GL
  driver is available. Remote Chromium, Firefox, Safari and non-Linux
  launches do not get the switch from this path.
- Only a local Chromium launch on an explicit X11 display adds
  `--ignore-gpu-blocklist` once. The GL driver of that display then processes
  page content, also when Chrome has the driver on its blocklist.
- The display does not change the browser profile or its network route.

## What the code does not guarantee

Horizon does not check the owner of an explicit X server, the file
permissions, the X cookie or the graphics driver. Other clients with access
to the same X server can see windows and send input. Use a private display
and a private authority file. Do not share them across trust boundaries.
A display number alone gives no isolation. SwiftShader software rendering
is slower and has a larger attack surface than the host's hardware or Mesa
GL driver. A local client that reaches the geckodriver port can use the
system access granted by the default Firefox setting. Set
`firefox_system_access: false` to refuse that privilege.
