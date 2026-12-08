//! Ordered background worker for reading, updating, and persisting recent folders.
//!
//! All file I/O (JSON load/save, directory existence checks, canonicalization,
//! and `.git/HEAD` reads) runs on this single worker thread so the UI thread
//! never blocks on disk.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use super::{RecentFolderSnapshot, RecentFoldersStore};

enum Command {
    SetStoragePath(Option<PathBuf>),
    Record {
        path: PathBuf,
        name: String,
        now_secs: u64,
    },
    Refresh {
        path: PathBuf,
        now_secs: u64,
    },
    LoadSnapshot {
        reply: mpsc::Sender<Vec<RecentFolderSnapshot>>,
        on_ready: Option<Box<dyn FnOnce() + Send>>,
    },
    Flush {
        reply: mpsc::Sender<()>,
    },
}

/// Handle to the ordered background worker that owns recent-folder persistence.
pub struct RecentFoldersWorker {
    storage_path: Option<PathBuf>,
    tx: Option<mpsc::Sender<Command>>,
}

impl RecentFoldersWorker {
    /// Create a worker handle backed by `storage_path`, or in-memory only when `None`.
    ///
    /// The background thread is spawned lazily on the first operation.
    #[must_use]
    pub const fn new(storage_path: Option<PathBuf>) -> Self {
        Self { storage_path, tx: None }
    }

    /// Create an in-memory-only worker handle that never reads or writes disk.
    #[must_use]
    pub const fn ephemeral() -> Self {
        Self::new(None)
    }

    /// Switch the backing file path (or disable persistence with `None`).
    pub fn set_storage_path(&mut self, storage_path: Option<PathBuf>) {
        if self.storage_path == storage_path {
            return;
        }
        self.storage_path.clone_from(&storage_path);
        if let Some(tx) = &self.tx {
            let _ = tx.send(Command::SetStoragePath(storage_path));
        }
    }

    /// Record a folder as used now, persisting off the UI thread when enabled.
    pub fn record(&mut self, path: PathBuf, name: String, now_secs: u64) {
        let tx = self.ensure_started();
        let _ = tx.send(Command::Record { path, name, now_secs });
    }

    /// Refresh a folder's timestamp (for example when its workspace is closed).
    pub fn refresh(&mut self, path: PathBuf, now_secs: u64) {
        let tx = self.ensure_started();
        let _ = tx.send(Command::Refresh { path, now_secs });
    }

    /// Request the current existing recent folders with their Git branch text.
    ///
    /// Calls `on_ready` on the worker thread after sending the snapshot (for
    /// example to call `egui::Context::request_repaint`).
    #[must_use]
    pub fn request_snapshot(
        &mut self,
        on_ready: Option<Box<dyn FnOnce() + Send>>,
    ) -> mpsc::Receiver<Vec<RecentFolderSnapshot>> {
        let (reply, rx) = mpsc::channel();
        let tx = self.ensure_started();
        let _ = tx.send(Command::LoadSnapshot { reply, on_ready });
        rx
    }

    /// Wait up to `timeout` for all queued operations to finish.
    ///
    /// Returns `true` if the queue drained within `timeout` (or was never started).
    #[must_use]
    pub fn flush(&self, timeout: Duration) -> bool {
        let Some(tx) = &self.tx else {
            return true;
        };
        let (reply, rx) = mpsc::channel();
        if tx.send(Command::Flush { reply }).is_err() {
            return true;
        }
        rx.recv_timeout(timeout).is_ok()
    }

    fn ensure_started(&mut self) -> &mpsc::Sender<Command> {
        if self.tx.is_none() {
            let (tx, rx) = mpsc::channel();
            let initial_path = self.storage_path.clone();
            let spawn_result = std::thread::Builder::new()
                .name("recent-folders".to_string())
                .spawn(move || run_worker(initial_path, &rx));
            if let Err(error) = spawn_result {
                tracing::warn!(%error, "failed to spawn recent-folders worker thread");
            }
            self.tx = Some(tx);
        }
        self.tx
            .as_ref()
            .unwrap_or_else(|| unreachable!("sender initialized above"))
    }
}

fn run_worker(mut storage_path: Option<PathBuf>, rx: &mpsc::Receiver<Command>) {
    let mut store = RecentFoldersStore::default();
    let mut loaded = false;

    while let Ok(command) = rx.recv() {
        match command {
            Command::SetStoragePath(next_path) => {
                if storage_path != next_path {
                    storage_path = next_path;
                    store = RecentFoldersStore::default();
                    loaded = false;
                }
            }
            Command::Record { path, name, now_secs } => {
                ensure_loaded(&mut store, &mut loaded, storage_path.as_deref());
                store.record(path, &name, now_secs);
                persist_if_configured(&store, storage_path.as_deref());
            }
            Command::Refresh { path, now_secs } => {
                ensure_loaded(&mut store, &mut loaded, storage_path.as_deref());
                store.refresh(path, now_secs);
                persist_if_configured(&store, storage_path.as_deref());
            }
            Command::LoadSnapshot { reply, on_ready } => {
                ensure_loaded(&mut store, &mut loaded, storage_path.as_deref());
                let snapshot = store.snapshot_existing();
                let _ = reply.send(snapshot);
                if let Some(callback) = on_ready {
                    callback();
                }
            }
            Command::Flush { reply } => {
                let _ = reply.send(());
            }
        }
    }
}

fn ensure_loaded(store: &mut RecentFoldersStore, loaded: &mut bool, storage_path: Option<&std::path::Path>) {
    if *loaded {
        return;
    }
    *loaded = true;
    if let Some(path) = storage_path {
        *store = RecentFoldersStore::load_from_path(path);
    }
}

fn persist_if_configured(store: &RecentFoldersStore, storage_path: Option<&std::path::Path>) {
    let Some(path) = storage_path else {
        return;
    };
    if let Err(error) = store.save_to_path(path) {
        tracing::warn!(%error, path = %path.display(), "failed to save recent folders");
    }
}
