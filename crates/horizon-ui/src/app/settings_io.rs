//! Settings reads and writes on a worker thread.
//!
//! A save writes the store with `synchronous=FULL`, and a reload opens it and
//! waits for the file. Those are waits, so they run on this thread and never on
//! the UI thread, as
//! [`docs/architecture/ui-thread.md`](../../../../docs/architecture/ui-thread.md)
//! requires. The window applies a reply in a later frame.

mod home_write;

use home_write::{HomeWrite, HomeWrites};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::SystemTime;

use horizon_core::{
    Config,
    named_secrets::NamedSecretVault,
    sync::home_settings::{HomeSettingsJob, HomeSettingsOutcome, HomeSettingsSnapshot},
};

/// Callback invoked on the settings worker thread right after a reply is queued
/// so the UI thread wakes without polling.
pub(super) type WakeCallback = Arc<dyn Fn() + Send + Sync>;

/// Decrements the worker's in-flight counter when a request finishes (including
/// early return on channel disconnect or unwind).
struct InFlightGuard(Arc<AtomicUsize>);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Which path queued a settings save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SaveOrigin {
    /// Save from the Settings editor (`save_text`).
    Editor,
    /// Single-setting or programmatic config save (`save_config`).
    Config,
}

/// What a save writes.
pub(super) enum SettingsWrite {
    /// The canonical settings of the window.
    Config(Box<Config>),
    /// The YAML text of a person, and the settings that it parses to.
    Text(String),
}

struct HomeRequest {
    write: Option<HomeWrite>,
    job: HomeSettingsJob,
    path: PathBuf,
    config: Box<Config>,
    generation: u64,
    vault: Arc<NamedSecretVault>,
}

impl HomeRequest {
    fn serve(mut self) -> SettingsReply {
        let before = self.write.as_ref().map(|_| self.config.clone());
        let result = self.job.execute(&mut self.config, &self.path, &self.vault);
        // execute adopts a changed config only once both writes commit, even
        // if collecting the response snapshot subsequently fails.
        if let (Some(write), Some(before)) = (self.write, before) {
            write.record(before, self.config);
        }
        SettingsReply::Home {
            job: self.job,
            result: Box::new(result),
            generation: self.generation,
        }
    }
}

/// One request for the worker thread.
enum Request {
    Home(HomeRequest),
    Save {
        request_id: u64,
        generation: u64,
        origin: SaveOrigin,
        path: PathBuf,
        write: SettingsWrite,
        earlier_home: Option<HomeWrite>,
    },
    Reload {
        request_id: u64,
        generation: u64,
        path: PathBuf,
    },
}

/// Payload of a completed settings save.
pub(super) struct SavedReply {
    pub(super) request_id: u64,
    pub(super) generation: u64,
    pub(super) origin: SaveOrigin,
    pub(super) path: PathBuf,
    pub(super) text: String,
    pub(super) config: Box<Config>,
    /// Modification time of the settings store observed right after this save
    /// committed, so the window does not trigger a reload of its own write.
    pub(super) mtime: Option<SystemTime>,
}

/// What the worker did, for the window to apply.
pub(super) enum SettingsReply {
    Home {
        job: HomeSettingsJob,
        result: Box<Result<HomeSettingsSnapshot, HomeSettingsOutcome>>,
        generation: u64,
    },
    /// The save finished, and this is the YAML that describes the store now.
    Saved(SavedReply),
    /// The settings of `path`, or `None` when the store and the copy did not
    /// exist.
    Reloaded {
        request_id: u64,
        generation: u64,
        path: PathBuf,
        config: Option<Box<Config>>,
    },
    /// The request failed. `what` says which one.
    Failed {
        request_id: u64,
        what: &'static str,
        error: String,
    },
}

/// The window's handle to the worker thread.
pub(super) struct SettingsIo {
    home_writes: HomeWrites,
    requests: Sender<Request>,
    replies: Receiver<SettingsReply>,
    /// How many queued requests have no reply polled by the UI yet.
    pending: AtomicUsize,
    /// How many requests are still executing on the worker thread, including
    /// reply delivery and the UI wake callback. Decremented strictly after
    /// deliver and wake so `is_busy()` never turns `false` while a completion
    /// wake is still in flight.
    in_flight: Arc<AtomicUsize>,
    /// UI wake callback retained in tests so `use_gated_settings_io` preserves it.
    #[cfg(test)]
    wake: Option<WakeCallback>,
    /// Monotonic request identifier attached to every request and reply.
    next_request_id: AtomicU64,
    /// Monotonic generation bumped when the in-memory runtime config changes
    /// to a different value or a save is queued, so stale worker replies never
    /// overwrite a newer in-memory config.
    generation: AtomicU64,
}

