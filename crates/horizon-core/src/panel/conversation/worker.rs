//! Single background worker thread with a bounded, per-panel coalescing queue
//! for building [`horizon_conversation::ConversationDocument`]s off the UI thread.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use horizon_conversation::reader::TerminalLines;
use horizon_conversation::reader::input_field::{AgentControls, extract_agent_controls};
use horizon_conversation::{
    AgentKind, ConversationDocument, IncrementalDocumentBuilder, InterruptMarker, LineRange, ModelInfo, StatusLine,
    WhySummary, extract_interrupt_marker, read_model_and_session_start,
};

use super::covered_rows::CoveredRowsByPanel;
use super::extract::{ExtractedTerminalLines, GridSnapshot};
#[cfg(test)]
use super::paging::worker_state::WorkerThreadOpHook;
use super::paging::worker_state::{
    LoadOlderPagePayload, PageJobOutcome, PagedTailOutcome, PanelPagedState, TailBuild, empty_page_outcome,
};
use super::screen_read::ScreenRead;
use super::sent_cards::SentCards;
use super::start_page::note_start_screen;
use super::why_summaries::WhySummaries;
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
    /// Changes when the terminal left the primary screen since the last
    /// request, so the lines of the two requests are not one stream.
    pub(crate) continuity_epoch: u64,
    pub(crate) max_older_pages: usize,
    pub(crate) agent_kind: AgentKind,
    pub(crate) snapshot: GridSnapshot,
    pub(crate) read: Option<ScreenRead>,
    pub(crate) reply_tx: Sender<SourceWorkerOutcome>,
    pub(crate) repaint: Option<RepaintHook>,
    /// Whether the end of this read calls `repaint` also with an unchanged document.
    pub(crate) repaint_unchanged: Arc<AtomicBool>,
}

pub(crate) struct BuildOutcome {
    pub(crate) request_seq: u64,
    pub(crate) document: Arc<ConversationDocument>,
    pub(crate) why_summary: Arc<WhySummary>,
    pub(crate) model_info: Option<ModelInfo>,
    pub(crate) interrupt_marker: Option<InterruptMarker>,
    pub(crate) controls: AgentControls,
    pub(crate) changed: bool,
}

