# Local X11 display, headless GPU acceleration, and renderer reporting on Linux

## Context

Some [headless Firefox builds](https://bugzilla.mozilla.org/show_bug.cgi?id=1375585)
can draw a 2D canvas but cannot create WebGL contexts. Headless Chromium
(`--headless=new`) on Linux uses the Ozone `headless` platform, which selects
SwiftShader software rasterisation by default even when the host has an
accessible hardware GPU and Vulkan driver. Protected pages, such as pages with
an embedded Cloudflare Turnstile widget, can reject SwiftShader as an
automation signal even when `automation_disclosure` is
`common_signals_minimized` (`navigator.webdriver` is `false`). Chrome 158 also
disables the automatic SwiftShader fallback for WebGL unless the browser
receives `--enable-unsafe-swiftshader`, and Chrome puts Mesa software GL
(`llvmpipe`) on its GPU blocklist. A map or a 3D view can stay blank or expose
a software renderer. The existing `browser.headless` setting applies to both
engines at once, and a Linux home can run without a desktop for Horizon.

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
enough when the driver supports the page. Apply each setting to a copy
of the launch configuration for its matching local engine. Pass
`--display=:<number>` to Firefox, and pass `DISPLAY=:<number>` plus
`--ozone-platform=x11` to the Chromium child process through
`browserctl-core`. Leave Horizon's own `DISPLAY`, saved settings, profile
selection, other engines and remote targets alone. This also applies to a
duplicate, a restart and an engine switch. The UI and the browser tools use
the same launch path. An explicit display must stay available until the
last panel that uses it closes.

Without `HORIZON_FIREFOX_X11_DISPLAY`, a local Linux Firefox launch sets
`private_x11_display` on its `browserctl-core` launch configuration. The
driver starts one private Xvfb server for the process when the first
such panel starts. Xvfb selects a free display with `-displayfd`, listens
only on the local socket with `-nolisten tcp`, and reads a wildcard
`MIT-MAGIC-COOKIE-1` authority file with mode `0600` in the private runtime
directory. `browserctl-core` passes `DISPLAY`, `XAUTHORITY`,
`GDK_BACKEND=x11` and `MOZ_ENABLE_WAYLAND=0` only to the spawned WebDriver
and browser process, and removes inherited Wayland and headless variables
from that process. The parent-death watchdog stops Xvfb if the parent
process dies. If Xvfb is unavailable, the launch keeps its configured mode
and reports a warning. If `browser.extra_args` already contains a display,
headless or screenshot option, Horizon does not add the automatic display.
This makes local Firefox panels work on a Linux host without a manual
service when `xvfb` and a Mesa driver are installed.

Every local Chromium launch on Linux receives `--enable-unsafe-swiftshader`
once when `browser.extra_args` does not already contain it or `--disable-gpu`,
with or without an explicit X11 display. Headless Chromium then has software
WebGL on a host without a GPU or display.

For a local headless Chromium launch on Linux (`HORIZON_CHROMIUM_X11_DISPLAY`
unset and `headless` true), `browserctl-core` checks for hardware Vulkan
support on the `"browser-driver"` worker thread so no device open or file read
runs on the Horizon UI thread. The check requires:

- an accessible hardware GPU device node (a read/write `/dev/dri/renderD*`
  node other than virtual `vgem` or `vkms`, or read/write `/dev/nvidiactl`
  with `/dev/nvidia[0-9]*`);
- `libvulkan.so.1` in the active dynamic library search paths; and
- a regular Vulkan ICD manifest file of at most 64 KiB (`VK_DRIVER_FILES` or
  `VK_ICD_FILENAMES` when set, otherwise standard loader directories) that is
  not a software ICD (`lvp`, `lavapipe`, `swiftshader`) and whose
  `library_path` resolves to a regular file.

When all three conditions hold and `extra_args` sets no conflicting GPU,
ANGLE, GL, Vulkan, Ozone, or headless switch (and does not disable `Vulkan`,
`DefaultANGLEVulkan`, or `VulkanFromANGLE` in `--disable-features`),
`browserctl-core` adds `--use-gl=angle`, `--use-angle=vulkan`, `Vulkan` in
`--enable-features`, `--disable-vulkan-surface`, and `--ignore-gpu-blocklist`.
It merges `Vulkan` into an existing `--enable-features` switch instead of
adding a duplicate switch, and it never adds `--no-sandbox`. Because
`browserctl-core` owns this check, Horizon UI panels, `horizon home`, the
browser tools, the standalone CLI plan runner, and profile hosts share the
same behavior. If Chromium fails to start with the automatic Vulkan switches,
or if the startup WebGL probe on `about:blank` reports `unavailable`, the
driver disables automatic Vulkan for the process and retries once with the
SwiftShader fallback.

A local Chromium launch on an explicit X11 display receives
`--ignore-gpu-blocklist` once and does not receive the headless Vulkan
switches. Chromium then uses the hardware or Mesa GL driver of that display,
as Firefox does, and SwiftShader when the display has no usable GL driver. The
operator who supplies the display also supplies its driver, so a driver on the
blocklist of Chrome is used too.

At local browser startup, `browserctl-core` runs one read-only WebGL probe on
the initial `about:blank` document before caller navigation and releases the
probe context at once with `WEBGL_lose_context`. The sanitized result (`kind`:
`hardware`, `software`, `unavailable`, or `unreported`, plus optional `vendor`
and `renderer` strings bounded to 256 characters) appears as
`graphics_renderer` next to `automation_disclosure` in `browser_panel` and
`browser_list`. A probe error fails open to `unreported`, remote sessions
report `unreported`, and older manifests without the field read as
`unreported`.

`BrowserConfig::default().firefox_system_access` is `true`. A settings
store created below version 19 migrates once to `true`, because the old
default wrote `false` in every saved browser section. An explicit `false`
saved at version 19 or later is kept and selects the preload fallback. With
the default, geckodriver 0.37 or newer clears the native automation flags
and reports `common_signals_minimized`; an older geckodriver rejects the
flag and browserctl retries without it. Mozilla documents
`--allow-system-access` as full system access for any local client that can
reach the driver port. Keep the configured `automation_disclosure` policy
unchanged. Do not supply fake graphics strings to a page. An available display
or GPU device alone does not establish WebGL support or permission to use a
site.

For an explicit display setting, refuse an invalid name, a missing authority
path or a conflicting launch option before a browser starts. Let the browser
report a display connection failure. Do not start a second browser on another
display. The existing rollback rule still applies if a change of engine
fails.

When a live non-shared browser panel switches between different engines
(for example Firefox and Chromium), each engine uses its own profile
subdirectory (`<panel_root>/firefox` vs `<panel_root>/chromium`) and
dynamic driver ports. `BrowserPanelState::switch_backend` moves the old
session into `retiring_teardowns` (drained at panel close and board
shutdown), swaps the panel and `SyncBrowserHandle` onto a fresh `FrameSlot`
(so `BrowserFrameExporter` starts a new H.264 stream with an immediate
key frame), and starts the target engine in parallel without a wait for
the old process to exit. A switch back to an engine whose teardown is still
in flight waits through `PendingRelaunch` until that engine releases its
profile.

See the [display trust boundary](../review/trust-boundaries/browser-display.md),
the [Linux setup guide](../guides/linux-browser-webgl.md)
and the [Linux setup and test procedure](../testing/procedures/browser-firefox-display.md).

## Verification

- Run `cargo test -p horizon-core browser::backend_switch`,
  `cargo test -p horizon-core browser::x11_display`, and
  `cargo test -p horizon-core blocked_browser_startup_never_stalls_the_calling_thread`
  on Linux. `retiring_teardown_of_other_backend_does_not_block_target_backend`
  checks parallel cross-engine switches,
  `swap_frame_slot_isolates_retiring_frames_and_updates_sync_handle` checks
  `FrameSlot` isolation, and
  `frame_slot_swap_forces_upload_even_when_sequence_number_matches` checks
  replacement texture upload. `blocked_browser_startup_never_stalls_the_calling_thread`
  proves that `BrowserPanelState::start` returns on the UI thread while driver
  startup waits on a named pipe. Only the matching local engine gets an
  explicit display configuration. A local Firefox launch without its setting
  requests the automatic private display unless a conflicting launch argument
  is present. A local Chromium launch has `--enable-unsafe-swiftshader`
  once, and `--ignore-gpu-blocklist` from `x11_display` only with an explicit
  display. Invalid explicit settings produce errors without the input value.
- Run `cargo test -p browserctl-core --lib process::linux_gpu` and
  `cargo test -p browserctl-core --lib graphics` on Linux.
  A headless Chromium launch adds Vulkan ANGLE switches only when a non-virtual
  hardware GPU node, `libvulkan.so.1`, and a resolved non-software Vulkan ICD
  manifest exist and no conflicting `extra_args` are present. Named-pipe
  manifest paths are rejected without a wait, and existing `--enable-features`
  values merge without a duplicate switch.
- Run `cargo test -p horizon-core config_migration` and
  `cargo test -p horizon-core config::tests::firefox_system_access`. Version
  18 stores migrate to `firefox_system_access: true`, and version 19 stores
  keep an explicit `false`.
- Run `cargo test -p browserctl-core --lib process::private_x11` on Linux.
  The private Xvfb server reuses one display in the process, keeps the
  authority file at mode `0600`, and writes a valid wildcard Xauthority cookie.
- Use [GL-01 to GL-05](../testing/procedures/browser-firefox-display.md#6-tasks).
  With a compatible driver both graphics contexts draw a triangle and
  return the correct center and corner pixels. On a Linux host with a hardware
  GPU and Vulkan ICD, headless Chromium reports `graphics_renderer.kind` equal
  to `hardware`; without a usable hardware GPU or Vulkan ICD it falls back to
  SwiftShader (`software`), and on an explicit X11 display with Mesa it reports
  an `llvmpipe` or hardware GL renderer. A bad explicit display does not open a
  panel.
