//! Settings reads and writes on a worker thread.
//!
//! A save writes the store with `synchronous=FULL`, and a reload opens it and
//! waits for the file. Those are waits, so they run on this thread and never on
//! the UI thread, as
//! [`docs/architecture/ui-thread.md`](../../../../docs/architecture/ui-thread.md)
//! requires. The window applies a reply in a later frame.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use horizon_core::Config;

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

/// One request for the worker thread.
enum Request {
    Save {
        request_id: u64,
        generation: u64,
        origin: SaveOrigin,
        path: PathBuf,
        write: SettingsWrite,
    },
    Reload {
        request_id: u64,
        generation: u64,
        path: PathBuf,
    },
}

/// What the worker did, for the window to apply.
pub(super) enum SettingsReply {
    /// The save finished, and this is the YAML that describes the store now.
    Saved {
        request_id: u64,
        generation: u64,
        origin: SaveOrigin,
        path: PathBuf,
        text: String,
        config: Box<Config>,
    },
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
    requests: Sender<Request>,
    replies: Receiver<SettingsReply>,
    /// How many requests have no reply yet.
    pending: AtomicUsize,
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
    /// Start the worker. The thread ends when this handle is dropped.
    pub(super) fn new() -> Self {
        let (requests, request_rx) = channel::<Request>();
        let (reply_tx, replies) = channel::<SettingsReply>();
        let spawned = std::thread::Builder::new()
            .name("horizon-settings".to_string())
            .spawn(move || {
                while let Ok(request) = request_rx.recv() {
                    if reply_tx.send(serve(request)).is_err() {
                        return;
                    }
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
            next_request_id: AtomicU64::new(1),
            generation: AtomicU64::new(0),
        }
    }

    /// Start the real settings worker behind a channel gate so tests can step
    /// each queued request deterministically.
    #[cfg(test)]
    pub(super) fn new_gated() -> (Self, SettingsWorkerGate) {
        let (requests, request_rx) = channel::<Request>();
        let (reply_tx, replies) = channel::<SettingsReply>();
        let (release, release_rx) = channel::<()>();
        let (done_tx, done_rx) = channel::<()>();
        let spawned = std::thread::Builder::new()
            .name("horizon-settings-gated".to_string())
            .spawn(move || {
                while let Ok(request) = request_rx.recv() {
                    if release_rx.recv().is_err() {
                        return;
                    }
                    if reply_tx.send(serve(request)).is_err() {
                        return;
                    }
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
                next_request_id: AtomicU64::new(1),
                generation: AtomicU64::new(0),
            },
            SettingsWorkerGate {
                release,
                replied: done_rx,
            },
        )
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

    /// Whether a request is still running, so the window keeps drawing frames
    /// until its reply arrives.
    pub(super) fn is_busy(&self) -> bool {
        self.pending.load(Ordering::Relaxed) > 0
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
                self.pending.fetch_sub(1, Ordering::Relaxed);
                Some(reply)
            }
            // An empty channel and a closed one both mean no answer yet.
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => None,
        }
    }

    fn send(&self, request: Request) {
        if self.requests.send(request).is_err() {
            tracing::error!("the settings thread does not run");
            return;
        }
        self.pending.fetch_add(1, Ordering::Relaxed);
    }
}

fn serve(request: Request) -> SettingsReply {
    match request {
        Request::Save {
            request_id,
            generation,
            origin,
            path,
            write,
        } => match write {
            SettingsWrite::Config(config) => match Config::save(&path, &config) {
                Ok(()) => match config.to_yaml() {
                    Ok(text) => SettingsReply::Saved {
                        request_id,
                        generation,
                        origin,
                        path,
                        text,
                        config,
                    },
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
            },
            SettingsWrite::Text(text) => match Config::save_text(&path, &text) {
                Ok(()) => match Config::from_yaml(&text) {
                    // The store keeps settings, not text, so the window shows the
                    // canonical YAML of what it saved.
                    Ok(config) => match config.to_yaml() {
                        Ok(text) => SettingsReply::Saved {
                            request_id,
                            generation,
                            origin,
                            path,
                            text,
                            config: Box::new(config),
                        },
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
                },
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
            SettingsReply::Saved { text, config, .. } => {
                assert!(text.contains("theme: light"));
                assert_eq!(config.appearance.theme, horizon_core::AppearanceTheme::Light);
            }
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
            SettingsReply::Failed { error, .. } => panic!("{error}"),
            SettingsReply::Saved { .. } => panic!("a reload answered a save"),
        }
    }

    #[test]
    fn a_reload_of_nothing_reports_no_settings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let io = SettingsIo::new();
        io.reload(dir.path().join("config.yaml"));
        match wait(&io) {
            SettingsReply::Reloaded { config, .. } => assert!(config.is_none()),
            SettingsReply::Failed { error, .. } => panic!("{error}"),
            SettingsReply::Saved { .. } => panic!("a reload answered a save"),
        }
    }
}
