# A local X11 display for Firefox and Chromium on Linux

## Context

Some [headless Firefox builds](https://bugzilla.mozilla.org/show_bug.cgi?id=1375585)
can draw a 2D canvas but cannot create WebGL contexts. Headless Chromium
can also fall back to SwiftShader software rasterisation or lack WebGL
contexts when a host GPU is available through X11. Chrome 158 disables
the automatic SwiftShader fallback for WebGL, so a Chromium panel on an
X server without a usable GL driver has no WebGL context unless the
browser receives `--enable-unsafe-swiftshader`. A map or a 3D view can
stay blank or expose a software renderer. The existing `browser.headless`
setting applies to both engines at once. A Linux home can have a private
X11 server for local browser panels without a desktop for Horizon.

## Decision

The host operator can set `HORIZON_FIREFOX_X11_DISPLAY` (for local Firefox)
and/or `HORIZON_CHROMIUM_X11_DISPLAY` (for local Chromium) in the
environment of the Linux process that owns the panels. Each value is a
local X11 display such as `:97`. The operator supplies a private X server,
an absolute `XAUTHORITY` path and a graphics driver. Software rendering is
sufficient when the driver supports the page. Horizon does not start a
display server. The display must stay available until the last panel using
it closes.

Apply each setting to a copy of the launch configuration for its matching
local engine. Pass `--display=:<number>` to Firefox, and pass
`DISPLAY=:<number>` plus `--ozone-platform=x11` to the Chromium child
process via `browserctl-core`. Also pass `--enable-unsafe-swiftshader`
once to a Chromium launch in this mode when `browser.extra_args` does not
already contain it. Chromium then uses hardware or Mesa GL when it is
available, and SwiftShader software WebGL when the display has no usable
GL driver. Leave Horizon's own `DISPLAY`, saved settings, profile
selection, headless launches, other engines and remote targets alone.
This also applies to a duplicate, a restart and an engine switch. The UI
and the browser tools use the same launch path.

Keep the configured automation disclosure policy and `firefox_system_access`
setting unchanged in this mode so both Firefox and Chromium keep the same
disclosure behavior as headless launches (minimizing common automation
signals by default). Do not force a graphics driver or supply graphics
information to a page. The Chromium fallback lets the engine choose
SwiftShader only when its normal GL path is unavailable. An available
display alone does not establish WebGL support, hardware acceleration or
permission to use a site.

Without the setting for an engine, keep the current launch behavior.
Refuse an invalid name, a missing authority path or a conflicting launch
option before a browser starts. Let the browser report a display
connection failure. Do not start a second browser on another display. The
existing rollback rule still applies if a change of engine fails.

See the [display trust boundary](../review/trust-boundaries/browser-display.md),
the [Linux setup guide](../guides/linux-browser-webgl.md)
and the [Linux setup and test procedure](../testing/procedures/browser-firefox-display.md).

## Verification

- Run `cargo test -p horizon-core browser::x11_display` on Linux.
  Only the matching local engine gets a display configuration. A local
  Chromium launch has `--enable-unsafe-swiftshader` exactly once. Invalid
  settings produce errors without the input value.
- Use [GL-01 to GL-04](../testing/procedures/browser-firefox-display.md#6-tasks).
  With a compatible driver both graphics contexts draw a triangle and
  return the correct center and corner pixels. On a GPU-less X server,
  Chromium draws them with the SwiftShader renderer. The panel keeps the
  configured automation disclosure (`preload_fallback` by default, or
  `common_signals_minimized` when `firefox_system_access` is enabled) and
  does not expose `navigator.webdriver`. A bad display does not open a
  Firefox panel. Chromium can still start. A restart without the setting
  restores the previous launch behavior.