/// Deterministic gate for tests that step the real settings worker one request
/// at a time without wall-clock sleeps.
#[cfg(test)]
pub(super) struct SettingsWorkerGate {
    release: Sender<()>,
    replied: Receiver<()>,
}

#[cfg(test)]
impl SettingsWorkerGate {
    /// Allow the worker thread to execute one queued request and wait on a
    /// channel until its reply is queued for the UI thread to poll.
    pub(super) fn step(&self) {
        self.release.send(()).expect("settings worker stopped");
        self.replied
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("settings worker did not reply");
    }
}

impl SettingsIo {
    /// Start the worker with an `egui::Context` wake callback. The thread ends
    /// when this handle is dropped.
    pub(super) fn with_context(ctx: &egui::Context) -> Self {
        let ctx = ctx.clone();
        Self::with_wake(Some(Arc::new(move || ctx.request_repaint())))
    }

    /// Start the worker with an optional wake callback. The thread ends when
    /// this handle is dropped.
    pub(super) fn with_wake(wake: Option<WakeCallback>) -> Self {
        let (requests, request_rx) = channel::<Request>();
        let (reply_tx, replies) = channel::<SettingsReply>();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let worker_in_flight = Arc::clone(&in_flight);
        #[cfg(test)]
        let worker_wake = wake.clone();
        #[cfg(not(test))]
        let worker_wake = wake;
        let spawned = std::thread::Builder::new()
            .name("horizon-settings".to_string())
            .spawn(move || {
                while let Ok(request) = request_rx.recv() {
                    let guard = InFlightGuard(Arc::clone(&worker_in_flight));
                    if reply_tx.send(serve(request)).is_err() {
                        return;
                    }
                    if let Some(wake) = &worker_wake {
                        wake();
                    }
                    // Deliver, then wake, then decrement `in_flight` on drop.
                    drop(guard);
                }
            });
        if let Err(error) = spawned {
            // The dropped thread body closed both channels, so a save reports
            // that the thread does not run and the window keeps its settings.
            tracing::error!("cannot start the settings thread: {error}");
        }
        Self {
            requests,
            replies,
            pending: AtomicUsize::new(0),
            in_flight,
            #[cfg(test)]
            wake,
            next_request_id: AtomicU64::new(1),
            home_writes: HomeWrites::default(),
            generation: AtomicU64::new(0),
        }
    }

    /// Start the worker without a wake callback for isolated unit tests.
    #[cfg(test)]
    pub(super) fn new() -> Self {
        Self::with_wake(None)
    }

    /// Start the real settings worker behind a channel gate so tests can step
    /// each queued request deterministically while preserving the UI wake hook.
    #[cfg(test)]
    pub(super) fn new_gated(wake: Option<WakeCallback>) -> (Self, SettingsWorkerGate) {
        let (requests, request_rx) = channel::<Request>();
        let (reply_tx, replies) = channel::<SettingsReply>();
        let (release, release_rx) = channel::<()>();
        let (done_tx, done_rx) = channel::<()>();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let worker_in_flight = Arc::clone(&in_flight);
        let worker_wake = wake.clone();
        let spawned = std::thread::Builder::new()
            .name("horizon-settings-gated".to_string())
            .spawn(move || {
                while let Ok(request) = request_rx.recv() {
                    let guard = InFlightGuard(Arc::clone(&worker_in_flight));
                    if release_rx.recv().is_err() {
                        return;
                    }
                    if reply_tx.send(serve(request)).is_err() {
                        return;
                    }
                    if let Some(wake) = &worker_wake {
                        wake();
                    }
                    drop(guard);
                    let _ = done_tx.send(());
                }
            });
        if let Err(error) = spawned {
            tracing::error!("cannot start the gated settings thread: {error}");
        }
        (
            Self {
                requests,
                replies,
                pending: AtomicUsize::new(0),
                in_flight,
                wake,
                next_request_id: AtomicU64::new(1),
                home_writes: HomeWrites::default(),
                generation: AtomicU64::new(0),
            },
            SettingsWorkerGate {
                release,
                replied: done_rx,
            },
        )
    }

