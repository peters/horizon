# Home workstation with no window

This document describes the run loop in `crates/horizon-ui/src/app/headless.rs`
and `crates/horizon-ui/src/app/headless/tick.rs`.
The run loop operates `HorizonApp` on a home workstation with no display server,
no window, and no GPU device.

## Why `App::logic` alone is not enough

In a window with a display, `HorizonApp::logic_pass` in
`crates/horizon-ui/src/app/undrawn.rs` runs only after at least one drawn frame.
That pass answers terminal queries and reads agent work ledgers while the window
is hidden or not presented. It omits session bootstrap, Sync v2, host queues,
panel restarts, SSH reconnects, and `RuntimeState` saves.

A home workstation with no window never draws a frame. Its loop must therefore
run the full state pass of `HorizonApp` instead of `logic_pass` alone.

## How the loop runs

`HeadlessHomeRunner` builds `egui::Context::default()` and `HorizonApp` without
`DISPLAY`, `WAYLAND_DISPLAY`, or `eframe::run_native`. It registers a repaint
callback on the `egui::Context` that wakes a `Condvar`. It also arms `Undrawn`
so the first unread event of any terminal wakes the same `Condvar` at once.

Each iteration runs `HorizonApp::step_headless_tick` inside `Context::run_logic`
with an unfocused root viewport. Between iterations, the thread waits on the
`Condvar` until a wake arrives, a scheduled timer expires, or the stop handle
signals an exit. The maximum wait is `50 ms` while work is active and `200 ms`
while the board is quiet. A credit bucket lets eight immediate wakes run with
no delay and bounds continuous output to about sixty passes per second.

## What each pass runs

Each pass of `HorizonApp::step_headless_tick` runs these functions:

- **Session startup and recovery.** It polls off-thread agent session bootstrap.
  If a saved exact session ID is not on disk, it neutralizes that resume and
  opens the board without a dialog. If another live Horizon process holds the
  session lease, `HeadlessHomeRunner::bootstrap` refuses to start.
- **Terminal and browser state.** It drains PTY events into each `Terminal`
  grid, answers terminal queries (`DSR` and `DA`), updates titles and working
  directories, and drains browser session events.
- **Agents and attention.** It polls `WorkStore` turn ledgers, title claims,
  working-status indicators, and dynamic session bindings on worker threads.
- **Machines and SSH.** It refreshes the remote host catalog, reconciles watched
  remote `tmux` sessions through `MachineWatch`, runs port forwards, and
  schedules SSH `tmux` reconnects.
- **Host request queues.** It publishes a `LiveHostLease` and processes
  `browser_*`, `device_panel`, `machine`, `browser_profile`, and Linux `cast`
  coordination queues on `HostIo`.
- **Window-wake refusals.** It claims `window-wake` requests on a worker thread
  and answers each request with `keep_running_off` because no window exists.
- **Sync v2.** It runs `poll_sync`, publishes `SyncNodeCatalog` with live
  `SyncTerminalHandle` and `SyncBrowserHandle` entries, wakes the publisher on
  terminal output, and applies remote input and prompt actions.
- **Persistence and leases.** It refreshes the active session lease every `2 s`
  and queues `RuntimeState` saves after the `500 ms` debounce.

## What the loop omits

The loop omits all display and GPU operations:

- Creation of an operating-system window or event loop (`winit` and `eframe`).
- Selection of a `wgpu`, Vulkan, OpenGL, or Metal adapter and surface.
- Widget layout, glyph rasterization, shape tessellation, and texture uploads.
- System clipboard writes (`OSC 52` payloads are drained and discarded) and
  desktop notification commands (`notify-send` and `osascript`).

## Shutdown order

When `HeadlessStopHandle::stop` or the stop flag signals an exit, the `Condvar`
wakes at once and `HeadlessHomeRunner::shutdown` runs these bounded steps:

1. Release the `LiveHostLease` file so external MCP tools send no new requests
   to this process.
2. Cancel queued `device_panel` reveal waits.
3. Stop `SyncController` within `1.5 s` to remove transient mirror panels before
   the final board save.
4. Flush queued `SettingsIo` writes within `2 s`.
5. Drain terminal output and stop non-agent terminal process groups (`Shell`,
   `Ssh`, and `Command` recorders).
6. Run `HorizonApp::run_exit_cleanup` to stop watchers and browser panels,
   reconcile agent sessions, save `RuntimeState`, and release the session lease.

## The `horizon home` command and user service

`crates/horizon-ui/src/home_cli/` connects `HeadlessHomeRunner` to
`SyncHomeService` for a node with no display (`SYNC-51`):

- **`horizon home run`.** `home_cli/daemon.rs` loads `Config`, records `node_id`
  one time in `settings.sqlite` when `sync.node_id` is empty, starts
  `HeadlessHomeRunner` and `SyncHomeService`, and attaches `SyncHomeService` to
  `SyncController` so `HorizonApp::poll_sync` publishes the board through the
  single loopback `SyncPublisher`. It ignores `SIGHUP` and stops cleanly on
  `SIGTERM`, `SIGINT`, or a `stop` control request.
- **Local control socket.** `home_cli/ipc.rs` listens on
  `<horizon_root>/home-ctl/ctl.sock` (`0700` folder, `0600` socket) so
  `horizon home`, `horizon home code [--view-and-approve]`,
  `horizon home devices`, `horizon home revoke <device>`, and
  `horizon home stop` talk to the live home process.
- **User service and fallback.** `home_cli/service.rs` and
  `home_cli/service/render.rs` write
  `~/.config/systemd/user/horizon-home.service` on Linux and
  `~/Library/LaunchAgents/io.horizon.home.plist` on macOS. A custom
  `HORIZON_HOME` or `--config` path adds a 12-character SHA-256 suffix to the
  unit name and `launchd` label. Thus separate homes do not overwrite or stop
  each other. If `systemd --user` or `launchd` is not available, `horizon home`
  starts a detached `horizon home run` process in its own process group.
