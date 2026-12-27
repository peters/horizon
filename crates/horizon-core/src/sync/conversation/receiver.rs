use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, ConversationDocument, DocumentLimits, MAX_LOADED_HISTORY_PAGES,
};
use horizon_sync_protocol::{
    ConversationDelta, ConversationFallback, ConversationFallbackReason, ConversationFull, ConversationFullReassembler,
    ConversationHistoryOutcome, ConversationHistoryPage, ConversationHistoryPageReassembler,
    MAX_CONVERSATION_FULL_CHUNKS, ProtocolValidationError, conversation_block_into_model,
    conversation_status_into_model, sanitize_conversation_delta,
};

use super::document_size::count_block_embeds;

mod hold;
mod pieces;

/// Label of the divider that the receiver puts where lines between the loaded older pages and the
/// live tail are in no loaded part.
pub const CONVERSATION_HISTORY_HOLE_LABEL: &str = "Some messages are not loaded here";
/// Source of [`RemoteConversationSnapshot::full_generation`] values.
///
/// The counter is process-wide because the subscriber can drop the state of a panel, for example
/// on a store change, and make a new one, while the home keeps the stream epoch.
/// A view that remembers a generation must not see that value again for a later full document.
static NEXT_FULL_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Current conversation state held by an away device for one remote panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteConversationStatus {
    /// Subscribed and waiting for the initial full document or fallback from the home.
    Loading,
    /// Active validated conversation document synchronized from the home.
    Document(Arc<ConversationDocument>),
    /// The panel has no conversation and must fall back to the terminal mirror.
    Fallback(ConversationFallbackReason),
}

/// Immutable snapshot of a remote panel's conversation state for UI or tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteConversationSnapshot {
    pub status: RemoteConversationStatus,
    pub stream_epoch: u64,
    pub needs_resync: bool,
    /// Worker-composed document combining loaded older pages with the live tail,
    /// or `None` when no older history pages are loaded.
    pub history_document: Option<Arc<ConversationDocument>>,
    /// First missing line between the loaded older pages and the live tail, if any.
    pub history_gap_start: Option<u64>,
    /// Monotonic generation bumped on older-page load, release, or epoch change.
    pub history_generation: u64,
    /// Whether older history remains unloaded above the oldest loaded block.
    pub has_more_above: bool,
    /// Physical scrollback rows remaining unloaded above the oldest loaded block.
    pub unloaded_older_rows: usize,
    /// Physical rows covered by the currently loaded document (older pages + tail).
    pub loaded_history_rows: usize,
    /// Whether an older-history page request is currently in flight for this panel.
    pub loading_older: bool,
    /// Identity of the latest accepted baseline: `0` before the first one, and a value that no
    /// other baseline of this process has, also across receiver states. A baseline is a full
    /// document, or the first delta after the panel was off the screen.
    pub full_generation: u64,
    /// `true` while the fallback says that the agent asks for an approval.
    pub approval_open: bool,
    /// Sanitized dim prompt suggestion from the home agent's empty input box, if any.
    pub prompt_suggestion: Option<String>,
    pub unobserved_since: Option<Instant>,
}

impl RemoteConversationSnapshot {
    /// Line where the loaded older pages end when they do not join the live tail. The lines
    /// from there to the first line of the live tail are in no loaded part.
    #[must_use]
    pub const fn history_hole_line(&self) -> Option<u64> {
        self.history_gap_start
    }

    /// First logical line of the live tail.
    #[must_use]
    pub fn tail_first_line(&self) -> Option<u64> {
        match &self.status {
            RemoteConversationStatus::Document(tail) => tail.blocks.first().map(|block| block.id.line()),
            RemoteConversationStatus::Fallback(_) | RemoteConversationStatus::Loading => None,
        }
    }
}

#[derive(Clone, Debug)]
struct RemoteOlderPage {
    blocks: Vec<Block>,
    rows: u32,
}

struct ComposedHistory {
    document: Arc<ConversationDocument>,
    gap_start: Option<u64>,
}

/// Outcome of applying an incremental [`ConversationDelta`] to [`RemoteConversationState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeltaApplyOutcome {
    /// Delta applied cleanly to the current document revision in the active stream epoch.
    Applied,
    /// Delta carried an older or already-applied revision of the SAME stream epoch and was ignored without a reply.
    Duplicate,
    /// Delta's `stream_epoch` or `base_revision` did not match our current state; caller must send `ConversationResync`.
    NeedsResync { stream_epoch: u64, last_revision: u64 },
}

/// Bounded per-panel receiver state for `conversation-v1` on an away device.
///
/// Uses [`ConversationFullReassembler`] to reassemble single- and multi-chunk
/// [`ConversationFull`] frames without growing memory on invalid, out-of-order,
/// duplicate, or oversized input, applies [`ConversationDelta`] updates in
/// linear time in ascending [`BlockId`] order (mutating in place when uniquely
/// owned), detects missed epochs or base revisions, and tracks fallback states.
pub struct RemoteConversationState {
    status: RemoteConversationStatus,
    stream_epoch: Option<u64>,
    reassembler: ConversationFullReassembler,
    total_embeds: usize,
    needs_resync: bool,
    older_pages: Vec<RemoteOlderPage>,
    /// Exclusive line where the unbroken coverage of `older_pages` ends. The live tail joins the
    /// older pages without a hole only while its first block starts at or before this line.
    older_end_line: Option<u64>,
    composed_doc: Option<ComposedHistory>,
    history_generation: u64,
    tail_has_more_above: bool,
    tail_unloaded_older_rows: u32,
    tail_loaded_rows: u32,
    has_more_above: bool,
    unloaded_older_rows: u32,
    history_reassembler: ConversationHistoryPageReassembler,
    full_generation: u64,
    /// The last fallback said that the agent asks for an approval.
    approval_open: bool,
    prompt_suggestion: Option<String>,
    run_pieces: pieces::RunPieces,
    unobserved_since: Option<Instant>,
    /// The panel was off the screen, and the home did not answer its subscription yet.
    returned: bool,
}

