//! Worker-backed older conversation history serving for `ConversationPublisher`.

mod sent;

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use horizon_conversation::{AgentKind, Block, BlockBody, CONVERSATION_HISTORY_PAGE_LINES, ConversationDocument};
use horizon_sync_protocol::{
    CONVERSATION_HISTORY_MAX_ROWS, ConversationDelta, ConversationFull, ConversationHistoryOutcome,
    ConversationHistoryRequest, EnvelopePayload, conversation_full_chunks_with_prompt_suggestion,
    conversation_history_error_page, conversation_history_page_chunks_from_blocks,
};

use super::super::pictures::without_guesses;
use super::parts::DeltaFrame;
use super::pieces::changed;
use super::resume::ServedPages;
use super::{ConversationPublisher, PanelConversationState, TailWindow};
use crate::panel::conversation::{
    AgentProcessLife, CONVERSATION_MIN_BUILD_INTERVAL, ConversationScrollTracker, ConversationSource,
    ConversationWorker, GridSnapshot, PageRequestStatus, RepaintHook, TrackerTransition,
};
use crate::panel::{PanelId, PanelKind};
use crate::terminal::SyncTerminalHandle;

/// Live-tail physical row extent carried on `ConversationFull` and `ConversationDelta`.
///
/// Reflects only the live tail (`current()`), never any locally loaded older pages,
/// preserving live-tail isolation (`CONV-63` I4). A clear line in the tail does not end the
/// extent: the turns above it are pages as all others.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct TailHistoryExtent {
    pub(super) has_more_above: bool,
    pub(super) unloaded_older_rows: u32,
    pub(super) loaded_history_rows: u32,
}

impl TailHistoryExtent {
    #[must_use]
    pub(super) fn from_snapshot(snapshot: &GridSnapshot) -> Self {
        let (has_more_above, unloaded, loaded) = snapshot.tail_history_extent();
        let loaded_history_rows = u32::try_from(loaded)
            .unwrap_or(u32::MAX)
            .min(CONVERSATION_HISTORY_MAX_ROWS);
        if !has_more_above {
            return Self {
                has_more_above: false,
                unloaded_older_rows: 0,
                loaded_history_rows,
            };
        }
        Self {
            has_more_above: true,
            unloaded_older_rows: u32::try_from(unloaded)
                .unwrap_or(u32::MAX)
                .min(CONVERSATION_HISTORY_MAX_ROWS),
            loaded_history_rows,
        }
    }

    pub(super) fn stamp_full_chunks(self, chunks: &mut [ConversationFull]) {
        if !self.has_more_above && self.loaded_history_rows == 0 {
            return;
        }
        if let Some(last) = chunks.last_mut() {
            last.has_more_above = self.has_more_above;
            last.unloaded_older_rows = self.unloaded_older_rows;
            last.loaded_history_rows = self.loaded_history_rows;
        }
    }

    pub(super) fn stamp_delta(self, delta: &mut ConversationDelta) {
        if !self.has_more_above && self.loaded_history_rows == 0 {
            return;
        }
        delta.has_more_above = self.has_more_above;
        delta.unloaded_older_rows = self.unloaded_older_rows;
        delta.loaded_history_rows = self.loaded_history_rows;
    }
}

#[derive(Clone, Copy, Debug)]
struct PendingHistoryRequest {
    subscriber_id: u64,
    request_id: u64,
    stream_epoch: u64,
    before_line: u64,
}

impl From<&ConversationHistoryRequest> for PendingHistoryRequest {
    fn from(req: &ConversationHistoryRequest) -> Self {
        Self {
            subscriber_id: req.subscriber_id,
            request_id: req.request_id,
            stream_epoch: req.stream_epoch,
            before_line: req.before_line,
        }
    }
}

/// How the history source follows the snapshots of the publisher's tracker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SourceFeed {
    /// The source holds no worker state and receives no snapshots.
    #[default]
    Idle,
    /// The source missed a snapshot or its line space ended. It must be reset
    /// before it receives another snapshot.
    Retired,
    /// The source received every snapshot since its last reset.
    Live,
}

