//! Live-observation tracker and automatic-save candidate collection for mirrored Conversation panels.
//!
//! Tracks one bounded watch per mirrored panel so only non-picture agent-sent files that arrive
//! in a new revision while the Conversation view is actively painted become automatic-save
//! candidates. Older rows from the initial document after a subscribe, resync, reconnect, or
//! new stream epoch are baselined and keep the manual **Download** button.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, ConversationDocument, Embed, Node, parse_sent_file_size_bytes,
};
use horizon_core::PanelId;
use horizon_core::sync::{
    AutoSaveDecision, AutoSaveInput, AutoSavePanelKey, CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES,
    ConversationFileFetchRequest, ConversationFileSaveError, ConversationFileSaveWake,
};

use super::actions::build_sent_file_fetch_request;
use super::painter::is_non_picture_sent_file;
use super::{ConversationFileDownloads, DownloadRowKey, SaveHandle};

/// Maximum age of the oldest unpainted revision for a newly painted revision to count as seen live.
///
/// A revision counts as seen live when the Conversation view paints it within this window of the
/// arrival of the oldest revision that the view did not paint yet.
pub(crate) const AUTO_SAVE_LIVE_WINDOW: Duration = Duration::from_secs(2);

/// Maximum `(asset_text, size_text)` pair hashes tracked per panel before failing closed.
pub(crate) const MAX_KNOWN_PAIRS_PER_PANEL: usize = 4096;

/// Maximum mirrored panels held in [`AutoSaveTracker`].
pub(crate) const MAX_WATCHED_PANELS: usize = 256;

/// One newly arrived, live-seen non-picture sent-file embed eligible for automatic-save evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct AutoSaveCandidate {
    pub(in crate::app) stream_epoch: u64,
    pub(in crate::app) revision: u64,
    pub(in crate::app) block_id: BlockId,
    pub(in crate::app) embed_index: u32,
    pub(in crate::app) asset: AssetRef,
    pub(in crate::app) size_text: String,
}

/// Result of observing one painted remote conversation document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::app) struct AutoSaveObserveOutcome {
    pub(in crate::app) candidates: Vec<AutoSaveCandidate>,
    pub(in crate::app) mark_observed: bool,
}

struct PanelWatch {
    stream_epoch: u64,
    full_generation: u64,
    revision: u64,
    tail_block_id: BlockId,
    known: HashSet<u64>,
    last_touched: Instant,
}

/// Per-panel live-observation tracker for automatic sent-file saves.
#[derive(Default)]
pub(crate) struct AutoSaveTracker {
    watches: HashMap<PanelId, PanelWatch>,
    #[cfg(test)]
    scan_count: u64,
}

