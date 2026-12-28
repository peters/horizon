# Keep blocking work off the UI thread

This guide tells you which work must not run on the UI thread of Horizon, and
how to move it to a worker thread. Use it when you write or review code in
`horizon-ui`, or code in `horizon-core` that `horizon-ui` calls during a frame.

## How eframe and egui run

Horizon draws its window with eframe and egui 0.37 (see `Cargo.lock`). The
facts below come from the source of that version.

- One thread runs the window. `main` calls `run_native_with_keyboard_observer`
  ([`native_app.rs`](../../crates/horizon-ui/src/native_app.rs)), and the
  winit event loop runs on that thread. This guide calls it the UI thread.
- eframe calls `App::ui` on the UI thread in each pass of a frame. A frame
  is one call of `Context::run_ui`. It usually has one pass. When code calls
  `request_discard`, egui discards the pass and runs one more, up to
  `Options::max_passes` (2 by default). Thus, one frame can call `App::ui` two
  times. eframe calls `App::logic` before each call of `App::ui`, and it calls
  `logic` alone for a window that draws no frame:
  [the pass of a window that draws no frame](#the-pass-of-a-window-that-draws-no-frame)
  is below. eframe runs `BridgeApp`
  ([`device_request_pump.rs`](../../crates/horizon-ui/src/app/device_request_pump.rs)),
  which locks a mutex and calls `logic` and `ui` of `HorizonApp`
  ([`app/mod.rs`](../../crates/horizon-ui/src/app/mod.rs)).
- egui is an immediate mode library. Each frame lays out, reads input for and
  paints the full interface again. egui keeps no widget objects between frames.
- Thus, a call that waits on the UI thread stops all of the window. No panel
  paints, and no key or click gets an answer.
- Frames run only when something asks for one. Input events ask for a frame.
  Code asks with `ctx.request_repaint()` (the next frame) or
  `ctx.request_repaint_after(duration)` (a frame after at most `duration`).
- While panels are open and show no new output, Horizon asks for a frame
  after 100, 250 or 500 ms, or after 1 s. The time increases while the board
  stays quiet (`finalize_frame` in
  [`app/lifecycle.rs`](../../crates/horizon-ui/src/app/lifecycle.rs)).
  Thus, a result that a worker thread sends can wait up to 1 s. If no code asks for a
  frame, the result waits for the next input. A worker thread must ask for a frame.
- `egui::Context` is cheap to clone: each clone refers to the same data. It is
  `Send + Sync`. A worker thread can keep a clone and call
  `request_repaint()`. eframe then wakes the UI thread.

### First output in a quiet conversation

A visible local conversation can ask for its next frame before the
regular poll. Once the delay reaches 250 ms, the frame sets a request
bit on the terminal. The event source puts the event in the channel
before it sets the unread bit. The side that sets the second bit asks
for one frame. Both bits clear together before the next drain. The
ordinary event wake for a window without frames stays independent.
See [CV-50a](../testing/procedures/conversation-view.md#66-performance)
and `terminal::wake::tests::echo_wake_fires_once_when_drawn_and_armed`.

## The pass of a window that draws no frame

A window that the desktop does not show gets no frame. On Wayland, a redraw
waits for a frame callback, and the compositor sends none for a surface that it
does not present. A hidden or minimized window gets no frame either. The work
below needs no paint step, so Horizon runs it in `App::logic`
(`HorizonApp::logic_pass` in
[`app/undrawn.rs`](../../crates/horizon-ui/src/app/undrawn.rs)).

- **eframe calls `logic` in place of a frame.** When code asks for a repaint
  and no frame runs, eframe runs a pass that calls only `logic`. On Wayland,
  eframe runs that pass 250 ms after the request (`MISSED_REDRAW_TIMEOUT`). For
  a window that winit reports as minimized or hidden, eframe runs it at once
  and at most once per 100 ms.
- **The pass before a frame returns at once.** `logic` also runs before each
  `ui`. `logic_pass` checks that `cumulative_frame_nr` increased since the last
  `ui` while `input.time` stayed unchanged, so no work runs twice in one shown
  frame.
- **What runs in `logic_pass`.**
  1. Attach `OutputWake` to each terminal that has none yet.
  2. Apply finished outcomes of `HostIo` (`apply_browser_host_io`).
  3. Poll claimed `window_wake` requests and, while hidden, queue the 2 s
     session lease heartbeat (`keep_lease_of_hidden_window`) and apply finished
     lease answers from the session writer.
  4. Drain unread terminal events (`process_unread_output`) so terminal queries
     receive answers, titles and exit statuses update, and OSC 52 clipboard
     text stays queued until a drawn frame. Undrawn passes do not query child
     working directories (`current_cwd`).
  5. Refresh agent attention states and send due desktop notifications
     (`refresh_attention`), scheduling one 600 ms follow-up after terminal
     output, a 400 ms settle wake only while a plain title settles, and one
     100 ms follow-up while an initial agent work-ledger read runs.
- **Bounded fast wake for terminal events.** Waiting 250 ms on Wayland stalls
  programs that query the terminal. `AtOnce` sends `TERMINAL_WAKE_PASS` through
  the winit `EventLoopProxy`, and `user_event` in
  [`native_app.rs`](../../crates/horizon-ui/src/native_app.rs) runs
  `DeviceRequestBridge::pass_on_ui_thread` directly on the UI thread. A credit
  bucket (`CALL_MS = 16`, `AHEAD_MS = 128`) allows an initial burst of 8 calls
  and then bounds wakes to roughly 60 per second; when full, `ctx.request_repaint()`
  falls back to eframe.

## Work that must not run on the UI thread

Do not do the work below on the UI thread. Each item can wait for an unknown
time, or uses a lot of CPU.

- File I/O. This includes `fsync` (`File::sync_all`, `sync_data`), `rename`,
  directory syncs and file locks (`flock`, `File::lock`).
- A wait for a lock that another thread can hold during I/O. A `Mutex::lock`
  is a wait when a worker thread holds the same mutex while it writes or calls a
  service.
- Network calls: HTTP, provider APIs, WebDriver and DNS lookups.
- A start of a process, or a wait for a process: `docker`, `ssh`, `git` and
  others. `Command::output` and `Command::status` wait for the process to end.
- The keychain and other OS credential stores. A locked store can show an
  unlock prompt and wait for the person.
- `thread::sleep`, `JoinHandle::join`, `Receiver::recv` and
  `Receiver::recv_timeout`. Use `try_recv` or `try_iter` on the UI thread.
- Heavy CPU work, for example the parse of a large log or the decode or
  encode of an image.

### Incidents

On 2026-10-10, a writeback stall on the full machine froze the Horizon window
for seconds at a time, during the stop and resume of a Hetzner cloud. On
2026-10-11, the same stall froze the window for 5 to 10 s when a new RunPod
cloud started. That day, one `fsync` took 0.2 to 2.8 s. In the two
incidents, the UI thread called `fsync` for the preparation of a cloud
deployment and the save of cloud panel sessions.
[#1436](https://github.com/peters/horizon/pull/1436) moved them to worker
threads.

The coordination files of browser MCP requests are the same type of work. The
claims, manifest stamps, audits and results take file locks, write manifests
and call `fsync`.
[#1469](https://github.com/peters/horizon/pull/1469) moved the claims to one
ordered worker thread, and
[#1489](https://github.com/peters/horizon/pull/1489) moved the stamps, audits
and results to the same worker thread. This guide also covers the request and
result half of the same work: the recovery claims and answers, the provider
usage, catalog, cloud offer and cloud request results, and the manifest owner
read of each remote panel.

## Tracked background work

Every worker thread that `HorizonApp` owns must register its work in one
`BackgroundWork` registry (`crates/horizon-core/src/background_work.rs`). Three
clauses define the rule.

- **Census (R1).** Each unit of work that leaves the UI thread holds a
  `WorkTicket` from one `BackgroundWork` registry. Do not call raw
  `std::thread`, `tokio::spawn`, `tokio::task::spawn_blocking`,
  `tokio::runtime::Builder`, `rayon`, or `crossbeam::scope` in the guarded UI
  modules.
- **Order (R2).** A worker thread ends each job that wakes the UI with
  `WorkTicket::finish`. That method delivers the result, calls the wake
  callback, and then drops the ticket to decrease `in_flight`. A worker thread
  must not write this order by hand.
- **Periodic gates (R3).** A time gate that starts ticketed work must use
  `PeriodicGate` (`due`, `due_since`, `is_due`, or `remaining`). Tests call
  `BackgroundWork::force_gates_due` so idle settle helpers cross each time gate
  without a sleep.

### What the source guard checks

The source guard `crates/horizon-ui/tests/background_work_guard.rs` reads the
production code of every `crates/*/src` crate in the workspace. It parses each
file with the `syn` parser. The parser gives the structure of the file: the
items, the function bodies, the strings and comments, the generic arguments
and the comparisons. The guard then examines the tokens of each parsed
function body.

The guard removes a node as test-only when the node has a `cfg` attribute that
needs `test`: `cfg(test)`, `cfg(all(..))` with a part that needs `test`, or
`cfg(any(..))` where each part needs `test`. A node is an item, a statement, a
field, an enum variant, a match arm, or a field of a struct literal or of a
struct pattern. The parser gives the end of the node. Each other attribute
(`cfg(not(test))`, `cfg(any(test, feature = "x"))`, `cfg_attr(test, ..)`)
removes nothing. A test-only attribute in a different position (a call
argument, a function parameter, an inner `#![cfg(test)]`, the tokens of a
macro invocation) also removes nothing, and the guard reads that code as
production code.

The guard does not read a file whose path is a test path (`tests/`,
`*_tests/`, `tests.rs`, `*_tests.rs`, `test_support.rs`), unless a production
`mod` declaration names that file.

The guard makes one claim. In each scanned file, each hit is in exactly one
site, and each site with a hit has exactly one table row that gives the exact
number of hits in that site.

- **Hit.** A hit is one matched token of a parsed function body. A raw-spawn hit is one use of a thread
  or runtime constructor (`thread::spawn`, `thread::Builder`, `thread::scope`,
  `tokio::spawn`, `tokio::task::spawn_blocking`, `tokio::runtime::Builder`,
  `rayon`, `crossbeam::scope`), also through an imported name or alias. A
  method call `.spawn(..)` with an argument is also a raw-spawn hit, unless
  its first argument is a `WorkSource::` path. A wall-clock hit is one
  `elapsed()`, one `duration_since` call, one subtraction from
  `Instant::now()`, or one comparison that contains a time name. The parser
  decides which `<` and `>` are comparisons. One
  expression can give two hits, thus a hit count is not a count of timers.
- **Site.** A site is a file together with a site name. The site name is the
  list of the `mod`, `trait` and `impl` headers around the function, then the
  outermost function, for example `impl LocalCloneDriver / fn poll` or
  `impl Drop for Worker / fn drop`. The complete `impl` header is part of the
  name, with its generic parameters and its `where` clause. A `cfg` attribute
  on a function or on a header is part of the name. A line number is not part
  of the name. A function, a closure or an `impl` block in a function body
  belongs to that outermost function. A `macro_rules!` body is one site. The
  items of a scope that are not functions (a `const`, a `static`, a macro
  invocation) are one site with the name `<outside fn>`. `impl` blocks with the same header share one scope.

The guard fails in each of these cases:

- A site has hits and no row.
- The count in a row is different from the number of hits in its site. A
  second private timer in a listed function changes the count. A migrated
  timer in a function with two timers also changes the count.
- A row names a site that has no hits.
- Two rows name one site, a row has no reason, or the number of rows or the
  total of hits in a table is different from its asserted number.
- Two functions in one file have the same site name, and that site has hits.
- A `use` statement is a glob import or a re-export of a thread module or a
  thread constructor.
- A file does not parse, or the parser keeps a part of a file as plain
  tokens.

The guard applies the claim with three rules.

- **G1 (UI spawns).** In `crates/horizon-ui/src/app/**`, `dir_picker/**`,
  `conversation_view/image_cache/**`, and `G1_EXTRA_FILES`, the raw-spawn hits
  must agree with `G1_ALLOWLIST`.
- **G2 (Workspace classification).** In every other `crates/*/src` file, the
  raw-spawn hits must agree with `G2_CLASSIFIED`, which also gives each site
  its class (`Ticketed`, `PanelOutput`, or `NotWindow`). The registry file
  `background_work.rs` must agree with `REGISTRY_SPAWN_SITES`.
  The capture worker of `horizon-desktop-host` has class `NotWindow`.
  Both transport modes use the same worker.
  It runs in a separate foreground process. It sends no result or
  repaint request to a Horizon window. The guard counts two hits at
  `start_capture`, one builder and one spawn.
  `DirectDesktop::connect` starts the SSH worker for a conversation.
  It handles grants only. `LocalDirectDesktop::spawn` manages a local
  grant after **Open here**. Both sites have class `PanelOutput` and
  two hits each.
  `DirectViewer::connect` starts one worker for each direct desktop grant.
  The two hits have class `PanelOutput`. The worker connects, checks the
  certificate and decodes the pictures. Closing the panel cancels the
  workers without a wait on the UI thread.
- **G3 (Wall-clock gates).** In every G1 UI file, every `horizon-core` file
  that has a `Ticketed` site, every `horizon-core` file that names
  `BackgroundWork`, `WorkSource`, `WorkTicket` or `PeriodicGate`,
  `G3_EXTRA_CORE_FILES`, and `background_work.rs` outside `impl PeriodicGate`,
  the wall-clock hits must agree with `G3_ALLOWLIST`. Each row has a reason.

To see the sites and hits of the current tree, run
`cargo test -p horizon-ui --test background_work_guard -- --ignored --nocapture dump_real_tree_sites`.

### Stated limits of the source guard

The parser gives the structure of a file. It does not give types, values or
the call graph. Thus the guard does not prove the cases below. Runtime checks,
Rust types or the review cover them. The test
`stated_limits_of_the_source_scan` keeps the first four cases as
examples that pass.

- **A changed timer or thread with the same count.** A row gives a site and a
  count. If an edit replaces a listed timer with a different timer in the same
  function, the count stays the same and the guard passes. The same is true
  for a thread start. The review must read each change to a listed function.
- **A time check in a shape that is not a hit.** The scan finds a comparison
  only when the expression contains `Instant::now()`, a `Duration` or interval
  name, or a time name such as `now`, `deadline`, `next_due`, `retry_at`,
  `last_*` or `next_*`. A comparison between two time values with other names
  is not a hit. A time check that uses only `min`, `max` or `match` is not a
  hit.
- **A time check or a thread start behind a call.** A call to a function in
  an unscanned file, or to a function that has its own row, is not a hit in
  the caller. Thus a function can start a thread or check an interval through
  a helper, and only the helper is a site.
- **A method that starts a thread with a different shape.** A `.spawn(..)`
  call whose first argument is a `WorkSource::` path is not a hit, because the
  scan cannot see the type of the receiver. A thread-start method that has no
  argument or a name that is not in `SPAWN_METHODS` is not a hit.
- **Thread and runtime crates that are not in the list.** The scan knows
  `std::thread`, `tokio`, `rayon` and `crossbeam`. A different executor crate
  or an `extern crate` alias is not a hit.
- **Files outside the scope.** G3 does not scan a file that is not in its
  scope list above. The scan does not read a file whose path is a test path
  when only a test-only `mod` declaration names it. The guard finds a `mod`
  declaration in a parsed file. It does not find a module that a macro or an
  `include!` adds.
- **The meaning of `cfg`.** The guard does not evaluate a `cfg` predicate. It
  removes only a node that cannot be in a build without `test`. It keeps the
  code for each platform and each feature, also when a build does not have
  that code.
- **The tokens of a macro invocation.** The parser does not read the tokens
  of a macro invocation (`vec![..]`, `assert!(..)`, `tokio::select! {..}`).
  The guard reads them as a flat token list. There a token rule, not the
  parser, separates a comparison from a generic argument list, and a
  `#[cfg(test)]` attribute removes nothing.
- **Macro expansion and generated code.** The guard does not expand
  `macro_rules!` invocations, procedural macros or `include!`. A
  `macro_rules!` body in a scanned file is a site, but the scan does not know
  where the macro is used.
- **R2 delivery order.** The guard cannot trace whether an arbitrary
  closure calls `request_repaint()` only inside `WorkTicket::finish`. Unit
  tests and runtime `IdleWindow::close` check this order.
- **Per-job tickets on service loops.** G1 and G2 check thread creation through
  `BackgroundWork::spawn_service`, not every channel send into that loop.
  Migrated job structs hold a required `WorkTicket` field so the compiler
  enforces it.
- **External dependency crates.** The scan reads workspace crates under
  `crates/*/src` only. External engines (`alacritty_terminal`,
  `browserctl-core`, `appctl-vnc`, `castctl-airplay`, `smithay-clipboard`,
  `zbus-secret-service-keyring-store`, `wgpu`, `winit`) are outside the scan;
  panel engines are `PanelOutput` by design and runtime idle tests inspect
  `ctx.repaint_causes()`.
- **Non-thread callbacks and `request_repaint_after` poll loops (G4).** The
  scan does not flag OS wake callbacks or `request_repaint_after` calls that do
  not compare wall-clock time, because animations, caret blink, toasts, and
  idle backoff also use `request_repaint_after`. Runtime idle-repaint tests
  catch sub-second repaints on an idle board.

### Register a new worker thread

1. If no current variant fits, add a variant to `WorkSource` in
   `crates/horizon-core/src/background_work.rs`.
2. Pass a clone of the `BackgroundWork` registry to the worker constructor.
3. For a one-shot thread, start the thread with `background.spawn` or
   `background.spawn_joinable`.
   Result: The registry starts the thread with one `WorkTicket` in flight.
4. For a service loop thread, start the thread with `background.spawn_service`.
5. Before you send a job to a service loop, call `background.begin(source)` on
   the UI thread.
6. Put the returned `WorkTicket` in that job.
7. On the worker thread, end each job that wakes the UI with
   `ticket.finish(deliver, wake)`.
   Result: The result enters the channel and `request_repaint()` runs before
   `in_flight` decreases.
8. On the worker thread, end each quiet job with `ticket.finish_quiet()`.
9. If a periodic check starts ticketed work, check the interval with
   `PeriodicGate::due`, `due_since`, `is_due`, or `remaining`.
10. Run `cargo test -p horizon-ui --test background_work_guard`.
    Result: The guard passes with zero unclassified spawns, zero unguarded
    wall-clock gates, and zero stale or inexact table rows.

## Patterns

Use these patterns. Each pattern names code that uses it.

### A worker thread and a channel

1. Copy the inputs that the work needs from the app state.
2. Start a thread with the inputs, a `Sender` and a clone of the
   `egui::Context`.
3. Keep the `Receiver` on the app state.
4. On the worker thread, send the result.
5. On the worker thread, call `ctx.request_repaint()` after the send.
6. On each frame, read the `Receiver` with `try_recv`.
7. Apply each result that came.
8. If the result has not come and `try_recv` returns
   `TryRecvError::Disconnected`, treat it as a failure. The thread stopped
   before it sent its result, for example after a panic. A worker thread that sent
   its result and then ended also disconnects the channel. Thus, do not let a
   disconnect after the result replace that result.

Examples:

- [Image destination sign-in](../../crates/horizon-ui/src/app/cloud_panel/production/creation/publishing/state.rs) starts the platform URL handler on a worker thread. A separate receiver reports its result and requests a repaint. Its error does not replace the metadata error. A scope change discards its pending result.
- `prepare` and `Pending::next` in
  [`preparation/job.rs`](../../crates/horizon-ui/src/app/cloud_panel/production/preparation/job.rs),
  and `poll_cloud_preparations` in
  [`preparation.rs`](../../crates/horizon-ui/src/app/cloud_panel/production/preparation.rs).
- The repository check of a new cloud in
  [`creation_job.rs`](../../crates/horizon-ui/src/app/cloud_panel/production/creation_job.rs).
  `poll_cloud_creation` also asks for a frame after 100 ms while it waits.

### State of the work on the app

The UI must know what runs, so that it does not start the same work two
times and does not apply an old result.

- Keep a busy value on the app. `prepare_production_deployment` returns early
  while a preparation or a provider check runs for the same cloud. The card
  shows **Preparing** and offers no action.
- Give each request a generation number. Increase it when the person makes a
  new choice, or when the board or session changes. Drop a result whose
  generation is not the current one.
- Record which session or board started the work. `poll_cloud_creation`
  cancels the work when the active session is not the session that started it.
- A fence tells a worker thread to wait for earlier work on its own thread. The
  preparation of a deployment takes the fence of a running session save
  (`fence` in
  [`session_record.rs`](../../crates/horizon-ui/src/app/cloud_panel/production/session_record.rs))
  and waits for it on the worker thread, not on the UI thread.

### One ordered worker thread

If writes must stay in order, use one worker thread with a job queue. Do not
start one thread for each write.

- `SettingsIo` in
  [`app/settings_io.rs`](../../crates/horizon-ui/src/app/settings_io.rs) runs
  every settings save and reload in order on its `"horizon-settings"` worker
  thread. For each request, the worker sends its answer, wakes the
  `egui::Context` with `request_repaint()`, and then clears its in-flight
  counter.
- `CredentialWorkbench` in
  [`workbench.rs`](../../crates/horizon-core/src/remote_browser_credential/workbench.rs)
  owns the OS credential store on one thread. The UI sends commands, and
  `poll` reads the events.
- `SessionStore` in
  [`session_store/writer.rs`](../../crates/horizon-core/src/session_store/writer.rs)
  writes saved boards and session lease heartbeats or releases in order on one
  worker thread. `ActiveSession` marks a lease as held (`lease_written`) only
  after a write succeeds and clears it if a write or heartbeat fails.
- `DesktopSink` in
  [`notify/sink.rs`](../../crates/horizon-core/src/notify/sink.rs) resolves and
  starts `notify-send` or `osascript` on its `"desktop-notification"` worker
  thread with a 5 s timeout, `AttentionState` in
  [`app/attention.rs`](../../crates/horizon-ui/src/app/attention.rs) reads
  `WorkStore` turn ledgers on its `"agent-attention"` worker thread, and
  `ConversationWorker` in
  [`panel/conversation/worker.rs`](../../crates/horizon-core/src/panel/conversation/worker.rs)
  builds `ConversationDocument` snapshots on its `"horizon-conversation"` worker
  thread with a bounded queue (`CONVERSATION_WORKER_QUEUE_LIMIT`) and per-panel
  coalescing. On the UI thread, `extract_grid_snapshot` in
  [`panel/conversation/extract.rs`](../../crates/horizon-core/src/panel/conversation/extract.rs)
  holds the terminal lock only to copy at most
  `CONVERSATION_MAX_SNAPSHOT_ROWS` (2,048) trailing grid rows and at most
  `CONVERSATION_MAX_LOCK_CELLS` (100,000) cells (`conversation_lock_row_budget`)
  in one pass, and runs all anchor hashing, column-resize reflow matching
  (bounded to `CONVERSATION_PARSE_WINDOW`, 2,000 logical lines, with a
  monotonic restart on miss), and logical-line joining outside the lock.
- `HostIo` in
  [`browser_host_io.rs`](../../crates/horizon-ui/src/app/browser_host_io.rs)
  does the work on the browser coordination files. #1489 added its first jobs.
  Its worker thread runs the jobs in the order that the UI sends them, and
  the UI applies the outcomes in the same order. A job that must not
  write for a replaced board, for example a claim, takes a board fence when
  the UI sends it. Before it writes, the job checks the fence. If the board
  was replaced, the job writes nothing.
- Horizon reads the size of a dropped editor file on that worker too.
  `queue_dropped_editor_file`
  ([`file_drop/editor_panels.rs`](../../crates/horizon-ui/src/app/file_drop/editor_panels.rs))
  records the drop that the frame resolved in `pending_editor_drops`, and it
  queues the read of `editor_panel_size_for_file`. One panel for each file opens
  on the frame that applies its size, in the order the person dropped the
  files. A read that applies after a board replacement opens no panel. A file
  that is not there opens its panel with the default size.

### One claim at a time, and one answer per request

A job that the UI sends on each tick can queue one job per tick. Do not send
one while a job of the same kind still runs. Record the start on the app
state, and clear it when the outcome of the job applies.

- `claim_provider_usage` in
  [`browser_provider_usage.rs`](../../crates/horizon-ui/src/app/browser_provider_usage.rs)
  and `claim_recovery_requests` in
  [`browser_recovery.rs`](../../crates/horizon-ui/src/app/browser_recovery.rs)
  claim only while their guard is clear. A slow disk cannot queue one claim per
  tick.
- `claim_device_requests` in
  [`device_requests/claim.rs`](../../crates/horizon-ui/src/app/device_requests/claim.rs)
  claims the Device panel requests of this host, and `write_device_answer`
  writes each answer. Both are jobs of the coordination worker. The frame or
  the request pump applies each request a claim took, in claim order, and
  answers it. A claim removes the request file, so the host keeps each request
  it took: a request that no frame applies is answered with `host_shutdown`
  before an exit or a session switch flushes the worker, or with
  `request_expired` when its deadline passed. The watcher of an unpresented
  host wakes while a claim, a request it took or an answer is outstanding, so
  all three settle with no frame. The claim job also reads the manifest that a
  browser capture judges, so the frame that takes the capture reads no file.
- `refresh_remote_recovery_scope` reads the manifest owner of each remote panel
  in one job. `scope_reading` holds while that read runs. A read that fails
  keeps the scope that the last good read recorded, and a successful read that
  finds no owner clears the record.

Answer a request on the worker, and only once. A request that was claimed is
answered from the state in memory. A write that fails, because a lock waits
longer than its bound, keeps the result: a later frame writes it again, at most
every 250 ms, until the request's deadline. A retry cannot answer twice,
because the write of a result removes the request file.

- `publish_host_usage_result` in
  [`browser_provider_usage.rs`](../../crates/horizon-ui/src/app/browser_provider_usage.rs)
  and `answer_recovery` in
  [`browser_recovery.rs`](../../crates/horizon-ui/src/app/browser_recovery.rs)
  write the answer of a usage, catalog, cloud offer, cloud or recovery request
  with one worker write. The write that follows finds no request file and writes
  nothing.
- `RefusedAnswers` in
  [`answer_retries.rs`](../../crates/horizon-ui/src/app/answer_retries.rs)
  holds the results that the worker could not write. One write of a refused
  answer runs at a time, so a disk that stays busy queues no retry per frame. An
  answer whose deadline passed is dropped with a warning: the agent has its own
  timeout for that request.
- The agent request polls of the cloud cards (`poll_cloud_create_requests`,
  `poll_cloud_delete_requests`, `poll_cloud_companion_requests` and
  `answer_cloud_list_requests`) run on the UI thread and only build the answer
  there. Each one hands the answer to `publish_host_usage_result`, with
  `answer_result` in `create_agent.rs`, `delete_agent.rs` and
  `companions/agent.rs`.
- A cloud command (`exec.rs`) runs on its own thread, which answers the queue
  there. No UI path of it reaches the queue.
- The cloud offer poll answers each request once. Its deadline bounds the wait
  for the prices. The poll takes no lock of its own.

The browser request pumps send their file and slot work to these two threads.
A create that names a remote target reads its OS-store values on the workbench
thread (`request_value` in
[`browser_remote_credentials.rs`](../../crates/horizon-ui/src/app/browser_remote_credentials.rs)).
Each frame polls the answer and does not wait for it. The create leases its
provider slot as a job of the coordination worker thread, and it opens its
panel only after the lease applies
([`browser_remote_slots.rs`](../../crates/horizon-ui/src/app/browser_remote_slots.rs)).
A starting create also reads its manifest as a job of that thread, at most
every 250 ms, and each frame judges the snapshot that it holds. A duplicate
create reads the source manifest in the ordered job that starts it, so no
frame reads it and no other job waits for it.

### A bounded queue

If the UI can send a job on each frame, put a limit on the queue.
`TransferWorker::submit` in
[`native_app/transfer.rs`](../../crates/horizon-ui/src/native_app/transfer.rs)
refuses a job when four jobs wait. It also refuses a job from an earlier
generation. Its four threads do not keep the jobs in order.

### A delete that stays wanted until its job runs

A close must not wait for the disk. A transcript file is workspace data, so its
removal takes file I/O. Put the delete on the coordination worker, and keep the
local ids whose delete is queued in a set. The job removes the files only while
its id is still in that set.

- `delete_closed_transcript` in
  [`transcript_deletes.rs`](../../crates/horizon-ui/src/app/transcript_deletes.rs)
  queues the delete of the transcript of the panel that just closed.
- `keep_restored_transcripts` and `keep_transcripts_of_saved_board` drop the
  deletes of the panels that a restored board carries again. A restore marks the
  panels of its saved board before any wait of an exit or of a replacement can
  run the queued deletes. Thus, a restored panel never loses its transcript,
  also when the disk is slow.

### Cancellation

Give long work a cancellation token, and cancel it when its result has no
use. The repository check of a new cloud keeps a
`horizon_cloud::Cancellation` in `CancelOnDrop`. When the pending creation is
dropped, the work stops at its next check.

### A bounded wait at exit

Give work that saves data a bounded time to finish before the process
exits. The exit must not wait for an unknown time. If the work does not
finish in that time, Horizon exits without it, and the data is not saved or
not durable.

- `poll_shutdown_progress` in
  [`lifecycle/shutdown.rs`](../../crates/horizon-ui/src/app/lifecycle/shutdown.rs)
  runs on the frames of the exit and does not wait for worker threads. Before the
  exit, it queues the last session save. The session writer thread makes it
  durable, and the frames of the exit check for it. The window shows
  **Closing Horizon…**. The exit waits up to `MAX_SHUTDOWN_WAIT` (10 s)
  for the panels, for each cloud session save (`cloud_sessions_recorded`), for
  the session writer and for a save of a parked cloud draft's record
  (`draft_store::Store`).
  If the browsers did not stop in that time, it stops them by force, which
  can take 3 s more. Then it waits up to 2 s (`EXIT_FLUSH`) for the jobs of
  the browser coordination worker thread. The window paints during these waits.
- Before that wait, the exit waits for companion access removals and saved
  session deletions, with no time limit. The window still paints.
- A synchronous wait at exit, for example in `run_exit_cleanup`, must also
  have a time limit. The window cannot paint during that wait.

## Work that can stay on the UI thread

- Changes to the app state in memory.
- Reads of data in memory that the UI thread owns, or that a worker thread gives to
  it through a channel.
- `Mutex::try_lock`, which returns at once when the lock is held. The UI then
  shows the old data, or tries again on a later frame. Do not loop on
  `try_lock`. A file lock is different: the open of the lock file is file I/O.
  The lock of a terminal grid is an example. The reader thread of the panel
  holds it while it parses, and it reads the PTY again under that lock. This
  read does not block, but it is I/O. Thus, a click on **Allow** or **Deny**
  at the home does one `try_lock` (`CONV-130`). When the grid is busy, the
  click sends nothing and the controls stay. Only an answer from an away
  device waits for the grid, on the thread of the publisher.
- A short `Mutex::lock`, but only when no thread holds that mutex during I/O,
  a process or a wait.

## Review checklist

Use this list for each PR that changes `horizon-ui`, or `horizon-core` code
that `horizon-ui` calls during a frame.

- [ ] No new path from `App::ui` does file I/O or starts a process. File I/O
  includes opens, reads, writes, `sync_all`, `rename` and a file lock that
  waits. A process includes `std::process::Command`.
- [ ] No new `lock()` on the UI thread uses a mutex that a worker thread holds during
  I/O, a network call or a credential store call.
- [ ] No new `recv`, `recv_timeout`, `join` or `sleep` runs on the UI thread,
  except a bounded wait at exit.
- [ ] Each worker thread starts through `BackgroundWork` and ends each job that
  wakes the UI with `WorkTicket::finish`.
- [ ] Each time gate that starts ticketed work uses `PeriodicGate`.
- [ ] The UI drops a result from an earlier generation, session or board.
- [ ] The UI shows a busy state, and a second request of the same work is
  refused or merged.
- [ ] Writes that must stay in order use one ordered worker thread.
- [ ] Work that saves data can finish in the bounded exit wait. The PR
  says what is not saved when the wait ends first.
- [ ] A test proves that the UI call returns while the I/O waits.

## Test

Write a regression test that stops the fake I/O and measures the UI call.

1. Make the I/O wait. Use one of these methods:
   - Replace the file with a named pipe (`mkfifo`). A read of a named pipe
     waits until a writer opens it.
   - Hold the lock in the test, for example the file lock or the mutex that
     the code takes.
   - Give the worker thread a job that waits on a channel until the test sends a
     value.
2. Before the call, start a release thread. The thread waits for a signal
   from the test with `recv_timeout` and a time limit that is longer than the
   limit of step 6, for example 10 s. Then it releases the I/O.
   Result: If the UI call waits for the I/O, the release thread releases it
   after the time limit. The call returns, and the test fails at step 6. The
   test does not wait forever.
3. Record `Instant::now()`.
4. Call the UI function, for example the poll function of the frame.
   Result: The call returns while the I/O still waits.
5. Send the signal to the release thread before the first assertion.
   Result: The worker thread can end, also when an assertion fails.
6. Assert that the call took less than a limit, for example 2 s.
7. Assert the busy state.
8. Assert that the UI did not apply the result yet.
9. Join the release thread.

The examples below show how to make the I/O wait. They release the I/O only
after the call, so a new test must also start the release thread of step 2.

- `a_record_that_does_not_answer_never_stalls_the_frame_that_deploys` in
  [`preparation/tests.rs`](../../crates/horizon-ui/src/app/cloud_panel/production/preparation/tests.rs)
  uses a named pipe.
- `blocked_persistence_never_blocks_submission_and_stale_completions_are_discarded`
  in
  [`native_app/transfer.rs`](../../crates/horizon-ui/src/native_app/transfer.rs)
  holds the worker thread on a channel. It also makes sure that the UI drops results
  of an earlier generation.
- `a_held_recovery_lock_never_stalls_the_frame_that_claims` in
  [`browser_recovery/tests.rs`](../../crates/horizon-ui/src/app/browser_recovery/tests.rs)
  holds the file lock of a coordination queue from a helper thread that releases
  it on a signal, as step 2 requires. It also checks that the claim runs on the
  worker and that the request is still answered.
- `a_held_read_never_stalls_the_drop_frame` in
  [`file_drop/editor_panels/tests.rs`](../../crates/horizon-ui/src/app/file_drop/editor_panels/tests.rs)
  drops a file that is a named pipe and releases it from a helper thread. It
  checks that the frame that takes the drop returns, that the panel opens after
  the read, and that the panel has the size of the file.

## Known UI-thread work

This work still runs on the UI thread. Do not copy it into new code.

- The read of the content of an editor panel when the panel opens: `spawn_editor`
  ([`panel/spawn.rs`](../../crates/horizon-core/src/panel/spawn.rs)) calls
  `MarkdownEditor::open`, which reads the file. A dropped file is sized on the
  coordination worker, but this read of its content still runs on the frame
  that opens its panel.
- The save of a recovered startup board (`save_recovered_startup_runtime_state`
  in [`persistence.rs`](../../crates/horizon-ui/src/app/persistence.rs)) writes
  and renames the session file on the UI thread, without a sync. While the
  session writer thread writes that session, the save is refused, and the
  startup prompt offers to try again. The session
  auto-save queues the board for the session writer thread
  ([`writer.rs`](../../crates/horizon-core/src/session_store/writer.rs)) and
  does not write.
- `poll_config_reload`, which `process_frame_inputs` in
  [`app/lifecycle.rs`](../../crates/horizon-ui/src/app/lifecycle.rs) calls,
  reads the metadata of the settings store at most every 2 s. It skips while the
  Settings panel is open or `SettingsIo` is busy. When the modification time
  differs from the last known write, it queues a reload on the settings thread.
- `Choices::set` writes and renames its file on the UI thread. A worker thread
  makes the file durable
  ([#1491](https://github.com/peters/horizon/pull/1491)). With **Keep my choice
  for this repository** selected, a cloud start and **Open on This PC** call it
  (`keep` in
  [`new_workspace.rs`](../../crates/horizon-ui/src/app/cloud_panel/production/new_workspace.rs)).
  The **Forget** link calls it too
  ([`new_workspace/choice.rs`](../../crates/horizon-ui/src/app/cloud_panel/production/new_workspace/choice.rs)).
- Some cloud card paths read the cloud record from disk under a lock that
  they take with `try_lock`. They do not wait for the lock, but the read
  itself is file I/O.
- A session switch and the restore of a cloud prototype board wait on the
  UI thread for up to 2 s (`EXIT_FLUSH`) until the jobs of the browser
  coordination worker thread end (`finish_browser_host_io_before_replacement` in
  [`browser_host_io.rs`](../../crates/horizon-ui/src/app/browser_host_io.rs)).
  The window does not paint during this wait.
- Two synchronous waits at exit have no time limit. `on_exit` in
  [`app/mod.rs`](../../crates/horizon-ui/src/app/mod.rs) waits until the
  companion access removals are saved. `run_exit_cleanup` joins the worker thread of
  a saved session deletion. The other synchronous waits in
  `run_exit_cleanup` have a time limit, for example 10 s for the casting
  teardown on Linux, 2 s for the browser coordination worker thread and 10 s
  for the session writer thread. Each
  wait has its own limit, so together they can take longer.