/// Per-panel older-history paging state owned by [`super::PanelConversationState`].
///
/// One stream epoch has one block line-number space, and the publisher's
/// `scroll_tracker` is its only owner. The history source never extracts from
/// the terminal. It receives the snapshots that the publisher made for the live
/// tail, and each page copy reads the publisher's tracker. When the line space
/// restarts, the publisher starts a new stream epoch, so a `before_line` of the
/// old space gets `StaleEpoch`.
#[derive(Default)]
pub(super) struct PanelHistoryState {
    source: Option<ConversationSource>,
    sent: sent::SentHistory,
    pub(super) served: ServedPages,
    feed: SourceFeed,
    /// Requests of the current stream epoch, one per subscriber.
    pending: HashMap<u64, PendingHistoryRequest>,
    /// Requests that a stream epoch rotation overtook. Each gets `StaleEpoch`.
    stale: Vec<PendingHistoryRequest>,
}

/// Worker-side identity of the history source of the panel that builds as `worker_id`.
const fn history_worker_id(worker_id: PanelId) -> PanelId {
    PanelId(worker_id.0 ^ (1u64 << 63))
}

/// Drop all worker-side state of one publisher panel: its live tail and its history source.
pub(super) fn cancel_panel_workers(worker: &ConversationWorker, worker_id: PanelId) {
    worker.cancel_panel(worker_id);
    worker.cancel_panel(history_worker_id(worker_id));
}

/// Whether `transition` restarted the block line numbers of the tracker.
pub(super) const fn restarts_line_space(transition: TrackerTransition) -> bool {
    matches!(
        transition,
        TrackerTransition::MonotonicRestart
            | TrackerTransition::Reflow {
                coordinates_preserved: false
            }
    )
}

const fn panel_kind_for_agent(agent_kind: AgentKind) -> PanelKind {
    match agent_kind {
        AgentKind::Claude => PanelKind::Claude,
        AgentKind::Codex => PanelKind::Codex,
        AgentKind::Agy => PanelKind::Agy,
        AgentKind::OpenCode => PanelKind::OpenCode,
        AgentKind::KiloCode => PanelKind::KiloCode,
        AgentKind::Grok => PanelKind::Grok,
        AgentKind::Pi => PanelKind::Pi,
    }
}

fn wake_at(next_wake: &mut Option<Instant>, due: Instant) {
    *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
}

fn outcome_page(
    node_id: &str,
    panel_id: &str,
    req: PendingHistoryRequest,
    outcome: ConversationHistoryOutcome,
) -> EnvelopePayload {
    EnvelopePayload::ConversationHistoryPage(conversation_history_error_page(
        node_id,
        panel_id,
        req.subscriber_id,
        req.request_id,
        req.stream_epoch,
        req.before_line,
        outcome,
    ))
}

impl PanelHistoryState {
    /// The stream epoch rotated: the loaded pages and the pending requests belong to the old epoch.
    pub(super) fn end_epoch(&mut self) {
        self.served = ServedPages::None;
        self.retire_source();
        self.stale.extend(self.pending.drain().map(|(_, req)| req));
    }

    pub(super) fn remove_subscriber(&mut self, subscriber_id: u64) {
        self.sent.forget(subscriber_id);
        self.pending.remove(&subscriber_id);
        self.stale.retain(|req| req.subscriber_id != subscriber_id);
        if self.pending.is_empty() && self.sent.is_empty() {
            self.retire_source();
        }
    }

    pub(super) fn clear_sent_files(&mut self) {
        self.sent.clear();
    }

    pub(super) fn forget_sent_files(&mut self, subscriber: u64) {
        self.sent.forget(subscriber);
    }

