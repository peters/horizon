//! Fixed-size thumbnail frame API on [`ConversationImageCache`] for conversation
//! composer attachment tiles.
//!
//! Shares the existing [`horizon_core::conversation_assets::ConversationImageWorker`]
//! and bounded texture cache without starting a new thread, adding a new decode
//! path, or running the inline embed shimmer loop.

use egui::{Context, TextureId};
use horizon_conversation::AssetRef;

use super::super::EmbedPainter as _;
use super::{ConversationImageCache, EntryJobState, VisibleRequest};

/// Cache state of one composer attachment thumbnail queried from
/// [`ConversationImageCache`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThumbnailCacheState {
    /// Queued, probing, decoding, awaiting upload, or waiting for budget.
    Loading,
    /// Decoded and uploaded as a GPU texture.
    Ready { texture_id: TextureId, size: [u32; 2] },
    /// Missing, refused, oversized, or unreadable picture file.
    Failed,
}

impl ConversationImageCache {
    /// Begin a composer thumbnail frame, draining completed worker outcomes.
    pub fn begin_thumbnail_frame(&mut self, ctx: &Context) {
        self.begin_frame(ctx);
    }

    /// Record one visible composer image attachment at `desired_physical_max_side`
    /// and return its current [`ThumbnailCacheState`].
    ///
    /// Never activates the inline embed shimmer gate (`painted_on_screen = false`)
    /// so composer tiles show the static picture icon until ready and request
    /// zero repaints at rest.
    pub fn track_thumbnail(&mut self, asset: &AssetRef, desired_physical_max_side: u32) -> ThumbnailCacheState {
        let clamped_side = desired_physical_max_side.max(1);
        if let Some(entry) = self.entries.get_mut(asset) {
            entry.last_used_frame = self.frame_counter;
        }
        self.visible_this_frame
            .entry(asset.clone())
            .and_modify(|existing| {
                existing.drawn_physical_max_side = existing.drawn_physical_max_side.max(clamped_side);
            })
            .or_insert_with(|| {
                self.visible_order.push(asset.clone());
                VisibleRequest {
                    hint_size: None,
                    drawn_physical_max_side: clamped_side,
                    painted_on_screen: false,
                    row_visible: false,
                }
            });

        match self.entries.get(asset) {
            Some(entry) if let Some(uploaded) = &entry.uploaded => {
                let raw = uploaded.texture.resolution();
                let w = u32::try_from(raw[0]).unwrap_or(1).max(1);
                let h = u32::try_from(raw[1]).unwrap_or(1).max(1);
                ThumbnailCacheState::Ready {
                    texture_id: uploaded.texture.id(),
                    size: [w, h],
                }
            }
            Some(entry)
                if matches!(
                    entry.job,
                    EntryJobState::Failed(_)
                        | EntryJobState::Missing { .. }
                        | EntryJobState::ReprobingMissing { .. }
                        | EntryJobState::DecodeFailed { .. }
                        | EntryJobState::RetryingDecode { .. }
                        | EntryJobState::SubmitRefused { .. }
                ) =>
            {
                ThumbnailCacheState::Failed
            }
            _ => ThumbnailCacheState::Loading,
        }
    }

    /// Finish a composer thumbnail frame: cancel removed-tile jobs, upload ready
    /// textures, and schedule off-UI-thread probes/decodes without starting
    /// shimmer timers.
    pub fn end_thumbnail_frame(&mut self) {
        self.cancel_offscreen_jobs();
        self.upload_ready_visible();
        let mut in_flight = self.in_flight_count();
        self.ensure_visible_entries_and_probes(&mut in_flight);
        self.schedule_visible_decodes(&mut in_flight);
    }
}