impl AutoSaveTracker {
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn scan_count(&self) -> u64 {
        self.scan_count
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn tracked_panel_count(&self) -> usize {
        self.watches.len()
    }

    /// Drop the watch for `panel_id` (on panel close, unsubscribe, or setting disabled).
    pub(crate) fn clear_panel(&mut self, panel_id: PanelId) {
        if !self.watches.is_empty() {
            self.watches.remove(&panel_id);
        }
    }

    /// Drop all panel watches.
    pub(crate) fn clear_all(&mut self) {
        self.watches.clear();
    }

    /// Observe a remote conversation document selected for paint in Conversation view.
    ///
    /// Fast path: when the setting is on, `supported` is true, and `(stream_epoch,
    /// full_generation, doc.revision)` match the panel's watch, returns immediately after one
    /// map lookup and integer comparisons with zero scans, allocations, locks, or repaints.
    #[expect(
        clippy::too_many_arguments,
        reason = "snapshot fields and injected clock are passed explicitly without holding subscriber locks"
    )]
    pub(crate) fn observe(
        &mut self,
        panel_id: PanelId,
        auto_save_enabled: bool,
        supported: bool,
        stream_epoch: u64,
        full_generation: u64,
        unobserved_since: Option<Instant>,
        doc: &ConversationDocument,
        now: Instant,
    ) -> AutoSaveObserveOutcome {
        if !auto_save_enabled || !supported {
            self.clear_panel(panel_id);
            return AutoSaveObserveOutcome::default();
        }

        // Case 2 fast path: same watch and same revision -> return at once.
        if let Some(watch) = self.watches.get(&panel_id)
            && watch.stream_epoch == stream_epoch
            && watch.full_generation == full_generation
            && watch.revision == doc.revision
        {
            return AutoSaveObserveOutcome::default();
        }

        let needs_baseline = self
            .watches
            .get(&panel_id)
            .is_none_or(|watch| watch.stream_epoch != stream_epoch || watch.full_generation != full_generation);

        if needs_baseline {
            // Case 1: baseline the full document; no automatic saves.
            self.evict_lru_if_full(panel_id);
            let mut known = HashSet::new();
            self.record_scan();
            for block in &doc.blocks {
                visit_block_embeds(block, &mut |_, embed| {
                    if is_non_picture_sent_file(doc, embed) && known.len() < MAX_KNOWN_PAIRS_PER_PANEL {
                        known.insert(pair_hash(embed.asset.as_str(), &embed.fallback));
                    }
                });
            }
            let tail_block_id = doc.blocks.last().map_or(BlockId::new(0), |b| b.id);
            self.watches.insert(
                panel_id,
                PanelWatch {
                    stream_epoch,
                    full_generation,
                    revision: doc.revision,
                    tail_block_id,
                    known,
                    last_touched: now,
                },
            );
            return AutoSaveObserveOutcome {
                candidates: Vec::new(),
                mark_observed: unobserved_since.is_some(),
            };
        }

        // Case 3: same watch, new revision.
        let live = unobserved_since.is_some_and(|t| now.saturating_duration_since(t) <= AUTO_SAVE_LIVE_WINDOW);
        let mut candidates = Vec::new();
        self.record_scan();
        if let Some(watch) = self.watches.get_mut(&panel_id) {
            watch.last_touched = now;
            let start_idx = doc.blocks.partition_point(|b| b.id < watch.tail_block_id);
            for block in &doc.blocks[start_idx..] {
                visit_block_embeds(block, &mut |embed_index, embed| {
                    if !is_non_picture_sent_file(doc, embed) {
                        return;
                    }
                    let hash = pair_hash(embed.asset.as_str(), &embed.fallback);
                    if watch.known.contains(&hash) {
                        return;
                    }
                    // Fail closed once the per-panel known set reaches its cap.
                    if watch.known.len() >= MAX_KNOWN_PAIRS_PER_PANEL {
                        return;
                    }
                    watch.known.insert(hash);
                    if !live {
                        return;
                    }
                    if parse_sent_file_size_bytes(&embed.fallback)
                        .is_some_and(|bytes| bytes > CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES)
                    {
                        return;
                    }
                    candidates.push(AutoSaveCandidate {
                        stream_epoch,
                        revision: doc.revision,
                        block_id: block.id,
                        embed_index,
                        asset: embed.asset.clone(),
                        size_text: embed.fallback.clone(),
                    });
                });
            }
            watch.tail_block_id = doc.blocks.last().map_or(BlockId::new(0), |b| b.id);
            watch.revision = doc.revision;
        }

        AutoSaveObserveOutcome {
            candidates,
            mark_observed: unobserved_since.is_some(),
        }
    }

    #[cfg(test)]
    fn record_scan(&mut self) {
        self.scan_count = self.scan_count.saturating_add(1);
    }

    #[cfg(not(test))]
    #[expect(clippy::unused_self, reason = "no-op in non-test builds; test builds count scans")]
    fn record_scan(&mut self) {}

    fn evict_lru_if_full(&mut self, incoming: PanelId) {
        if self.watches.contains_key(&incoming) || self.watches.len() < MAX_WATCHED_PANELS {
            return;
        }
        let oldest = self
            .watches
            .iter()
            .min_by_key(|(_, watch)| watch.last_touched)
            .map(|(panel_id, _)| *panel_id);
        if let Some(panel_id) = oldest {
            self.watches.remove(&panel_id);
        }
    }
}

