# A local X11 display for Firefox on Linux

## Context

Some [headless Firefox builds](https://bugzilla.mozilla.org/show_bug.cgi?id=1375585)
can draw a 2D canvas but cannot create WebGL contexts. A map or a 3D view
can stay blank. The existing `browser.headless` setting applies to Chromium
as well. A Linux home can have a private X11 server for Firefox without a
desktop for Horizon.

## Decision

The host operator can set `HORIZON_FIREFOX_X11_DISPLAY` in the environment
of the Linux process that owns the panels. The value is a local X11 display
such as `:97`. The operator supplies a private X server, an absolute
`XAUTHORITY` path and a graphics driver. Software rendering is sufficient
when the driver supports the page. Horizon does not start a display server.
The display must stay available until the last Firefox panel closes.

Apply the setting to a copy of the launch configuration for each local
Firefox session. Pass the display as one argument to Firefox. Leave
`DISPLAY`, saved settings, profile selection, other engines and remote
targets alone. This also applies to a duplicate, a restart and an engine
switch. The UI and the browser tools use the same launch path.

Keep the configured automation disclosure policy and `firefox_system_access`
setting unchanged in this mode so Firefox keeps the same disclosure behavior
as headless launches (minimizing common automation signals by default). Do
not change a graphics driver decision or supply graphics information to a
page. An available display alone does not establish WebGL support, hardware
acceleration or permission to use a site.

Without the new setting, keep the current launch behavior. Refuse an
invalid name, a missing authority path or a conflicting launch option
before a browser starts. Let Firefox report a display connection failure.
Do not start a second Firefox on another display. The existing rollback
rule still applies if a change of engine fails.

See the [display trust boundary](../review/trust-boundaries/browser-display.md)
and the [Linux setup and test procedure](../testing/procedures/browser-firefox-display.md).

## Verification

- Run `cargo test -p horizon-core browser::firefox_display` on Linux.
  Only local Firefox gets a display argument. Invalid settings produce
  errors without the input value.
- Use [GL-01 to GL-04](../testing/procedures/browser-firefox-display.md#5-tasks).
  With a compatible driver both graphics contexts draw a triangle and
  return the correct center and corner pixels. The panel keeps the
  configured automation disclosure (`preload_fallback` by default, or
  `common_signals_minimized` when `firefox_system_access` is enabled) and
  does not expose `navigator.webdriver`. A bad display does not open a
  Firefox panel. Chromium can still start. A restart without the setting
  restores the previous launch behavior.
