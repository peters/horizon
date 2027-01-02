//! Windowless home run loop (`SYNC-51` foundation).
//!
//! Runs [`HorizonApp`] without a display server, window, or GPU renderer so a
//! headless home workstation keeps session startup, PTY event draining, agent
//! session and attention tracking, machine watching, host MCP queues, Sync v2
//! publication and input handling, periodic `RuntimeState` autosave, and
//! bounded exit cleanup identical to a windowed host.

mod grid_fit;
mod tick;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use egui::{Context, Pos2, RawInput, Rect, ViewportId};
use horizon_core::browser::manifest;
use horizon_core::browser::manifest::live_host::LiveHostLease;
use horizon_core::{
    Config, SessionOpenDisposition, SessionStore, StartupChooser, StartupDecision, StartupPromptReason, WindowConfig,
};

use super::HorizonApp;
use crate::input::ObservedKeyboardInputs;

/// Lifecycle phase observed during one [`HorizonApp::step_headless_tick`] pass.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HeadlessTickPhase {
    #[default]
    Starting,
    Running,
    ShuttingDown,
}

/// Default maximum wait between ticks while startup, output, sync, or host I/O is active.
pub(crate) const DEFAULT_ACTIVE_TICK_INTERVAL: Duration = Duration::from_millis(50);

/// Default maximum wait between ticks when the board and background workers are idle.
#[allow(dead_code)]
pub(crate) const DEFAULT_IDLE_TICK_INTERVAL: Duration = Duration::from_millis(200);

/// Default bounded wait for `SyncController::shutdown_bounded` during headless exit.
#[allow(dead_code)]
pub(crate) const DEFAULT_SYNC_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(1_500);

const WINDOW_WAKE_POLL_INTERVAL: Duration = Duration::from_millis(250);
const SETTINGS_SHUTDOWN_WAIT: Duration = Duration::from_secs(2);
const BURST_CREDIT_MS: i64 = 16;
const BURST_MAX_AHEAD_MS: i64 = 8 * BURST_CREDIT_MS;

/// Errors returned while bootstrapping a headless home before its run loop starts.
#[allow(dead_code)]
#[derive(Debug, thiserror::Error)]
pub(crate) enum HeadlessHomeError {
    #[error("failed to prepare startup session: {0}")]
    PrepareStartup(horizon_core::Error),
    #[error("failed to open headless session: {0}")]
    OpenSession(horizon_core::Error),
    #[error("another Horizon instance already holds a live session for {config_path}")]
    LiveSessionConflict { config_path: String },
}

/// Pacing, manifest-root, and teardown bounds for [`HeadlessHomeRunner`].
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub(crate) struct HeadlessHomeOptions {
    pub active_tick_interval: Duration,
    pub idle_tick_interval: Duration,
    pub sync_shutdown_timeout: Duration,
    /// Optional explicit manifest/runtime queue root. `None` resolves
    /// `HORIZON_BROWSER_ROOT` when set, or `session_store.home().root()`.
    pub manifest_root: Option<PathBuf>,
    /// The wake list panels of a start after a planned restart, armed for the
    /// seed wake before the restore starts the first panel.
    pub restart_seed_panels: Vec<String>,
}

impl Default for HeadlessHomeOptions {
    fn default() -> Self {
        Self {
            active_tick_interval: DEFAULT_ACTIVE_TICK_INTERVAL,
            idle_tick_interval: DEFAULT_IDLE_TICK_INTERVAL,
            sync_shutdown_timeout: DEFAULT_SYNC_SHUTDOWN_TIMEOUT,
            manifest_root: None,
            restart_seed_panels: Vec::new(),
        }
    }
}

/// Summary of one deterministic [`HorizonApp::step_headless_tick`] pass.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HeadlessTickOutcome {
    pub phase: HeadlessTickPhase,
    pub had_panel_output: bool,
    pub sync_activity: bool,
    pub active: bool,
}

#[allow(dead_code)]
impl HeadlessTickOutcome {
    #[must_use]
    pub(crate) const fn is_startup_complete(self) -> bool {
        matches!(self.phase, HeadlessTickPhase::Running)
    }

    #[must_use]
    pub(crate) const fn is_shutting_down(self) -> bool {
        matches!(self.phase, HeadlessTickPhase::ShuttingDown)
    }
}

#[derive(Default)]
struct WakeSchedule {
    woken: bool,
    earliest_due: Option<Instant>,
}

#[derive(Default)]
struct WakeShared {
    stop: AtomicBool,
    schedule: Mutex<WakeSchedule>,
    condvar: Condvar,
}

impl WakeShared {
    fn request_after(&self, delay: Duration) {
        let mut schedule = self.schedule.lock().unwrap_or_else(PoisonError::into_inner);
        if delay.is_zero() {
            if !schedule.woken {
                schedule.woken = true;
                self.condvar.notify_all();
            }
            return;
        }
        let now = Instant::now();
        let due = now.checked_add(delay).unwrap_or(now);
        if schedule.earliest_due.is_none_or(|current| due < current) {
            schedule.earliest_due = Some(due);
            self.condvar.notify_all();
        }
    }

    fn clear_before_tick(&self, now: Instant) {
        let mut schedule = self.schedule.lock().unwrap_or_else(PoisonError::into_inner);
        schedule.woken = false;
        if schedule.earliest_due.is_some_and(|due| due <= now) {
            schedule.earliest_due = None;
        }
    }

    fn signal_stop(&self) {
        self.stop.store(true, Ordering::Release);
        let mut schedule = self.schedule.lock().unwrap_or_else(PoisonError::into_inner);
        schedule.woken = true;
        self.condvar.notify_all();
    }

    fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}

/// Thread-safe handle that stops a [`HeadlessHomeRunner`] and wakes its condvar immediately.
#[allow(dead_code)]
#[derive(Clone, Default)]
pub(crate) struct HeadlessStopHandle {
    shared: Arc<WakeShared>,
}

impl std::fmt::Debug for HeadlessStopHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HeadlessStopHandle")
            .field("stopped", &self.is_stopped())
            .finish()
    }
}

#[allow(dead_code)]
impl HeadlessStopHandle {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn stop(&self) {
        self.shared.signal_stop();
    }

    #[must_use]
    pub(crate) fn is_stopped(&self) -> bool {
        self.shared.is_stopped()
    }
}

/// Windowless runner owning a [`HorizonApp`], its `egui::Context`, and its wake condvar.
#[allow(dead_code)]
pub(crate) struct HeadlessHomeRunner {
    ctx: Context,
    app: HorizonApp,
    options: HeadlessHomeOptions,
    manifest_root: PathBuf,
    live_host_lease: Option<LiveHostLease>,
    stop_handle: HeadlessStopHandle,
    started_at: Instant,
    last_window_wake_check: Option<Instant>,
    last_observed_counts: (usize, usize),
    burst_booked_ms: i64,
    ticks: Arc<AtomicU64>,
    shut_down: bool,
}

#[allow(dead_code)]
impl HeadlessHomeRunner {
    /// Bootstraps a headless home from `config` and `session_store` with no display server.
    ///
    /// # Errors
    ///
    /// Returns [`HeadlessHomeError`] when the stored session index cannot be read,
    /// when another live Horizon instance already holds the session lease, or when
    /// creating or resuming the target session fails.
    pub(crate) fn bootstrap(
        config: &Config,
        config_path: PathBuf,
        session_store: SessionStore,
        options: HeadlessHomeOptions,
    ) -> Result<Self, HeadlessHomeError> {
        let startup = session_store
            .prepare_startup(config)
            .map_err(HeadlessHomeError::PrepareStartup)?;
        Self::with_startup(config, config_path, session_store, startup, options)
    }

