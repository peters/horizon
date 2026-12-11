//! Single-threaded off-UI-thread worker for header probing and bounded image decoding.
//!
//! Uses the same non-blocking shutdown pattern as [`crate::ConversationWorker`]:
//! dropping the worker sets the stop flag, drains queued jobs without running them,
//! wakes the worker thread, and returns immediately without joining an in-flight decode.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use horizon_conversation::AssetRef;

use crate::picture::{PictureError, decode_preview_from_opened_file_cancellable, probe_dimensions_from_opened_file};

use super::{
    ConversationAssetRoots, ImageLoadFailure, ImageLoadPhase, ImageWorkerOutcome, ImageWorkerPayload,
    MAX_PENDING_IMAGE_REQUESTS, map_resolve_error, open_resolved_asset, resolve_asset_for_open,
};

type WakeHook = Arc<dyn Fn() + Send + Sync>;
type AssetOpener = Arc<dyn Fn(&Path) + Send + Sync>;

/// Maximum number of capacity-waiter wake hooks retained while the local
/// worker queue is full.
const MAX_CAPACITY_WAITERS: usize = 64;

/// Reason a local [`ConversationImageWorker`] or [`ConversationImageClient`]
/// did not enqueue a probe or decode job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageWorkerSubmitRefusal {
    /// The shared worker queue is full now and will have room when a queued
    /// job pops or finishes.
    CapacityFull,
    /// The worker has shut down and will accept no further jobs.
    Stopped,
}

pub(super) struct WorkerJob {
    pub(super) generation: u64,
    pub(super) asset: AssetRef,
    pub(super) roots: ConversationAssetRoots,
    pub(super) phase: ImageLoadPhase,
    pub(super) cancelled: Arc<AtomicBool>,
    reply_tx: Sender<ImageWorkerOutcome>,
    wake: Option<WakeHook>,
}

enum QueuedWork {
    Load(WorkerJob),
    Open {
        asset: AssetRef,
        roots: ConversationAssetRoots,
        opener: AssetOpener,
    },
}

impl QueuedWork {
    fn is_cancelled(&self) -> bool {
        match self {
            Self::Load(job) => job.cancelled.load(Ordering::Acquire),
            Self::Open { .. } => false,
        }
    }

    fn cancel(&self) {
        if let Self::Load(job) = self {
            job.cancelled.store(true, Ordering::Release);
        }
    }
}

type JobRunner = Arc<dyn Fn(&WorkerJob, &AtomicBool) -> Result<ImageWorkerPayload, ImageLoadFailure> + Send + Sync>;

#[derive(Default)]
struct WorkerState {
    queued: VecDeque<QueuedWork>,
    capacity_waiters: Vec<WakeHook>,
    running: bool,
    busy: bool,
    shutdown: bool,
}

struct WorkerShared {
    state: Mutex<WorkerState>,
    changed: Condvar,
    shutdown_flag: AtomicBool,
    queue_limit: usize,
    runner: JobRunner,
    wake: Option<WakeHook>,
}

impl WorkerShared {
    fn lock(&self) -> MutexGuard<'_, WorkerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_stopped(&self) -> bool {
        self.shutdown_flag.load(Ordering::Acquire)
    }

    fn ensure_started(self: &Arc<Self>, state: &mut WorkerState) {
        if state.running || state.shutdown {
            return;
        }
        state.running = true;
        let thread_shared = Arc::clone(self);
        let spawned = thread::Builder::new()
            .name("conversation-image-loader".to_owned())
            .spawn(move || worker_loop(&thread_shared));
        if let Err(error) = spawned {
            state.running = false;
            state.shutdown = true;
            self.shutdown_flag.store(true, Ordering::Release);
            self.changed.notify_all();
            tracing::warn!(%error, "conversation image worker thread did not start");
        }
    }

    fn submit_load(
        self: &Arc<Self>,
        generation: u64,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
        reply_tx: Sender<ImageWorkerOutcome>,
        wake: Option<WakeHook>,
    ) -> Result<Arc<AtomicBool>, ImageWorkerSubmitRefusal> {
        let mut state = self.lock();
        if state.shutdown {
            return Err(ImageWorkerSubmitRefusal::Stopped);
        }
        state.queued.retain(|work| !work.is_cancelled());
        if state.queued.len() >= self.queue_limit {
            if let Some(hook) = wake
                && state.capacity_waiters.len() < MAX_CAPACITY_WAITERS
            {
                state.capacity_waiters.push(hook);
            }
            return Err(ImageWorkerSubmitRefusal::CapacityFull);
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        state.queued.push_back(QueuedWork::Load(WorkerJob {
            generation,
            asset,
            roots,
            phase,
            cancelled: Arc::clone(&cancelled),
            reply_tx,
            wake,
        }));
        self.ensure_started(&mut state);
        drop(state);
        self.changed.notify_one();
        Ok(cancelled)
    }
}

