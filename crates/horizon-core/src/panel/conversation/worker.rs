//! Single background worker thread with a bounded, per-panel coalescing queue
//! for building [`horizon_conversation::ConversationDocument`]s off the UI thread.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentInputField, AgentKind, ConversationDocument, IncrementalDocumentBuilder, InterruptMarker, LineRange,
    ModelInfo, extract_agent_input_field, extract_interrupt_marker, extract_model_info,
};

use super::extract::GridSnapshot;
#[cfg(test)]
use super::paging::worker_state::WorkerThreadOpHook;
use super::paging::worker_state::{LoadOlderPagePayload, PageJobOutcome, PagedTailOutcome, PanelPagedState};
use crate::panel::PanelId;

/// Maximum number of distinct panels waiting in the conversation worker queue.
pub const CONVERSATION_WORKER_QUEUE_LIMIT: usize = 64;

/// Callback invoked by the worker thread only when a new document arrives for a
/// panel, so the UI wakes without a continuous repaint loop.
pub type RepaintHook = Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
type BuildFn =
    Arc<dyn Fn(AgentKind, &TerminalLines, Option<&ConversationDocument>) -> ConversationDocument + Send + Sync>;

#[cfg(test)]
pub(crate) type PageJobHook = Arc<dyn Fn(PanelId, u64) + Send + Sync>;

pub(crate) struct BuildRequest {
    pub(crate) panel_id: PanelId,
    pub(crate) request_seq: u64,
    pub(crate) agent_kind: AgentKind,
    pub(crate) snapshot: GridSnapshot,
    pub(crate) reply_tx: Sender<BuildOutcome>,
    pub(crate) repaint: Option<RepaintHook>,
}

pub(crate) struct PagedTailRequest {
    pub(crate) panel_id: PanelId,
    pub(crate) request_seq: u64,
    pub(crate) reset_epoch: u64,
    pub(crate) max_older_pages: usize,
    pub(crate) agent_kind: AgentKind,
    pub(crate) snapshot: GridSnapshot,
    pub(crate) reply_tx: Sender<SourceWorkerOutcome>,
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

pub(crate) enum SourceWorkerOutcome {
    Tail {
        outcome: BuildOutcome,
        paged: PagedTailOutcome,
    },
    Page(PageJobOutcome),
}

pub(crate) enum PageJobKind {
    LoadOlder(LoadOlderPagePayload),
    ReleaseOutside {
        keep_range: LineRange,
        max_older_pages: usize,
    },
}

pub(crate) struct PageJob {
    pub(crate) panel_id: PanelId,
    pub(crate) job_id: u64,
    pub(crate) reset_epoch: u64,
    pub(crate) page_load_epoch: u64,
    pub(crate) agent_kind: AgentKind,
    pub(crate) max_older_pages: usize,
    pub(crate) kind: PageJobKind,
    pub(crate) reply_tx: Sender<SourceWorkerOutcome>,
    pub(crate) repaint: Option<RepaintHook>,
}

enum TailBuildJob {
    Plain(BuildRequest),
    Paged(PagedTailRequest),
}

impl TailBuildJob {
    const fn panel_id(&self) -> PanelId {
        match self {
            Self::Plain(req) => req.panel_id,
            Self::Paged(req) => req.panel_id,
        }
    }
}

enum DequeuedWork {
    Tail(TailBuildJob),
    Page(PageJob),
}

#[derive(Default)]
struct WorkerState {
    queued: HashMap<PanelId, TailBuildJob>,
    order: VecDeque<PanelId>,
    /// Separate per-panel page-job queue beside the live tail build queue (F14).
    page_queued: HashMap<PanelId, PageJob>,
    page_order: VecDeque<PanelId>,
    clear_cache: HashSet<PanelId>,
    clear_pages: HashSet<PanelId>,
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
    #[cfg(test)]
    op_hook: Option<WorkerThreadOpHook>,
    #[cfg(test)]
    page_hook: Option<PageJobHook>,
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
        Self::with_test_hooks(queue_limit, Some(build_fn), None, None)
    }

    #[cfg(test)]
    pub(crate) fn with_test_hooks(
        queue_limit: usize,
        build_fn: Option<BuildFn>,
        op_hook: Option<WorkerThreadOpHook>,
        page_hook: Option<PageJobHook>,
    ) -> Self {
        Self {
            shared: Arc::new(WorkerShared {
                state: Mutex::new(WorkerState::default()),
                changed: Condvar::new(),
                queue_limit: queue_limit.max(1),
                custom_build_fn: build_fn,
                op_hook,
                page_hook,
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
                #[cfg(test)]
                op_hook: None,
                #[cfg(test)]
                page_hook: None,
            }),
        }
    }

