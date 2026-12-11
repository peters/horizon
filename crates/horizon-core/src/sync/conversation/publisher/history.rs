//! Worker-backed older conversation history serving for `ConversationPublisher`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use horizon_conversation::{
    AgentKind, BlockBody, CONVERSATION_HISTORY_PAGE_LINES, ConversationDocument, changed_blocks,
};
use horizon_sync_protocol::{
    CONVERSATION_HISTORY_MAX_ROWS, ConversationDelta, ConversationFull, ConversationHistoryOutcome,
    ConversationHistoryRequest, EnvelopePayload, conversation_delta_from_diff, conversation_full_chunks_from_document,
    conversation_history_error_page, conversation_history_page_chunks_from_blocks,
};

use super::{ConversationPublisher, PanelConversationState};
use crate::panel::conversation::{
    ConversationSource, ConversationWorker, GridSnapshot, PageRequestStatus, RepaintHook,
};
use crate::panel::{PanelId, PanelKind};
use crate::terminal::SyncTerminalHandle;

/// Live-tail physical row extent carried on `ConversationFull` and `ConversationDelta`.
///
/// Reflects only the live tail (`current()`), never any locally loaded older pages,
/// preserving live-tail isolation (`CONV-63` I4).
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

    #[must_use]
    pub(super) fn effective_for_doc(self, doc: &ConversationDocument) -> Self {
        if !self.has_more_above
            || doc
                .blocks
                .iter()
                .any(|b| matches!(&b.body, BlockBody::Divider(label) if label == "Conversation cleared"))
        {
            return Self {
                has_more_above: false,
                unloaded_older_rows: 0,
                loaded_history_rows: self.loaded_history_rows,
            };
        }
        self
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

/// Per-panel lazy older-history paging state owned by [`super::PanelConversationState`].
#[derive(Default)]
pub(super) struct PanelHistoryState {
    source: Option<ConversationSource>,
    pending: HashMap<u64, PendingHistoryRequest>,
}

impl PanelHistoryState {
    pub(super) fn clear(&mut self) {
        self.source = None;
        self.pending.clear();
    }

    pub(super) fn remove_subscriber(&mut self, subscriber_id: u64) {
        self.pending.remove(&subscriber_id);
        if self.pending.is_empty() {
            self.source = None;
        }
    }

    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn enqueue_request(
        &mut self,
        req: &ConversationHistoryRequest,
        expected_epoch: u64,
    ) -> Option<EnvelopePayload> {
        if req.stream_epoch != expected_epoch {
            return Some(EnvelopePayload::ConversationHistoryPage(
                conversation_history_error_page(
                    &req.node_id,
                    &req.panel_id,
                    req.subscriber_id,
                    req.request_id,
                    req.stream_epoch,
                    req.before_line,
                    ConversationHistoryOutcome::StaleEpoch,
                ),
            ));
        }
        self.pending.insert(
            req.subscriber_id,
            PendingHistoryRequest {
                subscriber_id: req.subscriber_id,
                request_id: req.request_id,
                stream_epoch: req.stream_epoch,
                before_line: req.before_line,
            },
        );
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn step(
        &mut self,
        node_id: &str,
        panel_id: &str,
        worker_id: PanelId,
        agent_kind: AgentKind,
        stream_epoch: u64,
        term: &SyncTerminalHandle,
        worker: &ConversationWorker,
        wake: &RepaintHook,
        now: Instant,
        data_out: &mut Vec<EnvelopePayload>,
        next_wake: &mut Option<Instant>,
    ) {
        if self.pending.is_empty() {
            return;
        }
        let history_worker_id = PanelId(worker_id.0 ^ (1u64 << 63));
        let panel_kind = match agent_kind {
            AgentKind::Claude => PanelKind::Claude,
            AgentKind::Codex => PanelKind::Codex,
            AgentKind::Agy => PanelKind::Agy,
            AgentKind::OpenCode => PanelKind::OpenCode,
            AgentKind::KiloCode => PanelKind::KiloCode,
            AgentKind::Grok => PanelKind::Grok,
            AgentKind::Pi => PanelKind::Pi,
        };
        let source = self.source.get_or_insert_with(|| {
            let mut src = ConversationSource::new(history_worker_id, panel_kind);
            src.set_repaint_hook(Some(Arc::clone(wake)));
            src
        });
        source.update_from_sync_handle(term, worker, now);
        if let Some(delay) = source.next_rebuild_delay(now) {
            let due = now + delay;
            *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
        }
        if source.current().is_none() || source.is_awaiting_post_reset_tail() {
            return;
        }

        let mut completed_subscribers = Vec::new();
        let mut needs_older_page = false;

        for (&sub_id, &req) in &self.pending {
            if req.stream_epoch != stream_epoch {
                data_out.push(EnvelopePayload::ConversationHistoryPage(
                    conversation_history_error_page(
                        node_id,
                        panel_id,
                        sub_id,
                        req.request_id,
                        req.stream_epoch,
                        req.before_line,
                        ConversationHistoryOutcome::StaleEpoch,
                    ),
                ));
                completed_subscribers.push(sub_id);
                continue;
            }
            if let Some(payloads) = try_slice_loaded_page(source, node_id, panel_id, req) {
                data_out.extend(payloads);
                completed_subscribers.push(sub_id);
                continue;
            }
            if !source.has_more_history_above() {
                data_out.push(EnvelopePayload::ConversationHistoryPage(
                    conversation_history_error_page(
                        node_id,
                        panel_id,
                        sub_id,
                        req.request_id,
                        req.stream_epoch,
                        req.before_line,
                        ConversationHistoryOutcome::NoMoreHistory,
                    ),
                ));
                completed_subscribers.push(sub_id);
                continue;
            }
            needs_older_page = true;
        }

        for sub_id in completed_subscribers {
            self.pending.remove(&sub_id);
        }

        if needs_older_page && !source.is_page_job_in_flight() {
            match source.request_older_page_from_sync_handle(term, worker) {
                PageRequestStatus::Scheduled | PageRequestStatus::InFlight | PageRequestStatus::AlreadyLoaded => {}
                PageRequestStatus::NoMoreHistory => {
                    for (sub_id, req) in self.pending.drain() {
                        data_out.push(EnvelopePayload::ConversationHistoryPage(
                            conversation_history_error_page(
                                node_id,
                                panel_id,
                                sub_id,
                                req.request_id,
                                req.stream_epoch,
                                req.before_line,
                                ConversationHistoryOutcome::NoMoreHistory,
                            ),
                        ));
                    }
                }
                PageRequestStatus::NotLoaded => {
                    let due = now + crate::panel::conversation::CONVERSATION_MIN_BUILD_INTERVAL;
                    *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
                }
            }
        }
    }
}

fn try_slice_loaded_page(
    source: &ConversationSource,
    node_id: &str,
    panel_id: &str,
    req: PendingHistoryRequest,
) -> Option<Vec<EnvelopePayload>> {
    let doc = source
        .history_view()
        .map(|hv| hv.document)
        .or_else(|| source.current())?;
    let cut_idx = doc.blocks.partition_point(|b| b.id.line() < req.before_line);
    if cut_idx == 0 {
        return None;
    }

    let ranges = source.loaded_page_ranges();
    // Pick the newest loaded page range whose start_line is strictly below req.before_line.
    let page_idx = ranges.iter().rposition(|r| r.start_line < req.before_line).unwrap_or(0);
    let page_start_line = ranges.get(page_idx).map_or(0, |r| r.start_line);
    let start_idx = doc.blocks[..cut_idx].partition_point(|b| b.id.line() < page_start_line);
    let slice = &doc.blocks[start_idx..cut_idx];
    if slice.is_empty() {
        return None;
    }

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

    let chunks = conversation_history_page_chunks_from_blocks(
        node_id,
        panel_id,
        req.subscriber_id,
        req.request_id,
        req.stream_epoch,
        req.before_line,
        slice,
        has_more_above,
        unloaded_above,
        page_rows,
    )
    .ok()?;
    Some(
        chunks
            .into_iter()
            .map(EnvelopePayload::ConversationHistoryPage)
            .collect(),
    )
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
        state
            .older_history
            .enqueue_request(req, state.stream_epoch)
            .into_iter()
            .collect()
    }
}

pub(super) fn try_build_delta(
    node_id: &str,
    panel_id: &str,
    subscriber_id: u64,
    base: Option<(u64, u64)>,
    force_reply: bool,
    state: &PanelConversationState,
    doc: &ConversationDocument,
) -> Option<Vec<EnvelopePayload>> {
    let (base_epoch, base_rev) = base?;
    if base_epoch != state.stream_epoch {
        return None;
    }
    if base_rev == doc.revision {
        return (!force_reply).then(Vec::new);
    }
    if base_rev > doc.revision || !super::blocks_are_strictly_ascending(doc) {
        return None;
    }
    let base_doc = state.find_history(base_rev)?;
    let diff = changed_blocks(base_doc, doc);
    let mut wire_delta = conversation_delta_from_diff(
        node_id,
        panel_id,
        subscriber_id,
        state.stream_epoch,
        base_doc,
        doc,
        &diff,
    )
    .ok()??;
    state.tail_extent.effective_for_doc(doc).stamp_delta(&mut wire_delta);
    Some(vec![EnvelopePayload::ConversationDelta(wire_delta)])
}

pub(super) fn build_full_payloads(
    node_id: &str,
    panel_id: &str,
    subscriber_id: u64,
    state: &PanelConversationState,
    doc: &ConversationDocument,
) -> Option<Vec<EnvelopePayload>> {
    let mut chunks =
        conversation_full_chunks_from_document(node_id, panel_id, subscriber_id, state.stream_epoch, doc).ok()?;
    state.tail_extent.effective_for_doc(doc).stamp_full_chunks(&mut chunks);
    Some(chunks.into_iter().map(EnvelopePayload::ConversationFull).collect())
}