    fn retire_source(&mut self) {
        self.sent.clear();
        if self.feed == SourceFeed::Live {
            self.feed = SourceFeed::Retired;
        }
    }

    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty() || !self.stale.is_empty()
    }

    /// Whether a request waits for a source that does not follow the tracker yet.
    ///
    /// The publisher then extracts one snapshot although the terminal did not change.
    pub(super) fn needs_tail_seed(&self) -> bool {
        self.feed != SourceFeed::Live && !self.pending.is_empty()
    }

    pub(super) fn enqueue_request(
        &mut self,
        req: &ConversationHistoryRequest,
        expected_epoch: u64,
    ) -> Option<EnvelopePayload> {
        let pending = PendingHistoryRequest::from(req);
        if req.stream_epoch != expected_epoch {
            return Some(outcome_page(
                &req.node_id,
                &req.panel_id,
                pending,
                ConversationHistoryOutcome::StaleEpoch,
            ));
        }
        self.stale.retain(|stale| stale.subscriber_id != req.subscriber_id);
        self.pending.insert(req.subscriber_id, pending);
        None
    }

    /// Give the history source the snapshot that the publisher just extracted with its tracker.
    ///
    /// The publisher calls this for every snapshot. A source that follows the tracker gets each
    /// one, so it sees each tracker transition. A source that missed one is reset first.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn observe_snapshot(
        &mut self,
        snapshot: &GridSnapshot,
        worker_id: PanelId,
        agent_kind: AgentKind,
        process_life: AgentProcessLife,
        worker: Option<&ConversationWorker>,
        wake: &RepaintHook,
        now: Instant,
    ) {
        let Some(worker) = worker else {
            // The worker is gone, and its state for this source went with it.
            self.sent.clear();
            self.source = None;
            self.feed = SourceFeed::Idle;
            return;
        };
        if self.feed == SourceFeed::Retired {
            self.sent.clear();
            if let Some(source) = self.source.as_mut() {
                source.reset(Some(worker));
            }
            self.feed = SourceFeed::Idle;
        }
        if self.feed == SourceFeed::Idle && self.pending.is_empty() {
            return;
        }
        let source = self.source.get_or_insert_with(|| {
            let mut source = ConversationSource::new(history_worker_id(worker_id), panel_kind_for_agent(agent_kind));
            source.set_repaint_hook(Some(Arc::clone(wake)));
            source
        });
        self.feed = if source.submit_tracked_snapshot(snapshot.clone(), process_life, worker, now) {
            SourceFeed::Live
        } else {
            self.sent.clear();
            SourceFeed::Retired
        };
    }

    #[allow(clippy::too_many_arguments)]
    fn step(
        &mut self,
        node_id: &str,
        panel_id: &str,
        tail_first_line: Option<u64>,
        tracker: &ConversationScrollTracker,
        tracked_generation: Option<u64>,
        term: &SyncTerminalHandle,
        worker: &ConversationWorker,
        now: Instant,
        data_out: &mut Vec<EnvelopePayload>,
        next_wake: &mut Option<Instant>,
    ) {
        for req in self.stale.drain(..) {
            data_out.push(outcome_page(
                node_id,
                panel_id,
                req,
                ConversationHistoryOutcome::StaleEpoch,
            ));
        }
        if self.pending.is_empty() {
            return;
        }
        let retry = now + CONVERSATION_MIN_BUILD_INTERVAL;
        if self.feed != SourceFeed::Live {
            // The next publisher snapshot seeds the source.
            wake_at(next_wake, retry);
            return;
        }
        let Some(source) = self.source.as_mut() else {
            return;
        };
        let _ = source.poll();
        if source.current().is_none() || source.is_awaiting_post_reset_tail() {
            return;
        }
        let Some(live_end_line) = source.loaded_page_ranges().last().map(|tail| tail.end_line) else {
            return;
        };
        // A valid `before_line` is the first line of a block that the away device holds, so it
        // is never above the first line of the published live tail.
        let line_limit = tail_first_line.map_or(live_end_line, |first| first.min(live_end_line));

        let mut missing_line = None;
        self.pending.retain(|_, req| {
            let outcome = if req.before_line > line_limit {
                ConversationHistoryOutcome::Unavailable
            } else {
                match slice_loaded_page(source, node_id, panel_id, *req, &mut self.sent) {
                    LoadedPage::Ready(payloads) => {
                        note_served(&mut self.served, &self.sent);
                        data_out.extend(payloads);
                        return false;
                    }
                    LoadedPage::Missing { line } => {
                        missing_line.get_or_insert(line);
                        return true;
                    }
                    LoadedPage::StartOfHistory => ConversationHistoryOutcome::NoMoreHistory,
                    LoadedPage::Unsendable => ConversationHistoryOutcome::Unavailable,
                }
            };
            data_out.push(outcome_page(node_id, panel_id, *req, outcome));
            false
        });

        if let Some(line) = missing_line
            && !source.is_page_job_in_flight()
        {
            match source.request_page_containing_with_tracker(line, term, tracker, tracked_generation, worker) {
                PageRequestStatus::Scheduled | PageRequestStatus::InFlight => {}
                // Paging is not available for this panel.
                PageRequestStatus::NoMoreHistory => {
                    for (_, req) in self.pending.drain() {
                        data_out.push(outcome_page(
                            node_id,
                            panel_id,
                            req,
                            ConversationHistoryOutcome::NoMoreHistory,
                        ));
                    }
                }
                PageRequestStatus::AlreadyLoaded | PageRequestStatus::NotLoaded => wake_at(next_wake, retry),
            }
        }
    }
}

