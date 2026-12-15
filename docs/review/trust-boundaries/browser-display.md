---
applyTo: "crates/horizon-core/src/browser/x11_display.rs,crates/horizon-core/src/browser/mod.rs"
---

# Trust boundary of the local browser X11 display

[The display decision](../../architecture/browser-firefox-display.md)
applies to a Linux host with local browser panels.

## What is untrusted

A page and a browser tool caller can request a page or a browser engine.
Neither one selects an X11 server. The host operator controls the environment,
the browser binaries, the X server and the X authority file. An incorrect
host setting can send windows to an unintended display.

## What the code guarantees

- Only a matching local engine launch reads its display setting
  (`HORIZON_FIREFOX_X11_DISPLAY` for Firefox, `HORIZON_CHROMIUM_X11_DISPLAY`
  for Chromium). Each accepts a colon and one to five decimal digits with a
  value at most 65535. Launches pass arguments and child environment directly
  without a shell, and never mutate the host process `DISPLAY`.
- Horizon requires an absolute authority path. It does not open the file,
  copy its contents or include the input in a validation error.
- Both Firefox and Chromium keep their configured automation disclosure
  policy and `firefox_system_access` setting. The display option does not
  grant system access on its own. Remote sessions keep their own
  configuration.
- A local Chromium launch in this mode adds `--enable-unsafe-swiftshader`
  once when `browser.extra_args` does not contain it. This permits
  SwiftShader software WebGL when the X server has no usable GL driver.
  The host operator chooses this mode; headless Chromium, Firefox, Safari
  and remote sessions do not get the switch.
- The display does not change the browser profile or its network route.

## What the code does not guarantee

Horizon does not check the owner of the X server, the file permissions,
the X cookie or the graphics driver. Other clients with access to the
same X server can see windows and send input. Use a private display
and a private authority file. Do not share them across trust boundaries.
A display number alone gives no isolation. SwiftShader software rendering
is slower and has a larger attack surface than the host's hardware or
Mesa GL driver.