/// Per-panel client handle for a shared [`ConversationImageWorker`].
///
/// Each client owns its own non-blocking outcome channel so multiple panels can
/// share one background worker thread without cross-panel result contention.
/// Dropping a client does not shut down the shared worker.
pub struct ConversationImageClient {
    shared: Arc<WorkerShared>,
    reply_tx: Sender<ImageWorkerOutcome>,
    reply_rx: Receiver<ImageWorkerOutcome>,
    wake: Option<WakeHook>,
}

impl std::fmt::Debug for ConversationImageClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationImageClient").finish_non_exhaustive()
    }
}

impl ConversationImageClient {
    /// Submit a header probe or decode job to the shared worker without blocking,
    /// returning a typed refusal class when the job was not queued.
    ///
    /// # Errors
    ///
    /// Returns [`ImageWorkerSubmitRefusal::CapacityFull`] when the shared queue
    /// is full or [`ImageWorkerSubmitRefusal::Stopped`] when the worker has shut
    /// down.
    pub fn try_submit(
        &self,
        generation: u64,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Result<Arc<AtomicBool>, ImageWorkerSubmitRefusal> {
        self.shared.submit_load(
            generation,
            asset,
            roots,
            phase,
            self.reply_tx.clone(),
            self.wake.clone(),
        )
    }

    /// Submit a header probe or decode job to the shared worker without blocking.
    #[must_use]
    pub fn submit(
        &self,
        generation: u64,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Option<Arc<AtomicBool>> {
        self.try_submit(generation, asset, roots, phase).ok()
    }

    /// Non-blocking poll for one completed outcome addressed to this client.
    #[must_use]
    pub fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        self.reply_rx.try_recv().ok()
    }
}

/// Single-threaded off-UI-thread worker for header probing and bounded image decoding.
///
/// Jobs are bounded by [`MAX_PENDING_IMAGE_REQUESTS`], support cooperative cancellation
/// when a block leaves view, and invoke the optional wake callback only after sending
/// a completed outcome. Dropping the worker signals shutdown, drains the queue without
/// running pending jobs, and returns immediately without blocking the caller.
pub struct ConversationImageWorker {
    shared: Arc<WorkerShared>,
    default_tx: Sender<ImageWorkerOutcome>,
    rx: Receiver<ImageWorkerOutcome>,
}

impl Default for ConversationImageWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ConversationImageWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationImageWorker").finish_non_exhaustive()
    }
}

impl ConversationImageWorker {
    /// Create a lazy shared image worker that starts its background thread only
    /// when the first probe, decode, or open job is submitted.
    #[must_use]
    pub fn new() -> Self {
        let (default_tx, rx) = mpsc::channel::<ImageWorkerOutcome>();
        let shared = Arc::new(WorkerShared {
            state: Mutex::new(WorkerState::default()),
            changed: Condvar::new(),
            shutdown_flag: AtomicBool::new(false),
            queue_limit: MAX_PENDING_IMAGE_REQUESTS,
            runner: Arc::new(run_default_job),
            wake: None,
        });
        Self { shared, default_tx, rx }
    }

    /// Start the background image worker immediately with an optional repaint wake callback.
    #[must_use]
    pub fn spawn(wake: Option<Arc<dyn Fn() + Send + Sync>>) -> Self {
        Self::spawn_with_runner(wake, MAX_PENDING_IMAGE_REQUESTS, Arc::new(run_default_job))
    }

    #[cfg(test)]
    pub(super) fn spawn_with_test_runner(
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
        queue_limit: usize,
        runner: JobRunner,
    ) -> Self {
        Self::spawn_with_runner(wake, queue_limit.max(1), runner)
    }