fn note_served(served: &mut ServedPages, sent: &sent::SentHistory) {
    if !sent.is_empty() {
        *served = ServedPages::WithAssets;
    } else if matches!(served, ServedPages::None) {
        *served = ServedPages::Text;
    }
}

/// Answer the pending history requests of one panel from the publisher's own line space.
#[allow(clippy::too_many_arguments)]
pub(super) fn step_older_history(
    node_id: &str,
    pid: &str,
    state: &mut PanelConversationState,
    doc: &ConversationDocument,
    term: &SyncTerminalHandle,
    worker: &ConversationWorker,
    now: Instant,
    data_out: &mut Vec<EnvelopePayload>,
    next_wake: &mut Option<Instant>,
) {
    state.answer_waiting_tail_pages(node_id, pid, data_out);
    state.older_history.step(
        node_id,
        pid,
        doc.blocks.first().map(|block| block.id.line()),
        &state.scroll_tracker,
        state.last_submitted_gen,
        term,
        worker,
        now,
        data_out,
        next_wake,
    );
}

/// The answer of the loaded history to one request.
enum LoadedPage {
    /// The page that ends directly below `before_line`.
    Ready(Vec<EnvelopePayload>),
    /// The history source does not hold `line`, which is in the kept history.
    Missing { line: u64 },
    /// No kept line is below `before_line`.
    StartOfHistory,
    /// The page does not fit the wire limits.
    Unsendable,
}

/// A reparse can group the first command already on the away device with
/// earlier commands. Only the last run can straddle the requested line.
/// Keep its first call (which can also be a result without its header) and
/// use the worker's command starts for the rest. Never compare call text.
fn calls_before<'a>(blocks: &'a [Block], tool_lines: &[u64], before: u64) -> Cow<'a, [Block]> {
    let Some((last, prefix)) = blocks.split_last() else {
        return Cow::Borrowed(blocks);
    };
    let BlockBody::ToolRun(calls) = &last.body else {
        return Cow::Borrowed(blocks);
    };
    let after_start = tool_lines.partition_point(|&line| line <= last.id.line());
    let Some(next) = tool_lines[after_start..].get(..calls.len().saturating_sub(1)) else {
        return Cow::Borrowed(blocks);
    };
    let keep = 1 + next.partition_point(|&line| line < before);
    if keep >= calls.len() {
        return Cow::Borrowed(blocks);
    }
    let mut page = Vec::with_capacity(blocks.len());
    page.extend_from_slice(prefix);
    page.push(Block {
        id: last.id,
        body: BlockBody::ToolRun(calls[..keep].to_vec()),
    });
    Cow::Owned(page)
}

