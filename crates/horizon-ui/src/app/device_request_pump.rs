//! Claim Device panel requests without waiting for a presented frame.
//!
//! On Wayland, `request_redraw` produces `RedrawRequested` only after the
//! compositor's frame callback. A surface that is not being presented never
//! receives that callback. `winit` also reports neither visibility nor
//! minimization there, so eframe's hidden-window path does not run. The
//! repaint schedule is consumed once and the event loop sleeps with the
//! queue still on disk. A directory watcher wakes the UI thread through the
//! event-loop proxy; that wake is not a redraw.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use eframe::UserEvent;
use egui::{Context, ViewportId};
use horizon_core::browser::manifest::{self, device};
use winit::event_loop::EventLoopProxy;

use super::HorizonApp;

/// Pass number that cannot match a real egui pass. eframe then ignores the
/// wake instead of scheduling a redraw Wayland would drop.
pub(crate) const DEVICE_QUEUE_WAKE_PASS: u64 = u64::MAX;

/// Pass number for an immediate terminal-event wake while the window draws
/// nothing (`undrawn`). Handled directly on the UI thread without waiting for
/// eframe's 250 ms repaint fallback.
pub(crate) const TERMINAL_WAKE_PASS: u64 = u64::MAX - 1;

/// Pass number for a Unix termination signal (`SIGTERM` or `SIGINT`) that asks
/// the desktop event loop to exit through `exiting` / `on_exit`.
#[cfg(unix)]
pub(crate) const SIGNAL_SHUTDOWN_WAKE_PASS: u64 = u64::MAX - 2;

const IDLE_WAIT: Duration = Duration::from_millis(100);
const PENDING_WAIT: Duration = Duration::from_millis(50);
const PERSIST_WAIT_MIN: Duration = Duration::from_millis(200);
const PERSIST_WAIT_MAX: Duration = Duration::from_secs(5);
const HIDDEN_HEARTBEAT: Duration = Duration::from_secs(2);

struct InstalledHost {
    app: HorizonApp,
    ctx: Context,
}

pub(crate) struct DeviceRequestBridge {
    installed: Mutex<Option<InstalledHost>>,
    proxy: Mutex<Option<EventLoopProxy<UserEvent>>>,
    /// `None` follows the process runtime root. Tests pin a directory.
    root_override: Option<PathBuf>,
    /// `HorizonHome` root observed by the watcher for window-wake requests.
    home_root: Arc<Mutex<Option<PathBuf>>>,
    stop: Arc<AtomicBool>,
    /// Set when a device mutation is still unsaved. The watcher keeps waking
    /// until the write succeeds, because no later frame may run.
    persist_pending: Arc<AtomicBool>,
    /// Set while a reveal's answer is held. It settles on frames, or on these
    /// wakes when the host runs none, at the pending-request cadence.
    reveals_pending: Arc<AtomicBool>,
    /// Set while this host owes a Device request a claim took: the claim runs,
    /// a request it took is not applied, or an answer is not written. A hold
    /// that never presents has no frame to apply them, so the watcher keeps
    /// waking at the pending-request cadence until it is clear.
    claim_pending: Arc<AtomicBool>,
    /// Set while the main window is hidden in keep-running mode so the watcher
    /// keeps refreshing the session lease without waiting for a frame.
    keep_running_hidden: Arc<AtomicBool>,
    /// Set once irreversible process shutdown begins (`HorizonApp::is_shutting_down`)
    /// so the watcher unpublishes this host's live-host lease off the UI thread
    /// without dropping it during transient session switches.
    host_shutting_down: Arc<AtomicBool>,
    /// Set by the watcher when a fresh `.request` file appears in
    /// `<home>/runtime/window-wake/`. Consumed on the UI thread without I/O.
    wake_file_seen: Arc<AtomicBool>,
    /// Set while the off-thread window-wake worker has a claim in flight.
    wake_claim_pending: Arc<AtomicBool>,
    watcher: Mutex<Option<JoinHandle<()>>>,
}

pub(crate) struct BridgeApp {
    bridge: Arc<DeviceRequestBridge>,
}

impl DeviceRequestBridge {
    pub(crate) fn with_home_root(home_root: PathBuf) -> Arc<Self> {
        Arc::new(Self::build(None, Some(home_root)))
    }

