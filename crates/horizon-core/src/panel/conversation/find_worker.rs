//! Single background worker thread with a bounded, per-panel coalescing queue
//! for counting conversation find matches off the UI thread.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use horizon_conversation::ConversationDocument;

use super::find::{FindCounts, FindQuery, count_matches};
use super::worker::{CONVERSATION_WORKER_QUEUE_LIMIT, RepaintHook};
use crate::panel::PanelId;

#[cfg(test)]
type CountFn = Arc<dyn Fn(&ConversationDocument, &FindQuery, bool) -> FindCounts + Send + Sync>;

/// Request submitted to [`ConversationFindWorker`] to count matches in a
/// [`ConversationDocument`].
pub struct FindRequest {
    pub panel_id: PanelId,
    pub request_seq: u64,
    pub document: Arc<ConversationDocument>,
    pub query: FindQuery,
    pub lane_rows: bool,
    pub reply_tx: Sender<FindOutcome>,
    pub repaint: Option<RepaintHook>,
}

/// Result produced by [`ConversationFindWorker`] for a [`FindRequest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindOutcome {
    pub request_seq: u64,
    pub counts: Arc<FindCounts>,
}

#[derive(Default)]
struct WorkerState {
    queued: HashMap<PanelId, FindRequest>,
    order: VecDeque<PanelId>,
    running: bool,
    busy: bool,
    shutdown: bool,
}

struct WorkerShared {
    state: Mutex<WorkerState>,
    changed: Condvar,
    queue_limit: usize,
    #[cfg(test)]
    custom_count_fn: Option<CountFn>,
}

impl WorkerShared {
    fn lock(&self) -> MutexGuard<'_, WorkerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Application-wide single background worker that counts literal find matches
/// across [`ConversationDocument`]s off the UI thread.
///
/// The worker thread starts lazily on the first submitted request, coalesces
/// queued requests to at most one pending request per panel, processes one pass
/// at a time, and signals shutdown on drop without waiting.
pub struct ConversationFindWorker {
    shared: Arc<WorkerShared>,
}

impl Default for ConversationFindWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ConversationFindWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationFindWorker").finish_non_exhaustive()
    }
}

impl ConversationFindWorker {
    /// Create a conversation find worker with the default bounded queue capacity.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limit(CONVERSATION_WORKER_QUEUE_LIMIT)
    }

    #[cfg(test)]
    pub(crate) fn with_counter(queue_limit: usize, count_fn: CountFn) -> Self {
        Self {
            shared: Arc::new(WorkerShared {
                state: Mutex::new(WorkerState::default()),
                changed: Condvar::new(),
                queue_limit: queue_limit.max(1),
                custom_count_fn: Some(count_fn),
            }),
        }
    }

    fn with_limit(queue_limit: usize) -> Self {
        Self {
            shared: Arc::new(WorkerShared {
                state: Mutex::new(WorkerState::default()),
                changed: Condvar::new(),
                queue_limit,
                #[cfg(test)]
                custom_count_fn: None,
            }),
        }
    }

    /// Submit a find request for `req.panel_id`.
    ///
    /// If a request for the same panel is already queued, it is replaced in
    /// place without growing the queue. Returns `false` if the worker has shut
    /// down or the bounded queue is full for a new panel.
    #[must_use]
    pub fn submit(&self, req: FindRequest) -> bool {
        let mut state = self.shared.lock();
        if state.shutdown {
            return false;
        }
        let panel_id = req.panel_id;
        if let Some(existing) = state.queued.get_mut(&panel_id) {
            *existing = req;
        } else {
            if state.queued.len() >= self.shared.queue_limit {
                return false;
            }
            state.order.push_back(panel_id);
            state.queued.insert(panel_id, req);
        }
        self.ensure_started(&mut state);
        drop(state);
        self.shared.changed.notify_one();
        true
    }

    /// Remove any pending find request for `panel_id`.
    pub fn cancel_panel(&self, panel_id: PanelId) {
        let mut state = self.shared.lock();
        state.queued.remove(&panel_id);
        drop(state);
        self.shared.changed.notify_one();
    }

    /// Signal the worker thread to exit without waiting for any in-flight pass.
    pub fn shutdown(&self) {
        let mut state = self.shared.lock();
        state.shutdown = true;
        state.queued.clear();
        state.order.clear();
        drop(state);
        self.shared.changed.notify_all();
    }

    /// Signal shutdown and wait up to `timeout` for the worker thread to exit.
    /// Returns `true` when no worker thread is running.
    #[must_use]
    pub fn shutdown_and_wait(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.lock();
        state.shutdown = true;
        state.queued.clear();
        state.order.clear();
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

    /// Wait up to `timeout` until every queued pass has finished, including its
    /// trailing repaint hook. Returns `true` when the worker is idle.
    #[must_use]
    pub fn wait_until_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.lock();
        while state.running && (!state.queued.is_empty() || state.busy) {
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

    /// Whether the background worker thread is currently running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.shared.lock().running
    }

    fn ensure_started(&self, state: &mut WorkerState) {
        if state.running {
            return;
        }
        state.running = true;
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("conversation-find".into())
            .spawn(move || worker_loop(&shared));
        if let Err(error) = spawned {
            state.running = false;
            tracing::warn!(%error, "conversation find worker thread did not start");
        }
    }
}

impl Drop for ConversationFindWorker {
    fn drop(&mut self) {
        self.shutdown();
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
        let req = {
            let mut state = shared.lock();
            if state.busy {
                state.busy = false;
                shared.changed.notify_all();
            }
            loop {
                if state.shutdown {
                    return;
                }
                if let Some(req) = pop_next_request(&mut state) {
                    state.busy = true;
                    break req;
                }
                state = shared.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        };

        let counts = {
            #[cfg(test)]
            if let Some(custom) = &shared.custom_count_fn {
                custom(&req.document, &req.query, req.lane_rows)
            } else {
                count_matches(&req.document, &req.query, req.lane_rows)
            }
            #[cfg(not(test))]
            {
                count_matches(&req.document, &req.query, req.lane_rows)
            }
        };

        if shared.lock().shutdown {
            return;
        }

        let delivered = req
            .reply_tx
            .send(FindOutcome {
                request_seq: req.request_seq,
                counts: Arc::new(counts),
            })
            .is_ok();

        if delivered && let Some(repaint) = req.repaint {
            repaint();
        }
    }
}

fn pop_next_request(state: &mut WorkerState) -> Option<FindRequest> {
    while let Some(panel_id) = state.order.pop_front() {
        if let Some(req) = state.queued.remove(&panel_id) {
            return Some(req);
        }
    }
    None
}