impl Default for RemoteConversationState {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteConversationState {
    /// Create a fresh receiver state in [`RemoteConversationStatus::Loading`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            status: RemoteConversationStatus::Loading,
            stream_epoch: None,
            reassembler: ConversationFullReassembler::new(),
            total_embeds: 0,
            needs_resync: false,
            older_pages: Vec::new(),
            older_end_line: None,
            composed_doc: None,
            history_generation: 0,
            tail_has_more_above: false,
            tail_unloaded_older_rows: 0,
            tail_loaded_rows: 0,
            has_more_above: false,
            unloaded_older_rows: 0,
            history_reassembler: ConversationHistoryPageReassembler::new(),
            full_generation: 0,
            approval_open: false,
            prompt_suggestion: None,
            run_pieces: pieces::RunPieces::default(),
            unobserved_since: None,
            returned: false,
        }
    }

    /// Current immutable snapshot of this panel's conversation state.
    #[must_use]
    pub fn snapshot(&self) -> RemoteConversationSnapshot {
        self.snapshot_with_loading(false)
    }

    /// Current immutable snapshot of this panel's conversation state with in-flight flag.
    #[must_use]
    pub fn snapshot_with_loading(&self, loading_older: bool) -> RemoteConversationSnapshot {
        let older_rows: usize = self.older_pages.iter().map(|p| p.rows as usize).sum();
        RemoteConversationSnapshot {
            status: self.shown_status(),
            stream_epoch: self.stream_epoch.unwrap_or(0),
            needs_resync: self.needs_resync,
            history_document: self.composed_doc.as_ref().map(|history| Arc::clone(&history.document)),
            history_gap_start: self.composed_doc.as_ref().and_then(|history| history.gap_start),
            history_generation: self.history_generation,
            has_more_above: self.has_more_above,
            unloaded_older_rows: self.unloaded_older_rows as usize,
            loaded_history_rows: (self.tail_loaded_rows as usize).saturating_add(older_rows),
            loading_older,
            full_generation: self.full_generation,
            approval_open: self.approval_open(),
            prompt_suggestion: self.prompt_suggestion.clone(),
            unobserved_since: self.unobserved_since,
        }
    }

    /// Oldest block line currently loaded across older pages and the live tail.
    #[must_use]
    pub fn oldest_loaded_line(&self) -> Option<u64> {
        if let Some(first_older) = self.older_pages.first().and_then(|p| p.blocks.first()) {
            return Some(first_older.id.line());
        }
        self.document().and_then(|d| d.blocks.first().map(|b| b.id.line()))
    }

    /// Whether older history remains unloaded above the oldest loaded block.
    #[must_use]
    pub const fn has_more_above(&self) -> bool {
        self.has_more_above
    }

    /// Whether the home said, with the last tail, that no history is above that tail.
    ///
    /// The home reports this when it has no earlier rows. An older home reports it also at a
    /// `/clear`, and can omit the divider flag, so the history extent alone governs page
    /// retention.
    #[must_use]
    pub const fn tail_ends_history(&self) -> bool {
        !self.tail_has_more_above
    }

    /// Discard any in-progress multi-chunk older-history page assembly without disturbing
    /// committed state.
    pub fn clear_partial_history(&mut self) {
        self.history_reassembler.clear();
    }

    /// Record that an open older-history request ended without an answer (the connection ended).
    /// The new generation lets the view ask again for the same position.
    pub fn note_history_request_dropped(&mut self) {
        self.history_reassembler.clear();
        self.history_generation = self.history_generation.saturating_add(1);
    }

    fn forget_older_pages(&mut self) {
        self.older_pages.clear();
        self.older_end_line = None;
        self.composed_doc = None;
        self.history_reassembler.clear();
    }

    /// Release all loaded older history pages (for example on return to live bottom).
    pub fn release_older_pages(&mut self) -> bool {
        if self.older_pages.is_empty() && self.composed_doc.is_none() {
            return false;
        }
        self.forget_older_pages();
        self.has_more_above = self.tail_has_more_above;
        self.unloaded_older_rows = self.tail_unloaded_older_rows;
        self.history_generation = self.history_generation.saturating_add(1);
        true
    }

    /// Apply one [`ConversationHistoryPage`] chunk from the home.
    ///
    /// Returns `Ok(Some(outcome))` when the page assembly finishes or `Ok(None)` when
    /// waiting for remaining chunks.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolValidationError`] on malformed wire input or reassembly bound violations.
    pub fn apply_history_page(
        &mut self,
        msg: ConversationHistoryPage,
    ) -> Result<Option<ConversationHistoryOutcome>, ProtocolValidationError> {
        let Some(assembled) = self.history_reassembler.push(msg)? else {
            return Ok(None);
        };
        if self.stream_epoch != Some(assembled.stream_epoch) {
            return Ok(Some(assembled.outcome));
        }
        match assembled.outcome {
            // The home said that no history is above the tail (an older home at a `/clear`).
            // The page answers a request from before that statement.
            ConversationHistoryOutcome::Ok if self.tail_ends_history() => {}
            // An empty answer rules out lines below the requested line only. The tail may
            // have moved past it while the request was open, leaving new history to load.
            ConversationHistoryOutcome::NoMoreHistory | ConversationHistoryOutcome::Ok
                if assembled.blocks.is_empty()
                    && self
                        .oldest_loaded_line()
                        .is_some_and(|line| line > assembled.before_line) =>
            {
                self.history_generation = self.history_generation.saturating_add(1);
            }
            ConversationHistoryOutcome::Ok => {
                let oldest_now = self.oldest_loaded_line().unwrap_or(u64::MAX);
                let had_wire_blocks = !assembled.blocks.is_empty();
                let blocks: Vec<Block> = assembled
                    .blocks
                    .into_iter()
                    .filter(|b| b.id.line() < oldest_now)
                    .collect();
                if had_wire_blocks && blocks.is_empty() {
                    return Ok(Some(assembled.outcome));
                }
                if let Some(newest) = blocks.last() {
                    if self.older_pages.is_empty() {
                        // The page ends below the line that the request named. The tail can have
                        // moved past that line while the request was open.
                        let page_end = assembled.before_line.min(oldest_now);
                        self.older_end_line = Some(page_end.max(newest.id.line().saturating_add(1)));
                    }
                    self.older_pages.insert(
                        0,
                        RemoteOlderPage {
                            blocks,
                            rows: assembled.page_rows,
                        },
                    );
                    while self.older_pages.len() > MAX_LOADED_HISTORY_PAGES {
                        // The page limit drops the page next to the tail, so the coverage of the
                        // older pages now ends where that page started.
                        if let Some(first) = self.older_pages.pop().and_then(|page| page.blocks.into_iter().next()) {
                            self.older_end_line = Some(first.id.line());
                        }
                    }
                }
                self.has_more_above = assembled.has_more_above;
                self.unloaded_older_rows = if assembled.has_more_above {
                    assembled.unloaded_older_rows
                } else {
                    0
                };
                self.rebuild_composed_doc();
                self.history_generation = self.history_generation.saturating_add(1);
            }
            ConversationHistoryOutcome::NoMoreHistory => {
                self.has_more_above = false;
                self.unloaded_older_rows = 0;
                self.history_generation = self.history_generation.saturating_add(1);
            }
            ConversationHistoryOutcome::StaleEpoch | ConversationHistoryOutcome::Unavailable => {}
        }
        Ok(Some(assembled.outcome))
    }

    fn rebuild_composed_doc(&mut self) {
        if self.older_pages.is_empty() {
            self.composed_doc = None;
            return;
        }
        let RemoteConversationStatus::Document(tail_doc) = self.shown_status() else {
            self.composed_doc = None;
            return;
        };
        let tail_first = tail_doc.blocks.first().map_or(u64::MAX, |b| b.id.line());
        let total_blocks = self
            .older_pages
            .iter()
            .map(|p| p.blocks.len())
            .sum::<usize>()
            .saturating_add(tail_doc.blocks.len())
            .saturating_add(1);
        let mut combined = Vec::with_capacity(total_blocks);
        let mut prev_id: Option<BlockId> = None;
        for page in &self.older_pages {
            for block in &page.blocks {
                if block.id.line() < tail_first && prev_id.is_none_or(|p| block.id > p) {
                    prev_id = Some(block.id);
                    combined.push(block.clone());
                }
            }
        }
        // A tail that starts after the end of the older pages leaves lines that are in no loaded
        // part. One divider marks that hole, so the join is never silent.
        let gap = self
            .older_end_line
            .map(BlockId::new)
            .filter(|start| tail_first != u64::MAX && start.line() < tail_first && prev_id.is_none_or(|p| *start > p));
        if let Some(hole_start) = gap {
            prev_id = Some(hole_start);
            combined.push(Block {
                id: hole_start,
                body: BlockBody::Divider(CONVERSATION_HISTORY_HOLE_LABEL.to_owned()),
            });
        }
        for block in &tail_doc.blocks {
            if prev_id.is_none_or(|p| block.id > p) {
                prev_id = Some(block.id);
                combined.push(block.clone());
            }
        }
        let document = ConversationDocument::from_stream_parts(
            tail_doc.has_conversation_form,
            combined,
            tail_doc.status.clone(),
            tail_doc.revision,
            tail_doc.agent_sent_files.clone(),
            tail_doc.queued_previews.clone(),
        );
        self.composed_doc = Some(ComposedHistory {
            document: Arc::new(document),
            gap_start: gap.map(BlockId::line),
        });
    }

    /// Latest applied conversation document, if active.
    #[must_use]
    pub fn document(&self) -> Option<Arc<ConversationDocument>> {
        match &self.status {
            RemoteConversationStatus::Document(doc) => Some(Arc::clone(doc)),
            _ => None,
        }
    }

    /// `true` while the current fallback says that the agent asks for an approval.
    #[must_use]
    pub const fn approval_open(&self) -> bool {
        self.approval_open
    }

    /// Fallback reason if the panel is currently in fallback state.
    #[must_use]
    pub const fn fallback_reason(&self) -> Option<ConversationFallbackReason> {
        match self.status {
            RemoteConversationStatus::Fallback(reason) => Some(reason),
            _ => None,
        }
    }

    /// Last applied document revision, or `0` when no document is held.
    #[must_use]
    pub fn last_revision(&self) -> u64 {
        match &self.status {
            RemoteConversationStatus::Document(doc) => doc.revision,
            _ => 0,
        }
    }

    /// Active stream epoch of the currently held document, or `0` when no document is held.
    #[must_use]
    pub const fn stream_epoch(&self) -> u64 {
        match self.stream_epoch {
            Some(epoch) => epoch,
            None => 0,
        }
    }

    /// Whether the receiver has detected a revision gap or invalid input and is waiting for resync.
    #[must_use]
    pub const fn needs_resync(&self) -> bool {
        self.needs_resync
    }

    /// Number of chunks currently buffered in the in-progress full-document reassembler.
    #[must_use]
    pub fn buffered_chunks(&self) -> u32 {
        self.reassembler.buffered_chunks()
    }

    /// Cumulative encoded bytes currently buffered in the in-progress full-document reassembler.
    #[must_use]
    pub fn buffered_bytes(&self) -> usize {
        self.reassembler.buffered_bytes()
    }

    /// Number of blocks currently buffered in the in-progress full-document reassembler.
    #[must_use]
    pub fn buffered_blocks(&self) -> usize {
        self.reassembler.buffered_blocks()
    }

    /// Record the arrival time of the oldest accepted revision not yet observed by the view.
    pub fn note_applied(&mut self, now: Instant) {
        if self.unobserved_since.is_none() {
            self.unobserved_since = Some(now);
        }
    }

    /// Clear `unobserved_since` only when the held document still matches `(stream_epoch, revision)`.
    pub fn mark_observed(&mut self, stream_epoch: u64, revision: u64) {
        if self.stream_epoch() == stream_epoch && self.last_revision() == revision {
            self.unobserved_since = None;
        }
    }

    pub(in crate::sync) fn reset_connection(&mut self) {
        self.clear_partial_full();
        self.clear_partial_history();
        self.needs_resync |= self.has_pending_previews();
    }

    pub(in crate::sync) fn subscription_base(&self) -> (u64, u64) {
        // A resume at the same revision can produce no reply. A cached queue needs
        // confirmation even when nothing changed while the connection was down.
        if self.needs_resync && self.has_pending_previews() {
            (0, 0)
        } else {
            (self.stream_epoch(), self.last_revision())
        }
    }

    fn has_pending_previews(&self) -> bool {
        matches!(&self.status, RemoteConversationStatus::Document(doc) if !doc.queued_previews.is_empty())
    }

    /// Discard any in-progress multi-chunk full-document assembly without disturbing the
    /// committed document or fallback state.
    pub fn clear_partial_full(&mut self) {
        self.reassembler.reset();
        self.run_pieces.clear_arriving();
    }

    /// Apply one [`ConversationFull`] message (or chunk of a multi-chunk full document).
    ///
    /// Chunk `0` always starts a fresh assembly, dropping any incomplete prior assembly
    /// regardless of its epoch or revision. The stale-document rule is applied only when
    /// an assembly completes: a valid full document of a NEW `stream_epoch` is always
    /// accepted and replaces the held state, while within the SAME `stream_epoch`, a stale
    /// (`revision < current`) or duplicate (`revision == current` when `!needs_resync`) full
    /// is dropped without a reply (`Ok(false)` without setting `needs_resync`).
    ///
    /// # Errors
    /// Returns [`ProtocolValidationError`] if any chunk order, header, epoch, or document
    /// limit check fails. Clears any partial assembly and marks `needs_resync` so the caller
    /// requests a fresh full document.
    pub fn apply_full(&mut self, msg: ConversationFull) -> Result<bool, ProtocolValidationError> {
        if msg.stream_epoch == 0 {
            self.clear_partial_full();
            self.needs_resync = true;
            return Err(ProtocolValidationError::InvalidPayload(
                "conversation_full.stream_epoch",
            ));
        }
        if msg.revision == 0 || msg.chunk_count == 0 || msg.chunk_count > MAX_CONVERSATION_FULL_CHUNKS {
            self.clear_partial_full();
            self.needs_resync = true;
            return Err(ProtocolValidationError::InvalidPayload("conversation_full.chunks"));
        }
        if msg.chunk_index >= msg.chunk_count {
            self.clear_partial_full();
            self.needs_resync = true;
            return Err(ProtocolValidationError::InvalidPayload("conversation_full.chunk_index"));
        }

        let incoming_epoch = msg.stream_epoch;
        let extent = (msg.has_more_above, msg.unloaded_older_rows, msg.loaded_history_rows);
        let prompt_suggestion = (msg.chunk_index + 1 == msg.chunk_count && !msg.prompt_suggestion.is_empty())
            .then(|| msg.prompt_suggestion.clone());
        if msg.chunk_index == 0 {
            self.clear_partial_full();
        }
        self.run_pieces.arrive(&msg.blocks);

        match self.reassembler.push(msg) {
            Ok(Some(doc)) => self.commit_full_document(incoming_epoch, doc, extent, prompt_suggestion),
            Ok(None) => Ok(false),
            Err(err) => {
                self.clear_partial_full();
                self.needs_resync = true;
                Err(err)
            }
        }
    }

    fn commit_full_document(
        &mut self,
        stream_epoch: u64,
        doc: ConversationDocument,
        extent: (bool, u32, u32),
        prompt_suggestion: Option<String>,
    ) -> Result<bool, ProtocolValidationError> {
        doc.validate().map_err(|_| {
            self.clear_partial_full();
            self.needs_resync = true;
            ProtocolValidationError::InvalidPayload("conversation_full.validate")
        })?;
        let epoch_changed = self.stream_epoch != Some(stream_epoch);
        if !epoch_changed {
            let cur_rev = self.last_revision();
            // Stale or already-applied full of the SAME epoch: drop without a reply.
            if doc.revision < cur_rev || (doc.revision == cur_rev && !self.needs_resync) {
                return Ok(false);
            }
        }
        self.tail_has_more_above = extent.0;
        self.tail_unloaded_older_rows = if self.tail_has_more_above { extent.1 } else { 0 };
        self.tail_loaded_rows = extent.2;
        self.total_embeds = doc.blocks.iter().map(count_block_embeds).sum();
        self.stream_epoch = Some(stream_epoch);
        self.run_pieces.commit(&doc);
        self.status = RemoteConversationStatus::Document(Arc::new(doc));
        self.approval_open = false;
        self.prompt_suggestion = prompt_suggestion;
        self.needs_resync = false;
        if epoch_changed {
            self.forget_older_pages();
            self.has_more_above = self.tail_has_more_above;
            self.unloaded_older_rows = self.tail_unloaded_older_rows;
            self.history_generation = self.history_generation.saturating_add(1);
        } else {
            self.apply_tail_extent_to_older_pages();
        }
        self.start_new_baseline();
        Ok(true)
    }

    fn start_new_baseline(&mut self) {
        self.full_generation = NEXT_FULL_GENERATION.fetch_add(1, Ordering::Relaxed);
        self.returned = false;
    }

    /// Apply an incremental [`ConversationDelta`] onto the currently held document.
    ///
    /// Applies only when both `stream_epoch` and `base_revision` match the held document.
    /// Stale or duplicate deltas of the SAME epoch are dropped without a reply.
    ///
    /// # Errors
    /// Returns [`ProtocolValidationError`] without modifying or growing held state if the delta
    /// or the resulting document violates any [`DocumentLimits`] bound.
    pub fn apply_delta(&mut self, msg: ConversationDelta) -> Result<DeltaApplyOutcome, ProtocolValidationError> {
        if msg.stream_epoch == 0 {
            self.needs_resync = true;
            return Err(ProtocolValidationError::InvalidPayload(
                "conversation_delta.stream_epoch",
            ));
        }
        if msg.base_revision == 0 || msg.revision == 0 || msg.revision <= msg.base_revision {
            self.needs_resync = true;
            return Err(ProtocolValidationError::InvalidPayload("conversation_delta.revision"));
        }
        let (RemoteConversationStatus::Document(doc), Some(current_epoch)) = (&self.status, self.stream_epoch) else {
            self.needs_resync = true;
            return Ok(DeltaApplyOutcome::NeedsResync {
                stream_epoch: 0,
                last_revision: 0,
            });
        };
        if msg.stream_epoch != current_epoch {
            self.needs_resync = true;
            return Ok(DeltaApplyOutcome::NeedsResync {
                stream_epoch: 0,
                last_revision: 0,
            });
        }
        let current_rev = doc.revision;
        if msg.revision <= current_rev {
            return Ok(DeltaApplyOutcome::Duplicate);
        }
        if msg.base_revision != current_rev {
            self.needs_resync = true;
            return Ok(DeltaApplyOutcome::NeedsResync {
                stream_epoch: current_epoch,
                last_revision: current_rev,
            });
        }

        let msg = sanitize_conversation_delta(msg).inspect_err(|_| {
            self.needs_resync = true;
        })?;
        let run_numbers = pieces::wire_numbers(&msg.upsert_blocks);
        let mut upserts: Vec<Block> = msg
            .upsert_blocks
            .into_iter()
            .map(conversation_block_into_model)
            .collect::<Result<Vec<_>, _>>()
            .inspect_err(|_| {
                self.needs_resync = true;
            })?;
        if !upserts.windows(2).all(|w| w[0].id < w[1].id) {
            upserts.sort_by_key(|b| b.id);
        }
        let status = conversation_status_into_model(msg.status).inspect_err(|_| {
            self.needs_resync = true;
        })?;
        let next_agent_sent_files = msg
            .agent_sent_files
            .map(|sent| sent.files.into_iter().map(AssetRef::new).collect::<Vec<_>>());

        let delta_extent = (msg.has_more_above, msg.unloaded_older_rows, msg.loaded_history_rows);
        let removed: HashSet<BlockId> = msg.removed_block_ids.into_iter().map(BlockId::new).collect();
        let next_revision = msg.revision;

        let RemoteConversationStatus::Document(doc_arc) = &mut self.status else {
            self.needs_resync = true;
            return Ok(DeltaApplyOutcome::NeedsResync {
                stream_epoch: 0,
                last_revision: 0,
            });
        };

        // Pre-check resulting block and embed limits BEFORE mutating or cloning anything.
        let (next_count, next_embeds) =
            check_delta_result_bounds(&doc_arc.blocks, self.total_embeds, &removed, &upserts).inspect_err(|_| {
                self.needs_resync = true;
            })?;

        apply_delta_to_doc(
            doc_arc,
            &removed,
            upserts,
            next_count,
            DeltaTail {
                status,
                next_revision,
                next_agent_sent_files,
                queued_previews: msg.queued_previews,
            },
        );
        self.run_pieces.change(doc_arc, &removed, &run_numbers);

        self.tail_has_more_above = delta_extent.0;
        self.tail_unloaded_older_rows = if delta_extent.0 { delta_extent.1 } else { 0 };
        self.tail_loaded_rows = delta_extent.2;
        self.apply_tail_extent_to_older_pages();

        self.prompt_suggestion = (!msg.prompt_suggestion.is_empty()).then_some(msg.prompt_suggestion);
        self.total_embeds = next_embeds;
        self.clear_partial_full();
        self.needs_resync = false;
        if self.returned {
            // This delta has all that happened while nobody looked, so none of it is live.
            self.start_new_baseline();
        }
        Ok(DeltaApplyOutcome::Applied)
    }

    /// Bring the older pages in step with the tail extent that a full document or a delta of
    /// the same stream epoch just set.
    fn apply_tail_extent_to_older_pages(&mut self) {
        if self.tail_ends_history() {
            self.history_reassembler.clear();
            if !self.release_older_pages() {
                self.has_more_above = false;
                self.unloaded_older_rows = 0;
            }
        } else if self.older_pages.is_empty() {
            self.has_more_above = self.tail_has_more_above;
            self.unloaded_older_rows = self.tail_unloaded_older_rows;
        } else {
            self.rebuild_composed_doc();
        }
    }

    /// Record a fallback state from the home or hub.
    pub fn apply_fallback(&mut self, reason: ConversationFallbackReason) {
        self.clear_partial_full();
        self.stream_epoch = None;
        self.total_embeds = 0;
        self.needs_resync = false;
        self.forget_older_pages();
        self.tail_has_more_above = false;
        self.tail_unloaded_older_rows = 0;
        self.tail_loaded_rows = 0;
        self.has_more_above = false;
        self.unloaded_older_rows = 0;
        self.history_generation = self.history_generation.saturating_add(1);
        self.unobserved_since = None;
        self.returned = false;
        self.approval_open = false;
        self.prompt_suggestion = None;
        self.run_pieces = pieces::RunPieces::default();
        self.status = RemoteConversationStatus::Fallback(reason);
    }

    /// Apply a validated fallback for a subscribed panel.
    pub(in crate::sync) fn apply_wire_fallback(&mut self, msg: &ConversationFallback) {
        let reason = ConversationFallbackReason::try_from(msg.reason).ok();
        self.apply_fallback(reason.unwrap_or(ConversationFallbackReason::Unavailable));
        self.approval_open = msg.approval_open && reason == Some(ConversationFallbackReason::Unavailable);
    }
}