    #[cfg(test)]
    pub(crate) fn with_root(root: PathBuf) -> Arc<Self> {
        Arc::new(Self::build(Some(root), None))
    }

    fn build(root_override: Option<PathBuf>, home_root: Option<PathBuf>) -> Self {
        Self {
            installed: Mutex::new(None),
            proxy: Mutex::new(None),
            root_override,
            home_root: Arc::new(Mutex::new(home_root)),
            stop: Arc::new(AtomicBool::new(false)),
            persist_pending: Arc::new(AtomicBool::new(false)),
            reveals_pending: Arc::new(AtomicBool::new(false)),
            claim_pending: Arc::new(AtomicBool::new(false)),
            keep_running_hidden: Arc::new(AtomicBool::new(false)),
            host_shutting_down: Arc::new(AtomicBool::new(false)),
            wake_file_seen: Arc::new(AtomicBool::new(false)),
            wake_claim_pending: Arc::new(AtomicBool::new(false)),
            watcher: Mutex::new(None),
        }
    }

    pub(crate) fn install(&self, app: HorizonApp, ctx: Context) {
        {
            let mut home = lock(&self.home_root);
            if home.is_none() {
                *home = Some(app.session_store.home().root().to_path_buf());
            }
        }
        if let Some(proxy) = lock(&self.proxy).clone() {
            app.pass_at_once(Arc::new(move || {
                let _ = proxy.send_event(wake_event(TERMINAL_WAKE_PASS));
            }));
        }
        *lock(&self.installed) = Some(InstalledHost { app, ctx });
    }

    /// Runs the undrawn pass requested by a terminal with [`TERMINAL_WAKE_PASS`].
    pub(crate) fn pass_on_ui_thread(&self) {
        let mut installed = lock(&self.installed);
        if let Some(installed) = installed.as_mut() {
            installed.app.pass_now(&installed.ctx);
            self.sync_keep_running(&installed.app);
        }
    }

    #[cfg(test)]
    pub(crate) fn with_app<R>(&self, f: impl FnOnce(&mut HorizonApp) -> R) -> R {
        let mut installed = lock(&self.installed);
        let installed = installed.as_mut().expect("installed app");
        f(&mut installed.app)
    }

    /// Asks the coordination worker for waiting Device requests, applies the
    /// requests a claim took and answers each, and writes the runtime state a
    /// request changed. Also used when no frame is running, where the watcher
    /// calls it until no claim or answer is outstanding. Returns whether a
    /// request applied.
    pub(crate) fn poll_on_ui_thread(&self) -> bool {
        let mut installed = lock(&self.installed);
        let Some(installed) = installed.as_mut() else {
            return false;
        };
        let wake_hint = self.wake_file_seen.swap(false, Ordering::AcqRel);
        installed.app.poll_window_wake(&installed.ctx, wake_hint);
        if installed.app.is_hidden_keep_running() {
            installed.app.keep_lease_of_hidden_window(&installed.ctx);
        }
        let device_changed = installed
            .app
            .drain_device_panel_requests(&installed.ctx, self.root_override.as_deref());
        let machine_changed = installed
            .app
            .drain_machine_requests(&installed.ctx, self.root_override.as_deref());
        let changed = device_changed || machine_changed;
        if changed || self.persist_pending.load(Ordering::Relaxed) {
            installed.app.save_runtime_after_device_request();
            self.persist_pending
                .store(installed.app.runtime_is_dirty(), Ordering::Relaxed);
        }
        installed.app.settle_device_reveals_without_frame();
        installed
            .app
            .drain_browser_credentials_requests(self.root_override.as_deref());
        installed
            .app
            .drain_notify_requests(&installed.ctx, self.root_override.as_deref());
        #[cfg(target_os = "linux")]
        installed
            .app
            .drain_cast_requests(&installed.ctx, self.root_override.as_deref());
        self.sync_held_reveals(&installed.app);
        self.sync_claim_pending(&installed.app);
        self.sync_keep_running(&installed.app);
        changed
    }