    fn spawn_with_runner(wake: Option<Arc<dyn Fn() + Send + Sync>>, queue_limit: usize, runner: JobRunner) -> Self {
        let (default_tx, rx) = mpsc::channel::<ImageWorkerOutcome>();
        let shared = Arc::new(WorkerShared {
            state: Mutex::new(WorkerState::default()),
            changed: Condvar::new(),
            shutdown_flag: AtomicBool::new(false),
            queue_limit,
            runner,
            wake,
        });
        {
            let mut state = shared.lock();
            shared.ensure_started(&mut state);
        }
        Self { shared, default_tx, rx }
    }

    /// Whether the background image worker thread is currently running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.shared.lock().running
    }

    /// Create a per-panel [`ConversationImageClient`] backed by this shared worker.
    ///
    /// Does not start the worker thread until the client submits its first job.
    #[must_use]
    pub fn client(&self, wake: Option<Arc<dyn Fn() + Send + Sync>>) -> ConversationImageClient {
        let (reply_tx, reply_rx) = mpsc::channel();
        ConversationImageClient {
            shared: Arc::clone(&self.shared),
            reply_tx,
            reply_rx,
            wake,
        }
    }

    /// Resolve `asset` against `roots` on the worker thread and invoke `opener`
    /// with its canonical path only if resolution succeeds.
    ///
    /// Never blocks the caller and never invokes `opener` for paths outside `roots`.
    pub fn open_asset(
        &self,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        opener: Arc<dyn Fn(&Path) + Send + Sync>,
    ) -> bool {
        let mut state = self.shared.lock();
        if state.shutdown {
            return false;
        }
        state.queued.retain(|work| !work.is_cancelled());
        if state.queued.len() >= self.shared.queue_limit {
            return false;
        }
        state.queued.push_back(QueuedWork::Open { asset, roots, opener });
        self.shared.ensure_started(&mut state);
        drop(state);
        self.shared.changed.notify_one();
        true
    }

    /// Enqueue a header probe or decode job without blocking the caller,
    /// returning a typed refusal class when the job was not queued.
    ///
    /// # Errors
    ///
    /// Returns [`ImageWorkerSubmitRefusal::CapacityFull`] when the bounded queue
    /// is full or [`ImageWorkerSubmitRefusal::Stopped`] when the worker has shut
    /// down.
    pub fn try_submit(
        &self,
        generation: u64,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Result<Arc<AtomicBool>, ImageWorkerSubmitRefusal> {
        self.shared.submit_load(
            generation,
            asset,
            roots,
            phase,
            self.default_tx.clone(),
            self.shared.wake.clone(),
        )
    }

    /// Enqueue a header probe or decode job without blocking the caller.
    ///
    /// Returns `Some(cancel_flag)` when accepted, or `None` when the bounded queue is full
    /// or the worker has stopped.
    #[must_use]
    pub fn submit(
        &self,
        generation: u64,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Option<Arc<AtomicBool>> {
        self.try_submit(generation, asset, roots, phase).ok()
    }

    /// Non-blocking poll for one completed outcome. Never blocks the UI thread.
    #[must_use]
    pub fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        self.rx.try_recv().ok()
    }

    /// Signal the worker thread to stop, drain all queued jobs without running them,
    /// and return immediately without waiting for any in-flight decode.
    pub fn shutdown(&self) {
        self.shared.shutdown_flag.store(true, Ordering::Release);
        let mut state = self.shared.lock();
        state.shutdown = true;
        state.capacity_waiters.clear();
        for work in state.queued.drain(..) {
            work.cancel();
        }
        drop(state);
        self.shared.changed.notify_all();
    }

    fn wait_while_locked(
        &self,
        mut state: MutexGuard<'_, WorkerState>,
        timeout: Duration,
        mut pred: impl FnMut(&WorkerState) -> bool,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        while pred(&state) {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next, _) = self
                .shared
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
        }
        true
    }

    /// Signal shutdown and wait up to `timeout` for the worker thread to exit.
    /// Returns `true` when no worker thread is running.
    #[must_use]
    pub fn shutdown_and_wait(&self, timeout: Duration) -> bool {
        self.shared.shutdown_flag.store(true, Ordering::Release);
        let mut state = self.shared.lock();
        state.shutdown = true;
        for work in state.queued.drain(..) {
            work.cancel();
        }
        self.shared.changed.notify_all();
        self.wait_while_locked(state, timeout, |s| s.running)
    }

    /// Wait up to `timeout` until every queued image job has finished,
    /// including its trailing wake hook. Returns `true` when the worker is idle.
    #[must_use]
    pub fn wait_until_idle(&self, timeout: Duration) -> bool {
        let state = self.shared.lock();
        self.wait_while_locked(state, timeout, |s| s.running && (!s.queued.is_empty() || s.busy))
    }

    #[cfg(test)]
    pub(super) fn running_observer(&self) -> RunningObserver {
        RunningObserver {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl Drop for ConversationImageWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
pub(super) struct RunningObserver {
    shared: Arc<WorkerShared>,
}

#[cfg(test)]
impl RunningObserver {
    pub(super) fn wait_stopped(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.lock();
        while state.running {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next, _) = self
                .shared
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
        }
        true
    }
}

struct RunningGuard<'a> {
    shared: &'a WorkerShared,
}

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.running = false;
        state.busy = false;
        drop(state);
        self.shared.changed.notify_all();
    }
}