    /// Submit a plain tail build request for `req.panel_id`.
    ///
    /// If a request for the same panel is already queued, it is replaced in
    /// place without growing the queue. Returns `false` if the worker has shut
    /// down or the bounded queue is full for a new panel.
    pub(crate) fn submit(&self, req: BuildRequest) -> bool {
        self.submit_tail_job(TailBuildJob::Plain(req))
    }

    /// Submit a tail build request carrying paged history tracking for
    /// [`super::ConversationSource`].
    pub(crate) fn submit_paged_tail(&self, req: PagedTailRequest) -> bool {
        self.submit_tail_job(TailBuildJob::Paged(req))
    }

    fn submit_tail_job(&self, job: TailBuildJob) -> bool {
        let mut state = self.shared.lock();
        if state.shutdown {
            return false;
        }
        let panel_id = job.panel_id();
        if let Some(existing) = state.queued.get_mut(&panel_id) {
            *existing = job;
        } else {
            if state.queued.len() >= self.shared.queue_limit {
                return false;
            }
            state.order.push_back(panel_id);
            state.queued.insert(panel_id, job);
        }
        self.ensure_started(&mut state);
        drop(state);
        self.shared.changed.notify_one();
        true
    }

    /// Submit an older-history page load or window release job into the
    /// bounded page queue beside the main tail build queue (F14).
    pub(crate) fn submit_page_job(&self, job: PageJob) -> bool {
        let mut state = self.shared.lock();
        if state.shutdown {
            return false;
        }
        let panel_id = job.panel_id;
        if let Some(existing) = state.page_queued.get_mut(&panel_id) {
            *existing = job;
        } else {
            if state.page_queued.len() >= self.shared.queue_limit {
                return false;
            }
            state.page_order.push_back(panel_id);
            state.page_queued.insert(panel_id, job);
        }
        self.ensure_started(&mut state);
        drop(state);
        self.shared.changed.notify_one();
        true
    }

    /// Drop any queued build and page job for `panel_id` and clear its cached
    /// state on the worker thread.
    pub fn cancel_panel(&self, panel_id: PanelId) {
        let mut state = self.shared.lock();
        state.queued.remove(&panel_id);
        state.page_queued.remove(&panel_id);
        state.clear_cache.insert(panel_id);
        drop(state);
        self.shared.changed.notify_one();
    }

    /// Drop any queued page job for `panel_id` and clear its worker-side paged
    /// history state without discarding its tail builder.
    pub(crate) fn cancel_page_jobs(&self, panel_id: PanelId) {
        let mut state = self.shared.lock();
        state.page_queued.remove(&panel_id);
        state.clear_pages.insert(panel_id);
        drop(state);
        self.shared.changed.notify_one();
    }

