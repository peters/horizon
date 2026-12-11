//! Off-UI-thread worker for saving a `conversation-files-v1` stream to disk.
//!
//! Each save runs on its own thread named `sync-file-save`. The calling thread never
//! touches the disk and never waits. Because [`start_conversation_file_save`] requires
//! an already-opened [`ConversationFileFetchHandle`] from [`crate::sync::SyncSubscriber::request_conversation_file`],
//! the number of live save threads is bounded by the away client engine: at most 1 active
//! transfer plus `CONVERSATION_FILE_CLIENT_QUEUE_CAPACITY` (8) waiting requests = 9 live
//! threads; a tenth request fails with [`ConversationFileFetchError::Busy`] before any
//! thread starts.

use std::collections::VecDeque;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use thiserror::Error;

use super::name::sanitize_conversation_file_name;
use super::write::{CommitError, PartFileWriter};
use crate::sync::{ConversationFileEvent, ConversationFileFetchError, ConversationFileFetchHandle};

/// Minimum interval between progress wake callbacks (at most 10 wakes per second).
pub const SAVE_PROGRESS_WAKE_MIN_INTERVAL: Duration = Duration::from_millis(100);

const WORKER_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Callback invoked by a save worker to wake the UI or caller.
pub type ConversationFileSaveWake = Arc<dyn Fn() + Send + Sync>;

/// Typed error produced by a conversation sent-file save.
///
/// Disk errors carry only [`std::io::ErrorKind`] and never a file name or path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ConversationFileSaveError {
    #[error(transparent)]
    Fetch(#[from] ConversationFileFetchError),
    #[error("could not save conversation file: {0:?}")]
    Disk(ErrorKind),
    #[error("conversation file size on disk did not match declared size")]
    SizeMismatch,
}

/// Ordered lifecycle event emitted by [`ConversationFileSaveHandle`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversationFileSaveEvent {
    Started { total_size: u64 },
    Saved { path: PathBuf, total_size: u64 },
    Failed(ConversationFileSaveError),
}

/// Non-blocking handle to one in-flight conversation sent-file save.
///
/// Dropping this handle cancels the save and its underlying fetch transfer without blocking.
pub struct ConversationFileSaveHandle {
    request_id: u64,
    progress: Arc<SaveProgress>,
    events: Arc<Mutex<VecDeque<ConversationFileSaveEvent>>>,
    cancelled: Arc<AtomicBool>,
    cancel_fetch: Box<dyn Fn() + Send + Sync>,
}

impl ConversationFileSaveHandle {
    #[must_use]
    pub const fn request_id(&self) -> u64 {
        self.request_id
    }

    /// Bytes written so far and declared total size (`(0, 0)` before `Started`).
    #[must_use]
    pub fn progress(&self) -> (u64, u64) {
        (
            self.progress.received.load(Ordering::Acquire),
            self.progress.total.load(Ordering::Acquire),
        )
    }

    /// Non-blocking poll for the next save event.
    #[must_use]
    pub fn try_recv(&self) -> Option<ConversationFileSaveEvent> {
        self.events.lock().unwrap_or_else(PoisonError::into_inner).pop_front()
    }

    /// Cancel the save and its underlying fetch transfer without blocking.
    pub fn cancel(&self) {
        if !self.cancelled.swap(true, Ordering::AcqRel) {
            (self.cancel_fetch)();
        }
    }
}

impl Drop for ConversationFileSaveHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Default)]
struct SaveProgress {
    received: AtomicU64,
    total: AtomicU64,
}

/// Internal stream abstraction implemented by [`ConversationFileFetchHandle`] and test doubles.
pub(super) trait FileFetchSource: Send + Sync + 'static {
    fn request_id(&self) -> u64;
    fn recv_timeout(&self, timeout: Duration) -> Option<ConversationFileEvent>;
    fn cancel(&self);
}