struct DeltaTail {
    status: Option<horizon_conversation::StatusLine>,
    next_revision: u64,
    next_agent_sent_files: Option<Vec<AssetRef>>,
    queued_previews: Vec<String>,
}

fn apply_delta_to_doc(
    doc_arc: &mut Arc<ConversationDocument>,
    removed: &HashSet<BlockId>,
    upserts: Vec<Block>,
    next_count: usize,
    tail: DeltaTail,
) {
    let DeltaTail {
        status,
        next_revision,
        next_agent_sent_files,
        queued_previews,
    } = tail;
    if let Some(doc) = Arc::get_mut(doc_arc) {
        // Exhaustive destructuring: adding a field to `ConversationDocument`
        // breaks compilation here so the wire protocol, delta semantics, and
        // away-side trust boundary are decided explicitly for the new field.
        let ConversationDocument {
            has_conversation_form: _,
            blocks,
            status: doc_status,
            queued_previews: doc_queue,
            revision: doc_revision,
            agent_sent_files: doc_agent_sent_files,
            permission_prompt,
        } = doc;
        // `conversation-v1` does not carry `permission_prompt` on the wire yet
        // (a later protocol addition); the home sends
        // `ConversationFallbackReason::Unavailable` while a prompt is open, so
        // a synchronized document always keeps `permission_prompt = None`.
        debug_assert!(permission_prompt.is_none());
        *permission_prompt = None;
        apply_blocks_in_place(blocks, removed, upserts, next_count);
        *doc_status = status;
        *doc_queue = queued_previews;
        *doc_revision = next_revision;
        if let Some(files) = next_agent_sent_files {
            *doc_agent_sent_files = files;
        }
    } else {
        let merged = merge_blocks_cloned(&doc_arc.blocks, removed, upserts, next_count);
        let agent_sent_files = next_agent_sent_files.unwrap_or_else(|| doc_arc.agent_sent_files.clone());
        *doc_arc = Arc::new(ConversationDocument::from_stream_parts(
            doc_arc.has_conversation_form,
            merged,
            status,
            next_revision,
            agent_sent_files,
            queued_previews,
        ));
    }
}