/// Cut one page out of the loaded history: the blocks strictly below `req.before_line`, from
/// the start of the loaded range that holds the line directly below it. The caller checked that
/// `before_line` is inside the line space and not above the published live tail.
///
/// The page never crosses a gap between two loaded ranges. The source can have such a gap after
/// its page window released pages, or after the live tail moved away from the loaded pages. A
/// page from below a gap would make the away device show old messages directly above newer ones,
/// and it could end the history although lines remain above the page.
fn slice_loaded_page(
    source: &ConversationSource,
    node_id: &str,
    panel_id: &str,
    req: PendingHistoryRequest,
    sent: &mut sent::SentHistory,
) -> LoadedPage {
    let Some(newest_line) = req.before_line.checked_sub(1) else {
        return LoadedPage::StartOfHistory;
    };
    let ranges = source.loaded_page_ranges();
    let Some(mut page_idx) = ranges.iter().position(|r| r.contains_line(newest_line)) else {
        let below_all_loaded = ranges.first().is_none_or(|oldest| newest_line < oldest.start_line);
        return if below_all_loaded && !source.has_more_history_above() {
            LoadedPage::StartOfHistory
        } else {
            LoadedPage::Missing { line: newest_line }
        };
    };
    let Some(doc) = sent::loaded_document(source) else {
        return LoadedPage::Missing { line: newest_line };
    };
    let blocks = without_guesses(&doc.blocks);
    let cut_idx = blocks.partition_point(|b| b.id.line() < req.before_line);

    // A range without a block start below `before_line` continues a block of the range below it.
    let (page_start_line, slice) = loop {
        let page_start_line = ranges[page_idx].start_line;
        let start_idx = blocks[..cut_idx].partition_point(|b| b.id.line() < page_start_line);
        if start_idx < cut_idx {
            break (page_start_line, &blocks[start_idx..cut_idx]);
        }
        let Some(line_below) = page_start_line.checked_sub(1) else {
            return LoadedPage::StartOfHistory;
        };
        if page_idx == 0 {
            return if source.has_more_history_above() {
                LoadedPage::Missing { line: line_below }
            } else {
                LoadedPage::StartOfHistory
            };
        }
        if ranges[page_idx - 1].end_line != page_start_line {
            return LoadedPage::Missing { line: line_below };
        }
        page_idx -= 1;
    };

    let older_pages_below_this = page_idx;
    let has_more_above = older_pages_below_this > 0 || source.has_more_history_above();
    let unloaded_above = if has_more_above {
        let extra = older_pages_below_this.saturating_mul(CONVERSATION_HISTORY_PAGE_LINES);
        u32::try_from(source.unloaded_older_rows().saturating_add(extra))
            .unwrap_or(u32::MAX)
            .min(CONVERSATION_HISTORY_MAX_ROWS)
    } else {
        0
    };
    let page_rows = u32::try_from(
        req.before_line
            .saturating_sub(page_start_line)
            .max(1)
            .min(u64::from(CONVERSATION_HISTORY_MAX_ROWS)),
    )
    .unwrap_or(CONVERSATION_HISTORY_MAX_ROWS);

    let slice = calls_before(slice, source.loaded_tool_lines(), req.before_line);
    match conversation_history_page_chunks_from_blocks(
        node_id,
        panel_id,
        req.subscriber_id,
        req.request_id,
        req.stream_epoch,
        req.before_line,
        &slice,
        has_more_above,
        unloaded_above,
        page_rows,
    ) {
        Ok(chunks) => {
            sent.record(req.subscriber_id, req.before_line, &slice, &doc);
            LoadedPage::Ready(
                chunks
                    .into_iter()
                    .map(EnvelopePayload::ConversationHistoryPage)
                    .collect(),
            )
        }
        Err(_) => LoadedPage::Unsendable,
    }
}