fn worker_loop(shared: &WorkerShared) {
    let _guard = RunningGuard { shared };

    loop {
        let (work, waiters) = {
            let mut state = shared.lock();
            if state.busy {
                state.busy = false;
                shared.changed.notify_all();
            }
            loop {
                if state.shutdown {
                    return;
                }
                if let Some(work) = state.queued.pop_front() {
                    let waiters = std::mem::take(&mut state.capacity_waiters);
                    if work.is_cancelled() {
                        drop(state);
                        for wake in waiters {
                            wake();
                        }
                        state = shared.lock();
                        continue;
                    }
                    state.busy = true;
                    break (work, waiters);
                }
                state = shared.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        };
        for wake in waiters {
            wake();
        }

        if shared.is_stopped() {
            return;
        }

        match work {
            QueuedWork::Open { asset, roots, opener } => match resolve_asset_for_open(&asset, &roots) {
                Ok(resolved) => opener(&resolved.canonical_path),
                Err(error) => {
                    tracing::debug!(%error, asset = %asset.as_str(), "refused to open conversation embed");
                }
            },
            QueuedWork::Load(job) => {
                if job.cancelled.load(Ordering::Acquire) {
                    continue;
                }
                let result = (shared.runner)(&job, &shared.shutdown_flag);
                if shared.is_stopped() {
                    return;
                }
                if job.cancelled.load(Ordering::Acquire) {
                    continue;
                }
                let wake = job.wake;
                if job
                    .reply_tx
                    .send(ImageWorkerOutcome {
                        generation: job.generation,
                        asset: job.asset,
                        result,
                    })
                    .is_ok()
                    && let Some(wake_fn) = wake
                {
                    wake_fn();
                }
            }
        }
    }
}

fn run_default_job(job: &WorkerJob, shutdown: &AtomicBool) -> Result<ImageWorkerPayload, ImageLoadFailure> {
    let is_stopped = || shutdown.load(Ordering::Acquire) || job.cancelled.load(Ordering::Acquire);
    if is_stopped() {
        return Err(ImageLoadFailure::DecodeError);
    }
    let opened = open_resolved_asset(&job.asset, &job.roots).map_err(map_resolve_error)?;
    if is_stopped() {
        return Err(ImageLoadFailure::DecodeError);
    }
    match job.phase {
        ImageLoadPhase::ProbeHeader => {
            let file_size =
                probe_dimensions_from_opened_file(opened.file, job.roots.max_bytes).map_err(map_picture_error)?;
            Ok(ImageWorkerPayload::Header {
                file_size,
                byte_len: opened.resolved.byte_len,
            })
        }
        ImageLoadPhase::Decode { max_side } => {
            let preview =
                decode_preview_from_opened_file_cancellable(opened.file, max_side, job.roots.max_bytes, is_stopped)
                    .map_err(map_picture_error)?;
            Ok(ImageWorkerPayload::Decoded {
                preview,
                byte_len: opened.resolved.byte_len,
            })
        }
    }
}

fn map_picture_error(err: PictureError) -> ImageLoadFailure {
    match err {
        PictureError::TooLarge => ImageLoadFailure::TooLarge,
        PictureError::Unreadable => ImageLoadFailure::DecodeError,
    }
}
