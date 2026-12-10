//! Single background worker thread with a bounded, per-panel coalescing queue
//! for building [`horizon_conversation::ConversationDocument`]s off the UI thread.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentInputField, AgentKind, ConversationDocument, IncrementalDocumentBuilder, InterruptMarker, ModelInfo,
    extract_agent_input_field, extract_interrupt_marker, extract_model_info,
};

use super::extract::GridSnapshot;
use crate::panel::PanelId;

/// Maximum number of distinct panels waiting in the conversation worker queue.
pub const CONVERSATION_WORKER_QUEUE_LIMIT: usize = 64;

/// Callback invoked by the worker thread only when a new document arrives for a
/// panel, so the UI wakes without a continuous repaint loop.
pub type RepaintHook = Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
type BuildFn =
    Arc<dyn Fn(AgentKind, &TerminalLines, Option<&ConversationDocument>) -> ConversationDocument + Send + Sync>;

pub(crate) struct BuildRequest {
    pub(crate) panel_id: PanelId,
    pub(crate) request_seq: u64,
    pub(crate) agent_kind: AgentKind,
    pub(crate) snapshot: GridSnapshot,
    pub(crate) reply_tx: Sender<BuildOutcome>,
    pub(crate) repaint: Option<RepaintHook>,
}

pub(crate) struct BuildOutcome {
    pub(crate) request_seq: u64,
    pub(crate) document: Arc<ConversationDocument>,
    pub(crate) model_info: Option<ModelInfo>,
    pub(crate) interrupt_marker: Option<InterruptMarker>,
    pub(crate) input_field: AgentInputField,
    pub(crate) changed: bool,
}

#[derive(Default)]
struct WorkerState {
    queued: HashMap<PanelId, BuildRequest>,
    order: VecDeque<PanelId>,
    clear_cache: HashSet<PanelId>,
    running: bool,
    busy: bool,
    shutdown: bool,
}

struct WorkerShared {
    state: Mutex<WorkerState>,
    changed: Condvar,
    queue_limit: usize,
    #[cfg(test)]
    custom_build_fn: Option<BuildFn>,
}

impl WorkerShared {
    fn lock(&self) -> MutexGuard<'_, WorkerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Application-wide single background worker that converts copied terminal
/// snapshots into validated [`ConversationDocument`]s.
///
/// The worker thread starts lazily on the first submitted request, coalesces
/// queued updates to at most one pending request per panel, and never touches
/// any [`crate::Terminal`] or its mutex. Dropping the worker signals shutdown
/// without blocking.
pub struct ConversationWorker {
    shared: Arc<WorkerShared>,
}

impl Default for ConversationWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ConversationWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationWorker").finish_non_exhaustive()
    }
}

impl ConversationWorker {
    /// Create a conversation worker with the default bounded queue capacity.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limit(CONVERSATION_WORKER_QUEUE_LIMIT)
    }

    #[cfg(test)]
    pub(crate) fn with_builder(queue_limit: usize, build_fn: BuildFn) -> Self {
        Self {
            shared: Arc::new(WorkerShared {
                state: Mutex::new(WorkerState::default()),
                changed: Condvar::new(),
                queue_limit: queue_limit.max(1),
                custom_build_fn: Some(build_fn),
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
                custom_build_fn: None,
            }),
        }
    }

    /// Submit a build request for `req.panel_id`.
    ///
    /// If a request for the same panel is already queued, it is replaced in
    /// place without growing the queue. Returns `false` if the worker has shut
    /// down or the bounded queue is full for a new panel.
    pub(crate) fn submit(&self, req: BuildRequest) -> bool {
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

    /// Drop any queued build for `panel_id` and clear its cached previous
    /// document on the worker thread.
    pub fn cancel_panel(&self, panel_id: PanelId) {
        let mut state = self.shared.lock();
        state.queued.remove(&panel_id);
        state.clear_cache.insert(panel_id);
        drop(state);
        self.shared.changed.notify_one();
    }

    /// Signal the worker thread to exit without waiting for any in-flight build.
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

    /// Wait up to `timeout` until every queued build has finished, including
    /// its trailing repaint hook. Returns `true` when the worker is idle.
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
            .name("horizon-conversation".into())
            .spawn(move || worker_loop(&shared));
        if let Err(error) = spawned {
            state.running = false;
            tracing::warn!(%error, "conversation worker thread did not start");
        }
    }
}