impl PanelConversationState {
    /// The page above `req.before_line` for a subscriber that gets only the end of the live tail,
    /// when the live tail has that page. The published document has these blocks, so the page needs
    /// no history worker. `None` when the page is above the live tail.
    fn page_from_live_tail(
        &mut self,
        node_id: &str,
        panel_id: &str,
        req: PendingHistoryRequest,
    ) -> Option<Vec<EnvelopePayload>> {
        let window = self.subscribers.get(&req.subscriber_id)?.window;
        let doc = self.current_doc.as_ref()?;
        let first_line = doc.blocks.first()?.id.line();
        if window.first_line() == 0 || req.before_line <= first_line {
            return None;
        }
        let refused = |outcome| Some(vec![outcome_page(node_id, panel_id, req, outcome)]);
        // The page must end at a block that the subscriber has, or it would repeat blocks.
        if window.first_block_line(doc).is_none_or(|first| req.before_line > first) {
            return refused(ConversationHistoryOutcome::Unavailable);
        }
        let blocks = doc.whole_blocks_before(req.before_line, window.first_line());
        let page = &blocks[window.page_start(&blocks)..];
        let Some(page_line) = page.first().map(|block| block.id.line()) else {
            return refused(ConversationHistoryOutcome::Unavailable);
        };
        let extent = TailWindow::starting_at(page_line).extent(self.tail_extent, doc);
        let page_rows = u32::try_from(req.before_line - page_line).unwrap_or(u32::MAX);
        let Ok(chunks) = conversation_history_page_chunks_from_blocks(
            node_id,
            panel_id,
            req.subscriber_id,
            req.request_id,
            req.stream_epoch,
            req.before_line,
            page,
            extent.has_more_above,
            extent.unloaded_older_rows,
            page_rows,
        ) else {
            return refused(ConversationHistoryOutcome::Unavailable);
        };
        let history = &mut self.older_history;
        history.sent.record_live(req.subscriber_id, req.before_line, page);
        note_served(&mut history.served, &history.sent);
        Some(
            chunks
                .into_iter()
                .map(EnvelopePayload::ConversationHistoryPage)
                .collect(),
        )
    }

    /// Answer the requests that came before the panel had a document.
    fn answer_waiting_tail_pages(&mut self, node_id: &str, panel_id: &str, data_out: &mut Vec<EnvelopePayload>) {
        let waiting: Vec<PendingHistoryRequest> = self.older_history.pending.values().copied().collect();
        for req in waiting {
            if let Some(page) = self.page_from_live_tail(node_id, panel_id, req) {
                self.older_history.pending.remove(&req.subscriber_id);
                data_out.extend(page);
            }
        }
    }
}

impl ConversationPublisher {
    pub(crate) fn handle_history_request(
        &mut self,
        node_id: &str,
        req: &ConversationHistoryRequest,
    ) -> Vec<EnvelopePayload> {
        if req.node_id != node_id || req.subscriber_id == 0 {
            return Vec::new();
        }
        let Some(state) = self.panels.get_mut(&req.panel_id) else {
            return vec![EnvelopePayload::ConversationHistoryPage(
                conversation_history_error_page(
                    &req.node_id,
                    &req.panel_id,
                    req.subscriber_id,
                    req.request_id,
                    req.stream_epoch,
                    req.before_line,
                    ConversationHistoryOutcome::Unavailable,
                ),
            )];
        };
        if !state.subscribers.contains_key(&req.subscriber_id) {
            return vec![EnvelopePayload::ConversationHistoryPage(
                conversation_history_error_page(
                    &req.node_id,
                    &req.panel_id,
                    req.subscriber_id,
                    req.request_id,
                    req.stream_epoch,
                    req.before_line,
                    ConversationHistoryOutcome::Unavailable,
                ),
            )];
        }
        if req.stream_epoch == state.stream_epoch
            && let Some(page) = state.page_from_live_tail(node_id, &req.panel_id, PendingHistoryRequest::from(req))
        {
            state.older_history.pending.remove(&req.subscriber_id);
            return page;
        }
        state
            .older_history
            .enqueue_request(req, state.stream_epoch)
            .into_iter()
            .collect()
    }
}