    fn sync_keep_running(&self, app: &HorizonApp) {
        let hidden = app.is_hidden_keep_running();
        let wake_in_flight = app.window_wake_in_flight();
        let shutting_down = app.is_shutting_down();
        let hidden_changed = self.keep_running_hidden.swap(hidden, Ordering::Relaxed) != hidden;
        let wake_changed = self.wake_claim_pending.swap(wake_in_flight, Ordering::Relaxed) != wake_in_flight;
        let shutting_down_changed = self.host_shutting_down.swap(shutting_down, Ordering::Release) != shutting_down;
        if hidden_changed || wake_changed || shutting_down_changed {
            self.wake_watcher();
        }
    }

    /// Frames and pump wakes both hold and settle reveals, so either may be
    /// the last to run before the host stops presenting.
    fn sync_held_reveals(&self, app: &HorizonApp) {
        let held = app.holds_device_reveals();
        if self.reveals_pending.swap(held, Ordering::Relaxed) != held {
            self.wake_watcher();
        }
    }

    /// A claim and the answers owed for it settle on frames, or on these wakes
    /// when the host runs none. The watcher keeps waking while a request a
    /// claim took is not applied or an answer is not written, so neither waits
    /// for input the unpresented host never gets.
    fn sync_claim_pending(&self, app: &HorizonApp) {
        let claimed = app.device_claims_outstanding();
        if self.claim_pending.swap(claimed, Ordering::Relaxed) != claimed {
            self.wake_watcher();
        }
    }

    /// Wakes the watcher, which may be parked on a persistence backoff of
    /// seconds, so it sees the flag that just changed.
    fn wake_watcher(&self) {
        if let Some(handle) = lock(&self.watcher).as_ref() {
            handle.thread().unpark();
        }
    }