    /// Constructs a headless home from an explicit [`StartupDecision`] with no display server.
    ///
    /// # Errors
    ///
    /// Returns [`HeadlessHomeError`] if `startup` reports a live session conflict or
    /// if opening a recoverable fallback session fails.
    pub(crate) fn with_startup(
        config: &Config,
        config_path: PathBuf,
        session_store: SessionStore,
        startup: StartupDecision,
        options: HeadlessHomeOptions,
    ) -> Result<Self, HeadlessHomeError> {
        let resolved_startup = resolve_headless_startup(&session_store, config, startup)?;
        let stop_handle = HeadlessStopHandle::new();
        let ctx = Context::default();
        let wake_for_repaint = Arc::clone(&stop_handle.shared);
        ctx.set_request_repaint_callback(move |info| {
            wake_for_repaint.request_after(info.delay);
        });

        let manifest_root = options
            .manifest_root
            .clone()
            .unwrap_or_else(|| default_headless_manifest_root(&session_store));
        let live_host_lease = match LiveHostLease::acquire_at(&manifest_root, manifest::host_instance()) {
            Ok(lease) => Some(lease),
            Err(error) => {
                tracing::warn!(%error, root = %manifest_root.display(), "could not publish headless live-host lease");
                None
            }
        };

        let app = HorizonApp::new_after_restart(
            &ctx,
            config,
            config_path,
            session_store,
            resolved_startup,
            ObservedKeyboardInputs::default(),
            options.restart_seed_panels.clone(),
        );
        app.undrawn.arm_headless();
        let last_observed_counts = (app.board.workspaces.len(), app.board.panels.len());

        Ok(Self {
            ctx,
            app,
            options,
            manifest_root,
            live_host_lease,
            stop_handle,
            started_at: Instant::now(),
            last_window_wake_check: None,
            last_observed_counts,
            burst_booked_ms: 0,
            ticks: Arc::new(AtomicU64::new(0)),
            shut_down: false,
        })
    }

    #[must_use]
    pub(crate) fn stop_handle(&self) -> HeadlessStopHandle {
        self.stop_handle.clone()
    }

    #[must_use]
    pub(crate) fn tick_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.ticks)
    }

    #[must_use]
    pub(crate) const fn app(&self) -> &HorizonApp {
        &self.app
    }

    pub(crate) fn app_mut(&mut self) -> &mut HorizonApp {
        &mut self.app
    }

    #[must_use]
    pub(crate) const fn egui_ctx(&self) -> &Context {
        &self.ctx
    }

    #[must_use]
    pub(crate) fn manifest_root(&self) -> &Path {
        &self.manifest_root
    }

    /// Executes one deterministic headless pass inside `egui::Context::run_logic`.
    pub(crate) fn step_tick(&mut self) -> HeadlessTickOutcome {
        let now = Instant::now();
        self.stop_handle.shared.clear_before_tick(now);
        let check_window_wake = self
            .last_window_wake_check
            .is_none_or(|last| now.saturating_duration_since(last) >= WINDOW_WAKE_POLL_INTERVAL);
        if check_window_wake {
            self.last_window_wake_check = Some(now);
        }

        let input = headless_raw_input(&self.app.window_config, self.started_at);
        let manifest_root = self.manifest_root.clone();
        let baseline_counts = self.last_observed_counts;
        let mut outcome = HeadlessTickOutcome::default();
        let _ = self.ctx.run_logic(&input, |ctx| {
            outcome = self
                .app
                .step_headless_tick_inner(ctx, &manifest_root, check_window_wake, Some(baseline_counts));
        });
        if outcome.is_startup_complete() {
            self.last_observed_counts = (self.app.board.workspaces.len(), self.app.board.panels.len());
        }
        self.ticks.fetch_add(1, Ordering::Relaxed);
        outcome
    }

    /// Runs the headless loop until [`HeadlessStopHandle::stop`] is called, then shuts down cleanly.
    pub(crate) fn run(&mut self) {
        let external_stop = AtomicBool::new(false);
        self.run_until_stopped(&external_stop);
    }

    /// Runs the headless loop until `stop` or [`HeadlessStopHandle::stop`] is signaled,
    /// then performs bounded clean shutdown.
    pub(crate) fn run_until_stopped(&mut self, stop: &AtomicBool) {
        while !self.should_stop(stop) {
            let outcome = self.step_tick();
            if outcome.is_shutting_down() || self.should_stop(stop) {
                break;
            }
            self.wait_for_next_tick(outcome, stop);
        }
        self.shutdown();
    }

    /// Performs idempotent bounded shutdown: unpublishes the live-host lease, shuts down
    /// Sync v2, flushes pending settings saves, stops panels, and flushes session state.
    pub(crate) fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        crate::desktop_profile::finish();
        self.stop_handle.stop();
        if let Some(mut lease) = self.live_host_lease.take() {
            lease.release();
        }
        self.app.abandon_device_reveals("Horizon is exiting");
        self.app
            .sync
            .shutdown_bounded(&mut self.app.board, self.options.sync_shutdown_timeout);
        self.app.flush_settings_io_bounded(SETTINGS_SHUTDOWN_WAIT);
        // A panel start that a worker finished attaches here, so the loop below also ends
        // its program. A start that attached later would only get the hangup of its terminal.
        self.app.retire_browser_requests();
        self.app.flush_browser_host_io();
        let _ = self.app.drain_panel_output();
        for panel in &mut self.app.board.panels {
            if !panel.kind.is_agent() && panel.terminal().is_some() {
                panel.end_program();
            }
        }
        self.app.run_exit_cleanup();
    }

    fn should_stop(&self, external_stop: &AtomicBool) -> bool {
        self.stop_handle.is_stopped() || external_stop.load(Ordering::Acquire)
    }

    fn consume_immediate_wake_credit(&mut self) -> Option<Duration> {
        let now_ms = horizon_core::current_unix_millis();
        let booked = self.burst_booked_ms.max(now_ms);
        if booked - now_ms < BURST_MAX_AHEAD_MS {
            self.burst_booked_ms = booked + BURST_CREDIT_MS;
            None
        } else {
            Some(Duration::from_millis(BURST_CREDIT_MS.cast_unsigned()))
        }
    }

    fn wait_for_next_tick(&mut self, outcome: HeadlessTickOutcome, external_stop: &AtomicBool) {
        let cap = if outcome.active {
            self.options.active_tick_interval
        } else {
            self.options.idle_tick_interval
        };
        let deadline = Instant::now().checked_add(cap).unwrap_or_else(Instant::now);
        let shared = Arc::clone(&self.stop_handle.shared);
        let mut schedule = shared.schedule.lock().unwrap_or_else(PoisonError::into_inner);

        loop {
            if self.should_stop(external_stop) {
                return;
            }
            let now = Instant::now();
            if schedule.woken {
                let Some(throttle) = self.consume_immediate_wake_credit() else {
                    return;
                };
                drop(schedule);
                self.wait_stop_only(throttle.min(deadline.saturating_duration_since(now)), external_stop);
                return;
            }
            let target = match schedule.earliest_due {
                Some(due) if due < deadline => due,
                _ => deadline,
            };
            let Some(remaining) = target.checked_duration_since(now) else {
                return;
            };
            if remaining.is_zero() {
                return;
            }
            let (next_schedule, _) = shared
                .condvar
                .wait_timeout(schedule, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            schedule = next_schedule;
        }
    }

    fn wait_stop_only(&self, duration: Duration, external_stop: &AtomicBool) {
        if duration.is_zero() {
            return;
        }
        let until = Instant::now().checked_add(duration).unwrap_or_else(Instant::now);
        let shared = &self.stop_handle.shared;
        let mut schedule = shared.schedule.lock().unwrap_or_else(PoisonError::into_inner);
        while !self.should_stop(external_stop) {
            let now = Instant::now();
            let Some(remaining) = until.checked_duration_since(now) else {
                break;
            };
            if remaining.is_zero() {
                break;
            }
            let (next_schedule, _) = shared
                .condvar
                .wait_timeout(schedule, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            schedule = next_schedule;
        }
    }
}

impl Drop for HeadlessHomeRunner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Bootstraps and runs a headless Horizon home loop until `stop` becomes `true`.
///
/// # Errors
///
/// Returns [`HeadlessHomeError`] if session startup fails or encounters a live conflict.
#[allow(dead_code)]
pub(crate) fn run_headless_home_loop(
    config: &Config,
    config_path: PathBuf,
    session_store: SessionStore,
    stop: &AtomicBool,
) -> Result<(), HeadlessHomeError> {
    let mut runner = HeadlessHomeRunner::bootstrap(config, config_path, session_store, HeadlessHomeOptions::default())?;
    runner.run_until_stopped(stop);
    Ok(())
}

pub(super) fn default_headless_manifest_root(session_store: &SessionStore) -> PathBuf {
    std::env::var_os("HORIZON_BROWSER_ROOT")
        .filter(|value| !value.is_empty())
        .map_or_else(|| session_store.home().root().to_path_buf(), PathBuf::from)
}

fn resolve_headless_startup(
    session_store: &SessionStore,
    config: &Config,
    startup: StartupDecision,
) -> Result<StartupDecision, HeadlessHomeError> {
    match startup {
        StartupDecision::Open { .. } | StartupDecision::Ephemeral { .. } => Ok(startup),
        StartupDecision::Choose(StartupChooser {
            reason: StartupPromptReason::LiveConflict,
            config_path,
            ..
        }) => Err(HeadlessHomeError::LiveSessionConflict { config_path }),
        StartupDecision::Choose(StartupChooser {
            reason: StartupPromptReason::MultipleRecoverable,
            sessions,
            ..
        }) => {
            if let Some(first) = sessions.first() {
                let session = session_store
                    .resume_session(&first.session_id)
                    .map_err(HeadlessHomeError::OpenSession)?;
                Ok(StartupDecision::Open {
                    disposition: SessionOpenDisposition::Resume,
                    session: Box::new(session),
                })
            } else {
                let session = session_store
                    .create_new_session(config)
                    .map_err(HeadlessHomeError::OpenSession)?;
                Ok(StartupDecision::Open {
                    disposition: SessionOpenDisposition::New,
                    session: Box::new(session),
                })
            }
        }
    }
}

fn headless_raw_input(window: &WindowConfig, started_at: Instant) -> RawInput {
    let width = window.width.clamp(800.0, 7680.0);
    let height = window.height.clamp(600.0, 4320.0);
    let inner_rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(width, height));
    let mut input = RawInput {
        screen_rect: Some(inner_rect),
        focused: false,
        time: Some(started_at.elapsed().as_secs_f64()),
        ..RawInput::default()
    };
    let viewport = input.viewports.entry(ViewportId::ROOT).or_default();
    viewport.inner_rect = Some(inner_rect);
    viewport.focused = Some(false);
    if let (Some(x), Some(y)) = (window.x, window.y) {
        viewport.outer_rect = Some(Rect::from_min_size(Pos2::new(x, y), egui::vec2(width, height)));
    }
    input
}