impl Drop for ConversationWorker {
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
    let mut last_docs: HashMap<PanelId, Arc<ConversationDocument>> = HashMap::new();
    let mut incremental_builders: HashMap<PanelId, (AgentKind, IncrementalDocumentBuilder)> = HashMap::new();
    let mut last_models: HashMap<PanelId, Option<ModelInfo>> = HashMap::new();
    let mut last_interrupts: HashMap<PanelId, Option<InterruptMarker>> = HashMap::new();
    let mut last_input_fields: HashMap<PanelId, AgentInputField> = HashMap::new();

    loop {
        let req = {
            let mut state = shared.lock();
            if state.busy {
                state.busy = false;
                shared.changed.notify_all();
            }
            loop {
                if !state.clear_cache.is_empty() {
                    for panel_id in state.clear_cache.drain() {
                        last_docs.remove(&panel_id);
                        incremental_builders.remove(&panel_id);
                        last_models.remove(&panel_id);
                        last_interrupts.remove(&panel_id);
                        last_input_fields.remove(&panel_id);
                    }
                }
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

        let lines = req.snapshot.into_terminal_lines();
        let previous = last_docs.get(&req.panel_id);
        let built = {
            #[cfg(test)]
            if let Some(custom) = &shared.custom_build_fn {
                custom(req.agent_kind, &lines, previous.map(Arc::as_ref))
            } else {
                build_incremental(&mut incremental_builders, req.panel_id, req.agent_kind, &lines)
            }
            #[cfg(not(test))]
            {
                build_incremental(&mut incremental_builders, req.panel_id, req.agent_kind, &lines)
            }
        };
        let model_info = extract_model_info(req.agent_kind, &lines);
        let interrupt_marker = extract_interrupt_marker(req.agent_kind, &lines);
        let input_field = extract_agent_input_field(req.agent_kind, &lines);
        let model_changed = last_models.get(&req.panel_id).is_none_or(|prev| prev != &model_info);
        let interrupt_changed = last_interrupts
            .get(&req.panel_id)
            .is_none_or(|prev| prev != &interrupt_marker);
        let input_field_changed = last_input_fields
            .get(&req.panel_id)
            .is_none_or(|prev| prev != &input_field);
        let changed = match previous {
            None => true,
            Some(prev) => {
                built.revision != prev.revision
                    || built.has_conversation_form != prev.has_conversation_form
                    || model_changed
                    || interrupt_changed
                    || input_field_changed
            }
        };
        let doc = Arc::new(built);

        if shared.lock().shutdown {
            return;
        }

        let delivered = req
            .reply_tx
            .send(BuildOutcome {
                request_seq: req.request_seq,
                document: Arc::clone(&doc),
                model_info: model_info.clone(),
                interrupt_marker,
                input_field: input_field.clone(),
                changed,
            })
            .is_ok();

        if delivered {
            last_docs.insert(req.panel_id, doc);
            last_models.insert(req.panel_id, model_info);
            last_interrupts.insert(req.panel_id, interrupt_marker);
            last_input_fields.insert(req.panel_id, input_field);
            if changed && let Some(repaint) = req.repaint {
                repaint();
            }
        } else {
            last_docs.remove(&req.panel_id);
            incremental_builders.remove(&req.panel_id);
            last_models.remove(&req.panel_id);
            last_interrupts.remove(&req.panel_id);
            last_input_fields.remove(&req.panel_id);
        }
    }
}

fn build_incremental(
    builders: &mut HashMap<PanelId, (AgentKind, IncrementalDocumentBuilder)>,
    panel_id: PanelId,
    agent_kind: AgentKind,
    lines: &TerminalLines,
) -> ConversationDocument {
    let entry = builders
        .entry(panel_id)
        .or_insert_with(|| (agent_kind, IncrementalDocumentBuilder::new(agent_kind)));
    if entry.0 != agent_kind {
        *entry = (agent_kind, IncrementalDocumentBuilder::new(agent_kind));
    }
    entry.1.build(lines).clone()
}

fn pop_next_request(state: &mut WorkerState) -> Option<BuildRequest> {
    while let Some(panel_id) = state.order.pop_front() {
        if let Some(req) = state.queued.remove(&panel_id) {
            return Some(req);
        }
    }
    None
}