    #[cfg(test)]
    pub(crate) fn holds_reveals(&self) -> bool {
        self.reveals_pending.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn holds_claims(&self) -> bool {
        self.claim_pending.load(Ordering::Relaxed)
    }

    pub(crate) fn start_watcher(&self, proxy: EventLoopProxy<UserEvent>) {
        *lock(&self.proxy) = Some(proxy.clone());
        if let Some(installed) = lock(&self.installed).as_ref() {
            let terminal_proxy = proxy.clone();
            installed.app.pass_at_once(Arc::new(move || {
                let _ = terminal_proxy.send_event(wake_event(TERMINAL_WAKE_PASS));
            }));
        }
        self.spawn_watcher(move || proxy.send_event(wake_event(DEVICE_QUEUE_WAKE_PASS)).is_ok());
    }

    #[cfg(test)]
    pub(crate) fn start_test_watcher(&self, send_wake: impl Fn() -> bool + Send + 'static) {
        self.spawn_watcher(send_wake);
    }

    fn spawn_watcher(&self, send_wake: impl Fn() -> bool + Send + 'static) {
        let mut watcher = lock(&self.watcher);
        if watcher.is_some() || self.stop.load(Ordering::Acquire) {
            return;
        }
        let watcher_state = WatcherState {
            stop: Arc::clone(&self.stop),
            persist_pending: Arc::clone(&self.persist_pending),
            reveals_pending: Arc::clone(&self.reveals_pending),
            claim_pending: Arc::clone(&self.claim_pending),
            keep_running_hidden: Arc::clone(&self.keep_running_hidden),
            host_shutting_down: Arc::clone(&self.host_shutting_down),
            wake_file_seen: Arc::clone(&self.wake_file_seen),
            wake_claim_pending: Arc::clone(&self.wake_claim_pending),
            home_root: Arc::clone(&self.home_root),
            root_override: self.root_override.clone(),
        };
        match thread::Builder::new()
            .name("horizon-device-requests".to_owned())
            .spawn(move || {
                watch_device_requests(&watcher_state, &send_wake);
            }) {
            Ok(handle) => *watcher = Some(handle),
            Err(error) => tracing::error!(%error, "could not start Device request watcher"),
        }
    }

    pub(crate) fn stop_watcher(&self) {
        self.stop.store(true, Ordering::Release);
        let handle = lock(&self.watcher).take();
        if let Some(handle) = handle {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}

impl Drop for DeviceRequestBridge {
    fn drop(&mut self) {
        self.stop_watcher();
    }
}

impl BridgeApp {
    pub(crate) fn new(bridge: Arc<DeviceRequestBridge>) -> Self {
        Self { bridge }
    }
}

impl eframe::App for BridgeApp {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let mut installed = lock(&self.bridge.installed);
        if let Some(installed) = installed.as_mut() {
            eframe::App::logic(&mut installed.app, ctx, frame);
            self.bridge.sync_keep_running(&installed.app);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let mut installed = lock(&self.bridge.installed);
        if let Some(installed) = installed.as_mut() {
            eframe::App::ui(&mut installed.app, ui, frame);
            self.bridge.sync_held_reveals(&installed.app);
            self.bridge.sync_claim_pending(&installed.app);
            self.bridge.sync_keep_running(&installed.app);
        }
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        let installed = lock(&self.bridge.installed);
        installed.as_ref().map_or_else(
            || egui::Color32::from_rgb(12, 12, 12).to_normalized_gamma_f32(),
            |installed| eframe::App::clear_color(&installed.app, visuals),
        )
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let mut installed = lock(&self.bridge.installed);
        if let Some(installed) = installed.as_mut() {
            eframe::App::raw_input_hook(&mut installed.app, ctx, raw_input);
        }
    }

    fn on_exit(&mut self) {
        // `HorizonApp::on_exit` ends the process, which skips this bridge's
        // destructor. Stop the watcher first so it is not killed mid-claim.
        self.bridge.stop_watcher();
        let mut installed = lock(&self.bridge.installed);
        if let Some(installed) = installed.as_mut() {
            eframe::App::on_exit(&mut installed.app);
        }
    }
}

pub(crate) fn wake_event(pass: u64) -> UserEvent {
    UserEvent::RequestRepaint {
        viewport_id: ViewportId::ROOT,
        when: Instant::now(),
        cumulative_pass_nr: pass,
    }
}

pub(crate) fn is_wake(event: &UserEvent, pass: u64) -> bool {
    matches!(
        event,
        UserEvent::RequestRepaint {
            cumulative_pass_nr,
            viewport_id,
            ..
        } if *cumulative_pass_nr == pass && *viewport_id == ViewportId::ROOT
    )
}

struct WatcherState {
    stop: Arc<AtomicBool>,
    persist_pending: Arc<AtomicBool>,
    reveals_pending: Arc<AtomicBool>,
    claim_pending: Arc<AtomicBool>,
    keep_running_hidden: Arc<AtomicBool>,
    host_shutting_down: Arc<AtomicBool>,
    wake_file_seen: Arc<AtomicBool>,
    wake_claim_pending: Arc<AtomicBool>,
    home_root: Arc<Mutex<Option<PathBuf>>>,
    root_override: Option<PathBuf>,
}

fn acquire_live_host_lease(root_override: Option<&Path>) -> Option<manifest::live_host::LiveHostLease> {
    let result = match root_override {
        Some(root) => manifest::live_host::LiveHostLease::acquire_at(root, manifest::host_instance()),
        None => manifest::live_host::LiveHostLease::acquire(manifest::host_instance()),
    };
    match result {
        Ok(lease) => Some(lease),
        Err(error) => {
            tracing::warn!(%error, "could not publish live-host lease");
            None
        }
    }
}

fn watch_device_requests(state: &WatcherState, send_wake: &impl Fn() -> bool) {
    let mut live_host_lease = (!state.stop.load(Ordering::Acquire)
        && !state.host_shutting_down.load(Ordering::Acquire))
    .then(|| acquire_live_host_lease(state.root_override.as_deref()))
    .flatten();
    let mut persist_wait = PERSIST_WAIT_MIN;
    let mut last_hidden_heartbeat = Instant::now();
    while !state.stop.load(Ordering::Acquire) {
        if state.host_shutting_down.load(Ordering::Acquire) {
            live_host_lease = None;
        }
        let reveals = state.reveals_pending.load(Ordering::Relaxed);
        let claims = state.claim_pending.load(Ordering::Relaxed);
        let wake_claims = state.wake_claim_pending.load(Ordering::Relaxed);
        let home_root = lock(&state.home_root).clone();
        let wake_pending = home_root
            .as_deref()
            .is_some_and(|root| horizon_core::window_wake::has_pending(root, horizon_core::window_wake::now_millis()));
        if wake_pending {
            state.wake_file_seen.store(true, Ordering::Release);
        }
        // A held reveal, claimed work, or wake file wakes at the pending cadence,
        // so none waits for the persistence backoff.
        let files_pending = reveals
            || wake_pending
            || match device_requests_pending(state.root_override.as_deref()) {
                Ok(pending) => pending,
                Err(error) => {
                    tracing::warn!(%error, "could not check Device panel requests");
                    if !state.persist_pending.load(Ordering::Relaxed)
                        && !claims
                        && !wake_claims
                        && !state.keep_running_hidden.load(Ordering::Relaxed)
                    {
                        thread::park_timeout(Duration::from_secs(1));
                        continue;
                    }
                    false
                }
            };
        let pending = files_pending || claims || wake_claims;
        let persist = state.persist_pending.load(Ordering::Relaxed);
        let hidden_heartbeat_due =
            state.keep_running_hidden.load(Ordering::Relaxed) && last_hidden_heartbeat.elapsed() >= HIDDEN_HEARTBEAT;
        if hidden_heartbeat_due {
            last_hidden_heartbeat = Instant::now();
        }
        if (pending || persist || hidden_heartbeat_due) && !send_wake() {
            return;
        }
        let (wait, next_persist_wait) = next_pump_wait(pending, persist, persist_wait);
        persist_wait = next_persist_wait;
        thread::park_timeout(wait);
    }
    drop(live_host_lease);
}

/// How long to sleep, and the backoff to use after a persistence-only wake.
fn next_pump_wait(pending: bool, persist_pending: bool, persist_wait: Duration) -> (Duration, Duration) {
    if pending {
        (PENDING_WAIT, PERSIST_WAIT_MIN)
    } else if persist_pending {
        let wait = persist_wait.clamp(PERSIST_WAIT_MIN, PERSIST_WAIT_MAX);
        (wait, wait.saturating_mul(2).min(PERSIST_WAIT_MAX))
    } else {
        (IDLE_WAIT, PERSIST_WAIT_MIN)
    }
}

fn watch_machine_requests(root: Option<&Path>) -> std::io::Result<bool> {
    let host = manifest::host_instance();
    match root {
        Some(root) => manifest::machine::has_pending_at(root, host),
        None => manifest::machine::has_pending(host),
    }
}

fn device_requests_pending(root: Option<&Path>) -> std::io::Result<bool> {
    let host = manifest::host_instance();
    let (device_pending, screenshot_pending) = match root {
        Some(root) => (
            device::has_pending_at(root, host),
            device::has_pending_browser_screenshot_at(root, host),
        ),
        None => (device::has_pending(host), device::has_pending_browser_screenshot(host)),
    };
    let machine_pending = watch_machine_requests(root);
    let notify_pending = match root {
        Some(root) => manifest::notify::has_pending_at(root, host),
        None => manifest::notify::has_pending_at(&manifest::notify::default_root(), host),
    };
    let credentials_pending = match root {
        Some(root) => manifest::credentials::has_pending_at(root, host),
        None => manifest::credentials::has_pending_at(&manifest::credentials::default_root(), host),
    };
    #[cfg(target_os = "linux")]
    let cast_pending = match root {
        Some(root) => manifest::cast::has_pending_at(root, host),
        None => manifest::cast::has_pending(host),
    };
    #[cfg(not(target_os = "linux"))]
    let cast_pending: std::io::Result<bool> = Ok(false);
    any_pending([
        device_pending,
        screenshot_pending,
        machine_pending,
        notify_pending,
        credentials_pending,
        cast_pending,
    ])
}

/// A waiting request counts also when another queue cannot be read.
fn any_pending<const N: usize>(queues: [std::io::Result<bool>; N]) -> std::io::Result<bool> {
    let mut unreadable = None;
    for queue in queues {
        match queue {
            Ok(true) => return Ok(true),
            Ok(false) => {}
            Err(error) => unreadable = unreadable.or(Some(error)),
        }
    }
    unreadable.map_or(Ok(false), Err)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_matching_sentinel_pass_is_a_wake() {
        let device_wake = wake_event(DEVICE_QUEUE_WAKE_PASS);
        assert!(is_wake(&device_wake, DEVICE_QUEUE_WAKE_PASS));
        assert!(!is_wake(&device_wake, TERMINAL_WAKE_PASS));

        let terminal_wake = wake_event(TERMINAL_WAKE_PASS);
        assert!(is_wake(&terminal_wake, TERMINAL_WAKE_PASS));
        assert!(!is_wake(&terminal_wake, DEVICE_QUEUE_WAKE_PASS));

        let repaint = UserEvent::RequestRepaint {
            viewport_id: ViewportId::ROOT,
            when: Instant::now(),
            cumulative_pass_nr: 3,
        };
        assert!(!is_wake(&repaint, DEVICE_QUEUE_WAKE_PASS));
        assert!(!is_wake(&repaint, TERMINAL_WAKE_PASS));
    }

    #[test]
    fn persistence_retries_back_off_until_a_request_file_resets_them() {
        let (first, next) = next_pump_wait(false, true, PERSIST_WAIT_MIN);
        assert_eq!(first, PERSIST_WAIT_MIN);
        assert_eq!(next, Duration::from_millis(400));
        let (second, capped) = next_pump_wait(false, true, PERSIST_WAIT_MAX);
        assert_eq!((second, capped), (PERSIST_WAIT_MAX, PERSIST_WAIT_MAX));
        let (with_file, reset) = next_pump_wait(true, true, PERSIST_WAIT_MAX);
        assert_eq!((with_file, reset), (PENDING_WAIT, PERSIST_WAIT_MIN));
        assert_eq!(
            next_pump_wait(false, false, Duration::from_secs(3)),
            (IDLE_WAIT, PERSIST_WAIT_MIN)
        );
    }

    #[test]
    fn a_blocked_runtime_save_keeps_the_pump_awake_until_it_succeeds() {
        let root = tempfile::tempdir().expect("temp dir");
        let (_temp, ctx, mut app) =
            super::super::test_support::test_app_with_startup(horizon_core::StartupDecision::Ephemeral {
                runtime_state: Box::new(horizon_core::RuntimeState::default()),
            });
        let session = app
            .session_store
            .create_session_from_runtime(horizon_core::RuntimeState::default())
            .expect("session");
        app.activate_persistent_session(&session);
        app.root_viewport_stabilizer = None;
        // Startup stabilization refuses the snapshot. The request is still
        // removed from the queue, so only the persistence flag can retry it.
        app.pending_startup_runtime_state = Some(horizon_core::RuntimeState::default());
        app.mark_runtime_dirty();
        let actor = "horizon:agent";
        let request = device::enqueue_at(
            root.path(),
            manifest::AgentIdentity::new(actor, Some(manifest::host_instance())),
            device::Operation::List,
            Duration::from_secs(5),
        )
        .expect("enqueue");
        let bridge = DeviceRequestBridge::with_root(root.path().to_path_buf());
        bridge.install(app, ctx);
        // The claim and its answer run on the coordination worker, so the
        // request applies on a later wake of the pump.
        let deadline = Instant::now() + Duration::from_secs(10);
        while device::take_result_at(root.path(), &request).expect("result").is_none() {
            assert!(Instant::now() < deadline, "the request was never answered");
            bridge.poll_on_ui_thread();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(bridge.persist_pending.load(Ordering::Relaxed));

        {
            let mut installed = lock(&bridge.installed);
            let installed = installed.as_mut().expect("installed");
            installed.app.pending_startup_runtime_state = None;
            assert!(installed.app.runtime_is_dirty());
        }
        assert!(!bridge.poll_on_ui_thread());
        assert!(!bridge.persist_pending.load(Ordering::Relaxed));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pending_queues_are_independent_of_sibling_storage_failures() {
        for broken in ["cast-requests", "device-panel-requests", "machine-requests"] {
            let root = tempfile::tempdir().expect("runtime root");
            std::fs::create_dir_all(root.path().join("runtime")).expect("runtime");
            std::fs::write(root.path().join("runtime").join(broken), b"not a directory").expect("broken queue");
            assert!(device_requests_pending(Some(root.path())).is_err());
            let identity = manifest::AgentIdentity::new("horizon:agent", Some(manifest::host_instance()));
            if broken == "cast-requests" {
                device::enqueue_at(root.path(), identity, device::Operation::List, Duration::from_secs(5))
                    .expect("device request");
            } else if broken == "device-panel-requests" {
                manifest::machine::enqueue_at(
                    root.path(),
                    identity,
                    manifest::machine::MachineOperation::List,
                    Duration::from_secs(5),
                )
                .expect("machine request");
            } else {
                manifest::cast::enqueue_at(
                    root.path(),
                    identity,
                    manifest::cast::CastOperation::Status,
                    Duration::from_secs(5),
                )
                .expect("cast request");
            }
            assert!(device_requests_pending(Some(root.path())).expect("sibling pending"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn live_host_lease_survives_session_switch_and_releases_on_shutdown() {
        use horizon_core::browser::manifest::live_host::{LiveHostResolution, resolve_at};

        fn wait_until(mut cond: impl FnMut() -> bool, message: &str) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !cond() {
                assert!(Instant::now() < deadline, "{message}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        let root = tempfile::tempdir().expect("temp dir");
        let default_state = horizon_core::RuntimeState::default;
        let (_temp, ctx, mut app) =
            super::super::test_support::test_app_with_startup(horizon_core::StartupDecision::Ephemeral {
                runtime_state: Box::new(default_state()),
            });
        let first = app
            .session_store
            .create_session_from_runtime(default_state())
            .expect("first");
        let second = app
            .session_store
            .create_session_from_runtime(default_state())
            .expect("second");
        app.activate_persistent_session(&first);
        app.root_viewport_stabilizer = None;

        let bridge = DeviceRequestBridge::with_root(root.path().to_path_buf());
        bridge.install(app, ctx);
        bridge.start_test_watcher(|| true);

        let expected = LiveHostResolution::Single(manifest::host_instance().to_owned());
        wait_until(|| resolve_at(root.path()) == expected, "worker never published lease");

        {
            let mut guard = lock(&bridge.installed);
            let installed = guard.as_mut().expect("installed");
            installed.app.retire_browser_requests();
            installed.app.pending_session_switch = Some(super::super::PendingSessionSwitch {
                shutdown_progress: installed.app.board.begin_async_shutdown(),
                target: Some(second.clone()),
            });
            assert!(installed.app.browser_host_retiring() && !installed.app.is_shutting_down());
        }
        bridge.poll_on_ui_thread();
        bridge.wake_watcher();
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(resolve_at(root.path()), expected);

        {
            let mut guard = lock(&bridge.installed);
            let installed = guard.as_mut().expect("installed");
            wait_until(
                || !installed.app.poll_session_switch(&installed.ctx),
                "switch did not settle",
            );
            assert!(!installed.app.browser_host_retiring());
            assert_eq!(
                installed.app.active_session.as_ref().map(|s| s.session_id.as_str()),
                Some(second.session_id.as_str())
            );
        }
        bridge.poll_on_ui_thread();
        assert_eq!(resolve_at(root.path()), expected);

        let actor = manifest::live_host::external_actor_with_nonce("aabbccdd").expect("external actor");
        let id = manifest::AgentIdentity::new(&actor, Some(manifest::host_instance()));
        let req =
            device::enqueue_at(root.path(), id, device::Operation::List, Duration::from_secs(5)).expect("enqueue");
        let mut outcome = None;
        wait_until(
            || {
                bridge.poll_on_ui_thread();
                outcome = device::take_result_at(root.path(), &req).expect("take result");
                outcome.is_some()
            },
            "post-switch request timed out",
        );
        assert!(matches!(outcome, Some(device::Outcome::Panels { .. })));

        let id = manifest::AgentIdentity::new("horizon:gone", Some(manifest::host_instance()));
        let input = manifest::notify::NotifyInput { message: "Look".into() };
        let req = manifest::notify::enqueue_at(root.path(), id, input, Duration::from_secs(30)).expect("enqueue");
        let mut answer = None;
        wait_until(
            || {
                bridge.poll_on_ui_thread();
                answer = manifest::notify::take_result_at(root.path(), &req).expect("take result");
                answer.is_some()
            },
            "notify request without a frame timed out",
        );
        assert_eq!(
            answer.and_then(|answer| answer.code).as_deref(),
            Some("caller_not_agent_panel")
        );

        lock(&bridge.installed)
            .as_mut()
            .expect("installed")
            .app
            .begin_shutdown();
        bridge.poll_on_ui_thread();
        wait_until(
            || resolve_at(root.path()) == LiveHostResolution::NoneRunning,
            "lease stayed live",
        );
        bridge.stop_watcher();
    }
}