pub(crate) enum SourceWorkerOutcome {
    Tail {
        outcome: BuildOutcome,
        paged: Box<PagedTailOutcome>,
        read: Option<ScreenRead>,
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
    pub(crate) ui_snapshot_seq: u64,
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

#[derive(Clone, Copy, Debug, Default)]
struct PanelEpochs {
    reset_epoch: u64,
    page_load_epoch: u64,
}

#[derive(Default)]
struct WorkerState {
    queued: HashMap<PanelId, TailBuildJob>,
    order: VecDeque<PanelId>,
    /// Separate per-panel page-job queue beside the live tail build queue (F14).
    page_queued: HashMap<PanelId, PageJob>,
    page_order: VecDeque<PanelId>,
    /// Live per-panel epochs updated synchronously on submission/invalidation so
    /// the worker refuses stale jobs BEFORE mutating its page store (R-a).
    panel_epochs: HashMap<PanelId, PanelEpochs>,
    clear_cache: HashSet<PanelId>,
    clear_pages: HashSet<PanelId>,
    running: bool,
    busy: bool,
    shutdown: bool,
}

impl WorkerState {
    fn advance_reset_epoch(&mut self, panel_id: PanelId, reset_epoch: u64) {
        let entry = self.panel_epochs.entry(panel_id).or_default();
        entry.reset_epoch = entry.reset_epoch.max(reset_epoch);
    }

    fn advance_panel_epochs(&mut self, panel_id: PanelId, reset_epoch: u64, page_load_epoch: u64) {
        let entry = self.panel_epochs.entry(panel_id).or_default();
        entry.reset_epoch = entry.reset_epoch.max(reset_epoch);
        entry.page_load_epoch = entry.page_load_epoch.max(page_load_epoch);
    }

    fn is_tail_stale(&self, panel_id: PanelId, reset_epoch: u64) -> bool {
        self.panel_epochs
            .get(&panel_id)
            .is_some_and(|live| reset_epoch < live.reset_epoch)
    }

    fn is_page_job_stale(&self, panel_id: PanelId, reset_epoch: u64, page_load_epoch: u64) -> bool {
        self.panel_epochs
            .get(&panel_id)
            .is_some_and(|live| reset_epoch < live.reset_epoch || page_load_epoch < live.page_load_epoch)
    }
}

struct WorkerShared {
    state: Mutex<WorkerState>,
    changed: Condvar,
    queue_limit: usize,
    #[cfg(test)]
    manual_step: bool,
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
                manual_step: false,
                custom_build_fn: build_fn,
                op_hook,
                page_hook,
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn new_stepped() -> SteppedWorkerHarness {
        Self::new_stepped_inner(None)
    }

    #[cfg(test)]
    pub(crate) fn new_stepped_with_builder(build_fn: BuildFn) -> SteppedWorkerHarness {
        Self::new_stepped_inner(Some(build_fn))
    }

    #[cfg(test)]
    fn new_stepped_inner(custom_build_fn: Option<BuildFn>) -> SteppedWorkerHarness {
        let worker = Self {
            shared: Arc::new(WorkerShared {
                state: Mutex::new(WorkerState::default()),
                changed: Condvar::new(),
                queue_limit: CONVERSATION_WORKER_QUEUE_LIMIT,
                manual_step: true,
                custom_build_fn,
                op_hook: None,
                page_hook: None,
            }),
        };
        SteppedWorkerHarness {
            worker,
            caches: WorkerCaches::default(),
            in_flight: None,
            last_was_page: false,
        }
    }

    fn with_limit(queue_limit: usize) -> Self {
        Self {
            shared: Arc::new(WorkerShared {
                state: Mutex::new(WorkerState::default()),
                changed: Condvar::new(),
                queue_limit,
                #[cfg(test)]
                manual_step: false,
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
        let paged_reset_epoch = match &job {
            TailBuildJob::Plain(_) => None,
            TailBuildJob::Paged(req) => Some(req.reset_epoch),
        };
        if let Some(existing) = state.queued.get_mut(&panel_id) {
            *existing = job;
        } else {
            if state.queued.len() >= self.shared.queue_limit {
                return false;
            }
            state.order.push_back(panel_id);
            state.queued.insert(panel_id, job);
        }
        if let Some(reset_epoch) = paged_reset_epoch {
            state.advance_reset_epoch(panel_id, reset_epoch);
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
        let reset_epoch = job.reset_epoch;
        let page_load_epoch = job.page_load_epoch;
        if let Some(existing) = state.page_queued.get_mut(&panel_id) {
            *existing = job;
        } else {
            if state.page_queued.len() >= self.shared.queue_limit {
                return false;
            }
            state.page_order.push_back(panel_id);
            state.page_queued.insert(panel_id, job);
        }
        state.advance_panel_epochs(panel_id, reset_epoch, page_load_epoch);
        self.ensure_started(&mut state);
        drop(state);
        self.shared.changed.notify_one();
        true
    }

    /// Drop any queued build and page job for `panel_id` and clear its cached
    /// state on the worker thread. A queued page job gets no answer, so the
    /// caller must reset or close its source.
    pub fn cancel_panel(&self, panel_id: PanelId) {
        let mut state = self.shared.lock();
        state.queued.remove(&panel_id);
        state.page_queued.remove(&panel_id);
        state.clear_cache.insert(panel_id);
        drop(state);
        self.shared.changed.notify_one();
    }

    /// Drop any queued page job for `panel_id`, advance its live worker-side
    /// epochs so any in-flight job refuses to mutate before returning (R-a),
    /// and clear its worker-side paged history state without discarding its
    /// tail builder.
    pub(crate) fn cancel_page_jobs(&self, panel_id: PanelId, reset_epoch: u64, page_load_epoch: u64) {
        let mut state = self.shared.lock();
        state.page_queued.remove(&panel_id);
        state.clear_pages.insert(panel_id);
        state.advance_panel_epochs(panel_id, reset_epoch, page_load_epoch);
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
        #[cfg(test)]
        if self.shared.manual_step {
            return;
        }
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
    why_summaries: WhySummaries,
    incremental_builders: HashMap<PanelId, (AgentKind, IncrementalDocumentBuilder)>,
    last_models: HashMap<PanelId, Option<ModelInfo>>,
    last_interrupts: HashMap<PanelId, Option<InterruptMarker>>,
    last_controls: HashMap<PanelId, AgentControls>,
    paged_states: HashMap<PanelId, PanelPagedState>,
    covered_rows: CoveredRowsByPanel,
    sent_cards: SentCards,
}

impl WorkerCaches {
    fn clear_panel(&mut self, panel_id: PanelId) {
        self.last_docs.remove(&panel_id);
        self.why_summaries.remove(panel_id);
        self.incremental_builders.remove(&panel_id);
        self.last_models.remove(&panel_id);
        self.last_interrupts.remove(&panel_id);
        self.last_controls.remove(&panel_id);
        self.paged_states.remove(&panel_id);
        self.covered_rows.remove(panel_id);
        self.sent_cards.remove(panel_id);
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
                    let cleared: Vec<PanelId> = state.clear_cache.drain().collect();
                    for panel_id in cleared {
                        caches.clear_panel(panel_id);
                        if !state.queued.contains_key(&panel_id) && !state.page_queued.contains_key(&panel_id) {
                            state.panel_epochs.remove(&panel_id);
                        }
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

/// Stream of a tail request that has no paged history. Its lines have no
/// reset or screen change that the worker can see.
const PLAIN_STREAM_EPOCH: (u64, u64) = (0, 0);

struct BuiltTail {
    doc: Arc<ConversationDocument>,
    why_summary: Arc<WhySummary>,
    model_info: Option<ModelInfo>,
    interrupt_marker: Option<InterruptMarker>,
    controls: AgentControls,
    changed: bool,
    reply_cut: bool,
}

fn process_tail_job(shared: &WorkerShared, caches: &mut WorkerCaches, job: TailBuildJob) -> bool {
    match job {
        TailBuildJob::Plain(req) => process_plain_tail_job(shared, caches, req),
        TailBuildJob::Paged(req) => process_paged_tail_job(shared, caches, req),
    }
}

fn process_plain_tail_job(shared: &WorkerShared, caches: &mut WorkerCaches, req: BuildRequest) -> bool {
    let lines = (caches.covered_rows).extract(req.panel_id, req.agent_kind, PLAIN_STREAM_EPOCH, req.snapshot);
    // Nothing proves that the lines of two plain requests are one stream.
    caches.why_summaries.remove(req.panel_id);
    let built = build_tail_document(shared, caches, req.panel_id, req.agent_kind, PLAIN_STREAM_EPOCH, &lines);
    if shared.lock().shutdown {
        return false;
    }
    let delivered = req
        .reply_tx
        .send(BuildOutcome {
            request_seq: req.request_seq,
            document: Arc::clone(&built.doc),
            why_summary: Arc::clone(&built.why_summary),
            model_info: built.model_info.clone(),
            interrupt_marker: built.interrupt_marker,
            controls: built.controls.clone(),
            changed: built.changed,
        })
        .is_ok();
    let should_repaint = built.changed;
    finish_tail_delivery(caches, req.panel_id, delivered, built, should_repaint, req.repaint);
    true
}

fn process_paged_tail_job(shared: &WorkerShared, caches: &mut WorkerCaches, req: PagedTailRequest) -> bool {
    {
        let state = shared.lock();
        if state.shutdown {
            return false;
        }
        if state.is_tail_stale(req.panel_id, req.reset_epoch) {
            return true;
        }
    }
    let stream_epoch = (req.reset_epoch, req.continuity_epoch);
    let extracted = (caches.covered_rows).extract(req.panel_id, req.agent_kind, stream_epoch, req.snapshot);
    let built = build_tail_document(shared, caches, req.panel_id, req.agent_kind, stream_epoch, &extracted);
    let read = (req.read).map(|read| read.end(req.agent_kind, &extracted, &built.doc, &built.controls.input_field));
    {
        let state = shared.lock();
        if state.shutdown {
            return false;
        }
        if state.is_tail_stale(req.panel_id, req.reset_epoch) {
            return true;
        }
    }
    let paged_state = caches
        .paged_states
        .entry(req.panel_id)
        .or_insert_with(|| PanelPagedState::new(req.agent_kind, req.reset_epoch, req.max_older_pages));
    #[cfg(test)]
    paged_state.set_op_hook(shared.op_hook.clone());
    let Some(paged) = paged_state.on_tail_build(
        req.agent_kind,
        req.reset_epoch,
        req.max_older_pages,
        extracted,
        TailBuild {
            document: Arc::clone(&built.doc),
            reply_cut: built.reply_cut,
        },
    ) else {
        return true;
    };
    let should_repaint = built.changed || paged.history_changed;
    if shared.lock().shutdown {
        return false;
    }
    let delivered = req
        .reply_tx
        .send(SourceWorkerOutcome::Tail {
            outcome: BuildOutcome {
                request_seq: req.request_seq,
                document: Arc::clone(&built.doc),
                why_summary: Arc::clone(&built.why_summary),
                model_info: built.model_info.clone(),
                interrupt_marker: built.interrupt_marker,
                controls: built.controls.clone(),
                changed: built.changed,
            },
            paged: Box::new(paged),
            read,
        })
        .is_ok();
    // After the send: who asks later than this finds the result in the channel.
    let should_repaint = req.repaint_unchanged.swap(false, Ordering::AcqRel) || should_repaint;
    finish_tail_delivery(caches, req.panel_id, delivered, built, should_repaint, req.repaint);
    true
}

fn process_page_job(shared: &WorkerShared, caches: &mut WorkerCaches, job: PageJob) -> bool {
    #[cfg(test)]
    if let Some(hook) = &shared.page_hook {
        hook(job.panel_id, job.job_id);
    }

    // R-a: check worker-side epoch gate BEFORE touching `paged_states`.
    {
        let state = shared.lock();
        if state.shutdown {
            return false;
        }
        if state.is_page_job_stale(job.panel_id, job.reset_epoch, job.page_load_epoch) {
            return true;
        }
    }

    let is_stale = || {
        let state = shared.lock();
        state.shutdown || state.is_page_job_stale(job.panel_id, job.reset_epoch, job.page_load_epoch)
    };

    let loads_older = matches!(job.kind, PageJobKind::LoadOlder(_));
    let outcome = if let Some(paged_state) = caches.paged_states.get_mut(&job.panel_id) {
        #[cfg(test)]
        paged_state.set_op_hook(shared.op_hook.clone());
        match job.kind {
            PageJobKind::LoadOlder(payload) => paged_state.on_load_older_page(
                job.job_id,
                job.reset_epoch,
                job.page_load_epoch,
                job.ui_snapshot_seq,
                payload,
                &is_stale,
            ),
            PageJobKind::ReleaseOutside {
                keep_range,
                max_older_pages,
            } => paged_state.on_release_outside(
                job.job_id,
                job.reset_epoch,
                job.page_load_epoch,
                job.ui_snapshot_seq,
                keep_range,
                max_older_pages,
                &is_stale,
            ),
        }
    } else {
        empty_page_outcome(job.job_id, job.reset_epoch, job.page_load_epoch)
    };

    {
        let state = shared.lock();
        if state.shutdown {
            return false;
        }
        if state.is_page_job_stale(job.panel_id, job.reset_epoch, job.page_load_epoch) {
            return true;
        }
    }

    // A view can wait for an older page, so it must also see that none came.
    let should_repaint = loads_older || outcome.update.is_some();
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
    stream_epoch: (u64, u64),
    extracted: &ExtractedTerminalLines,
) -> BuiltTail {
    let lines = &extracted.lines;
    #[cfg(test)]
    if let Some(hook) = &shared.op_hook {
        hook("tail_incremental_build", thread::current().id());
    }
    let previous = caches.last_docs.get(&panel_id);
    #[cfg(test)]
    let custom = (shared.custom_build_fn.as_ref()).map(|custom| custom(agent_kind, lines, previous.map(Arc::as_ref)));
    #[cfg(not(test))]
    let custom: Option<ConversationDocument> = None;
    let (built, reply_cut) = if let Some(document) = custom {
        (document, false)
    } else {
        let builders = &mut caches.incremental_builders;
        build_incremental(builders, panel_id, agent_kind, stream_epoch, lines)
    };
    let built = (caches.sent_cards).add(panel_id, extracted.sent_pictures.as_deref(), built);
    let (model_info, session_start) = read_model_and_session_start(agent_kind, lines);
    let interrupt_marker = extract_interrupt_marker(agent_kind, lines);
    let screen = (lines, extracted.screen_start());
    let mut controls = extract_agent_controls(agent_kind, screen.0, screen.1);
    note_start_screen(
        &mut controls,
        caches.last_controls.get(&panel_id),
        &built,
        agent_kind,
        screen,
    );
    let model_changed = caches.last_models.get(&panel_id).is_none_or(|prev| prev != &model_info);
    let interrupt_changed = caches
        .last_interrupts
        .get(&panel_id)
        .is_none_or(|prev| prev != &interrupt_marker);
    let controls_changed = caches.last_controls.get(&panel_id).is_none_or(|prev| prev != &controls);
    let changed = match previous {
        None => true,
        Some(prev) => {
            built.revision != prev.revision
                || built.has_conversation_form != prev.has_conversation_form
                || model_changed
                || interrupt_changed
                || controls_changed
        }
    };
    let agent_active = built.status.as_ref().is_some_and(StatusLine::is_active_work);
    let doc = Arc::new(built);
    let stream = (agent_kind, stream_epoch);
    let why_summary = (caches.why_summaries).summarize(panel_id, stream, extracted, session_start, &doc, agent_active);
    BuiltTail {
        doc,
        why_summary,
        model_info,
        interrupt_marker,
        controls,
        changed,
        reply_cut,
    }
}

fn finish_tail_delivery(
    caches: &mut WorkerCaches,
    panel_id: PanelId,
    delivered: bool,
    built: BuiltTail,
    should_repaint: bool,
    repaint: Option<RepaintHook>,
) {
    if delivered {
        caches.last_docs.insert(panel_id, built.doc);
        caches.last_models.insert(panel_id, built.model_info);
        caches.last_interrupts.insert(panel_id, built.interrupt_marker);
        caches.last_controls.insert(panel_id, built.controls);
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
    stream_epoch: (u64, u64),
    lines: &TerminalLines,
) -> (ConversationDocument, bool) {
    let entry = builders
        .entry(panel_id)
        .or_insert_with(|| (agent_kind, IncrementalDocumentBuilder::new(agent_kind)));
    if entry.0 != agent_kind {
        *entry = (agent_kind, IncrementalDocumentBuilder::new(agent_kind));
    }
    entry.1.set_stream_epoch(stream_epoch);
    let document = entry.1.build(lines).clone();
    (document, entry.1.continued_reply().is_some())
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

/// Deterministic, single-thread test driver for [`ConversationWorker`] that
/// executes the exact production queue, epoch gate, and worker handlers while
/// letting model tests control dequeue, completion, and UI poll interleavings.
#[cfg(test)]
pub(crate) struct SteppedWorkerHarness {
    worker: ConversationWorker,
    caches: WorkerCaches,
    in_flight: Option<DequeuedWork>,
    last_was_page: bool,
}

#[cfg(test)]
impl SteppedWorkerHarness {
    pub(crate) const fn worker(&self) -> &ConversationWorker {
        &self.worker
    }

    pub(crate) fn dequeue_next(&mut self) -> bool {
        if self.in_flight.is_some() {
            return false;
        }
        let mut state = self.worker.shared.lock();
        if !state.clear_cache.is_empty() {
            let cleared: Vec<PanelId> = state.clear_cache.drain().collect();
            for panel_id in cleared {
                self.caches.clear_panel(panel_id);
                if !state.queued.contains_key(&panel_id) && !state.page_queued.contains_key(&panel_id) {
                    state.panel_epochs.remove(&panel_id);
                }
            }
        }
        if !state.clear_pages.is_empty() {
            for panel_id in state.clear_pages.drain() {
                self.caches.paged_states.remove(&panel_id);
            }
        }
        if state.shutdown {
            return false;
        }
        let work = pop_next_work(&mut state, self.last_was_page);
        if work.is_some() {
            state.busy = true;
            self.in_flight = work;
            true
        } else {
            false
        }
    }

    pub(crate) fn finish_in_flight(&mut self) -> bool {
        let Some(work) = self.in_flight.take() else {
            return false;
        };
        match work {
            DequeuedWork::Tail(job) => {
                self.last_was_page = false;
                let _ = process_tail_job(&self.worker.shared, &mut self.caches, job);
            }
            DequeuedWork::Page(job) => {
                self.last_was_page = true;
                let _ = process_page_job(&self.worker.shared, &mut self.caches, job);
            }
        }
        self.worker.shared.lock().busy = false;
        true
    }

    pub(crate) fn step_one(&mut self) -> bool {
        if self.in_flight.is_some() {
            return self.finish_in_flight();
        }
        if self.dequeue_next() {
            return self.finish_in_flight();
        }
        false
    }

    pub(crate) fn drain_all(&mut self) {
        while self.step_one() {}
    }

    pub(crate) fn has_cached_why_summary(&self, panel_id: PanelId) -> bool {
        self.caches.why_summaries.contains(panel_id)
    }
}