fn check_delta_result_bounds(
    existing: &[Block],
    existing_embeds: usize,
    removed: &HashSet<BlockId>,
    upserts: &[Block],
) -> Result<(usize, usize), ProtocolValidationError> {
    let mut removed_count = 0usize;
    let mut removed_embeds = 0usize;
    for id in removed {
        if let Ok(idx) = existing.binary_search_by_key(id, |b| b.id) {
            removed_count += 1;
            removed_embeds = removed_embeds.saturating_add(count_block_embeds(&existing[idx]));
        }
    }

    let mut replaced_count = 0usize;
    let mut replaced_embeds = 0usize;
    let mut added_embeds = 0usize;
    for up in upserts {
        added_embeds = added_embeds.saturating_add(count_block_embeds(up));
        if !removed.contains(&up.id)
            && let Ok(idx) = existing.binary_search_by_key(&up.id, |b| b.id)
        {
            replaced_count += 1;
            replaced_embeds = replaced_embeds.saturating_add(count_block_embeds(&existing[idx]));
        }
    }

    let next_count = existing
        .len()
        .saturating_sub(removed_count)
        .saturating_add(upserts.len().saturating_sub(replaced_count));
    if next_count > DocumentLimits::MAX_BLOCKS {
        return Err(ProtocolValidationError::CountExceeded(
            "conversation_delta.blocks",
            next_count,
            DocumentLimits::MAX_BLOCKS,
        ));
    }

    let next_embeds = existing_embeds
        .saturating_sub(removed_embeds)
        .saturating_sub(replaced_embeds)
        .saturating_add(added_embeds);
    if next_embeds > DocumentLimits::MAX_EMBEDS_PER_DOCUMENT {
        return Err(ProtocolValidationError::CountExceeded(
            "conversation.embeds_per_document",
            next_embeds,
            DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
        ));
    }
    Ok((next_count, next_embeds))
}

fn apply_blocks_in_place(
    existing: &mut Vec<Block>,
    removed: &HashSet<BlockId>,
    upserts: Vec<Block>,
    next_count: usize,
) {
    // O(K) fast path for streaming tail updates: no removals and all upserts >= last existing ID.
    if removed.is_empty()
        && existing
            .last()
            .is_none_or(|last| upserts.first().is_none_or(|u| u.id >= last.id))
    {
        for up in upserts {
            if let Some(last) = existing.last_mut()
                && last.id == up.id
            {
                *last = up;
            } else {
                existing.push(up);
            }
        }
        return;
    }

    // General linear O(N + K) two-pointer merge moving existing blocks without cloning.
    let old = std::mem::take(existing);
    let mut merged = Vec::with_capacity(next_count);
    let mut old_iter = old.into_iter().peekable();
    let mut up_iter = upserts.into_iter().peekable();

    while let (Some(o), Some(u)) = (old_iter.peek(), up_iter.peek()) {
        if removed.contains(&o.id) {
            let _ = old_iter.next();
            continue;
        }
        match o.id.cmp(&u.id) {
            std::cmp::Ordering::Less => {
                if let Some(block) = old_iter.next() {
                    merged.push(block);
                }
            }
            std::cmp::Ordering::Equal => {
                let _ = old_iter.next();
                if let Some(block) = up_iter.next() {
                    merged.push(block);
                }
            }
            std::cmp::Ordering::Greater => {
                if let Some(block) = up_iter.next() {
                    merged.push(block);
                }
            }
        }
    }
    for block in old_iter {
        if !removed.contains(&block.id) {
            merged.push(block);
        }
    }
    merged.extend(up_iter);
    *existing = merged;
}