    #[cfg(test)]
    pub(super) fn wake_callback(&self) -> Option<WakeCallback> {
        self.wake.clone()
    }

    /// Number of settings requests submitted so far.
    #[cfg(test)]
    pub(in crate::app) fn submitted_count(&self) -> u64 {
        self.next_request_id.load(Ordering::Acquire).saturating_sub(1)
    }

    /// Number of requests currently executing (or waking) on the worker thread.
    #[cfg(test)]
    pub(super) fn in_flight_count(&self) -> usize {
        self.in_flight.load(Ordering::Acquire)
    }

    /// Advance the settings generation when the window's in-memory runtime
    /// config changes to a different value, invalidating any earlier in-flight
    /// save or reload from replacing the runtime config.
    pub(super) fn bump_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    }

    /// Current settings generation.
    pub(super) fn current_generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    /// Whether a request still runs on the worker thread (including its wake)
    /// or has a reply not yet polled by the UI thread.
    pub(super) fn is_busy(&self) -> bool {
        self.pending.load(Ordering::Acquire) > 0 || self.in_flight.load(Ordering::Acquire) > 0
    }

    pub(super) fn defer_settings_toggle(&self) -> bool {
        self.is_busy() && self.home_writes.defer_toggle()
    }

    pub(super) fn adopt_home_write(&self, current: &Config) -> home_write::Adoption {
        self.home_writes.finish(current)
    }

    pub(super) fn home_settings(
        &self,
        job: HomeSettingsJob,
        path: PathBuf,
        config: Config,
        vault: Arc<NamedSecretVault>,
    ) {
        self.send(Request::Home(HomeRequest {
            write: job.is_write().then(|| self.home_writes.begin()),
            job,
            path,
            config: Box::new(config),
            vault,
            generation: self.current_generation(),
        }));
    }

    /// Save the configuration. Returns the request identifier.
    pub(super) fn save_config(&self, path: PathBuf, config: Config) -> u64 {
        let request_id = self.allocate_request_id();
        let generation = self.bump_generation();
        self.send(Request::Save {
            request_id,
            generation,
            origin: SaveOrigin::Config,
            path,
            earlier_home: self.home_writes.pending(),
            write: SettingsWrite::Config(Box::new(config)),
        });
        request_id
    }

    /// Save the text that a person wrote. Returns the request identifier.
    pub(super) fn save_text(&self, path: PathBuf, text: String) -> u64 {
        let request_id = self.allocate_request_id();
        let generation = self.bump_generation();
        self.send(Request::Save {
            request_id,
            generation,
            origin: SaveOrigin::Editor,
            path,
            earlier_home: self.home_writes.pending(),
            write: SettingsWrite::Text(text),
        });
        request_id
    }

    /// Read the settings again. Returns the request identifier.
    pub(super) fn reload(&self, path: PathBuf) -> u64 {
        let request_id = self.allocate_request_id();
        let generation = self.current_generation();
        self.send(Request::Reload {
            request_id,
            generation,
            path,
        });
        request_id
    }

    fn allocate_request_id(&self) -> u64 {
        self.next_request_id.fetch_add(1, Ordering::Relaxed)
    }

    /// The next reply, when the worker has one. It never waits.
    pub(super) fn poll(&self) -> Option<SettingsReply> {
        match self.replies.try_recv() {
            Ok(reply) => {
                self.pending.fetch_sub(1, Ordering::AcqRel);
                Some(reply)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.pending.store(0, Ordering::Release);
                self.home_writes.cancel();
                None
            }
        }
    }

    fn send(&self, request: Request) {
        self.in_flight.fetch_add(1, Ordering::AcqRel);
        self.pending.fetch_add(1, Ordering::AcqRel);
        if let Err(failed) = self.requests.send(request) {
            if matches!(failed.0, Request::Home(_)) {
                self.home_writes.cancel();
            }
            self.pending.fetch_sub(1, Ordering::AcqRel);
            self.in_flight.fetch_sub(1, Ordering::AcqRel);
            tracing::error!("the settings thread does not run");
        }
    }
}

