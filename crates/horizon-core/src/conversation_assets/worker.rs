//! Single-threaded off-UI-thread worker for header probing and bounded image decoding.
//!
//! Uses the same non-blocking shutdown pattern as [`crate::ConversationWorker`]:
//! dropping the worker sets the stop flag, drains queued jobs without running them,
//! wakes the worker thread, and returns immediately without joining an in-flight decode.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use horizon_conversation::AssetRef;

use crate::picture::{PictureError, decode_preview_from_opened_file_cancellable, probe_dimensions_from_opened_file};

use super::{
    ConversationAssetRoots, ImageLoadFailure, ImageLoadPhase, ImageWorkerOutcome, ImageWorkerPayload,
    MAX_PENDING_IMAGE_REQUESTS, map_resolve_error, open_resolved_asset,
};

pub(super) struct WorkerJob {
    pub(super) generation: u64,
    pub(super) asset: AssetRef,
    pub(super) roots: ConversationAssetRoots,
    pub(super) phase: ImageLoadPhase,
    pub(super) cancelled: Arc<AtomicBool>,
}

type JobRunner = Arc<dyn Fn(&WorkerJob, &AtomicBool) -> Result<ImageWorkerPayload, ImageLoadFailure> + Send + Sync>;

#[derive(Default)]
struct WorkerState {
    queued: VecDeque<WorkerJob>,
    running: bool,
    shutdown: bool,
}

struct WorkerShared {
    state: Mutex<WorkerState>,
    changed: Condvar,
    shutdown_flag: AtomicBool,
    queue_limit: usize,
    runner: JobRunner,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl WorkerShared {
    fn lock(&self) -> MutexGuard<'_, WorkerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_stopped(&self) -> bool {
        self.shutdown_flag.load(Ordering::Acquire)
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
    rx: Receiver<ImageWorkerOutcome>,
}

impl std::fmt::Debug for ConversationImageWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationImageWorker").finish_non_exhaustive()
    }
}

impl ConversationImageWorker {
    /// Start the background image worker with an optional repaint wake callback.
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
        let (out_tx, rx) = mpsc::channel::<ImageWorkerOutcome>();
        let shared = Arc::new(WorkerShared {
            state: Mutex::new(WorkerState {
                queued: VecDeque::new(),
                running: true,
                shutdown: false,
            }),
            changed: Condvar::new(),
            shutdown_flag: AtomicBool::new(false),
            queue_limit,
            runner,
            wake,
        });

        let thread_shared = Arc::clone(&shared);
        let spawned = thread::Builder::new()
            .name("conversation-image-loader".to_owned())
            .spawn(move || worker_loop(&thread_shared, &out_tx));
        if let Err(error) = spawned {
            let mut state = shared.lock();
            state.running = false;
            state.shutdown = true;
            shared.shutdown_flag.store(true, Ordering::Release);
            drop(state);
            shared.changed.notify_all();
            tracing::warn!(%error, "conversation image worker thread did not start");
        }

        Self { shared, rx }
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
        let mut state = self.shared.lock();
        if state.shutdown || state.queued.len() >= self.shared.queue_limit {
            return None;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        state.queued.push_back(WorkerJob {
            generation,
            asset,
            roots,
            phase,
            cancelled: Arc::clone(&cancelled),
        });
        drop(state);
        self.shared.changed.notify_one();
        Some(cancelled)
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
        for job in state.queued.drain(..) {
            job.cancelled.store(true, Ordering::Release);
        }
        drop(state);
        self.shared.changed.notify_all();
    }

    /// Signal shutdown and wait up to `timeout` for the worker thread to exit.
    /// Returns `true` when no worker thread is running.
    #[must_use]
    pub fn shutdown_and_wait(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        self.shared.shutdown_flag.store(true, Ordering::Release);
        let mut state = self.shared.lock();
        state.shutdown = true;
        for job in state.queued.drain(..) {
            job.cancelled.store(true, Ordering::Release);
        }
        self.shared.changed.notify_all();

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
        drop(state);
        self.shared.changed.notify_all();
    }
}

fn worker_loop(shared: &WorkerShared, out_tx: &Sender<ImageWorkerOutcome>) {
    let _guard = RunningGuard { shared };

    loop {
        let job = {
            let mut state = shared.lock();
            loop {
                if state.shutdown {
                    return;
                }
                if let Some(job) = state.queued.pop_front() {
                    if job.cancelled.load(Ordering::Acquire) {
                        continue;
                    }
                    break job;
                }
                state = shared.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        };

        if shared.is_stopped() {
            return;
        }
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
        if out_tx
            .send(ImageWorkerOutcome {
                generation: job.generation,
                asset: job.asset,
                result,
            })
            .is_err()
        {
            return;
        }
        if let Some(wake_fn) = &shared.wake {
            wake_fn();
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
