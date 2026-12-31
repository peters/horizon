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
while the board is quiet. A claim poll of the coordination worker that takes no
request does not wake the loop and is not active work. The next pass applies it,
so a quiet home runs one pass for each wait. A credit bucket lets eight
immediate wakes run with no delay and bounds continuous output to about sixty
passes per second.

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
  `browser_*`, `browser_route`, `device_panel`, `machine`, `browser_profile`,
  and Linux `cast` coordination queues on `HostIo`. It claims and answers each
  `browser_route` request, so `list` and `set` do not wait for a window.
- **Window-wake refusals.** It claims `window-wake` requests on a worker thread
  and answers each request with `keep_running_off` because no window exists.
- **Sync v2.** It runs `poll_sync`, publishes `SyncNodeCatalog` with live
  `SyncTerminalHandle` and `SyncBrowserHandle` entries, wakes the publisher on
  terminal output, and applies remote input and prompt actions.
- **Persistence and leases.** It refreshes the active session lease every `2 s`
  and queues `RuntimeState` saves after the `500 ms` debounce.

## Latency capture

A headless home writes the same opt-in capture as a window
(`diagnostics/ui/run-*.log` in the Horizon home). The file
`diagnostics/ui/enabled` starts a capture each time `horizon home run` starts.
The capture stays small on a quiet home:

- The first pass writes one `first_home_tick` line.
- A pass of 16.7 ms or more writes a `slow_home_tick` line. The line gives the
  time of the pass and of its parts in the order of the pass: `prepare`,
  `output`, `host`, `sync`, `panels` and `persist`. A window of five seconds
  writes its first five slow passes and each new maximum.
- A window with a slow pass writes one `home_ticks` summary.
- On Linux, a window with a slow sample writes one `host` line with the
  one-minute load and the `some avg10` share from `/proc/pressure`. A share of
  10 or more writes the line without a slow sample.
- Each new panel writes one `panel=` line with its placement and creation time.

Use the capture to find the cause of a slow home. A slow part shows the code
that held the loop. A `host` line with no slow pass shows a loaded computer.
A capture with neither shows that the delay was not in the home: examine the
network path and the away device. Read the capture with
`python3 scripts/ui-stalls.py`. The procedure is
[desktop-latency-profile](../testing/procedures/desktop-latency-profile.md),
task `UI-06`.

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
5. Refuse the open browser requests and apply the finished panel starts, within
   `2 s`. Then drain terminal output and stop non-agent terminal process groups
   (`Shell`, `Ssh`, and `Command` recorders). See [the decision](#decision).
6. Run `HorizonApp::run_exit_cleanup` to stop watchers and browser panels,
   reconcile agent sessions, save `RuntimeState`, and release the session lease.

## Decision

**Host request queues.** A headless home claims and answers the browser
network route queue on each pass, as a window does. The claim runs on the
`HostIo` worker, and a claim that takes no request does not wake the loop. A
headless home therefore answers `browser_route list` and `browser_route set`
without an open window and does not return `host_timeout`.

A stop applies each finished panel start before it ends the programs of the
panels. A worker opens the terminal of a panel, and a later pass of the loop
attaches it. If the stop comes between the two, the panel has no terminal yet
but its program runs. If the start attaches only at the exit cleanup, the
program gets the hangup of its terminal and no other signal. The recorder
`script` then holds the stop for `2 s`.

Limit: the stop waits not more than `2 s` for the starts. A start that is not
finished then gets no end step.

Limit on macOS: a program that ignores the hangup can continue after the stop.
The stop itself still ends in time. The probable cause is that the stop signals
the process group of the recorder `script`, but the program has its own group.

## Verification

- `headless_ticks_answer_browser_route_requests`: a headless pass claims a
  queued `browser_route list` request from an agent panel and writes its answer
  with the configured route names and kinds. Run
  `cargo test -p horizon-ui --bin horizon headless::tests::headless_ticks_answer_browser_route_requests`.
  A home that does not process the queue times out this test.
- `shutdown_ends_the_program_of_a_panel_that_still_starts`: the program of a
  panel runs and ignores the hangup, but no pass attached its terminal. The stop
  attaches it, ends it and returns in less than `2 s`.
  The test measures the time of the stop, not the end of the program.
- `cargo test -p horizon-ui --bin horizon headless::tests` covers the stop of a
  panel that already has its terminal.
- `cargo test -p horizon-ui --bin horizon home_cli::tests::publish` covers the
  control socket. A second thread reads the metadata during 60 starts, and each
  `ctl.sock` that it sees has the mode `0600`. Boundary cases: a `ctl.new` that
  a crash left does not stop a start, and of four homes that start at the same
  time, one answers and the others get `AlreadyRunning`.
- `home_status_formats_health_and_omits_optional_fields_when_absent`,
  `home_status_read_only_ipc_reports_health_and_preserves_active_pairing_code`,
  and `status_response_round_trips_optional_health_and_preserves_legacy_compatibility`
  cover `horizon home status` over `ctl.sock`, optional `HomeStatusView.health`
  wire compatibility, and preservation of an active pairing code across status
  reads.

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
  `horizon home`, `horizon home status`,
  `horizon home code [--view-and-approve]`, `horizon home devices`,
  `horizon home revoke <device>`, and `horizon home stop` talk to the live home
  process. `horizon home status` reads `ControlRequest::Status` only, prints
  listen addresses, Tailscale state, paired and online device counts, any
  pending restart, and home health, and never issues or cancels a pairing code.
  The name `ctl.sock` appears only when the mode of the socket is `0600`. A
  client refuses a wider mode, so a socket with the mode of the umask would
  stop a client that looks during the start of a home. The home binds the
  socket as `ctl.new` in the same folder, sets the mode and then renames it.
  The file lock `ctl.lock` covers the check for a live home, the bind and the
  rename. Without this lock, the rename could replace the socket of another home
  that starts at the same time. A home removes a `ctl.new` that an earlier home
  left. The name `ctl.new` is not longer than `ctl.sock`, because macOS limits
  the length of a socket path. Limit: a home of an earlier version does not
  take the lock.
- **User service and fallback.** `home_cli/service.rs` and
  `home_cli/service/render.rs` write
  `~/.config/systemd/user/horizon-home.service` on Linux and
  `~/Library/LaunchAgents/io.horizon.home.plist` on macOS. A custom
  `HORIZON_HOME` or `--config` path adds a 12-character SHA-256 suffix to the
  unit name and `launchd` label. Thus separate homes do not overwrite or stop
  each other. If `systemd --user` or `launchd` is not available, `horizon home`
  starts a detached `horizon home run` process in its own process group.