fn serve(request: Request) -> SettingsReply {
    match request {
        Request::Home(call) => call.serve(),
        Request::Save {
            request_id,
            generation,
            origin,
            path,
            write,
            earlier_home,
        } => match HomeWrite::carry_into(earlier_home.as_ref(), write) {
            SettingsWrite::Config(config) => match Config::save(&path, &config) {
                Ok(()) => {
                    let mtime = super::util::settings_mtime(&path);
                    match config.to_yaml() {
                        Ok(text) => SettingsReply::Saved(SavedReply {
                            request_id,
                            generation,
                            origin,
                            path,
                            text,
                            config,
                            mtime,
                        }),
                        Err(error) => SettingsReply::Failed {
                            request_id,
                            what: "save",
                            error: error.to_string(),
                        },
                    }
                }
                Err(error) => SettingsReply::Failed {
                    request_id,
                    what: "save",
                    error: error.to_string(),
                },
            },
            SettingsWrite::Text(text) => match Config::save_text(&path, &text) {
                Ok(()) => {
                    let mtime = super::util::settings_mtime(&path);
                    match Config::from_yaml(&text) {
                        // The store keeps settings, not text, so the window shows the
                        // canonical YAML of what it saved.
                        Ok(config) => match config.to_yaml() {
                            Ok(text) => SettingsReply::Saved(SavedReply {
                                request_id,
                                generation,
                                origin,
                                path,
                                text,
                                config: Box::new(config),
                                mtime,
                            }),
                            Err(error) => SettingsReply::Failed {
                                request_id,
                                what: "save",
                                error: error.to_string(),
                            },
                        },
                        Err(error) => SettingsReply::Failed {
                            request_id,
                            what: "save",
                            error: error.to_string(),
                        },
                    }
                }
                Err(error) => SettingsReply::Failed {
                    request_id,
                    what: "save",
                    error: error.to_string(),
                },
            },
        },
        Request::Reload {
            request_id,
            generation,
            path,
        } => {
            let store = horizon_core::config_store::ConfigStore::resolve(&path);
            if !path.exists() && !store.path().exists() {
                return SettingsReply::Reloaded {
                    request_id,
                    generation,
                    path,
                    config: None,
                };
            }
            match Config::load(Some(&path)) {
                Ok(config) => SettingsReply::Reloaded {
                    request_id,
                    generation,
                    path,
                    config: Some(Box::new(config)),
                },
                Err(error) => SettingsReply::Failed {
                    request_id,
                    what: "reload",
                    error: error.to_string(),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait(io: &SettingsIo) -> SettingsReply {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(reply) = io.poll() {
                return reply;
            }
            assert!(Instant::now() < deadline, "the worker answered nothing");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_text_save_writes_the_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let io = SettingsIo::new();
        io.save_text(path.clone(), "version: 11\nappearance:\n  theme: light\n".to_string());

        match wait(&io) {
            SettingsReply::Saved(saved) => {
                assert!(saved.text.contains("theme: light"));
                assert_eq!(saved.config.appearance.theme, horizon_core::AppearanceTheme::Light);
                assert_eq!(saved.mtime, super::super::util::settings_mtime(&path));
            }
            SettingsReply::Home { .. } => panic!("a local request returned a home reply"),
            SettingsReply::Failed { error, .. } => panic!("{error}"),
            SettingsReply::Reloaded { .. } => panic!("a save answered a reload"),
        }
        assert!(
            horizon_core::config_store::ConfigStore::resolve(&path).path().is_file(),
            "the store holds the settings"
        );
        assert!(
            !path.exists(),
            "a save writes no YAML file; a person exports one on request"
        );
    }

    #[test]
    fn a_reload_reports_the_settings_of_the_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let io = SettingsIo::new();
        io.save_text(path.clone(), "version: 11\nappearance:\n  theme: light\n".to_string());
        let _ = wait(&io);

        io.reload(path);
        match wait(&io) {
            SettingsReply::Reloaded { config, .. } => {
                let config = config.expect("the settings exist");
                assert_eq!(config.appearance.theme, horizon_core::AppearanceTheme::Light);
            }
            SettingsReply::Home { .. } => panic!("a local request returned a home reply"),
            SettingsReply::Failed { error, .. } => panic!("{error}"),
            SettingsReply::Saved(_) => panic!("a reload answered a save"),
        }
    }

    #[test]
    fn a_reload_of_nothing_reports_no_settings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let io = SettingsIo::new();
        io.reload(dir.path().join("config.yaml"));
        match wait(&io) {
            SettingsReply::Reloaded { config, .. } => assert!(config.is_none()),
            SettingsReply::Home { .. } => panic!("a local request returned a home reply"),
            SettingsReply::Failed { error, .. } => panic!("{error}"),
            SettingsReply::Saved(_) => panic!("a reload answered a save"),
        }
    }

    fn wait_for_worker_idle(io: &SettingsIo) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while io.in_flight_count() > 0 {
            assert!(Instant::now() < deadline, "settings worker did not clear in_flight");
            std::thread::yield_now();
        }
    }

    #[test]
    fn worker_wakes_ui_once_per_reply_in_deliver_wake_decrement_order_and_never_when_idle() {
        let idle_wakes = Arc::new(AtomicUsize::new(0));
        let idle_wakes_cb = Arc::clone(&idle_wakes);
        {
            let idle_io = SettingsIo::with_wake(Some(Arc::new(move || {
                idle_wakes_cb.fetch_add(1, Ordering::AcqRel);
            })));
            assert!(!idle_io.is_busy());
            assert_eq!(idle_wakes.load(Ordering::Acquire), 0);
        }
        assert_eq!(
            idle_wakes.load(Ordering::Acquire),
            0,
            "an idle settings worker must never wake the UI"
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.yaml");
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let (wake_entered_tx, wake_entered_rx) = channel::<()>();
        let (wake_release_tx, wake_release_rx) = channel::<()>();
        let release_rx = std::sync::Mutex::new(wake_release_rx);
        let io = SettingsIo::with_wake(Some(Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::AcqRel);
            let _ = wake_entered_tx.send(());
            let _ = release_rx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recv_timeout(Duration::from_secs(10));
        })));
        assert_eq!(wakes.load(Ordering::Acquire), 0);

        // 1. Save reply: deliver -> wake -> decrement in_flight.
        let mut config = Config::default();
        config.appearance.theme = horizon_core::AppearanceTheme::Light;
        io.save_config(path.clone(), config);
        wake_entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("save reply wakes UI");
        assert_eq!(wakes.load(Ordering::Acquire), 1);
        assert_eq!(
            io.in_flight_count(),
            1,
            "in_flight must still be 1 while wake callback runs"
        );
        assert!(io.is_busy());
        match io.poll().expect("reply must be delivered before wake runs") {
            SettingsReply::Saved(saved) => {
                assert_eq!(saved.mtime, super::super::util::settings_mtime(&path));
                assert!(saved.mtime.is_some());
            }
            SettingsReply::Reloaded { .. } => panic!("save answered reload"),
            SettingsReply::Home { .. } => panic!("a local request returned a home reply"),
            SettingsReply::Failed { error, .. } => panic!("save failed: {error}"),
        }
        assert!(
            io.is_busy(),
            "is_busy must stay true after poll until wake completes and in_flight decrements"
        );
        wake_release_tx.send(()).expect("release save wake");
        wait_for_worker_idle(&io);
        assert!(!io.is_busy());
        assert_eq!(wakes.load(Ordering::Acquire), 1);

        // 2. Reload reply: wakes exactly once.
        io.reload(path.clone());
        wake_entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("reload reply wakes UI");
        assert_eq!(wakes.load(Ordering::Acquire), 2);
        assert_eq!(io.in_flight_count(), 1);
        assert!(matches!(
            io.poll().expect("reload delivered before wake"),
            SettingsReply::Reloaded { config: Some(_), .. }
        ));
        assert!(io.is_busy());
        wake_release_tx.send(()).expect("release reload wake");
        wait_for_worker_idle(&io);
        assert!(!io.is_busy());
        assert_eq!(wakes.load(Ordering::Acquire), 2);

        // 3. Failed reply: still wakes exactly once.
        io.save_text(path, ":::not valid yaml::: [".to_string());
        wake_entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("failed reply wakes UI");
        assert_eq!(wakes.load(Ordering::Acquire), 3);
        assert_eq!(io.in_flight_count(), 1);
        assert!(matches!(
            io.poll().expect("failure delivered before wake"),
            SettingsReply::Failed { what: "save", .. }
        ));
        wake_release_tx.send(()).expect("release failed wake");
        wait_for_worker_idle(&io);
        assert!(!io.is_busy());
        assert_eq!(wakes.load(Ordering::Acquire), 3);
    }
}