impl FileFetchSource for ConversationFileFetchHandle {
    fn request_id(&self) -> u64 {
        Self::request_id(self)
    }

    fn recv_timeout(&self, timeout: Duration) -> Option<ConversationFileEvent> {
        Self::recv_timeout(self, timeout)
    }

    fn cancel(&self) {
        Self::cancel(self);
    }
}

/// Start saving a conversation sent-file stream to `target_dir` on a `sync-file-save` thread.
///
/// The calling thread never touches the disk and never waits. Pass an already-created
/// [`ConversationFileFetchHandle`] from [`crate::sync::SyncSubscriber::request_conversation_file`];
/// the engine's queue limit (1 active + 8 queued = 9) bounds the number of live save threads.
///
/// # Errors
/// Returns [`ConversationFileSaveError::Disk`] if the `sync-file-save` thread cannot be spawned.
pub fn start_conversation_file_save(
    handle: ConversationFileFetchHandle,
    target_dir: PathBuf,
    asset_text: &str,
    wake: Option<ConversationFileSaveWake>,
) -> Result<ConversationFileSaveHandle, ConversationFileSaveError> {
    spawn_save_worker(
        handle,
        target_dir,
        asset_text,
        wake,
        Box::new(Instant::now),
        Box::new(SystemTime::now),
    )
}

pub(super) fn spawn_save_worker<S: FileFetchSource>(
    source: S,
    target_dir: PathBuf,
    asset_text: &str,
    wake: Option<ConversationFileSaveWake>,
    mono_clock: Box<dyn Fn() -> Instant + Send>,
    wall_clock: Box<dyn Fn() -> SystemTime + Send>,
) -> Result<ConversationFileSaveHandle, ConversationFileSaveError> {
    let source = Arc::new(source);
    let request_id = source.request_id();
    let cancel_source = Arc::clone(&source);
    let cancel_fetch: Box<dyn Fn() + Send + Sync> = Box::new(move || cancel_source.cancel());
    let safe_name = sanitize_conversation_file_name(asset_text);
    let progress = Arc::new(SaveProgress::default());
    let events = Arc::new(Mutex::new(VecDeque::new()));
    let cancelled = Arc::new(AtomicBool::new(false));

    let ctx = WorkerContext {
        request_id,
        target_dir,
        safe_name,
        progress: Arc::clone(&progress),
        events: Arc::clone(&events),
        cancelled: Arc::clone(&cancelled),
        wake,
        mono_clock,
        wall_clock,
    };

    std::thread::Builder::new()
        .name("sync-file-save".into())
        .spawn(move || run_save_worker(&*source, &ctx))
        .map_err(|err| ConversationFileSaveError::Disk(err.kind()))?;

    Ok(ConversationFileSaveHandle {
        request_id,
        progress,
        events,
        cancelled,
        cancel_fetch,
    })
}

struct WorkerContext {
    request_id: u64,
    target_dir: PathBuf,
    safe_name: String,
    progress: Arc<SaveProgress>,
    events: Arc<Mutex<VecDeque<ConversationFileSaveEvent>>>,
    cancelled: Arc<AtomicBool>,
    wake: Option<ConversationFileSaveWake>,
    mono_clock: Box<dyn Fn() -> Instant + Send>,
    wall_clock: Box<dyn Fn() -> SystemTime + Send>,
}

impl WorkerContext {
    fn push_event(&self, event: ConversationFileSaveEvent) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(event);
    }

    fn wake_for_progress(&self, last_wake: &mut Option<Instant>) {
        let Some(wake) = &self.wake else {
            return;
        };
        let now = (self.mono_clock)();
        if last_wake.is_none_or(|prev| now.saturating_duration_since(prev) >= SAVE_PROGRESS_WAKE_MIN_INTERVAL) {
            *last_wake = Some(now);
            wake();
        }
    }

    fn wake_terminal(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }

    fn finish_failed(&self, err: ConversationFileSaveError) {
        self.push_event(ConversationFileSaveEvent::Failed(err));
        self.wake_terminal();
    }
}