#[cfg(test)]
mod permission_tests;
#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use horizon_core::agent_work::{HookInput, WorkStore};
    use horizon_core::browser::manifest::{
        self,
        live_host::{LiveHostResolution, resolve_at},
        machine::{self, MachineOperation},
        notify,
        route::{self, RouteOperation},
    };
    use horizon_core::browser::route::{BrowserRoute, BrowserRoutes};
    use horizon_core::sync::SyncAttention;
    use horizon_core::window_wake::{self, Answer, KEEP_RUNNING_OFF};
    use horizon_core::{
        AgentSessionBinding, Attention, Config, HorizonHome, Panel, PanelKind, PanelOptions, PanelResume, PanelState,
        RuntimeState, SessionStore, StartupDecision, WorkspaceState,
    };

    use super::{
        DEFAULT_IDLE_TICK_INTERVAL, HeadlessHomeError, HeadlessHomeOptions, HeadlessHomeRunner, run_headless_home_loop,
    };
    use crate::app::session_pickup::SessionPickup;

    fn create_private_dir(path: &Path) {
        std::fs::create_dir_all(path).expect("create private dir");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    }

    pub(super) fn private_home(temp: &tempfile::TempDir) -> (HorizonHome, SessionStore, PathBuf) {
        let home_dir = temp.path().join(".horizon");
        create_private_dir(&home_dir);
        let config_path = home_dir.join("config.yaml");
        let home = HorizonHome::from_root(home_dir);
        let store = SessionStore::new(home.clone(), config_path.clone());
        (home, store, config_path)
    }

    fn wait_until(timeout: Duration, message: &str, mut predicate: impl FnMut() -> bool) {
        let deadline = Instant::now() + timeout;
        while !predicate() {
            assert!(Instant::now() < deadline, "{message}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn dsr_workspace_state(dsr_reply_file: &Path) -> RuntimeState {
        let tmp_reply_file = dsr_reply_file.with_extension("txt.tmp");
        let pty_script = format!(
            "stty -echo -icanon min 1 time 0; printf 'HEADLESS_READY '; printf '\\033[6n'; \
             ans=$(dd bs=1 count=7 2>/dev/null | tr '\\033' E); printf 'CSR:%s\\n' \"$ans\"; \
             printf '%s' \"$ans\" > '{}' && mv '{}' '{}'; cat >/dev/null 2>&1 || true",
            tmp_reply_file.display(),
            tmp_reply_file.display(),
            dsr_reply_file.display()
        );
        RuntimeState {
            workspaces: vec![WorkspaceState {
                local_id: "ws-home".to_owned(),
                name: "Home Workspace".to_owned(),
                position: Some([40.0, 80.0]),
                panels: vec![PanelState {
                    local_id: "cmd-home".to_owned(),
                    name: "Build Runner".to_owned(),
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".to_owned()),
                    args: vec!["-c".to_owned(), pty_script],
                    position: Some([60.0, 120.0]),
                    size: Some([640.0, 360.0]),
                    ..PanelState::default()
                }],
                ..WorkspaceState::default()
            }],
            ..RuntimeState::default()
        }
    }

    fn assert_headless_catalog_and_shutdown(
        runner: &mut HeadlessHomeRunner,
        manifest_root: &Path,
        runtime_state_path: &Path,
        store: &SessionStore,
    ) {
        let panel_text = runner
            .app()
            .board
            .panels
            .first()
            .and_then(Panel::terminal)
            .map(|term| term.last_lines_text(10))
            .unwrap_or_default();
        assert!(panel_text.contains("HEADLESS_READY"), "grid text: {panel_text:?}");
        assert!(panel_text.contains("CSR:E[1;"), "grid text: {panel_text:?}");

        let catalog = runner
            .app_mut()
            .next_sync_catalog()
            .expect("initial sync catalog from headless board");
        assert_eq!(catalog.workspaces.len(), 1);
        assert_eq!(catalog.workspaces[0].workspace_id, "ws-home");
        assert_eq!(catalog.workspaces[0].name, "Home Workspace");
        assert_eq!(catalog.panels.len(), 1);
        assert_eq!(catalog.panels[0].summary.panel_id, "cmd-home");
        let sync_handle = catalog.panels[0]
            .terminal
            .as_ref()
            .expect("live SyncTerminalHandle on command panel");
        assert_eq!(sync_handle.export_count(), 0);

        runner.app_mut().board.workspaces[0].name = "Saved Headless Home".to_owned();
        let shutdown_started = Instant::now();
        runner.shutdown();
        assert!(
            shutdown_started.elapsed() < Duration::from_secs(2),
            "headless shutdown exceeded 2s bound: {:?}",
            shutdown_started.elapsed()
        );
        assert_eq!(
            resolve_at(manifest_root),
            LiveHostResolution::NoneRunning,
            "shutdown must release live-host lease"
        );

        let persisted = RuntimeState::load(runtime_state_path)
            .expect("load persisted runtime state")
            .expect("runtime state exists");
        assert_eq!(persisted.workspaces.len(), 1);
        assert_eq!(persisted.workspaces[0].name, "Saved Headless Home");
        assert_eq!(persisted.workspaces[0].panels[0].local_id, "cmd-home");

        let summaries = store.list_profile_sessions().expect("list sessions");
        assert!(
            summaries.iter().all(|summary| !summary.is_live),
            "shutdown must release persistent session lease"
        );
    }

    /// One tick for each idle wait, one for the edge of the window, and one for a
    /// timed wake (the session lease heartbeat) that can fall beside a wait.
    fn max_idle_ticks(window: Duration) -> u64 {
        let waits = window.as_millis() / DEFAULT_IDLE_TICK_INTERVAL.as_millis();
        u64::try_from(waits).unwrap_or(u64::MAX).saturating_add(2)
    }

    fn assert_idle_loop_runs_one_tick_for_each_wait(ticks: &AtomicU64) {
        let settle_probe = DEFAULT_IDLE_TICK_INTERVAL + Duration::from_millis(50);
        wait_until(Duration::from_secs(15), "headless loop never became idle", || {
            let before = ticks.load(Ordering::Relaxed);
            std::thread::sleep(settle_probe);
            ticks.load(Ordering::Relaxed).saturating_sub(before) <= 2
        });

        let started = Instant::now();
        let ticks_before_idle = ticks.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(450));
        let idle_ticks = ticks.load(Ordering::Relaxed).saturating_sub(ticks_before_idle);
        let window = started.elapsed();
        let max_idle_ticks = max_idle_ticks(window);
        assert!(
            idle_ticks <= max_idle_ticks,
            "an idle headless loop must run one tick for each idle wait (saw {idle_ticks} ticks in {} ms, at most {max_idle_ticks})",
            window.as_millis()
        );
    }

    #[test]
    fn headless_loop_bootstraps_drains_pty_exports_sync_catalog_idles_and_persists_on_stop() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (home, store, config_path) = private_home(&temp);
        let manifest_root = temp.path().join("manifest-root");
        create_private_dir(&manifest_root);

        let dsr_reply_file = temp.path().join("dsr-reply.txt");
        let created = store
            .create_session_from_runtime(dsr_workspace_state(&dsr_reply_file))
            .expect("create saved session");

        let mut runner = HeadlessHomeRunner::bootstrap(
            &Config::default(),
            config_path,
            store.clone(),
            HeadlessHomeOptions {
                manifest_root: Some(manifest_root.clone()),
                ..HeadlessHomeOptions::default()
            },
        )
        .expect("bootstrap headless home");
        runner.app_mut().session_pickup = SessionPickup::reading(temp.path().join("agent-stores"));

        assert_eq!(
            resolve_at(&manifest_root),
            LiveHostResolution::Single(manifest::host_instance().to_owned()),
            "headless runner publishes live-host lease while running"
        );

        let stop = runner.stop_handle();
        let ticks = runner.tick_counter();
        let thread = std::thread::spawn(move || {
            while !runner.stop_handle().is_stopped() {
                let outcome = runner.step_tick();
                if outcome.is_shutting_down() || runner.stop_handle().is_stopped() {
                    break;
                }
                runner.wait_for_next_tick(outcome, &std::sync::atomic::AtomicBool::new(false));
            }
            runner
        });

        let mut dsr_reply = String::new();
        wait_until(
            Duration::from_secs(15),
            "headless loop never drained PTY output and answered DSR query",
            || {
                std::fs::read_to_string(&dsr_reply_file)
                    .ok()
                    .filter(|reply| !reply.is_empty())
                    .is_some_and(|reply| {
                        dsr_reply = reply;
                        true
                    })
            },
        );
        assert!(dsr_reply.starts_with("E[1;"), "unexpected DSR reply: {dsr_reply:?}");

        assert_idle_loop_runs_one_tick_for_each_wait(&ticks);

        let wake_answer = window_wake::ask_window_with(home.root(), Duration::from_secs(2)).expect("ask window");
        assert_eq!(
            wake_answer,
            Some(Answer::Refused {
                reason: KEEP_RUNNING_OFF.to_owned(),
            })
        );

        let stop_started = Instant::now();
        stop.stop();
        let mut runner = thread.join().expect("join headless thread");
        assert!(
            stop_started.elapsed() < Duration::from_secs(2),
            "headless stop took {:?}",
            stop_started.elapsed()
        );

        assert_headless_catalog_and_shutdown(&mut runner, &manifest_root, &created.runtime_state_path, &store);
    }

    fn spawn_standin_claude_panel(runner: &mut HeadlessHomeRunner, temp: &Path) -> String {
        let standin = temp.join("claude-standin.sh");
        std::fs::write(
            &standin,
            "#!/bin/sh\nprintf 'AGENT_READY\\n'\ncat >/dev/null 2>&1 || true\n",
        )
        .expect("write script");
        std::fs::set_permissions(&standin, std::fs::Permissions::from_mode(0o755)).expect("chmod script");

        let ws_id = runner.app_mut().board.create_workspace("Agents");
        runner.app_mut().board.focus_workspace(ws_id);
        let agent_id = runner
            .app_mut()
            .board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Claude,
                    name: Some("Headless Reviewer".to_owned()),
                    command: Some(standin.display().to_string()),
                    ..PanelOptions::default()
                },
                ws_id,
            )
            .expect("create claude panel");
        wait_until(Duration::from_secs(5), "agent PTY did not become ready", || {
            let _ = runner.step_tick();
            runner
                .app()
                .board
                .panel(agent_id)
                .and_then(Panel::terminal)
                .is_some_and(|term| term.last_lines_text(5).contains("AGENT_READY"))
        });
        runner
            .app()
            .board
            .panel(agent_id)
            .expect("agent panel")
            .local_id
            .clone()
    }

    fn assert_machine_set_applied(runner: &mut HeadlessHomeRunner, manifest_root: &Path) {
        let actor = manifest::live_host::external_actor_with_nonce("headless1").expect("external actor");
        let identity = manifest::AgentIdentity::new(&actor, Some(manifest::host_instance()));
        let req = machine::enqueue_at(
            manifest_root,
            identity,
            MachineOperation::Set(Box::new(horizon_core::machines_file::RegisteredMachinePatch {
                name: "build-box".to_owned(),
                host: "127.0.0.1".to_owned(),
                user: Some("ubuntu".to_owned()),
                port: Some(2222),
                folder: Some("/workspace".to_owned()),
                ..horizon_core::machines_file::RegisteredMachinePatch::default()
            })),
            Duration::from_secs(5),
        )
        .expect("enqueue machine set");

        let mut outcome = None;
        wait_until(Duration::from_secs(5), "machine MCP request was not answered", || {
            let _ = runner.step_tick();
            outcome = machine::take_result_at(manifest_root, &req).expect("take machine result");
            outcome.is_some()
        });
        assert!(outcome.expect("outcome").ok);
        assert!(
            runner.app().remote_hosts_catalog.find("build-box").is_some(),
            "registered machine must appear in live headless catalog"
        );
    }

    fn assert_browser_route_listed(runner: &mut HeadlessHomeRunner, manifest_root: &Path, agent: &str) {
        let actor = horizon_core::browser_actor(agent);
        let identity = manifest::AgentIdentity::new(&actor, Some(manifest::host_instance()));
        let req = route::enqueue_at(manifest_root, identity, RouteOperation::List, Duration::from_secs(5))
            .expect("enqueue browser_route list");
        let mut outcome = None;
        wait_until(Duration::from_secs(5), "browser_route request was not answered", || {
            let _ = runner.step_tick();
            outcome = route::take_result_at(manifest_root, &req).expect("take browser_route result");
            outcome.is_some()
        });
        let outcome = outcome.expect("outcome");
        assert!(outcome.ok, "{outcome:?}");
        assert_eq!(outcome.operation, "list");
        assert_eq!(outcome.routes.len(), 1);
        assert_eq!(outcome.routes[0].name, "proxy");
        assert_eq!(outcome.routes[0].kind, "socks5");
        assert_eq!(outcome.default_route.as_deref(), Some("proxy"));
        assert!(!serde_json::to_string(&outcome).expect("list").contains("127.0.0.1"));
    }

    #[test]
    fn headless_ticks_answer_browser_route_requests() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (_home, store, config_path) = private_home(&temp);
        let manifest_root = temp.path().join("route-root");
        create_private_dir(&manifest_root);
        let config = Config {
            browser_routes: BrowserRoutes(vec![BrowserRoute {
                name: "proxy".to_owned(),
                proxy: "socks5://127.0.0.1:1080".to_owned(),
                is_default: true,
            }]),
            ..Config::default()
        };

        let mut runner = HeadlessHomeRunner::with_startup(
            &config,
            config_path,
            store,
            StartupDecision::Ephemeral {
                runtime_state: Box::new(RuntimeState::default()),
            },
            HeadlessHomeOptions {
                manifest_root: Some(manifest_root.clone()),
                ..HeadlessHomeOptions::default()
            },
        )
        .expect("runner");
        runner.app_mut().session_pickup = SessionPickup::reading(temp.path().join("agent-stores"));

        let agent_local = spawn_standin_claude_panel(&mut runner, temp.path());
        assert_browser_route_listed(&mut runner, &manifest_root, &agent_local);
        runner.shutdown();
    }

    fn assert_notify_person_answered(runner: &mut HeadlessHomeRunner, manifest_root: &Path, agent: &str) {
        let actor = horizon_core::browser_actor(agent);
        let identity = manifest::AgentIdentity::new(&actor, Some(manifest::host_instance()));
        let input = notify::NotifyInput { message: "Look".into() };
        let req = notify::enqueue_at(manifest_root, identity, input, Duration::from_secs(5)).expect("enqueue notify");
        let mut outcome = None;
        wait_until(Duration::from_secs(5), "notify request was not answered", || {
            let _ = runner.step_tick();
            outcome = notify::take_result_at(manifest_root, &req).expect("take notify result");
            outcome.is_some()
        });
        let code = outcome.and_then(|outcome| outcome.code);
        assert_eq!(
            code.as_deref(),
            Some("no_home"),
            "this runner starts no Device Sync home"
        );
    }

    #[test]
    fn headless_ticks_track_agent_attention_and_process_machine_mcp_requests() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (home, store, config_path) = private_home(&temp);
        let manifest_root = temp.path().join("mcp-root");
        create_private_dir(&manifest_root);

        let mut runner = HeadlessHomeRunner::with_startup(
            &Config::default(),
            config_path,
            store,
            StartupDecision::Ephemeral {
                runtime_state: Box::new(RuntimeState::default()),
            },
            HeadlessHomeOptions {
                manifest_root: Some(manifest_root.clone()),
                ..HeadlessHomeOptions::default()
            },
        )
        .expect("runner");
        runner.app_mut().session_pickup = SessionPickup::reading(temp.path().join("agent-stores"));

        let agent_local = spawn_standin_claude_panel(&mut runner, temp.path());
        let work_store = WorkStore::new(home.root());
        let transcript = temp.path().join("transcript.jsonl");
        std::fs::write(&transcript, "{}\n").expect("write transcript");
        work_store
            .register_owner(
                &agent_local,
                PanelKind::Claude,
                "owner-tok",
                Some("sess-1"),
                temp.path(),
            )
            .expect("register work owner");

        let apply_hook = |event_name: &str, tool_id: Option<&str>, at: i64| {
            let hook: HookInput = serde_json::from_value(serde_json::json!({
                "session_id": "sess-1",
                "prompt_id": "prompt-1",
                "hook_event_name": event_name,
                "tool_use_id": tool_id,
                "cwd": temp.path(),
                "transcript_path": transcript,
            }))
            .expect("valid hook");
            work_store
                .apply_hook(&agent_local, PanelKind::Claude, "owner-tok", &hook, at)
                .expect("apply hook");
        };

        let base_ms = horizon_core::current_unix_millis();
        apply_hook("UserPromptSubmit", None, base_ms + 100);
        apply_hook("PermissionRequest", Some("perm-1"), base_ms + 200);

        wait_until(Duration::from_secs(5), "agent attention did not reach NeedsYou", || {
            let _ = runner.step_tick();
            runner.app().panel_attention(&agent_local) == Attention::NeedsYou
        });

        let catalog = runner.app_mut().next_sync_catalog().expect("sync catalog");
        assert_eq!(
            catalog.panels[0].summary.attention,
            SyncAttention::NeedsYou as i32,
            "sync catalog must reflect headless NeedsYou attention"
        );

        assert_machine_set_applied(&mut runner, &manifest_root);
        assert_notify_person_answered(&mut runner, &manifest_root, &agent_local);
        runner.shutdown();
    }

    #[test]
    fn headless_bootstrap_refuses_live_conflict_and_recovers_unverified_exact_resumes() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (_home, store, config_path) = private_home(&temp);
        let manifest_root = temp.path().join("conflict-root");
        std::fs::create_dir_all(&manifest_root).expect("conflict root");
        std::fs::set_permissions(&manifest_root, std::fs::Permissions::from_mode(0o700)).expect("chmod");

        let missing_session = "00000000-0000-0000-0000-000000009999";
        let state = RuntimeState {
            workspaces: vec![WorkspaceState {
                local_id: "ws-rec".to_owned(),
                name: "Recovery".to_owned(),
                panels: vec![PanelState {
                    local_id: "codex-missing".to_owned(),
                    name: "Codex".to_owned(),
                    kind: PanelKind::Codex,
                    command: Some("/bin/sh".to_owned()),
                    args: vec![
                        "-c".to_owned(),
                        "printf 'RECOVERED'; cat >/dev/null 2>&1 || true".to_owned(),
                    ],
                    resume: PanelResume::Session {
                        session_id: missing_session.to_owned(),
                    },
                    session_binding: Some(AgentSessionBinding::new(
                        PanelKind::Codex,
                        missing_session.to_owned(),
                        None,
                        None,
                        Some(1),
                    )),
                    ..PanelState::default()
                }],
                ..WorkspaceState::default()
            }],
            ..RuntimeState::default()
        };
        let session = store.create_session_from_runtime(state).expect("session");

        // Hold an active lease to simulate a live window owning this session.
        let lease = store.new_lease(&session.session_id);
        store
            .queue_lease(lease)
            .recv()
            .expect("lease reply")
            .expect("lease written");

        let conflict = HeadlessHomeRunner::bootstrap(
            &Config::default(),
            config_path.clone(),
            store.clone(),
            HeadlessHomeOptions {
                manifest_root: Some(manifest_root.clone()),
                ..HeadlessHomeOptions::default()
            },
        );
        assert!(
            matches!(conflict, Err(HeadlessHomeError::LiveSessionConflict { .. })),
            "expected LiveSessionConflict while session lease is active"
        );

        // Release the lease and verify headless bootstrap recovers past the missing exact resume ID.
        store
            .queue_lease_release(&session.session_id)
            .recv()
            .expect("release reply")
            .expect("lease released");

        let mut runner = HeadlessHomeRunner::bootstrap(
            &Config::default(),
            config_path,
            store,
            HeadlessHomeOptions {
                manifest_root: Some(manifest_root),
                ..HeadlessHomeOptions::default()
            },
        )
        .expect("bootstrap after lease release");
        runner.app_mut().session_pickup = SessionPickup::reading(temp.path().join("agent-stores"));

        wait_until(
            Duration::from_secs(10),
            "headless startup did not recover past missing exact session resume",
            || runner.step_tick().is_startup_complete(),
        );
        assert_eq!(runner.app().board.panels.len(), 1);
        assert_eq!(
            runner.app().board.panels[0].resume,
            PanelResume::Fresh,
            "unverified exact resume must be neutralized to Fresh in headless recovery"
        );
        runner.shutdown();
    }

    #[test]
    fn run_headless_home_loop_exits_cleanly_on_atomic_stop_and_persists_board() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (_home, store, config_path) = private_home(&temp);
        let ready_marker = temp.path().join("loop-ready");
        let cmd = format!(
            "printf 'ok' > '{}'; cat >/dev/null 2>&1 || true",
            ready_marker.display()
        );
        let initial = RuntimeState {
            workspaces: vec![WorkspaceState {
                local_id: "ws-loop".to_owned(),
                name: "Loop Workspace".to_owned(),
                panels: vec![PanelState {
                    local_id: "cmd-loop".to_owned(),
                    name: "Loop Cmd".to_owned(),
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".to_owned()),
                    args: vec!["-c".to_owned(), cmd],
                    ..PanelState::default()
                }],
                ..WorkspaceState::default()
            }],
            ..RuntimeState::default()
        };
        let session = store.create_session_from_runtime(initial).expect("create session");

        // Exercise `run_headless_home_loop` with a shared `AtomicBool` stop flag.
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_for_thread = std::sync::Arc::clone(&stop);
        let store_for_thread = store.clone();
        let handle = std::thread::spawn(move || {
            // Isolate HORIZON_BROWSER_ROOT-less manifest state to `store_for_thread.home()`.
            run_headless_home_loop(&Config::default(), config_path, store_for_thread, &stop_for_thread)
        });

        wait_until(
            Duration::from_secs(10),
            "command panel never started in headless loop",
            || ready_marker.is_file(),
        );

        let stop_started = Instant::now();
        stop.store(true, Ordering::Release);
        handle.join().expect("join loop thread").expect("headless loop result");
        assert!(
            stop_started.elapsed() < Duration::from_secs(2),
            "run_headless_home_loop took {:?} to stop",
            stop_started.elapsed()
        );

        let persisted = RuntimeState::load(&session.runtime_state_path)
            .expect("load runtime state")
            .expect("saved runtime state");
        assert_eq!(persisted.workspaces.len(), 1);
        assert_eq!(persisted.workspaces[0].local_id, "ws-loop");
        assert_eq!(persisted.workspaces[0].panels[0].local_id, "cmd-loop");
    }

    #[test]
    fn shutdown_ends_the_program_of_a_panel_that_still_starts() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (_home, store, config_path) = private_home(&temp);
        let program_runs = temp.path().join("program-runs");
        let script = format!(
            "trap '' HUP; printf 'ok' > '{}'; while :; do sleep 0.1; done",
            program_runs.display()
        );
        let initial = RuntimeState {
            workspaces: vec![WorkspaceState {
                local_id: "ws-starting".to_owned(),
                name: "Starting Workspace".to_owned(),
                panels: vec![PanelState {
                    local_id: "cmd-starting".to_owned(),
                    name: "Starting Cmd".to_owned(),
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".to_owned()),
                    args: vec!["-c".to_owned(), script],
                    ..PanelState::default()
                }],
                ..WorkspaceState::default()
            }],
            ..RuntimeState::default()
        };
        store.create_session_from_runtime(initial).expect("create session");
        let mut runner = HeadlessHomeRunner::bootstrap(
            &Config::default(),
            config_path,
            store,
            HeadlessHomeOptions {
                manifest_root: Some(temp.path().join("manifest")),
                ..HeadlessHomeOptions::default()
            },
        )
        .expect("bootstrap headless home");
        runner.app_mut().session_pickup = SessionPickup::reading(temp.path().join("agent-stores"));

        wait_until(Duration::from_secs(10), "the panel was not restored", || {
            let _ = runner.step_tick();
            !runner.app().board.panels.is_empty()
        });
        // The program runs, but no later tick attached its terminal to the panel.
        wait_until(Duration::from_secs(10), "the program did not start", || {
            program_runs.is_file()
        });
        assert!(runner.app().board.panels[0].is_starting());

        let stop_started = Instant::now();
        runner.shutdown();
        let took = stop_started.elapsed();

        assert!(!runner.app().board.panels[0].is_starting());
        assert!(
            took < Duration::from_secs(2),
            "the program got only the hangup that it ignores, and the stop took {took:?}"
        );
    }

    fn bootstrap_held_headless_home(
        config: &Config,
        config_path: PathBuf,
        store: SessionStore,
        manifest_root: PathBuf,
        agent_stores: PathBuf,
        panel_local_id: &str,
    ) -> HeadlessHomeRunner {
        let mut runner = HeadlessHomeRunner::bootstrap(
            config,
            config_path,
            store,
            HeadlessHomeOptions {
                manifest_root: Some(manifest_root),
                ..HeadlessHomeOptions::default()
            },
        )
        .expect("bootstrap headless home");
        runner.app_mut().session_pickup = SessionPickup::reading(agent_stores);
        wait_until(
            Duration::from_secs(10),
            "headless home did not attach held agent panel",
            || {
                let outcome = runner.step_tick();
                outcome.is_startup_complete()
                    && runner
                        .app()
                        .board
                        .panels
                        .iter()
                        .find(|p| p.local_id == panel_local_id)
                        .is_some_and(|p| !p.is_starting())
            },
        );
        runner
    }

    fn start_test_held_agent(home: &horizon_core::HorizonHome, panel_local_id: &str) -> u32 {
        horizon_core::panel_holder::serve_on_a_thread(
            home,
            &horizon_core::panel_holder::Launch {
                local_id: panel_local_id.to_owned(),
                program: "/bin/sh".to_owned(),
                args: vec!["-c".to_owned(), "printf 'headless-kept\\n'; exec cat".to_owned()],
                cwd: Some(PathBuf::from("/tmp")),
                env: std::collections::HashMap::new(),
                rows: 24,
                cols: 80,
                cell_width: 8,
                cell_height: 17,
            },
        )
        .expect("start test holder")
        .pid
    }

    #[test]
    fn headless_home_restart_keeps_held_agent_pid_and_reattaches() {
        let temp = tempfile::Builder::new()
            .prefix("hz-hdl-kept")
            .tempdir_in("/tmp")
            .expect("short tempdir for holder socket");
        let (home, store, config_path) = private_home(&temp);
        let manifest_root = temp.path().join("manifest");
        let agent_stores = temp.path().join("agent-stores");
        let panel_local_id = "held-headless-agent";

        let mut config = Config::default();
        config.features.keep_agents_through_restart = true;

        let initial = RuntimeState {
            workspaces: vec![WorkspaceState {
                local_id: "ws-held".to_owned(),
                name: "Held Workspace".to_owned(),
                panels: vec![PanelState {
                    local_id: panel_local_id.to_owned(),
                    name: "Held Agent".to_owned(),
                    kind: PanelKind::Codex,
                    command: Some("/bin/sh".to_owned()),
                    args: vec!["-c".to_owned(), "printf 'headless-kept\\n'; exec cat".to_owned()],
                    cwd: Some("/tmp".to_owned()),
                    resume: PanelResume::Fresh,
                    ..PanelState::default()
                }],
                ..WorkspaceState::default()
            }],
            ..RuntimeState::default()
        };
        let _session = store.create_session_from_runtime(initial).expect("create session");
        let held_pid = start_test_held_agent(&home, panel_local_id);

        let mut runner1 = bootstrap_held_headless_home(
            &config,
            config_path.clone(),
            store.clone(),
            manifest_root.clone(),
            agent_stores.clone(),
            panel_local_id,
        );
        let first_pid = runner1
            .app()
            .board
            .panels
            .iter()
            .find(|p| p.local_id == panel_local_id)
            .and_then(horizon_core::Panel::terminal)
            .and_then(horizon_core::Terminal::child_pid);
        assert_eq!(first_pid, Some(held_pid), "first runner must attach to held pid");

        // Shut down the first headless runner; the held program must survive.
        runner1.shutdown();
        wait_until(
            Duration::from_secs(5),
            "holder did not return to idle after first headless shutdown",
            || matches!(horizon_core::panel_holder::probe(&home, panel_local_id), Ok(Some(h)) if h.pid == held_pid),
        );

        let mut runner2 =
            bootstrap_held_headless_home(&config, config_path, store, manifest_root, agent_stores, panel_local_id);
        let panel_id = runner2
            .app()
            .board
            .panels
            .iter()
            .find(|p| p.local_id == panel_local_id)
            .map(|p| p.id)
            .expect("restored panel");
        let second_pid = runner2
            .app()
            .board
            .panel(panel_id)
            .and_then(horizon_core::Panel::terminal)
            .and_then(horizon_core::Terminal::child_pid);
        assert_eq!(
            second_pid,
            Some(held_pid),
            "second headless runner must reattach to the exact same held pid"
        );
        let text = runner2
            .app()
            .board
            .panel(panel_id)
            .and_then(horizon_core::Panel::terminal)
            .map(|t| t.last_lines_text(20))
            .unwrap_or_default();
        assert!(
            text.contains("headless-kept"),
            "reattached panel must show replayed output, got: {text:?}"
        );

        // Explicitly closing the panel ends the holder cleanly.
        runner2.app_mut().close_panel(panel_id);
        wait_until(Duration::from_secs(5), "closing panel did not end holder", || {
            matches!(horizon_core::panel_holder::probe(&home, panel_local_id), Ok(None))
        });
        runner2.shutdown();
    }

    #[test]
    fn restart_drain_waits_for_a_working_agent_until_the_deadline_and_stops_the_loop() {
        use horizon_core::restart_drain::{RestartCause, RestartDrain, RestartNotice};

        let temp = tempfile::tempdir().expect("tempdir");
        let (home, store, config_path) = private_home(&temp);
        let manifest_root = temp.path().join("mcp-root");
        create_private_dir(&manifest_root);
        let mut runner = HeadlessHomeRunner::with_startup(
            &Config::default(),
            config_path,
            store,
            StartupDecision::Ephemeral {
                runtime_state: Box::new(RuntimeState::default()),
            },
            HeadlessHomeOptions {
                manifest_root: Some(manifest_root),
                ..HeadlessHomeOptions::default()
            },
        )
        .expect("runner");
        runner.app_mut().session_pickup = SessionPickup::reading(temp.path().join("agent-stores"));
        let agent_local = spawn_standin_claude_panel(&mut runner, temp.path());
        let work_store = WorkStore::new(home.root());
        let transcript = temp.path().join("transcript.jsonl");
        std::fs::write(&transcript, "{}\n").expect("write transcript");
        work_store
            .register_owner(
                &agent_local,
                PanelKind::Claude,
                "owner-tok",
                Some("sess-1"),
                temp.path(),
            )
            .expect("register work owner");
        let hook: HookInput = serde_json::from_value(serde_json::json!({
            "session_id": "sess-1", "prompt_id": "prompt-1", "hook_event_name": "UserPromptSubmit",
            "cwd": temp.path(), "transcript_path": transcript,
        }))
        .expect("valid hook");
        work_store
            .apply_hook(
                &agent_local,
                PanelKind::Claude,
                "owner-tok",
                &hook,
                horizon_core::current_unix_millis(),
            )
            .expect("apply hook");
        wait_until(Duration::from_secs(5), "agent attention did not reach Working", || {
            let _ = runner.step_tick();
            runner.app().panel_attention(&agent_local) == Attention::Working
        });

        let drain = RestartDrain::new();
        let stop = runner.stop_handle();
        runner.app_mut().attach_restart_drain(drain.clone(), stop);
        let now_ms = u64::try_from(horizon_core::current_unix_millis()).expect("time");
        let notice = RestartNotice::new(now_ms, Duration::from_millis(1_500), Some("test")).expect("notice");
        drain.begin(notice).expect("begin drain");
        let _ = runner.step_tick();
        assert_eq!(drain.status().working_agents, 1);
        assert_eq!(drain.restart_cause(), None, "a working agent holds the restart");
        assert!(!runner.stop_handle().is_stopped());

        wait_until(
            Duration::from_secs(5),
            "the drain did not stop the loop at the deadline",
            || {
                let _ = runner.step_tick();
                runner.stop_handle().is_stopped()
            },
        );
        assert_eq!(drain.restart_cause(), Some(RestartCause::DeadlinePassed));
        runner.shutdown();
    }

    fn panel_screen(runner: &HeadlessHomeRunner, local_id: &str) -> String {
        runner
            .app()
            .board
            .panels
            .iter()
            .find(|panel| panel.local_id == local_id)
            .and_then(Panel::terminal)
            .map(|term| term.last_lines_text(10))
            .unwrap_or_default()
    }

    fn panel_kept(runner: &HeadlessHomeRunner, local_id: &str) -> bool {
        runner
            .app()
            .board
            .panels
            .iter()
            .find(|panel| panel.local_id == local_id && !panel.is_starting())
            .and_then(Panel::terminal)
            .is_some_and(horizon_core::Terminal::kept_through_restart)
    }

    /// A headless home whose saved Claude panels `local_ids` attach to programs
    /// that held through an earlier restart.
    fn kept_agent_home(temp: &tempfile::TempDir, local_ids: &[&str]) -> (HorizonHome, HeadlessHomeRunner) {
        let (home, store, config_path) = private_home(temp);
        let mut config = Config::default();
        config.features.keep_agents_through_restart = true;
        let panels = local_ids
            .iter()
            .map(|local_id| PanelState {
                local_id: (*local_id).to_owned(),
                name: (*local_id).to_owned(),
                kind: PanelKind::Claude,
                command: Some("/bin/sh".to_owned()),
                args: vec!["-c".to_owned(), "printf 'headless-kept\\n'; exec cat".to_owned()],
                cwd: Some("/tmp".to_owned()),
                resume: PanelResume::Fresh,
                ..PanelState::default()
            })
            .collect();
        let initial = RuntimeState {
            workspaces: vec![WorkspaceState {
                local_id: "ws-kept".to_owned(),
                name: "Kept".to_owned(),
                panels,
                ..WorkspaceState::default()
            }],
            ..RuntimeState::default()
        };
        let _session = store.create_session_from_runtime(initial).expect("create session");
        for local_id in local_ids {
            start_test_held_agent(&home, local_id);
        }
        let mut runner = bootstrap_held_headless_home(
            &config,
            config_path,
            store,
            temp.path().join("manifest"),
            temp.path().join("agent-stores"),
            local_ids[0],
        );
        wait_until(Duration::from_secs(10), "the kept panels did not attach again", || {
            let _ = runner.step_tick();
            local_ids.iter().all(|local_id| panel_kept(&runner, local_id))
        });
        (home, runner)
    }

    /// Applies the Claude hook `events` of each panel to the work ledger.
    fn report_turns(home: &HorizonHome, dir: &Path, turns: &[(&str, &[&str])]) {
        let work_store = WorkStore::new(home.root());
        let transcript = dir.join("transcript.jsonl");
        std::fs::write(&transcript, "{}\n").expect("write transcript");
        let base_ms = horizon_core::current_unix_millis();
        for (panel, events) in turns {
            let session = format!("sess-{panel}");
            work_store
                .register_owner(panel, PanelKind::Claude, "owner-tok", Some(&session), dir)
                .expect("register work owner");
            for (offset, event) in (1..).zip(events.iter()) {
                let hook: HookInput = serde_json::from_value(serde_json::json!({
                    "session_id": session, "prompt_id": "prompt-1", "hook_event_name": event,
                    "source": "startup", "cwd": dir, "transcript_path": transcript,
                }))
                .expect("valid hook");
                work_store
                    .apply_hook(panel, PanelKind::Claude, "owner-tok", &hook, base_ms + offset)
                    .expect("apply hook");
            }
        }
    }

    #[test]
    fn restart_wake_types_the_prompt_only_into_a_kept_agent_that_is_ready() {
        use horizon_core::restart_drain::WakeList;

        let temp = tempfile::Builder::new()
            .prefix("hz-wake")
            .tempdir_in("/tmp")
            .expect("short tempdir for holder sockets");
        let (ready, busy, late) = ("kept-ready", "kept-busy", "kept-late");
        let (home, mut runner) = kept_agent_home(&temp, &[ready, busy, late]);
        // A program that the restart ended starts again with no holder to attach to.
        runner.app_mut().template_config.features.keep_agents_through_restart = false;
        let relaunched = spawn_standin_claude_panel(&mut runner, temp.path());
        assert!(!panel_kept(&runner, &relaunched), "a new start is not a kept program");

        let ended: &[&str] = &["SessionStart", "UserPromptSubmit", "Stop"];
        report_turns(
            &home,
            temp.path(),
            &[
                (ready, ended),
                (busy, &["SessionStart", "UserPromptSubmit"]),
                (late, ended),
                (relaunched.as_str(), ended),
            ],
        );
        wait_until(
            Duration::from_secs(5),
            "the ledgers did not reach the attention board",
            || {
                let _ = runner.step_tick();
                let states = runner.app().attention.board();
                runner.app().panel_attention(busy) == Attention::Working
                    && [ready, late, relaunched.as_str()]
                        .iter()
                        .all(|panel| states.from_ledger(panel))
            },
        );

        // `late` still worked when the deadline ended the drain, so its kept
        // program continues by itself, even when its state reads idle now.
        runner.app_mut().schedule_restart_wake(Some(WakeList {
            restarted_at_ms: 0,
            panels: vec![
                ready.to_owned(),
                busy.to_owned(),
                late.to_owned(),
                relaunched.clone(),
                "panel-gone".into(),
            ],
            still_working: vec![late.to_owned()],
        }));
        wait_until(
            Duration::from_secs(5),
            "the kept ready agent did not get the wake prompt",
            || {
                let _ = runner.step_tick();
                panel_screen(&runner, ready).contains("Horizon restarted.")
            },
        );
        wait_until(
            Duration::from_secs(5),
            "the wake of the agent panels did not finish",
            || {
                let _ = runner.step_tick();
                runner.app().restart_wake.as_ref().is_none_or(|wake| {
                    wake.targets_for_test()
                        .iter()
                        .all(|target| target != ready && target != busy && target != &relaunched)
                })
            },
        );
        for (panel, why) in [
            (busy, "a kept agent that works gets no wake prompt"),
            (
                late,
                "a kept agent that still worked at the deadline gets no wake prompt",
            ),
            (
                relaunched.as_str(),
                "a program that Horizon started again gets no typed wake prompt",
            ),
        ] {
            assert!(!panel_screen(&runner, panel).contains("Horizon restarted."), "{why}");
        }
        let kept_ids: Vec<_> = runner
            .app()
            .board
            .panels
            .iter()
            .filter(|panel| [ready, busy, late].contains(&panel.local_id.as_str()))
            .map(|panel| panel.id)
            .collect();
        for panel_id in kept_ids {
            runner.app_mut().close_panel(panel_id);
        }
        runner.shutdown();
    }

    #[test]
    fn restored_panels_take_the_seed_wake_that_the_bootstrap_arms() {
        let temp = tempfile::Builder::new()
            .prefix("hz-seed")
            .tempdir_in("/tmp")
            .expect("short tempdir");
        let (_home, store, config_path) = private_home(&temp);
        let relaunched = "relaunched-agent";
        let initial = RuntimeState {
            workspaces: vec![WorkspaceState {
                local_id: "ws-seed".to_owned(),
                name: "Seed".to_owned(),
                panels: vec![PanelState {
                    local_id: relaunched.to_owned(),
                    name: relaunched.to_owned(),
                    kind: PanelKind::Claude,
                    command: Some("/bin/sh".to_owned()),
                    args: vec!["-c".to_owned(), "exec cat".to_owned()],
                    cwd: Some("/tmp".to_owned()),
                    resume: PanelResume::Fresh,
                    ..PanelState::default()
                }],
                ..WorkspaceState::default()
            }],
            ..RuntimeState::default()
        };
        let _session = store.create_session_from_runtime(initial).expect("create session");
        let mut runner = HeadlessHomeRunner::bootstrap(
            &Config::default(),
            config_path,
            store,
            HeadlessHomeOptions {
                manifest_root: Some(temp.path().join("manifest")),
                restart_seed_panels: vec![relaunched.to_owned(), "not-restored".to_owned()],
                ..HeadlessHomeOptions::default()
            },
        )
        .expect("bootstrap headless home");
        wait_until(Duration::from_secs(10), "the restored panel did not start", || {
            runner.step_tick().is_startup_complete()
                && runner
                    .app()
                    .board
                    .panels
                    .iter()
                    .any(|panel| panel.local_id == relaunched && !panel.is_starting())
        });
        assert!(
            !runner.app_mut().takes_restart_seed_wake(relaunched),
            "the start of the restored panel took its seed wake"
        );
        assert!(
            runner.app_mut().takes_restart_seed_wake("not-restored"),
            "a panel of the list without a start keeps its seed wake"
        );
        runner.shutdown();
    }
}
