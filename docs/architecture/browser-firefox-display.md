# A local X11 display for Firefox and Chromium on Linux

## Context

Some [headless Firefox builds](https://bugzilla.mozilla.org/show_bug.cgi?id=1375585)
can draw a 2D canvas but cannot create WebGL contexts. Headless Chromium
can also fall back to SwiftShader software rasterisation or lack WebGL
contexts when a host GPU is available through X11. Chrome 158 disables
the automatic SwiftShader fallback for WebGL, so a Chromium panel on an
X server without a usable GL driver has no WebGL context unless the
browser receives `--enable-unsafe-swiftshader`. Chrome also puts Mesa
software GL (llvmpipe) on its GPU blocklist. With only the SwiftShader
switch, Chromium therefore draws WebGL with SwiftShader on a display where
Firefox uses Mesa, and an embedded Cloudflare Turnstile widget can refuse
to give a token. A map or a 3D view can stay blank or expose a software renderer. The existing `browser.headless`
setting applies to both engines at once. A Linux home can have a private
X11 server for local browser panels without a desktop for Horizon.

Sign-in pages such as Cloudflare Turnstile also reject a script-defined
`navigator.webdriver` getter. Firefox uses that getter in its preload
fallback when `firefox_system_access` is false or when the installed
geckodriver cannot clear the native automation flags. Geckodriver 0.37
or newer accepts `--allow-system-access` and clears the flags from the
chrome context.

## Decision

Two launch settings remain for an operator-supplied display. The host
operator can set `HORIZON_FIREFOX_X11_DISPLAY` (for local Firefox)
and/or `HORIZON_CHROMIUM_X11_DISPLAY` (for local Chromium) in the
environment of the Linux process that owns the panels. Each value is a
local X11 display such as `:97`. The operator supplies a private X server,
an absolute `XAUTHORITY` path and a graphics driver. Software rendering is
sufficient when the driver supports the page. Apply each setting to a copy
of the launch configuration for its matching local engine. Pass
`--display=:<number>` to Firefox, and pass `DISPLAY=:<number>` plus
`--ozone-platform=x11` to the Chromium child process through
`browserctl-core`. Leave Horizon's own `DISPLAY`, saved settings, profile
selection, other engines and remote targets alone. This also applies to a
duplicate, a restart and an engine switch. The UI and the browser tools use
the same launch path. An explicit display must stay available until the
last panel using it closes.

Without `HORIZON_FIREFOX_X11_DISPLAY`, a local Linux Firefox launch sets
`private_x11_display` on its `browserctl-core` launch configuration. The
driver starts one private Xvfb server for the owning process when the first
such panel starts. Xvfb selects a free display with `-displayfd`, listens
only on the local socket with `-nolisten tcp`, and reads a wildcard
`MIT-MAGIC-COOKIE-1` authority file with mode `0600` in the private runtime
directory. `browserctl-core` passes `DISPLAY`, `XAUTHORITY`,
`GDK_BACKEND=x11` and `MOZ_ENABLE_WAYLAND=0` only to the spawned WebDriver
and browser process, and removes inherited Wayland and headless variables
from that process. The parent-death watchdog stops Xvfb if the owning
process dies. If Xvfb is unavailable, the launch keeps its configured mode
and reports a warning. If `browser.extra_args` already contains a display,
headless or screenshot option, Horizon does not add the automatic display.
This makes local Firefox panels work on a Linux host without a manual
service when `xvfb` and a Mesa driver are installed.

Every local Chromium launch receives `--enable-unsafe-swiftshader` once
when `browser.extra_args` does not already contain it, with or without an
explicit X11 display. Headless Chromium then has software WebGL on a host
without a GPU or display.

A local Chromium launch on an explicit X11 display also receives
`--ignore-gpu-blocklist` once. Chromium then uses the hardware or Mesa GL
driver of that display, as Firefox does, and SwiftShader when the display
has no usable GL driver. The switch does not select a driver, and the page
reads the renderer that draws. The operator who supplies the display also
supplies its driver, so a driver on the blocklist of Chrome is used too.
Headless Chromium has no such display and keeps the blocklist.

`BrowserConfig::default().firefox_system_access` is `true`. A settings
store created below version 19 migrates once to `true`, because the old
default wrote `false` in every saved browser section. An explicit `false`
saved at version 19 or later is kept and selects the preload fallback. With
the default, geckodriver 0.37 or newer clears the native automation flags
and reports `common_signals_minimized`; an older geckodriver rejects the
flag and browserctl retries without it. Mozilla documents
`--allow-system-access` as full system access for any local client that can
reach the driver port. Keep the configured `automation_disclosure` policy
unchanged. Do not force a graphics driver or supply graphics information to
a page. An available display alone does not establish WebGL support,
hardware acceleration or permission to use a site.

For an explicit display setting, refuse an invalid name, a missing authority
path or a conflicting launch option before a browser starts. Let the browser
report a display connection failure. Do not start a second browser on another
display. The existing rollback rule still applies if a change of engine
fails.

When switching a live non-shared browser panel between different engines
(for example Firefox and Chromium), each engine uses its own profile
subdirectory (`<panel_root>/firefox` vs `<panel_root>/chromium`) and
dynamic driver ports. `BrowserPanelState::switch_backend` retires the old
session into `retiring_teardowns` (drained during panel close and board
shutdown), swaps the panel and `SyncBrowserHandle` onto a fresh `FrameSlot`
(causing `BrowserFrameExporter` to start a new H.264 stream with an immediate
key frame), and launches the target engine in parallel instead of blocking on
the old process to exit. Switching back to an engine whose teardown is still
in flight defers via `PendingRelaunch` until that engine releases its profile.

See the [display trust boundary](../review/trust-boundaries/browser-display.md),
the [Linux setup guide](../guides/linux-browser-webgl.md)
and the [Linux setup and test procedure](../testing/procedures/browser-firefox-display.md).

## Verification

- Run `cargo test -p horizon-core browser::backend_switch` and
  `cargo test -p horizon-core browser::x11_display` on Linux.
  `retiring_teardown_of_other_backend_does_not_block_target_backend` verifies
  that a retiring Chromium teardown does not block Firefox from launching in
  parallel while switching back to Chromium still defers until teardown
  completes. `swap_frame_slot_isolates_retiring_frames_and_updates_sync_handle`
  verifies that late frames written by the retiring driver never appear in the
  replacement `FrameSlot` or synced stream, and
  `frame_slot_swap_forces_upload_even_when_sequence_number_matches` verifies
  that the local browser widget uploads the replacement slot's texture even
  when its sequence number matches the retired slot. Only the matching local engine gets
  an explicit display configuration. A local
  Firefox launch without its setting requests the automatic private display,
  unless a conflicting launch argument is present. A local Chromium launch
  has `--enable-unsafe-swiftshader` exactly once, with or without an X11
  display, and `--ignore-gpu-blocklist` exactly once only with one. Invalid
  explicit settings produce errors without the input value.
- Run `cargo test -p horizon-core config_migration` and
  `cargo test -p horizon-core config::tests::firefox_system_access`. Version
  18 stores migrate to `firefox_system_access: true`, and version 19 stores
  keep an explicit `false`.
- Run `cargo test -p browserctl-core --lib process::private_x11` on Linux.
  The private Xvfb server reuses one display in the process, keeps the
  authority file at mode `0600`, and its wildcard cookie matches the
  Xauthority format.
- Use [GL-01 to GL-04](../testing/procedures/browser-firefox-display.md#6-tasks).
  With a compatible driver both graphics contexts draw a triangle and
  return the correct center and corner pixels. A local Linux Firefox panel
  without explicit display settings starts the private display and reports
  `common_signals_minimized` with geckodriver 0.37 or newer. On a GPU-less
  host, headless Chromium draws them with the SwiftShader renderer, and
  Chromium on an explicit display with Mesa reports an llvmpipe renderer. A bad
  explicit display does not open a Firefox panel. Chromium can still start.