    /// Signal the worker thread to exit without waiting for any in-flight build
    /// or page job.
    pub fn shutdown(&self) {
        let mut state = self.shared.lock();
        state.shutdown = true;
        state.queued.clear();
        state.order.clear();
        state.page_queued.clear();
        state.page_order.clear();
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
        state.page_queued.clear();
        state.page_order.clear();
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

    /// Wait up to `timeout` until every queued tail build and page job has
    /// finished, including its trailing repaint hook. Returns `true` when the
    /// worker is idle (F8).
    #[must_use]
    pub fn wait_until_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.lock();
        while state.running && (!state.queued.is_empty() || !state.page_queued.is_empty() || state.busy) {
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

#[derive(Default)]
struct WorkerCaches {
    last_docs: HashMap<PanelId, Arc<ConversationDocument>>,
    incremental_builders: HashMap<PanelId, (AgentKind, IncrementalDocumentBuilder)>,
    last_models: HashMap<PanelId, Option<ModelInfo>>,
    last_interrupts: HashMap<PanelId, Option<InterruptMarker>>,
    last_input_fields: HashMap<PanelId, AgentInputField>,
    paged_states: HashMap<PanelId, PanelPagedState>,
}

impl WorkerCaches {
    fn clear_panel(&mut self, panel_id: PanelId) {
        self.last_docs.remove(&panel_id);
        self.incremental_builders.remove(&panel_id);
        self.last_models.remove(&panel_id);
        self.last_interrupts.remove(&panel_id);
        self.last_input_fields.remove(&panel_id);
        self.paged_states.remove(&panel_id);
    }
}

fn worker_loop(shared: &WorkerShared) {
    let _guard = RunningGuard { shared };
    let mut caches = WorkerCaches::default();
    let mut last_was_page = false;

    loop {
        let work = {
            let mut state = shared.lock();
            if state.busy {
                state.busy = false;
                shared.changed.notify_all();
            }
            loop {
                if !state.clear_cache.is_empty() {
                    for panel_id in state.clear_cache.drain() {
                        caches.clear_panel(panel_id);
                    }
                }
                if !state.clear_pages.is_empty() {
                    for panel_id in state.clear_pages.drain() {
                        caches.paged_states.remove(&panel_id);
                    }
                }
                if state.shutdown {
                    return;
                }
                if let Some(work) = pop_next_work(&mut state, last_was_page) {
                    state.busy = true;
                    break work;
                }
                state = shared.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        };

        match work {
            DequeuedWork::Tail(job) => {
                last_was_page = false;
                if !process_tail_job(shared, &mut caches, job) {
                    return;
                }
            }
            DequeuedWork::Page(job) => {
                last_was_page = true;
                if !process_page_job(shared, &mut caches, job) {
                    return;
                }
            }
        }
    }
}

fn process_tail_job(shared: &WorkerShared, caches: &mut WorkerCaches, job: TailBuildJob) -> bool {
    match job {
        TailBuildJob::Plain(req) => {
            let lines = req.snapshot.into_terminal_lines();
            let (doc, model_info, interrupt_marker, input_field, changed) =
                build_tail_document(shared, caches, req.panel_id, req.agent_kind, &lines);
            if shared.lock().shutdown {
                return false;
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
            finish_tail_delivery(
                caches,
                req.panel_id,
                delivered,
                doc,
                model_info,
                interrupt_marker,
                input_field,
                changed,
                req.repaint,
            );
            true
        }
        TailBuildJob::Paged(req) => {
            let extracted = req.snapshot.into_terminal_lines_with_hrows();
            let (doc, model_info, interrupt_marker, input_field, changed) =
                build_tail_document(shared, caches, req.panel_id, req.agent_kind, &extracted.lines);
            let paged_state = caches
                .paged_states
                .entry(req.panel_id)
                .or_insert_with(|| PanelPagedState::new(req.agent_kind, req.reset_epoch, req.max_older_pages));
            #[cfg(test)]
            paged_state.set_op_hook(shared.op_hook.clone());
            let paged = paged_state.on_tail_build(
                req.agent_kind,
                req.reset_epoch,
                req.request_seq,
                req.max_older_pages,
                extracted,
                Arc::clone(&doc),
            );
            let should_repaint = changed || paged.history_changed;
            if shared.lock().shutdown {
                return false;
            }
            let delivered = req
                .reply_tx
                .send(SourceWorkerOutcome::Tail {
                    outcome: BuildOutcome {
                        request_seq: req.request_seq,
                        document: Arc::clone(&doc),
                        model_info: model_info.clone(),
                        interrupt_marker,
                        input_field: input_field.clone(),
                        changed,
                    },
                    paged,
                })
                .is_ok();
            finish_tail_delivery(
                caches,
                req.panel_id,
                delivered,
                doc,
                model_info,
                interrupt_marker,
                input_field,
                should_repaint,
                req.repaint,
            );
            true
        }
    }
}

fn process_page_job(shared: &WorkerShared, caches: &mut WorkerCaches, job: PageJob) -> bool {
    #[cfg(test)]
    if let Some(hook) = &shared.page_hook {
        hook(job.panel_id, job.job_id);
    }

    let paged_state = caches
        .paged_states
        .entry(job.panel_id)
        .or_insert_with(|| PanelPagedState::new(job.agent_kind, job.reset_epoch, job.max_older_pages));
    #[cfg(test)]
    paged_state.set_op_hook(shared.op_hook.clone());

    let outcome = match job.kind {
        PageJobKind::LoadOlder(payload) => {
            paged_state.on_load_older_page(job.job_id, job.reset_epoch, job.page_load_epoch, payload)
        }
        PageJobKind::ReleaseOutside {
            keep_range,
            max_older_pages,
        } => paged_state.on_release_outside(
            job.job_id,
            job.reset_epoch,
            job.page_load_epoch,
            keep_range,
            max_older_pages,
        ),
    };

    if shared.lock().shutdown {
        return false;
    }

    let should_repaint = outcome.history_changed;
    let delivered = job.reply_tx.send(SourceWorkerOutcome::Page(outcome)).is_ok();
    if delivered {
        if should_repaint && let Some(repaint) = job.repaint {
            repaint();
        }
    } else {
        caches.clear_panel(job.panel_id);
    }
    true
}

fn build_tail_document(
    #[cfg_attr(not(test), allow(unused_variables))] shared: &WorkerShared,
    caches: &mut WorkerCaches,
    panel_id: PanelId,
    agent_kind: AgentKind,
    lines: &TerminalLines,
) -> (
    Arc<ConversationDocument>,
    Option<ModelInfo>,
    Option<InterruptMarker>,
    AgentInputField,
    bool,
) {
    #[cfg(test)]
    if let Some(hook) = &shared.op_hook {
        hook("tail_incremental_build", thread::current().id());
    }
    let previous = caches.last_docs.get(&panel_id);
    let built = {
        #[cfg(test)]
        if let Some(custom) = &shared.custom_build_fn {
            custom(agent_kind, lines, previous.map(Arc::as_ref))
        } else {
            build_incremental(&mut caches.incremental_builders, panel_id, agent_kind, lines)
        }
        #[cfg(not(test))]
        {
            build_incremental(&mut caches.incremental_builders, panel_id, agent_kind, lines)
        }
    };
    let model_info = extract_model_info(agent_kind, lines);
    let interrupt_marker = extract_interrupt_marker(agent_kind, lines);
    let input_field = extract_agent_input_field(agent_kind, lines);
    let model_changed = caches.last_models.get(&panel_id).is_none_or(|prev| prev != &model_info);
    let interrupt_changed = caches
        .last_interrupts
        .get(&panel_id)
        .is_none_or(|prev| prev != &interrupt_marker);
    let input_field_changed = caches
        .last_input_fields
        .get(&panel_id)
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
    (Arc::new(built), model_info, interrupt_marker, input_field, changed)
}

#[allow(clippy::too_many_arguments)]
fn finish_tail_delivery(
    caches: &mut WorkerCaches,
    panel_id: PanelId,
    delivered: bool,
    doc: Arc<ConversationDocument>,
    model_info: Option<ModelInfo>,
    interrupt_marker: Option<InterruptMarker>,
    input_field: AgentInputField,
    should_repaint: bool,
    repaint: Option<RepaintHook>,
) {
    if delivered {
        caches.last_docs.insert(panel_id, doc);
        caches.last_models.insert(panel_id, model_info);
        caches.last_interrupts.insert(panel_id, interrupt_marker);
        caches.last_input_fields.insert(panel_id, input_field);
        if should_repaint && let Some(repaint) = repaint {
            repaint();
        }
    } else {
        caches.clear_panel(panel_id);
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

fn pop_next_work(state: &mut WorkerState, last_was_page: bool) -> Option<DequeuedWork> {
    if !state.queued.is_empty() && (state.page_queued.is_empty() || last_was_page) {
        return pop_next_tail(state).map(DequeuedWork::Tail);
    }
    if let Some(work) = pop_next_page_or_its_tail(state) {
        return Some(work);
    }
    pop_next_tail(state).map(DequeuedWork::Tail)
}

fn pop_next_tail(state: &mut WorkerState) -> Option<TailBuildJob> {
    while let Some(panel_id) = state.order.pop_front() {
        if let Some(req) = state.queued.remove(&panel_id) {
            return Some(req);
        }
    }
    None
}

fn pop_next_page_or_its_tail(state: &mut WorkerState) -> Option<DequeuedWork> {
    while let Some(panel_id) = state.page_order.pop_front() {
        let Some(job) = state.page_queued.remove(&panel_id) else {
            continue;
        };
        // If this panel also has a pending tail build (for example `/clear` or
        // live output), run the tail build ahead of its page job.
        if let Some(tail_job) = state.queued.remove(&panel_id) {
            state.page_queued.insert(panel_id, job);
            state.page_order.push_front(panel_id);
            return Some(DequeuedWork::Tail(tail_job));
        }
        return Some(DequeuedWork::Page(job));
    }
    None
}