impl ConversationFileDownloads {
    /// Observe a painted remote conversation document through the internal [`AutoSaveTracker`].
    #[expect(
        clippy::too_many_arguments,
        reason = "forwards snapshot values and injected clock directly to AutoSaveTracker::observe"
    )]
    pub(in crate::app) fn observe_painted_document(
        &mut self,
        panel_id: PanelId,
        auto_save_enabled: bool,
        supported: bool,
        stream_epoch: u64,
        full_generation: u64,
        unobserved_since: Option<Instant>,
        doc: &ConversationDocument,
        now: Instant,
    ) -> AutoSaveObserveOutcome {
        self.auto_tracker.observe(
            panel_id,
            auto_save_enabled,
            supported,
            stream_epoch,
            full_generation,
            unobserved_since,
            doc,
            now,
        )
    }

    /// Evaluate `candidates` against automatic-save rules 1 to 6 and start automatic saves
    /// through `starter` using `CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES`.
    ///
    /// Returns `true` when at least one row state changed and needs a repaint.
    #[expect(
        clippy::too_many_arguments,
        reason = "receives panel identity, feature/support flags, candidates, injected clock, wake, and starter"
    )]
    pub(crate) fn start_auto_save_candidates<F>(
        &mut self,
        panel_id: PanelId,
        node_id: &str,
        remote_panel_id: &str,
        auto_save_enabled: bool,
        supports_conversation_files: bool,
        candidates: &[AutoSaveCandidate],
        now: Instant,
        wake: &ConversationFileSaveWake,
        mut starter: F,
    ) -> bool
    where
        F: FnMut(
            ConversationFileFetchRequest,
            PathBuf,
            &str,
            ConversationFileSaveWake,
        ) -> Result<Box<dyn SaveHandle>, ConversationFileSaveError>,
    {
        if !auto_save_enabled || !supports_conversation_files || candidates.is_empty() {
            return false;
        }
        let panel_key = AutoSavePanelKey::new(node_id, remote_panel_id);
        let mut changed = false;
        for candidate in candidates {
            if candidate.stream_epoch == 0 {
                continue;
            }
            if parse_sent_file_size_bytes(&candidate.size_text)
                .is_some_and(|bytes| bytes > CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES)
            {
                continue;
            }
            let row_key = DownloadRowKey::new(
                panel_id,
                candidate.stream_epoch,
                candidate.asset.as_str(),
                &candidate.size_text,
            );
            if self.has_row(&row_key) {
                continue;
            }
            let decision = self.auto_save_state.decide(
                &panel_key,
                &AutoSaveInput {
                    auto_save_enabled,
                    is_mirrored_panel: true,
                    supports_conversation_files,
                    is_sent_file_non_picture: true,
                    in_initial_document: false,
                    conversation_view_shown: true,
                    stream_epoch: candidate.stream_epoch,
                    asset_text: candidate.asset.as_str(),
                    size_text: &candidate.size_text,
                },
                now,
            );
            if decision != AutoSaveDecision::SaveAutomatically {
                continue;
            }
            let request = build_sent_file_fetch_request(
                node_id.to_owned(),
                remote_panel_id.to_owned(),
                candidate.stream_epoch,
                candidate.revision,
                candidate.block_id,
                candidate.embed_index,
                CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES,
            );
            if self.start_automatic_download(row_key, panel_key.clone(), request, wake.clone(), &mut starter) {
                changed = true;
            }
        }
        changed
    }
}

/// Deterministic 64-bit FNV-1a hash of `(asset_text, size_text)` with length framing.
fn pair_hash(asset_text: &str, size_text: &str) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;

    let mut hash = OFFSET_BASIS;
    for byte in (asset_text.len() as u64).to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    for &byte in asset_text.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    for byte in (size_text.len() as u64).to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    for &byte in size_text.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// Visit every [`Embed`] inside `block` in the same deterministic depth-first pre-order as
/// [`horizon_core::sync::find_block_embed_by_index`].
fn visit_block_embeds<'a, F>(block: &'a Block, visit: &mut F)
where
    F: FnMut(u32, &'a Embed),
{
    let (BlockBody::Person(nodes) | BlockBody::Agent(nodes)) = &block.body else {
        return;
    };
    let mut current = 0u32;
    visit_nodes_embeds(nodes, &mut current, visit);
}

fn visit_nodes_embeds<'a, F>(nodes: &'a [Node], current: &mut u32, visit: &mut F)
where
    F: FnMut(u32, &'a Embed),
{
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                let idx = *current;
                *current = current.saturating_add(1);
                visit(idx, embed);
            }
            Node::Quote(children) => visit_nodes_embeds(children, current, visit),
            Node::List { items, .. } => {
                for item in items {
                    visit_nodes_embeds(&item.nodes, current, visit);
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
}