fn run_save_worker<S: FileFetchSource>(source: &S, ctx: &WorkerContext) {
    let mut writer: Option<PartFileWriter> = None;
    let mut declared_total: Option<u64> = None;
    let mut last_wake: Option<Instant> = None;

    loop {
        if ctx.cancelled.load(Ordering::Acquire) {
            drop(writer);
            source.cancel();
            ctx.finish_failed(ConversationFileSaveError::Fetch(ConversationFileFetchError::Cancelled));
            return;
        }

        let Some(event) = source.recv_timeout(WORKER_POLL_INTERVAL) else {
            continue;
        };

        if ctx.cancelled.load(Ordering::Acquire) {
            drop(writer);
            source.cancel();
            ctx.finish_failed(ConversationFileSaveError::Fetch(ConversationFileFetchError::Cancelled));
            return;
        }

        match event {
            ConversationFileEvent::Started { total_size } => {
                if declared_total.is_some() {
                    drop(writer);
                    source.cancel();
                    ctx.finish_failed(ConversationFileSaveError::Fetch(ConversationFileFetchError::Protocol));
                    return;
                }
                declared_total = Some(total_size);
                ctx.progress.total.store(total_size, Ordering::Release);
                ctx.push_event(ConversationFileSaveEvent::Started { total_size });
                ctx.wake_for_progress(&mut last_wake);

                match PartFileWriter::start(ctx.target_dir.clone(), (ctx.wall_clock)()) {
                    Ok(w) => writer = Some(w),
                    Err(kind) => {
                        tracing::warn!(
                            request_id = ctx.request_id,
                            ?kind,
                            "conversation file save start failed"
                        );
                        source.cancel();
                        ctx.finish_failed(ConversationFileSaveError::Disk(kind));
                        return;
                    }
                }
            }
            ConversationFileEvent::Chunk(bytes) => {
                let Some(w) = writer.as_mut() else {
                    source.cancel();
                    ctx.finish_failed(ConversationFileSaveError::Fetch(ConversationFileFetchError::Protocol));
                    return;
                };
                if let Err(kind) = w.write_chunk(&bytes) {
                    tracing::warn!(
                        request_id = ctx.request_id,
                        ?kind,
                        "conversation file save write failed"
                    );
                    drop(writer);
                    source.cancel();
                    ctx.finish_failed(ConversationFileSaveError::Disk(kind));
                    return;
                }
                ctx.progress.received.store(w.bytes_written(), Ordering::Release);
                ctx.wake_for_progress(&mut last_wake);
            }
            ConversationFileEvent::Finished => {
                let (Some(total_size), Some(w)) = (declared_total, writer.take()) else {
                    source.cancel();
                    ctx.finish_failed(ConversationFileSaveError::SizeMismatch);
                    return;
                };
                match w.finish_and_commit(total_size, &ctx.safe_name) {
                    Ok(path) => {
                        ctx.progress.received.store(total_size, Ordering::Release);
                        ctx.push_event(ConversationFileSaveEvent::Saved { path, total_size });
                        ctx.wake_terminal();
                    }
                    Err(CommitError::SizeMismatch) => {
                        tracing::warn!(request_id = ctx.request_id, "conversation file save size mismatch");
                        ctx.finish_failed(ConversationFileSaveError::SizeMismatch);
                    }
                    Err(CommitError::Disk(kind)) => {
                        tracing::warn!(
                            request_id = ctx.request_id,
                            ?kind,
                            "conversation file save commit failed"
                        );
                        ctx.finish_failed(ConversationFileSaveError::Disk(kind));
                    }
                }
                return;
            }
            ConversationFileEvent::Failed(fetch_err) => {
                drop(writer);
                ctx.finish_failed(ConversationFileSaveError::Fetch(fetch_err));
                return;
            }
        }
    }
}