fn merge_blocks_cloned(
    existing: &[Block],
    removed: &HashSet<BlockId>,
    upserts: Vec<Block>,
    next_count: usize,
) -> Vec<Block> {
    let mut merged = Vec::with_capacity(next_count);
    let mut old_iter = existing.iter().peekable();
    let mut up_iter = upserts.into_iter().peekable();

    while let (Some(&o), Some(u)) = (old_iter.peek(), up_iter.peek()) {
        if removed.contains(&o.id) {
            let _ = old_iter.next();
            continue;
        }
        match o.id.cmp(&u.id) {
            std::cmp::Ordering::Less => {
                if let Some(block) = old_iter.next() {
                    merged.push(block.clone());
                }
            }
            std::cmp::Ordering::Equal => {
                let _ = old_iter.next();
                if let Some(block) = up_iter.next() {
                    merged.push(block);
                }
            }
            std::cmp::Ordering::Greater => {
                if let Some(block) = up_iter.next() {
                    merged.push(block);
                }
            }
        }
    }
    for block in old_iter {
        if !removed.contains(&block.id) {
            merged.push(block.clone());
        }
    }
    merged.extend(up_iter);
    merged
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use horizon_conversation::{BlockDelta, Embed, EmbedKind, Inline, InlineStyle, Node, StatusLine};
    use horizon_sync_protocol::{
        ConversationBlock, ConversationBlockKind, ConversationInline, ConversationNode, ConversationNodeKind,
        MAX_CONVERSATION_MESSAGE_BYTES, conversation_delta_from_diff, conversation_full_chunks_from_document,
    };

    fn text_block(id: u64, text: &str) -> Block {
        Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: text.to_owned(),
                style: InlineStyle::NONE,
                link: None,
            }])]),
        }
    }

    fn embed_block(id: u64, count: usize) -> Block {
        Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(
                (0..count)
                    .map(|idx| {
                        Node::Embed(Embed {
                            kind: EmbedKind::Image,
                            asset: horizon_conversation::AssetRef::new(format!("/home/demo/img-{id}-{idx}.png")),
                            width: 0,
                            height: 0,
                            fallback: "img".into(),
                        })
                    })
                    .collect(),
            ),
        }
    }

    #[test]
    fn pending_previews_replace_without_touching_blocks_status_or_open_snapshot() {
        let mut rx = RemoteConversationState::new();
        let original = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![text_block(1, "read the chart")],
            status: Some(StatusLine { text: "Working".into() }),
            revision: 1,
            queued_previews: vec!["same".into(), "same".into()],
            ..ConversationDocument::default()
        };
        let full = conversation_full_chunks_from_document("n1", "p1", 0, 100, &original).expect("valid");
        assert!(rx.apply_full(full[0].clone()).expect("full"));
        let held = rx.document().expect("retain first snapshot");
        let mut current = original.clone();
        for left in [1, 0] {
            let previous = current.clone();
            current.revision += 1;
            current.queued_previews.truncate(left);
            let diff = horizon_conversation::changed_blocks(&previous, &current);
            assert!(diff.upsert.is_empty() && diff.remove.is_empty());
            let delta = conversation_delta_from_diff("n1", "p1", 0, 100, &previous, &current, &diff)
                .expect("delta")
                .expect("fits");
            assert_eq!(delta.queued_previews.len(), left);
            assert_eq!(rx.apply_delta(delta), Ok(DeltaApplyOutcome::Applied));
            assert_eq!(rx.document().as_deref(), Some(&current));
            assert_eq!(*held, original);
        }
    }

    #[test]
    fn receiver_applies_full_deltas_detects_gap_and_handles_fallback() {
        let mut rx = RemoteConversationState::new();
        assert_eq!(rx.last_revision(), 0);
        assert!(rx.document().is_none());

        let doc1 = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![text_block(1, "hello"), text_block(10, "streaming")],
            status: Some(StatusLine { text: "Working".into() }),
            revision: 1,
            agent_sent_files: vec![AssetRef::new("/home/demo/out/chart.png")],
            ..ConversationDocument::default()
        };
        let chunks = conversation_full_chunks_from_document("n1", "p1", 0, 100, &doc1).expect("chunks");
        assert!(rx.apply_full(chunks[0].clone()).expect("apply full"));
        assert_eq!(rx.stream_epoch(), 100);
        assert_eq!(rx.document().as_deref(), Some(&doc1));

        let doc2 = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![text_block(1, "hello"), text_block(10, "done"), text_block(20, "next")],
            revision: 2,
            agent_sent_files: vec![
                AssetRef::new("/home/demo/out/chart.png"),
                AssetRef::new("~/work/out/summary.webp"),
            ],
            ..ConversationDocument::default()
        };
        let diff = horizon_conversation::changed_blocks(&doc1, &doc2);
        let wire_delta = conversation_delta_from_diff("n1", "p1", 0, 100, &doc1, &doc2, &diff)
            .expect("delta valid")
            .expect("delta fits");
        assert_eq!(rx.apply_delta(wire_delta.clone()), Ok(DeltaApplyOutcome::Applied));
        assert_eq!(rx.document().as_deref(), Some(&doc2));

        // Duplicate revision of the same epoch is ignored without reply or needs_resync.
        assert_eq!(rx.apply_delta(wire_delta), Ok(DeltaApplyOutcome::Duplicate));
        assert!(!rx.needs_resync());

        // Delta of a DIFFERENT epoch with matching base_revision is refused with NeedsResync(0, 0).
        let wrong_epoch_delta = conversation_delta_from_diff(
            "n1",
            "p1",
            0,
            200,
            &doc2,
            &ConversationDocument {
                revision: 3,
                ..doc2.clone()
            },
            &BlockDelta::default(),
        )
        .expect("valid")
        .expect("fits");
        assert_eq!(
            rx.apply_delta(wrong_epoch_delta),
            Ok(DeltaApplyOutcome::NeedsResync {
                stream_epoch: 0,
                last_revision: 0
            })
        );
        assert!(rx.needs_resync());

        // Missed base revision in the SAME epoch triggers NeedsResync with (100, 2).
        let gap_base = ConversationDocument {
            revision: 5,
            ..doc2.clone()
        };
        let gap_delta = conversation_delta_from_diff(
            "n1",
            "p1",
            0,
            100,
            &gap_base,
            &ConversationDocument {
                revision: 6,
                ..doc2.clone()
            },
            &BlockDelta::default(),
        )
        .expect("valid")
        .expect("fits");
        assert_eq!(
            rx.apply_delta(gap_delta),
            Ok(DeltaApplyOutcome::NeedsResync {
                stream_epoch: 100,
                last_revision: 2
            })
        );
        assert!(rx.needs_resync());

        // Full of a NEW epoch with LOWER revision (1 < 2) is ALWAYS accepted and replaces state.
        let new_epoch_doc = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![text_block(1, "after restart")],
            revision: 1,
            ..ConversationDocument::default()
        };
        let new_chunks = conversation_full_chunks_from_document("n1", "p1", 0, 200, &new_epoch_doc).expect("chunks");
        assert!(rx.apply_full(new_chunks[0].clone()).expect("new epoch full accepted"));
        assert_eq!(rx.stream_epoch(), 200);
        assert_eq!(rx.document().as_deref(), Some(&new_epoch_doc));
        assert!(!rx.needs_resync());

        // Fallback clears document, epoch, and resync flag.
        rx.apply_fallback(ConversationFallbackReason::AlternateScreen);
        assert_eq!(rx.fallback_reason(), Some(ConversationFallbackReason::AlternateScreen));
        assert!(!rx.needs_resync());
        assert_eq!(rx.stream_epoch(), 0);
        assert_eq!(rx.last_revision(), 0);
    }

    #[test]
    fn receiver_reassembles_multi_chunk_full_and_rejects_out_of_order_chunk() {
        let chunk_text = "k".repeat(120_000);
        let doc = ConversationDocument {
            has_conversation_form: true,
            blocks: (1..=8u64).map(|id| text_block(id, &chunk_text)).collect(),
            status: Some(StatusLine { text: "Ready".into() }),
            revision: 4,
            agent_sent_files: vec![AssetRef::new("/home/demo/out/multi-chunk.png")],
            ..ConversationDocument::default()
        };
        let chunks = conversation_full_chunks_from_document("n1", "p1", 0, 100, &doc).expect("chunks");
        assert!(chunks.len() >= 2);

        let mut rx = RemoteConversationState::new();
        // Out-of-order second chunk before first is refused with zero buffer growth and sets needs_resync.
        assert!(rx.apply_full(chunks[1].clone()).is_err());
        assert!(rx.needs_resync());
        assert_eq!(rx.buffered_chunks(), 0);
        assert_eq!(rx.buffered_bytes(), 0);
        assert_eq!(rx.buffered_blocks(), 0);

        // Retransmitted chunk 0 while expecting chunk 1 restarts assembly cleanly without growth or resync.
        assert!(!rx.apply_full(chunks[0].clone()).expect("chunk 0"));
        let bytes_after_c0 = rx.buffered_bytes();
        let blocks_after_c0 = rx.buffered_blocks();
        assert!(
            !rx.apply_full(chunks[0].clone())
                .expect("retransmitted chunk 0 restarts")
        );
        assert_eq!(rx.buffered_chunks(), 1);
        assert_eq!(rx.buffered_bytes(), bytes_after_c0);
        assert_eq!(rx.buffered_blocks(), blocks_after_c0);

        let last = chunks.len() - 1;
        for (idx, chunk) in chunks.into_iter().enumerate().skip(1) {
            let committed = rx.apply_full(chunk).expect("chunk applies");
            assert_eq!(committed, idx == last);
        }
        assert_eq!(rx.document().as_deref(), Some(&doc));
        assert!(!rx.needs_resync());
        assert_eq!(rx.buffered_chunks(), 0);
        assert_eq!(rx.buffered_bytes(), 0);
    }

    fn multi_chunk_doc(rev: u64, marker: char) -> ConversationDocument {
        let chunk_text = marker.to_string().repeat(120_000);
        ConversationDocument {
            has_conversation_form: true,
            blocks: (1..=10u64).map(|id| text_block(id, &chunk_text)).collect(),
            status: Some(StatusLine {
                text: format!("Rev {rev}"),
            }),
            revision: rev,
            ..ConversationDocument::default()
        }
    }

    #[test]
    fn receiver_restarts_partial_full_on_chunk_zero_for_same_lower_higher_and_new_epoch() {
        let doc4 = multi_chunk_doc(4, 'a');
        let doc5 = multi_chunk_doc(5, 'b');
        let doc6 = multi_chunk_doc(6, 'c');
        let doc8 = multi_chunk_doc(8, 'd');
        let doc_new_epoch = multi_chunk_doc(1, 'e');

        let chunks4 = conversation_full_chunks_from_document("n1", "p1", 0, 100, &doc4).expect("chunks4");
        let chunks5 = conversation_full_chunks_from_document("n1", "p1", 0, 100, &doc5).expect("chunks5");
        let chunks6 = conversation_full_chunks_from_document("n1", "p1", 0, 100, &doc6).expect("chunks6");
        let chunks8 = conversation_full_chunks_from_document("n1", "p1", 0, 100, &doc8).expect("chunks8");
        let chunks_e2 = conversation_full_chunks_from_document("n1", "p1", 0, 200, &doc_new_epoch).expect("chunks_e2");
        assert!(chunks4.len() >= 3);
        assert!(chunks5.len() >= 3);
        assert!(chunks6.len() >= 3);
        assert!(chunks8.len() >= 3);
        assert!(chunks_e2.len() >= 3);

        let mut rx = RemoteConversationState::new();

        // 1. Same (epoch, revision): partial chunk 0 + chunk 1, then chunk 0 again -> completes cleanly.
        assert!(!rx.apply_full(chunks4[0].clone()).expect("4 c0"));
        assert!(!rx.apply_full(chunks4[1].clone()).expect("4 c1"));
        assert_eq!(rx.buffered_chunks(), 2);
        for (i, chunk) in chunks4.iter().cloned().enumerate() {
            let committed = rx.apply_full(chunk).expect("4 restart chunk");
            assert_eq!(committed, i + 1 == chunks4.len());
        }
        assert_eq!(rx.document().as_deref(), Some(&doc4));
        assert!(!rx.needs_resync());
        assert_eq!(rx.buffered_chunks(), 0);

        // 2. Lower revision than partial (5 < 6), newer than committed (4): chunk 0 of rev 5 replaces partial rev 6.
        assert!(!rx.apply_full(chunks6[0].clone()).expect("6 c0"));
        assert_eq!(rx.buffered_chunks(), 1);
        for (i, chunk) in chunks5.iter().cloned().enumerate() {
            let committed = rx.apply_full(chunk).expect("5 chunk");
            assert_eq!(committed, i + 1 == chunks5.len());
        }
        assert_eq!(rx.document().as_deref(), Some(&doc5));
        assert!(!rx.needs_resync());

        // 3. Stale lower revision (4 < committed 5): chunk 0 still replaces partial rev 6, and stale rule applies on completion.
        assert!(!rx.apply_full(chunks6[0].clone()).expect("6 c0"));
        for chunk in chunks4.iter().cloned() {
            let committed = rx.apply_full(chunk).expect("stale 4 chunk");
            assert!(!committed, "stale full must not commit over rev 5");
        }
        assert_eq!(rx.document().as_deref(), Some(&doc5));
        assert!(!rx.needs_resync());
        assert_eq!(rx.buffered_chunks(), 0);
        assert_eq!(rx.buffered_bytes(), 0);

        // 4. Higher revision than partial (8 > 6): chunk 0 of rev 8 replaces partial rev 6.
        assert!(!rx.apply_full(chunks6[0].clone()).expect("6 c0"));
        for (i, chunk) in chunks8.iter().cloned().enumerate() {
            let committed = rx.apply_full(chunk).expect("8 chunk");
            assert_eq!(committed, i + 1 == chunks8.len());
        }
        assert_eq!(rx.document().as_deref(), Some(&doc8));
        assert!(!rx.needs_resync());

        // 5. New epoch with lower revision (ep 200, rev 1 < rev 8): chunk 0 replaces partial and commits.
        assert!(!rx.apply_full(chunks6[0].clone()).expect("6 c0"));
        for (i, chunk) in chunks_e2.iter().cloned().enumerate() {
            let committed = rx.apply_full(chunk).expect("e2 chunk");
            assert_eq!(committed, i + 1 == chunks_e2.len());
        }
        assert_eq!(rx.stream_epoch(), 200);
        assert_eq!(rx.document().as_deref(), Some(&doc_new_epoch));
        assert!(!rx.needs_resync());
    }

    #[test]
    fn receiver_error_and_fallback_clear_partial_full_before_resync() {
        let doc4 = multi_chunk_doc(4, 'f');
        let doc5 = multi_chunk_doc(5, 'g');
        let chunks4 = conversation_full_chunks_from_document("n1", "p1", 0, 100, &doc4).expect("chunks4");
        let chunks5 = conversation_full_chunks_from_document("n1", "p1", 0, 100, &doc5).expect("chunks5");
        assert!(chunks4.len() >= 3);

        let mut rx = RemoteConversationState::new();

        // Out-of-order chunk 2 after chunk 0 fails AND clears partial state.
        assert!(!rx.apply_full(chunks4[0].clone()).expect("c0"));
        assert_eq!(rx.buffered_chunks(), 1);
        assert!(rx.buffered_bytes() > 0);
        assert!(rx.apply_full(chunks4[2].clone()).is_err());
        assert!(rx.needs_resync());
        assert_eq!(rx.buffered_chunks(), 0);
        assert_eq!(rx.buffered_bytes(), 0);
        assert_eq!(rx.buffered_blocks(), 0);

        // Mismatched-revision chunk 1 after chunk 0 also fails AND clears partial state.
        assert!(!rx.apply_full(chunks4[0].clone()).expect("c0"));
        assert!(rx.apply_full(chunks5[1].clone()).is_err());
        assert!(rx.needs_resync());
        assert_eq!(rx.buffered_chunks(), 0);
        assert_eq!(rx.buffered_bytes(), 0);
        assert_eq!(rx.buffered_blocks(), 0);

        // Subsequent complete resend succeeds and clears needs_resync.
        for chunk in chunks4.iter().cloned() {
            let _ = rx.apply_full(chunk).expect("resend");
        }
        assert_eq!(rx.document().as_deref(), Some(&doc4));
        assert!(!rx.needs_resync());

        // Fallback clears any partial state.
        assert!(!rx.apply_full(chunks5[0].clone()).expect("5 c0"));
        assert_eq!(rx.buffered_chunks(), 1);
        rx.apply_fallback(ConversationFallbackReason::AlternateScreen);
        assert_eq!(rx.buffered_chunks(), 0);
        assert_eq!(rx.buffered_bytes(), 0);
        assert_eq!(rx.buffered_blocks(), 0);
    }

    #[test]
    fn receiver_refuses_oversized_and_stale_inputs_without_growth_and_requests_resync() {
        let mut rx = RemoteConversationState::new();
        let doc = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![text_block(1, "base")],
            revision: 5,
            ..ConversationDocument::default()
        };
        let chunks = conversation_full_chunks_from_document("n1", "p1", 0, 100, &doc).expect("chunks");
        assert!(rx.apply_full(chunks[0].clone()).expect("commit rev 5"));

        // Stale full of the SAME epoch (revision < current) is dropped without a reply (needs_resync stays false).
        let mut stale_full = chunks[0].clone();
        stale_full.revision = 4;
        assert_eq!(rx.apply_full(stale_full), Ok(false));
        assert!(!rx.needs_resync());
        assert_eq!(rx.last_revision(), 5);

        // Oversized chunk (> MAX_CONVERSATION_MESSAGE_BYTES) is refused without growth.
        let mut huge_full = chunks[0].clone();
        huge_full.revision = 6;
        huge_full.blocks = vec![ConversationBlock {
            id: 2,
            kind: ConversationBlockKind::Agent as i32,
            nodes: vec![ConversationNode {
                kind: ConversationNodeKind::Paragraph as i32,
                inlines: vec![ConversationInline {
                    text: "x".repeat(MAX_CONVERSATION_MESSAGE_BYTES + 128),
                    style_bits: 0,
                    link: None,
                }],
                ..Default::default()
            }],
            ..Default::default()
        }];
        assert!(rx.apply_full(huge_full).is_err());
        assert!(rx.needs_resync());
        assert_eq!(rx.buffered_bytes(), 0);
        assert_eq!(rx.last_revision(), 5);

        // Delta that would push total embeds over MAX_EMBEDS_PER_DOCUMENT is refused without mutating doc.
        let mut embed_blocks = Vec::new();
        let per_block = DocumentLimits::MAX_EMBEDS_PER_BLOCK;
        let full_blocks = DocumentLimits::MAX_EMBEDS_PER_DOCUMENT / per_block;
        for i in 0..full_blocks {
            embed_blocks.push(embed_block(i as u64 + 1, per_block));
        }
        let doc_at_limit = ConversationDocument {
            has_conversation_form: true,
            blocks: embed_blocks,
            revision: 10,
            ..ConversationDocument::default()
        };
        let limit_chunks = conversation_full_chunks_from_document("n1", "p1", 0, 100, &doc_at_limit).expect("chunks");
        for chunk in limit_chunks {
            let _ = rx.apply_full(chunk).expect("commit limit doc");
        }
        assert_eq!(rx.last_revision(), 10);

        let extra_embed_delta = conversation_delta_from_diff(
            "n1",
            "p1",
            0,
            100,
            &doc_at_limit,
            &ConversationDocument {
                has_conversation_form: true,
                blocks: vec![],
                revision: 11,
                ..ConversationDocument::default()
            },
            &BlockDelta {
                upsert: vec![embed_block(999, 1)],
                remove: vec![],
            },
        )
        .expect("valid wire delta")
        .expect("fits");
        assert!(rx.apply_delta(extra_embed_delta).is_err());
        assert!(rx.needs_resync());
        assert_eq!(rx.last_revision(), 10);
        assert_eq!(rx.document().expect("doc").blocks.len(), full_blocks);
    }

    #[test]
    fn receiver_applies_delta_in_place_without_cloning_whole_document_at_max_blocks() {
        let mut rx = RemoteConversationState::new();
        let blocks: Vec<Block> = (1..=DocumentLimits::MAX_BLOCKS as u64)
            .map(|id| text_block(id, "steady block"))
            .collect();
        let doc1 = ConversationDocument {
            has_conversation_form: true,
            blocks,
            revision: 1,
            ..ConversationDocument::default()
        };
        let chunks = conversation_full_chunks_from_document("n1", "p1", 0, 100, &doc1).expect("chunks");
        for chunk in chunks {
            let _ = rx.apply_full(chunk).expect("apply full");
        }

        // Capture raw Arc pointer while keeping strong_count == 1 (no extra clone retained).
        let ptr_before = match &rx.status {
            RemoteConversationStatus::Document(arc) => Arc::as_ptr(arc),
            _ => panic!("expected document"),
        };

        // Best of 5 samples applying a 1-block tail update to a MAX_BLOCKS document.
        let mut best = Duration::MAX;
        for rev in 2..=6u64 {
            let updated_tail = text_block(DocumentLimits::MAX_BLOCKS as u64, &format!("stream rev {rev}"));
            let base = ConversationDocument {
                has_conversation_form: true,
                blocks: vec![],
                revision: rev - 1,
                ..ConversationDocument::default()
            };
            let delta = conversation_delta_from_diff(
                "n1",
                "p1",
                0,
                100,
                &base,
                &ConversationDocument {
                    has_conversation_form: true,
                    blocks: vec![],
                    revision: rev,
                    ..ConversationDocument::default()
                },
                &BlockDelta {
                    upsert: vec![updated_tail],
                    remove: vec![],
                },
            )
            .expect("valid")
            .expect("fits");

            let t0 = Instant::now();
            assert_eq!(rx.apply_delta(delta), Ok(DeltaApplyOutcome::Applied));
            best = best.min(t0.elapsed());
        }

        let ptr_after = match &rx.status {
            RemoteConversationStatus::Document(arc) => Arc::as_ptr(arc),
            _ => panic!("expected document"),
        };
        assert_eq!(
            ptr_before, ptr_after,
            "uniquely owned Arc<ConversationDocument> must update in place without cloning the document"
        );
        assert!(
            best < Duration::from_millis(50),
            "in-place tail delta on MAX_BLOCKS took {best:?}"
        );
    }

    #[test]
    fn receiver_updates_and_clears_agent_sent_files_both_in_place_and_when_shared() {
        let mut rx = RemoteConversationState::new();
        let doc1 = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![text_block(1, "intro")],
            revision: 1,
            agent_sent_files: vec![AssetRef::new("/home/demo/out/a.png")],
            ..ConversationDocument::default()
        };
        let chunks = conversation_full_chunks_from_document("n1", "p1", 0, 55, &doc1).expect("chunks");
        assert!(rx.apply_full(chunks[0].clone()).expect("full"));
        assert_eq!(rx.document().as_deref(), Some(&doc1));

        // Delta with unchanged agent_sent_files omits field on wire and preserves existing list.
        let doc2 = ConversationDocument {
            blocks: vec![text_block(1, "intro"), text_block(2, "streaming")],
            revision: 2,
            ..doc1.clone()
        };
        let diff12 = horizon_conversation::changed_blocks(&doc1, &doc2);
        let d12 = conversation_delta_from_diff("n1", "p1", 0, 55, &doc1, &doc2, &diff12)
            .expect("valid")
            .expect("fits");
        assert!(d12.agent_sent_files.is_none());
        assert_eq!(rx.apply_delta(d12), Ok(DeltaApplyOutcome::Applied));
        assert_eq!(rx.document().as_deref(), Some(&doc2));

        // Delta updating agent_sent_files while Arc is shared (cloned path).
        let held_snapshot = rx.document().expect("held snapshot");
        let doc3 = ConversationDocument {
            revision: 3,
            agent_sent_files: vec![
                AssetRef::new("/home/demo/out/a.png"),
                AssetRef::new("~/work/out/b.webp"),
            ],
            ..doc2.clone()
        };
        let d23 = conversation_delta_from_diff("n1", "p1", 0, 55, &doc2, &doc3, &BlockDelta::default())
            .expect("valid")
            .expect("fits");
        assert!(d23.agent_sent_files.is_some());
        assert_eq!(rx.apply_delta(d23), Ok(DeltaApplyOutcome::Applied));
        assert_eq!(rx.document().as_deref(), Some(&doc3));
        assert_eq!(held_snapshot.as_ref(), &doc2);
        drop(held_snapshot);

        // Delta clearing agent_sent_files to empty while Arc is uniquely owned (in-place path).
        let doc4 = ConversationDocument {
            revision: 4,
            agent_sent_files: Vec::new(),
            ..doc3.clone()
        };
        let d34 = conversation_delta_from_diff("n1", "p1", 0, 55, &doc3, &doc4, &BlockDelta::default())
            .expect("valid")
            .expect("fits");
        assert!(d34.agent_sent_files.as_ref().is_some_and(|s| s.files.is_empty()));
        assert_eq!(rx.apply_delta(d34), Ok(DeltaApplyOutcome::Applied));
        assert_eq!(rx.document().as_deref(), Some(&doc4));

        // Invalid agent_sent_files (bidi override) in delta is refused without mutating state.
        let mut bad_delta = ConversationDelta {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            base_revision: 4,
            revision: 5,
            removed_block_ids: Vec::new(),
            upsert_blocks: Vec::new(),
            status: None,
            stream_epoch: 55,
            agent_sent_files: Some(horizon_sync_protocol::ConversationAgentSentFiles {
                files: vec!["/home/demo/\u{202E}gnp.exe".into()],
            }),
            ..Default::default()
        };
        assert!(rx.apply_delta(bad_delta.clone()).is_err());
        assert!(rx.needs_resync());
        assert_eq!(rx.document().as_deref(), Some(&doc4));

        // Control character is also refused.
        bad_delta.agent_sent_files = Some(horizon_sync_protocol::ConversationAgentSentFiles {
            files: vec!["/home/demo/bad\n.png".into()],
        });
        assert!(rx.apply_delta(bad_delta).is_err());
        assert_eq!(rx.document().as_deref(), Some(&doc4));
    }

    #[test]
    fn receiver_treats_agent_sent_files_as_untrusted_display_data_with_no_local_file_resolution() {
        use crate::conversation_assets::{AssetResolveError, panel_conversation_asset_roots, resolve_asset};
        use crate::{Panel, PanelContent, PanelId, PanelKind, Terminal, WorkspaceId};

        let dir = tempfile::tempdir().expect("tempdir");
        let local_file = dir.path().join("secret-on-away.png");
        std::fs::write(&local_file, b"\x89PNG\r\n\x1a\n").expect("write local file");
        let local_path_str = local_file.to_string_lossy().into_owned();

        let home_doc = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![Block {
                id: BlockId::new(1),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new(local_path_str.clone()),
                    width: 0,
                    height: 0,
                    fallback: "secret-on-away.png".into(),
                })]),
            }],
            revision: 1,
            agent_sent_files: vec![AssetRef::new(local_path_str.clone())],
            ..ConversationDocument::default()
        };

        let mut rx = RemoteConversationState::new();
        let chunks = conversation_full_chunks_from_document("n1", "p1", 0, 77, &home_doc).expect("chunks");
        assert!(rx.apply_full(chunks[0].clone()).expect("apply full"));

        // Receiver keeps the home path string verbatim as display data / opaque identifier only.
        let away_doc = rx.document().expect("away document");
        assert_eq!(away_doc.as_ref(), &home_doc);

        // Even if a synced mirror panel on the away device is passed to `panel_conversation_asset_roots`,
        // it must return empty roots so `resolve_asset` never opens any path on the away filesystem.
        let (mirror, _mirror_handle) = Terminal::spawn_synced_mirror(24, 80, 1_000);
        let mut mirror_panel = Panel::from_content(
            PanelId(1),
            WorkspaceId(1),
            PanelKind::Claude,
            PanelContent::Terminal(mirror),
        );
        mirror_panel.transient = true;
        mirror_panel.launch_cwd = Some(dir.path().to_path_buf());

        let roots = panel_conversation_asset_roots(&mirror_panel, &away_doc);
        assert!(roots.panel_cwd.is_none());
        assert!(roots.attached_files.is_empty());
        assert!(roots.agent_output_dirs.is_empty());
        assert!(roots.agent_sent_files.is_empty());
        assert_eq!(
            resolve_asset(&away_doc.agent_sent_files[0], &roots),
            Err(AssetResolveError::OutsideAllowedRoots)
        );
    }

    fn history_tail(revision: u64, lines: &[u64]) -> ConversationDocument {
        ConversationDocument {
            has_conversation_form: true,
            blocks: lines.iter().map(|line| text_block(*line, "tail")).collect(),
            revision,
            ..ConversationDocument::default()
        }
    }

    fn apply_history_full(rx: &mut RemoteConversationState, doc: &ConversationDocument) {
        let mut full = conversation_full_chunks_from_document("n1", "p1", 0, 10, doc)
            .expect("full")
            .pop()
            .expect("one chunk");
        full.has_more_above = true;
        full.unloaded_older_rows = 40_000;
        full.loaded_history_rows = 300;
        assert!(rx.apply_full(full).expect("apply full"));
    }

    fn apply_older_page(rx: &mut RemoteConversationState, request_id: u64, before_line: u64, lines: &[u64]) {
        let blocks: Vec<Block> = lines.iter().map(|line| text_block(*line, "older")).collect();
        let page = horizon_sync_protocol::conversation_history_page_chunks_from_blocks(
            "n1",
            "p1",
            0,
            request_id,
            10,
            before_line,
            &blocks,
            true,
            500,
            100,
        )
        .expect("page")
        .pop()
        .expect("one chunk");
        assert_eq!(
            rx.apply_history_page(page).expect("apply page"),
            Some(ConversationHistoryOutcome::Ok)
        );
    }

    /// `(line, is_divider)` of each block of the composed document.
    fn composed_shape(rx: &RemoteConversationState) -> Vec<(u64, bool)> {
        rx.snapshot()
            .history_document
            .expect("composed document")
            .blocks
            .iter()
            .map(|block| (block.id.line(), matches!(block.body, BlockBody::Divider(_))))
            .collect()
    }

    #[test]
    fn sync_history_end_for_an_earlier_tail_does_not_hide_newly_available_lines() {
        let mut rx = RemoteConversationState::new();
        let end = |request_id, before_line| {
            horizon_sync_protocol::conversation_history_error_page(
                "n1",
                "p1",
                0,
                request_id,
                10,
                before_line,
                ConversationHistoryOutcome::NoMoreHistory,
            )
        };
        apply_history_full(&mut rx, &history_tail(1, &[0, 100]));
        let first = rx.oldest_loaded_line().expect("first tail");
        apply_history_full(&mut rx, &history_tail(2, &[2_200, 4_195]));
        let moved = rx.snapshot();
        assert_eq!(
            rx.apply_history_page(end(1, first)),
            Ok(Some(ConversationHistoryOutcome::NoMoreHistory))
        );
        let current = rx.snapshot();
        assert!(
            current.has_more_above,
            "the answer only covered lines before the old tail"
        );
        assert_eq!(current.unloaded_older_rows, moved.unloaded_older_rows);
        assert!(current.history_document.is_none());
        assert!(current.history_generation > moved.history_generation);

        let next = rx.oldest_loaded_line().expect("current tail");
        assert_eq!(next, 2_200);
        apply_older_page(&mut rx, 2, next, &[2_170, 2_172]);
        assert_eq!(rx.oldest_loaded_line(), Some(2_170));
        assert_eq!(
            rx.apply_history_page(end(3, 2_170)),
            Ok(Some(ConversationHistoryOutcome::NoMoreHistory))
        );
        assert!(!rx.has_more_above());
        assert_eq!(rx.snapshot().unloaded_older_rows, 0);
    }

    #[test]
    fn sync_history_divider_from_home_with_the_gap_label_is_not_a_gap() {
        let mut rx = RemoteConversationState::new();
        apply_history_full(&mut rx, &history_tail(1, &[100, 110]));
        let divider = Block {
            id: BlockId::new(99),
            body: BlockBody::Divider(CONVERSATION_HISTORY_HOLE_LABEL.to_owned()),
        };
        let page = horizon_sync_protocol::conversation_history_page_chunks_from_blocks(
            "n1",
            "p1",
            0,
            1,
            10,
            100,
            &[divider],
            false,
            0,
            1,
        )
        .expect("divider page")
        .pop()
        .expect("single chunk");
        assert_eq!(
            rx.apply_history_page(page).expect("apply page"),
            Some(ConversationHistoryOutcome::Ok)
        );
        assert_eq!(composed_shape(&rx), [(99, true), (100, false), (110, false)]);
        let snapshot = rx.snapshot();
        assert!(!snapshot.has_more_above);
        assert_eq!(snapshot.history_hole_line(), None);
    }

    #[test]
    fn composed_document_marks_the_hole_when_the_tail_slides_past_the_older_pages() {
        let mut rx = RemoteConversationState::new();
        let doc1 = history_tail(1, &[50_000, 50_100, 50_200]);
        apply_history_full(&mut rx, &doc1);
        apply_older_page(&mut rx, 1, 50_000, &[49_800, 49_900]);
        assert_eq!(rx.snapshot().history_hole_line(), None);
        assert_eq!(
            composed_shape(&rx),
            [
                (49_800, false),
                (49_900, false),
                (50_000, false),
                (50_100, false),
                (50_200, false)
            ],
            "a tail that starts where the older pages end has no hole"
        );

        // The home moved its tail window: the delta removes the two oldest tail blocks.
        let doc2 = history_tail(2, &[50_200, 50_300]);
        let diff = horizon_conversation::changed_blocks(&doc1, &doc2);
        let mut delta = conversation_delta_from_diff("n1", "p1", 0, 10, &doc1, &doc2, &diff)
            .expect("delta valid")
            .expect("delta fits");
        delta.has_more_above = true;
        delta.unloaded_older_rows = 40_200;
        delta.loaded_history_rows = 200;
        assert_eq!(rx.apply_delta(delta), Ok(DeltaApplyOutcome::Applied));
        assert_eq!(rx.snapshot().history_hole_line(), Some(50_000));
        assert_eq!(
            composed_shape(&rx),
            [
                (49_800, false),
                (49_900, false),
                (50_000, true),
                (50_200, false),
                (50_300, false)
            ],
            "lines 50000 to 50199 are in no loaded part, so a divider must mark the hole"
        );

        // A full document of the same epoch with a later first line keeps the mark.
        let doc3 = history_tail(3, &[50_300, 50_400]);
        apply_history_full(&mut rx, &doc3);
        assert_eq!(rx.snapshot().history_hole_line(), Some(50_000));
        assert_eq!(
            composed_shape(&rx),
            [
                (49_800, false),
                (49_900, false),
                (50_000, true),
                (50_300, false),
                (50_400, false)
            ]
        );

        // The release of the older pages removes the mark with them.
        assert!(rx.release_older_pages());
        assert!(rx.snapshot().history_document.is_none());
        assert_eq!(rx.snapshot().history_hole_line(), None);
    }

    #[test]
    fn composed_document_marks_the_hole_when_the_page_limit_drops_the_page_next_to_the_tail() {
        let mut rx = RemoteConversationState::new();
        apply_history_full(&mut rx, &history_tail(1, &[50_000]));
        let mut before_line = 50_000u64;
        for request_id in 1..=MAX_LOADED_HISTORY_PAGES as u64 {
            apply_older_page(&mut rx, request_id, before_line, &[before_line - 100]);
            before_line -= 100;
        }
        assert!(composed_shape(&rx).iter().all(|(_, divider)| !divider));
        assert_eq!(composed_shape(&rx).len(), MAX_LOADED_HISTORY_PAGES + 1);

        // One page above the limit: the page next to the tail (line 49900) is dropped.
        apply_older_page(&mut rx, 99, before_line, &[before_line - 100]);
        assert_eq!(rx.snapshot().history_hole_line(), Some(49_900));
        let shape = composed_shape(&rx);
        assert_eq!(shape.len(), MAX_LOADED_HISTORY_PAGES + 2);
        assert_eq!(shape.first(), Some(&(before_line - 100, false)));
        assert_eq!(
            &shape[shape.len() - 3..],
            [(49_800, false), (49_900, true), (50_000, false)],
            "the dropped page leaves a hole from line 49900, so a divider must mark it"
        );
    }

    #[test]
    fn receiver_tracks_full_generation_and_observation_timestamps() {
        use std::time::Duration;

        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(1);
        let t2 = t0 + Duration::from_secs(2);

        let mut rx = RemoteConversationState::new();
        let initial = rx.snapshot();
        assert_eq!(initial.full_generation, 0);
        assert_eq!(initial.unobserved_since, None);

        let doc_r2 = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![],
            revision: 2,
            ..ConversationDocument::default()
        };
        let chunks_r2 = conversation_full_chunks_from_document("n1", "p1", 0, 10, &doc_r2).expect("chunks r2");
        assert!(rx.apply_full(chunks_r2[0].clone()).expect("apply full r2"));
        rx.note_applied(t0);
        let snap = rx.snapshot();
        let first_generation = snap.full_generation;
        assert_ne!(first_generation, 0);
        assert_eq!(snap.unobserved_since, Some(t0));

        // Duplicate / stale full of the same epoch is dropped and does not change full_generation.
        let doc_r1 = ConversationDocument {
            revision: 1,
            ..doc_r2.clone()
        };
        let chunks_r1 = conversation_full_chunks_from_document("n1", "p1", 0, 10, &doc_r1).expect("chunks r1");
        assert!(!rx.apply_full(chunks_r1[0].clone()).expect("stale full"));
        assert!(!rx.apply_full(chunks_r2[0].clone()).expect("dup full"));
        assert_eq!(rx.snapshot().full_generation, first_generation);

        // note_applied keeps the oldest unobserved timestamp until observed.
        let delta_r3 = ConversationDelta {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            base_revision: 2,
            revision: 3,
            removed_block_ids: Vec::new(),
            upsert_blocks: Vec::new(),
            status: None,
            stream_epoch: 10,
            agent_sent_files: None,
            ..Default::default()
        };
        assert_eq!(rx.apply_delta(delta_r3).expect("delta r3"), DeltaApplyOutcome::Applied);
        rx.note_applied(t1);
        let snap = rx.snapshot();
        assert_eq!(snap.full_generation, first_generation);
        assert_eq!(snap.unobserved_since, Some(t0));

        // mark_observed ignores mismatched epoch or revision and clears only on exact match.
        rx.mark_observed(9, 3);
        assert_eq!(rx.snapshot().unobserved_since, Some(t0));
        rx.mark_observed(10, 2);
        assert_eq!(rx.snapshot().unobserved_since, Some(t0));
        rx.mark_observed(10, 3);
        assert_eq!(rx.snapshot().unobserved_since, None);

        // Next accepted full (new epoch or higher revision) gets a new full_generation and a fresh timestamp.
        let chunks_ep11 = conversation_full_chunks_from_document("n1", "p1", 0, 11, &doc_r1).expect("chunks ep11");
        assert!(rx.apply_full(chunks_ep11[0].clone()).expect("apply full ep11"));
        rx.note_applied(t2);
        let snap = rx.snapshot();
        assert!(snap.full_generation > first_generation);
        assert_eq!(snap.unobserved_since, Some(t2));
    }

    #[test]
    fn full_generation_does_not_repeat_across_receiver_states() {
        let doc = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![],
            revision: 2,
            ..ConversationDocument::default()
        };
        let chunks = conversation_full_chunks_from_document("n1", "p1", 0, 10, &doc).expect("chunks");

        let mut first = RemoteConversationState::new();
        assert!(first.apply_full(chunks[0].clone()).expect("first full"));
        let first_generation = first.snapshot().full_generation;

        // A new state of the same panel gets the same epoch and revision from the home.
        let mut second = RemoteConversationState::new();
        assert_eq!(second.snapshot().full_generation, 0);
        assert!(second.apply_full(chunks[0].clone()).expect("second full"));
        let second_generation = second.snapshot().full_generation;

        assert_ne!(second_generation, 0);
        assert_ne!(second_generation, first_generation);
    }

    fn prompt_suggestion_delta(
        base: &ConversationDocument,
        next_rev: u64,
        suggestion: Option<&str>,
    ) -> (ConversationDocument, ConversationDelta) {
        let next = ConversationDocument {
            revision: next_rev,
            ..base.clone()
        };
        let delta = horizon_sync_protocol::conversation_delta_with_prompt_suggestion(
            "n1",
            "p1",
            0,
            10,
            base,
            &next,
            &horizon_conversation::BlockDelta::default(),
            &horizon_sync_protocol::ConversationRunNumbers::new(),
            suggestion,
        )
        .expect("valid")
        .expect("fits");
        (next, delta)
    }

    #[test]
    fn receiver_prompt_suggestion_full_delta_clear_fallback_and_absent_field() {
        use horizon_sync_protocol::conversation_full_chunks_with_prompt_suggestion;

        let mut rx = RemoteConversationState::new();
        assert_eq!(rx.snapshot().prompt_suggestion, None);

        // 1. Multi-chunk full carries prompt_suggestion on final chunk only.
        let chunk_text = "x".repeat(120_000);
        let doc_r1 = ConversationDocument {
            has_conversation_form: true,
            blocks: (1..=6u64)
                .map(|id| Block {
                    id: BlockId::new(id),
                    body: BlockBody::Agent(vec![Node::Paragraph(vec![horizon_conversation::Inline {
                        text: chunk_text.clone(),
                        style: horizon_conversation::InlineStyle::NONE,
                        link: None,
                    }])]),
                })
                .collect(),
            revision: 2,
            ..ConversationDocument::default()
        };
        let chunks = conversation_full_chunks_with_prompt_suggestion(
            "n1",
            "p1",
            0,
            10,
            &doc_r1,
            &horizon_sync_protocol::ConversationRunNumbers::new(),
            Some("Check the afternoon tide log"),
        )
        .expect("chunks");
        assert!(chunks.len() >= 2);
        for (idx, chunk) in chunks.into_iter().enumerate() {
            let applied = rx.apply_full(chunk).expect("apply chunk");
            if idx == 0 {
                assert!(!applied);
                assert_eq!(rx.snapshot().prompt_suggestion, None);
            } else if applied {
                assert_eq!(
                    rx.snapshot().prompt_suggestion.as_deref(),
                    Some("Check the afternoon tide log")
                );
            }
        }

        // 2. Stale full of the same epoch does not overwrite prompt_suggestion.
        let stale_doc = ConversationDocument {
            revision: 1,
            ..doc_r1.clone()
        };
        let stale_chunks = conversation_full_chunks_from_document("n1", "p1", 0, 10, &stale_doc).expect("stale");
        assert!(!rx.apply_full(stale_chunks[0].clone()).expect("drop stale"));
        assert_eq!(
            rx.snapshot().prompt_suggestion.as_deref(),
            Some("Check the afternoon tide log")
        );

        // 3. Delta replaces prompt_suggestion even with zero block changes.
        let (doc_r2, delta_replace) = prompt_suggestion_delta(&doc_r1, 3, Some("Inspect the north pier"));
        assert_eq!(
            rx.apply_delta(delta_replace).expect("replace"),
            DeltaApplyOutcome::Applied
        );
        assert_eq!(
            rx.snapshot().prompt_suggestion.as_deref(),
            Some("Inspect the north pier")
        );

        // 4. Invalid delta with deceptive chars is rejected without mutating prompt_suggestion.
        let bad_delta = ConversationDelta {
            node_id: "n1".into(),
            panel_id: "p1".into(),
            subscriber_id: 0,
            base_revision: 3,
            revision: 4,
            stream_epoch: 10,
            prompt_suggestion: "bad\u{202e}spoof".into(),
            ..Default::default()
        };
        assert!(rx.apply_delta(bad_delta).is_err());
        assert!(rx.needs_resync());
        assert_eq!(
            rx.snapshot().prompt_suggestion.as_deref(),
            Some("Inspect the north pier")
        );

        // 5. Delta with empty prompt_suggestion clears it; set again, then fallback clears it.
        let (doc_r3, delta_clear) = prompt_suggestion_delta(&doc_r2, 4, None);
        assert_eq!(rx.apply_delta(delta_clear).expect("clear"), DeltaApplyOutcome::Applied);
        assert_eq!(rx.snapshot().prompt_suggestion, None);

        let (_, delta_set) = prompt_suggestion_delta(&doc_r3, 5, Some("Review harbour notes"));
        assert_eq!(rx.apply_delta(delta_set).expect("set"), DeltaApplyOutcome::Applied);
        assert_eq!(rx.snapshot().prompt_suggestion.as_deref(), Some("Review harbour notes"));

        rx.apply_fallback(ConversationFallbackReason::AlternateScreen);
        assert_eq!(rx.snapshot().prompt_suggestion, None);

        // 6. Older home omitting prompt_suggestion decodes to None.
        let older_chunks = conversation_full_chunks_from_document("n1", "p1", 0, 11, &doc_r1).expect("older");
        for chunk in older_chunks {
            let _ = rx.apply_full(chunk).expect("older full");
        }
        assert_eq!(rx.snapshot().prompt_suggestion, None);
    }
}