pub(super) fn generate_stream_epoch(previous: Option<u64>) -> u64 {
    loop {
        let bytes = uuid::Uuid::new_v4().into_bytes();
        let hi = u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]);
        let lo = u64::from_le_bytes([
            bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
        ]);
        let epoch = hi ^ lo;
        if epoch != 0 && previous != Some(epoch) {
            return epoch;
        }
    }
}

pub(super) fn effective_prompt_suggestion(doc: &ConversationDocument, raw: Option<String>) -> Option<String> {
    let suggestion = raw?;
    if !doc.has_conversation_form {
        return None;
    }
    if crate::derive_agent_state(Some(doc), AgentProcessLife::Alive, false) != crate::PanelAgentState::WaitingForInput {
        return None;
    }
    Some(suggestion)
}

/// The messages that bring a client from `base` to the current document. A large change goes in
/// parts, which gives the current document a new revision (SYNC-203).
pub(super) fn build_delta(
    node_id: &str,
    panel_id: &str,
    subscriber_id: u64,
    base: Option<(u64, u64)>,
    force_reply: bool,
    state: &mut PanelConversationState,
) -> Option<Vec<EnvelopePayload>> {
    let (base_epoch, base_rev) = base?;
    if base_epoch != state.stream_epoch {
        return None;
    }
    let doc = state.current_doc.as_ref()?;
    if base_rev == doc.revision {
        return (!force_reply).then(Vec::new);
    }
    let window = (state.subscribers.get(&subscriber_id)).map_or_else(TailWindow::default, |sub| sub.window);
    if window.needs_full(doc) || base_rev > doc.revision || !super::blocks_are_strictly_ascending(doc) {
        return None;
    }
    if state.history.newest_in_parts(base_rev).is_none() {
        let base_doc = state.history.find(base_rev)?;
        let diff = changed(&base_doc, doc);
        let frame = DeltaFrame::new(node_id, panel_id, subscriber_id, state);
        let whole = frame.whole(&base_doc, doc, &diff)?;
        let cuts = frame.cuts(&base_doc, doc, &diff, &whole);
        let whole = if window.first_line() > 0 {
            frame.whole(&base_doc, doc, &window.changes(diff))?
        } else {
            whole
        };
        if cuts.is_empty() || !state.commit_in_parts(base_doc, cuts) {
            return Some(vec![EnvelopePayload::ConversationDelta(whole)]);
        }
    }
    let (change, done) = state.history.newest_in_parts(base_rev)?;
    DeltaFrame::new(node_id, panel_id, subscriber_id, state).parts(change, state.current_doc.as_ref()?, done)
}

pub(super) fn build_full_payloads(
    node_id: &str,
    panel_id: &str,
    subscriber_id: u64,
    state: &mut PanelConversationState,
) -> Option<Vec<EnvelopePayload>> {
    let whole = state.current_doc.as_ref()?;
    let window =
        (state.subscribers.get_mut(&subscriber_id)).map_or_else(TailWindow::default, |sub| sub.window_for_full(whole));
    let doc = &whole.without_blocks_above(window.first_line());
    let mut chunks = conversation_full_chunks_with_prompt_suggestion(
        node_id,
        panel_id,
        subscriber_id,
        state.stream_epoch,
        doc,
        doc.runs(),
        state.prompt_suggestion.as_deref(),
    )
    .ok()?;
    window.extent(state.tail_extent, whole).stamp_full_chunks(&mut chunks);
    Some(chunks.into_iter().map(EnvelopePayload::ConversationFull).collect())
}
