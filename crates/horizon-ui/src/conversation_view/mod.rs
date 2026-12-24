//! Virtualized egui renderer for [`horizon_conversation::ConversationDocument`].
//!
//! Renders structured conversation blocks in a responsive reading column
//! with per-block layout caching, follow-the-tail scrolling, same-frame scroll
//! anchoring, text selection, and pure-data interaction outputs (the widget
//! never mutates domain state).
//!
//! # Scroll invariant
//!
//! While the view does not follow the tail, the anchor block stays at the same
//! screen pixel across any document or layout change in the same frame; while
//! it follows the tail, the bottom stays at the bottom. Every cause uses the
//! single [`ScrollAnchor`] capture/restore rule in [`virtual_list`].

mod blocks;
mod cache;
mod chrome;
mod code;
mod embed;
mod embed_download;
pub mod find;
pub mod find_bar;
mod find_bar_chips;
pub mod find_tool_badge;
mod frame;
pub mod image_budget;
pub mod image_cache;
mod inline;
mod lane_row;
mod line_parts;
mod nav_keys;
mod offline_history;
mod outline;
mod place_hold;
mod premeasure;
mod question;
mod scroll_anim;
mod scroll_trace;
mod scrollbar_estimate;
pub mod selection;
pub mod style;
mod table;
mod tool_run;
mod top_status;
mod unfound_guess;
mod viewport;
mod virtual_list;
pub mod why_strip;

#[cfg(test)]
mod anchor_tests;
#[cfg(test)]
mod chunk_key_tests;
#[cfg(test)]
mod clipped_selection_tests;
#[cfg(test)]
mod contract_tests;
#[cfg(test)]
mod decode_retry_tests;
#[cfg(test)]
mod details_tests;
#[cfg(test)]
mod embed_card_tests;
#[cfg(test)]
mod embed_download_tests;
#[cfg(test)]
mod embed_open_tests;
#[cfg(test)]
mod fitted_history_tests;
#[cfg(test)]
mod frame_cost_tests;
#[cfg(test)]
mod history_top_tests;
#[cfg(test)]
mod hit_test_tests;
#[cfg(test)]
mod idle_hash_tests;
#[cfg(test)]
mod image_cache_fixed_point_tests;
#[cfg(test)]
mod image_cache_tests;
#[cfg(test)]
mod perf_tests;
#[cfg(test)]
mod person_link_selection_tests;
#[cfg(test)]
mod picture_placeholder_tests;
#[cfg(test)]
mod quiet_blocks_tests;
#[cfg(test)]
mod scroll_anim_tests;
#[cfg(test)]
mod scroll_input_tests;
#[cfg(test)]
mod short_viewport_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod why_strip_tests;
#[cfg(test)]
mod wide_outline_input_tests;
#[cfg(test)]
mod wide_outline_tests;

use std::collections::HashSet;
use std::sync::Arc;

use egui::{Rect, Ui};
use horizon_conversation::{AssetRef, BlockId, ConversationDocument, Embed, LineRange};
use horizon_core::ReadingTarget;

use crate::theme;

use cache::{BlockLayoutCache, LayoutInputs};
#[cfg(test)]
pub(super) use chrome::lookup_or_layout_status_galley;
use style::ConversationMetrics;
#[cfg(test)]
use test_support::LastLayoutSnapshot;
pub use top_status::HistoryStart;
#[cfg(test)]
use viewport::block_layout_cache_key;
use virtual_list::{ScrollFrameFinish, VirtualListState};

pub use cache::{DEFAULT_CACHE_CAPACITY, DEFAULT_CACHE_MAX_BYTES, LayoutCacheStats};
#[allow(unused_imports)]
pub use embed::{EmbedOpenPolicy, PlaceholderEmbedPainter, UnavailableEmbedPainter, embed_open_disabled_reason};
#[cfg(test)]
pub use embed_download::sent_file_row_label;
#[allow(unused_imports)]
pub use embed_download::{
    BUSY_DOWNLOAD_HOVER_TEXT, SentFileFailure, SentFileRowState, measure_sent_file_row_height, paint_sent_file_row,
};
#[allow(unused_imports)]
pub use nav_keys::{
    NavKeyChord, NavKeyContext, NavKeyFrameActions, NavKeyKind, NavKeyModifier, NavKeyOwner, NavPageInputs,
    PageScrollDirection, classify_nav_key, dispatch_conversation_nav_actions, jump_to_history_top, page_scroll_step,
    resolve_nav_key_owner, take_conversation_nav_actions,
};
#[allow(unused_imports)]
pub use scroll_anim::{
    SCROLL_ANIM_DURATION_SECS, SCROLL_ANIM_MAX_TRAVEL_VIEWPORTS, ScrollAnimStep, ScrollAnimTarget, ScrollAnimation,
    ease_out_cubic,
};
pub use scrollbar_estimate::HistoryExtentInput;
#[allow(unused_imports)]
pub(crate) use scrollbar_estimate::{
    ConversationPagingState, PrefetchTarget, ReflowRestoreState, RemoteReading, RemoteRestoreState, SeenPlace,
};
#[cfg(test)]
pub(crate) use tests::metrics_for_test;
pub(crate) use virtual_list::PlaceFit;
#[allow(unused_imports)]
pub use virtual_list::{BlockAlign, PREFETCH_OLDER_VIEWPORTS, ScrollToBlock};

/// Maximum number of per-panel tool-run toggle overrides kept in memory.
pub const MAX_TOGGLED_TOOL_RUNS: usize = 256;

/// Configuration passed into [`ConversationView::show`].
#[derive(Clone, Copy, Debug)]
pub struct ConversationViewOptions {
    /// Text scale factor for the panel (`1.0` = automatic body size).
    pub zoom: f32,
    /// Whether tool runs start expanded instead of collapsed to `"N tool calls"`.
    pub expand_tool_runs_by_default: bool,
    /// Whether to render the pinned status line at the bottom when present.
    pub show_status_line: bool,
    /// Free vertical space directly above the list. Only a pinned status
    /// may use it, and only after the message viewport has shrunk to zero.
    pub status_top_padding: f32,
    /// Whether to omit a trailing active `Question` block because the mounted
    /// composer renders it directly above the input field.
    pub hide_trailing_question: bool,
    /// Whether pointer scrolling and pointer actions are enabled for this frame.
    pub pointer_interactive: bool,
    /// Paged-history extent metadata for the current frame (`default` for unpaged/remote views).
    pub history: HistoryExtentInput,
    /// Whether this panel's source supports paging older history (`true` for local panels;
    /// `true` on an away panel only when both hub and home support `conversation-history-v1`).
    pub history_paging_supported: bool,
    /// No older page can arrive now: the last request gave none, or the home is offline.
    pub history_stalled: bool,
    /// What the source knows about the first loaded line (selects the top status row).
    pub history_start: HistoryStart,
    pub lane_rows: bool,
    /// Horizontal geometry that the caller computed for this view and also laid
    /// its own chrome out with. `None` lets the view compute it.
    pub columns: Option<style::ViewColumns>,
    /// Height of the panel body, which only a person changes. `None` when the
    /// view fills the panel.
    pub panel_height: Option<f32>,
    /// Distance from the top of the panel body to the top of the view. Rows of
    /// the caller above the view change it, and the text keeps its pixel.
    pub list_top: Option<f32>,
    /// Distance from the top of the panel body to the composer or the card below
    /// the view. Rows between the view and this edge do not change it.
    pub list_end: Option<f32>,
}

impl Default for ConversationViewOptions {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            expand_tool_runs_by_default: false,
            show_status_line: true,
            status_top_padding: 0.0,
            hide_trailing_question: false,
            pointer_interactive: true,
            history: HistoryExtentInput::default(),
            history_paging_supported: false,
            history_stalled: false,
            history_start: HistoryStart::default(),
            lane_rows: true,
            columns: None,
            panel_height: None,
            list_top: None,
            list_end: None,
        }
    }
}

/// Metrics for one frame, from the caller's horizontal geometry when it fits this view.
fn frame_metrics(
    view_width: f32,
    placement: Option<style::ViewPlacement>,
    options: ConversationViewOptions,
    resolved_theme: theme::ResolvedTheme,
) -> ConversationMetrics {
    let columns = style::ViewColumns::resolve(options.columns, view_width, options.zoom, placement);
    ConversationMetrics::for_columns(&columns, resolved_theme)
}

/// User interaction emitted by [`ConversationView::show`] as pure data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversationAction {
    /// The person clicked an HTTPS link or the exact text of a local web address.
    LinkClicked(String),
    /// The person clicked **Copy** on a code block; carries the exact code text.
    CopyCode { block_id: BlockId, text: String },
    /// The person toggled a tool run summary row.
    ToolRunToggled { block_id: BlockId, expanded: bool },
    /// The person clicked an option inside a question card.
    QuestionOptionChosen { block_id: BlockId, option_index: usize },
    /// The person clicked **Open** on an embed placeholder.
    EmbedOpenRequested { block_id: BlockId, asset: AssetRef },
    /// The person clicked **Download** or **Try again** on a mirrored sent-file row.
    EmbedDownloadRequested { block_id: BlockId, asset: AssetRef },
    /// The person clicked **Cancel** on an active mirrored sent-file download (or dismissed a missing-file notice).
    EmbedDownloadCancelRequested { block_id: BlockId, asset: AssetRef },
    /// The person clicked **Open** on a saved mirrored sent-file row.
    EmbedSavedOpenRequested { block_id: BlockId, asset: AssetRef },
    /// The person clicked **Show in folder** on a saved mirrored sent-file row.
    EmbedShowInFolderRequested { block_id: BlockId, asset: AssetRef },
}

/// Frame output returned by [`ConversationView::show`].
#[derive(Clone, Debug, Default)]
pub struct ConversationViewOutput {
    /// Ordered user interactions triggered during this frame.
    pub actions: Vec<ConversationAction>,
    /// `true` when the view is following the latest output at the bottom.
    #[allow(dead_code)]
    pub is_at_bottom: bool,
    /// Number of blocks rendered in the visible viewport this frame.
    #[allow(dead_code)]
    pub visible_block_count: usize,
    /// Total virtualized content height in logical points.
    #[allow(dead_code)]
    pub total_height: f32,
    /// First block whose bottom edge extends below the top of the scroll viewport.
    #[allow(dead_code)]
    pub first_visible_block: Option<BlockId>,
    /// Part `0.0..=1.0` of the height of `first_visible_block` that is above
    /// the top of the scroll viewport.
    pub first_visible_fraction: f32,
    /// `true` when the viewport is scrolled up within the prefetch threshold of
    /// the top of loaded content while older history remains above.
    pub request_older_history: bool,
    /// Half-open absolute line range currently visible in the scroll viewport
    /// (`None` when the viewport is strictly inside the unloaded top reserve).
    pub visible_line_range: Option<LineRange>,
    /// `true` on each frame of an explicit jump to live, also the frame where it ends.
    pub(crate) jumping_to_latest: bool,
    /// Scroll viewport height in logical points for this frame.
    pub scroll_viewport_height: f32,
    /// Top scroll padding in logical points for this frame.
    pub scroll_pad_top: f32,
    /// `true` when the person moved the transcript scroll position this frame.
    pub user_scrolled_this_frame: bool,
    /// `true` when a wide-mode turn outline row holds keyboard focus this frame.
    pub outline_has_focus: bool,
}

/// Extension point for painting [`Embed`] blocks (for example decoded images).
pub trait EmbedPainter {
    /// Called once at the start of each conversation frame before visible blocks render.
    fn begin_frame(&mut self, _ctx: &egui::Context) {}

    /// Notify the embed painter of the current document revision so transient
    /// missing-file failures can be re-probed off the UI thread when the
    /// document advances.
    fn set_document_revision(&mut self, _revision: u64) {}

    /// Pure read-only lookup of the known intrinsic `[width, height]` of
    /// `asset` from the embed cache (if probed or decoded), without mutating
    /// cache state or scheduling work.
    fn known_image_size(&self, _asset: &AssetRef) -> Option<[u32; 2]> {
        None
    }

    /// Pure read-only sent-file download row state for a mirrored panel's
    /// non-picture agent-sent file embed. Returning `None` paints the base row.
    fn sent_file_row_state(&self, _embed: &Embed) -> Option<SentFileRowState> {
        None
    }

    /// Pure read-only measurement of `embed`'s rendered height in logical points.
    ///
    /// Returning `Some(height)` lets [`ConversationView`] pre-measure blocks
    /// with embeds before painting the viewport without recording visibility or
    /// scheduling work. Returning `None` skips offscreen pre-measurement for
    /// custom embed painters and falls back to the same-frame discard safety net.
    fn measure_embed_height(
        &self,
        _ui: &mut Ui,
        _embed: &Embed,
        _max_width: f32,
        _metrics: &ConversationMetrics,
    ) -> Option<f32> {
        None
    }

    /// Paint `embed` inside `ui` with at most `max_width` logical points.
    fn paint_embed(
        &mut self,
        ui: &mut Ui,
        block_id: BlockId,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<ConversationAction>;

    /// Called once at the end of each conversation frame after visible blocks render.
    fn end_frame(&mut self) {}
}

pub(super) struct CachedStatusGalley {
    pub(super) text: String,
    pub(super) inputs: LayoutInputs,
    pub(super) atlas_epoch: u64,
    pub(super) galley: Arc<egui::Galley>,
}

/// Stateful virtualized conversation renderer for one panel.
pub struct ConversationView {
    id_salt: u64,
    cache: BlockLayoutCache,
    virtual_list: VirtualListState,
    paging_state: ConversationPagingState,
    pub(crate) place_hold: place_hold::PlaceHold,
    painted_history: Option<offline_history::PaintedHistory>,
    why_strip: why_strip::WhyStripState,
    outline: outline::TurnOutlineState,
    toggled_tool_runs: HashSet<BlockId>,
    find_open_tool_run: Option<BlockId>,
    cached_status: Option<CachedStatusGalley>,
    cached_loading_row: Option<CachedStatusGalley>,
    frame_counter: u64,
    last_rendered_app_frame: u64,
    last_embed_check_key: Option<(u64, u64)>,
    last_doc_has_embeds: bool,
    last_scroll_area_id: Option<egui::Id>,
    ignoring_wheel_coast: bool,
    #[cfg(test)]
    last_frame_shaped_galleys: usize,
    #[cfg(test)]
    last_frame_offscreen_premeasures: usize,
    #[cfg(test)]
    last_layout: LastLayoutSnapshot,
}

impl Default for ConversationView {
    fn default() -> Self {
        Self::new(0)
    }
}

/// Metrics of a frame that paints in `full_rect`: the columns of a wide view
/// start on whole physical pixels there.
fn placed_frame_metrics(
    ui: &Ui,
    full_rect: Rect,
    options: ConversationViewOptions,
    resolved_theme: theme::ResolvedTheme,
) -> ConversationMetrics {
    let placement = style::ViewPlacement::of(ui.ctx(), full_rect);
    frame_metrics(full_rect.width(), Some(placement), options, resolved_theme)
        .with_italic_face(crate::typeface::has_italic_face(ui.ctx()))
}

impl ConversationView {
    /// Create a conversation view with default layout cache capacity.
    #[must_use]
    pub fn new(id_salt: u64) -> Self {
        Self::with_cache_capacity(id_salt, DEFAULT_CACHE_CAPACITY)
    }

    /// Create a conversation view with an explicit layout cache entry bound.
    #[must_use]
    pub fn with_cache_capacity(id_salt: u64, cache_capacity: usize) -> Self {
        Self::with_cache_limits(id_salt, cache_capacity, DEFAULT_CACHE_MAX_BYTES)
    }

    /// Create a conversation view with explicit entry-count and byte bounds.
    #[must_use]
    pub fn with_cache_limits(id_salt: u64, cache_capacity: usize, max_bytes: usize) -> Self {
        Self {
            id_salt,
            cache: BlockLayoutCache::with_limits(cache_capacity, max_bytes),
            virtual_list: VirtualListState::default(),
            paging_state: ConversationPagingState::default(),
            place_hold: place_hold::PlaceHold::default(),
            painted_history: None,
            why_strip: why_strip::WhyStripState::default(),
            outline: outline::TurnOutlineState::default(),
            toggled_tool_runs: HashSet::new(),
            find_open_tool_run: None,
            cached_status: None,
            cached_loading_row: None,
            frame_counter: 0,
            last_rendered_app_frame: 0,
            last_embed_check_key: None,
            last_doc_has_embeds: false,
            last_scroll_area_id: None,
            ignoring_wheel_coast: false,
            #[cfg(test)]
            last_frame_shaped_galleys: 0,
            #[cfg(test)]
            last_frame_offscreen_premeasures: 0,
            #[cfg(test)]
            last_layout: LastLayoutSnapshot::default(),
        }
    }

    /// Record that this view was rendered during `app_frame_index`.
    pub fn mark_rendered_in(&mut self, app_frame_index: u64) {
        self.last_rendered_app_frame = app_frame_index;
    }

    /// Whether this view was rendered during `app_frame_index`.
    #[must_use]
    pub const fn is_rendered_in(&self, app_frame_index: u64) -> bool {
        self.last_rendered_app_frame == app_frame_index
    }

    /// Release all cached text galleys when a panel is off-screen, in a
    /// non-active workspace, or switched to Terminal view, while preserving
    /// scroll position and measured block heights so returning to view does
    /// not jump.
    pub fn release_layout_cache(&mut self) {
        self.cache.clear();
        self.cached_status = None;
        self.cached_loading_row = None;
        self.why_strip.release_layout_cache();
        self.outline.release_layout_cache();
    }

    /// Borrow this view's session why-strip state.
    #[must_use]
    pub const fn why_strip(&self) -> &why_strip::WhyStripState {
        &self.why_strip
    }

    /// Mutably borrow this view's session why-strip state.
    pub fn why_strip_mut(&mut self) -> &mut why_strip::WhyStripState {
        &mut self.why_strip
    }

    /// Return whether `doc` contains any embed nodes, caching the result per
    /// `doc.revision` so idle frames do O(1) work with zero allocations.
    #[allow(dead_code)]
    pub fn document_has_embeds(&mut self, doc: &ConversationDocument) -> bool {
        self.document_has_embeds_for_generation(doc, 0)
    }

    /// Return whether `doc` contains any embed nodes, caching the result per
    /// `(doc.revision, history_generation)` so paged history switches never
    /// collide with an earlier tail revision.
    #[allow(dead_code)]
    pub fn document_has_embeds_for_generation(&mut self, doc: &ConversationDocument, history_generation: u64) -> bool {
        let key = (doc.revision, history_generation);
        if self.last_embed_check_key != Some(key) {
            self.last_embed_check_key = Some(key);
            self.last_doc_has_embeds = doc.has_embeds();
        }
        self.last_doc_has_embeds
    }

    #[allow(dead_code)]
    pub(crate) const fn paging_state(&self) -> &ConversationPagingState {
        &self.paging_state
    }

    #[allow(dead_code)]
    pub(crate) fn paging_state_mut(&mut self) -> &mut ConversationPagingState {
        &mut self.paging_state
    }

    /// Whether the viewport is within [`PREFETCH_OLDER_VIEWPORTS`] of a seam
    /// starting at `seam_start_line`.
    #[allow(dead_code)]
    #[must_use]
    pub fn is_near_line_seam(&self, seam_start_line: u64, viewport_height: f32, scroll_pad_top: f32) -> bool {
        self.virtual_list
            .is_near_line_seam(seam_start_line, scroll_pad_top, viewport_height)
    }

    /// Return cumulative layout cache hit/miss/eviction counters.
    #[allow(dead_code)]
    #[must_use]
    pub const fn layout_stats(&self) -> LayoutCacheStats {
        self.cache.stats()
    }

    /// Reset cumulative layout cache counters without clearing cached entries.
    #[allow(dead_code)]
    pub fn reset_layout_stats(&mut self) {
        self.cache.reset_stats();
    }

    /// Number of entries currently stored in the bounded block layout cache.
    #[allow(dead_code)]
    #[must_use]
    pub fn cached_block_count(&self) -> usize {
        self.cache.len()
    }

    /// Estimated memory currently retained by the bounded block layout cache, in bytes.
    #[allow(dead_code)]
    #[must_use]
    pub const fn cached_bytes_used(&self) -> usize {
        self.cache.approx_bytes_used()
    }

    /// Whether the view is currently following the bottom of the conversation.
    #[allow(dead_code)]
    #[must_use]
    pub const fn is_following_tail(&self) -> bool {
        self.virtual_list.is_following_tail()
    }

    /// Current vertical scroll offset in logical points.
    #[allow(dead_code)]
    #[must_use]
    pub const fn scroll_offset_y(&self) -> f32 {
        self.virtual_list.scroll_offset_y()
    }

    /// Jump to the latest block and re-enable follow-the-tail scrolling.
    #[allow(dead_code)]
    pub fn jump_to_latest(&mut self) {
        self.virtual_list.jump_to_latest();
    }

    /// Follow the replacement document without suppressing a wheel event on the next frame.
    pub(crate) fn follow_new_tail(&mut self) {
        self.virtual_list.apply_jump_to_latest(false);
    }

    /// Smoothly animate to the live bottom (or jump immediately under reduced motion).
    /// Follow-the-tail turns on when the animation lands.
    pub fn animate_to_latest(&mut self) {
        self.virtual_list.animate_to_latest();
    }

    /// Programmatically set the vertical scroll offset (for tests or restored state).
    #[allow(dead_code)]
    pub fn set_scroll_offset_y(&mut self, offset: f32) {
        self.virtual_list.set_scroll_offset_y(offset);
    }

    /// Pin the scroll position to `block_id` aligned at `align` inside the viewport.
    pub fn scroll_to_block(&mut self, block_id: BlockId, align: BlockAlign) -> ScrollToBlock {
        self.virtual_list.scroll_to_block(block_id, align)
    }

    /// Pin the scroll position so `offset_in_block` (points below the top of
    /// `block_id`) lands at the vertical center of the viewport.
    pub fn scroll_to_block_offset(&mut self, block_id: BlockId, offset_in_block: f32) -> ScrollToBlock {
        self.virtual_list.scroll_to_block_offset(block_id, offset_in_block)
    }

    /// Put the part `fraction` of the height of `block_id` above the top of the
    /// viewport and stop following the tail (a restored reading position).
    pub fn restore_reading_position(&mut self, block_id: BlockId, fraction: f32) {
        self.virtual_list.pin_block_fraction(block_id, fraction);
        self.paging_state.last_reading_anchor = Some(ReadingTarget { block_id, fraction });
    }

    /// Restore a loaded target after a local width change. Keep the top padding
    /// when the target is the first message and the whole message was visible.
    /// Fraction zero includes a view that shows part of the gap above the block:
    /// the view that still has this place does not move.
    pub(crate) fn scroll_to_reading_target(&mut self, target: ReadingTarget) -> ScrollToBlock {
        let pad = self.place_hold.metrics().map(|metrics| metrics.scroll_pad_top);
        if pad.is_some_and(|pad| self.virtual_list.holds_reading_row(pad)) {
            return ScrollToBlock::Scheduled;
        }
        if target.fraction <= 0.0 {
            let place = pad.and_then(|pad| self.virtual_list.capture_anchor(pad));
            if !self.virtual_list.is_following_tail()
                && place.is_some_and(|place| place.block_id == target.block_id && place.within_fraction <= 0.0)
            {
                return ScrollToBlock::Scheduled;
            }
            return self.scroll_to_block(target.block_id, BlockAlign::Top);
        }
        if self.virtual_list.find_slot(target.block_id).is_none() {
            return ScrollToBlock::NotLoaded;
        }
        self.virtual_list.pin_block_fraction(target.block_id, target.fraction);
        ScrollToBlock::Scheduled
    }

    /// Smoothly animate to `block_id` aligned at `align` inside the viewport
    /// (or jump immediately under reduced motion).
    #[allow(dead_code)]
    pub fn animate_scroll_to_block(&mut self, block_id: BlockId, align: BlockAlign) -> ScrollToBlock {
        self.virtual_list.animate_scroll_to_block(block_id, align)
    }

    /// Pin the scroll position to the first loaded block at the top of the viewport.
    #[allow(dead_code)]
    pub fn scroll_to_loaded_top(&mut self) -> ScrollToBlock {
        self.virtual_list.scroll_to_loaded_top()
    }

    /// Animate to the first message of the whole history. Wait there while older pages load.
    pub fn animate_to_history_top(&mut self) -> ScrollToBlock {
        self.virtual_list.animate_to_history_top()
    }

    /// Whether a scroll animation is currently pending or running.
    #[must_use]
    pub const fn is_scroll_animating(&self) -> bool {
        self.virtual_list.is_animating()
    }

    /// Step the scroll position vertically by one viewport minus one line of
    /// context through the S3 scroll-anchor pin.
    pub fn scroll_page(
        &mut self,
        direction: PageScrollDirection,
        full_rect: Rect,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
    ) -> bool {
        let metrics = frame_metrics(full_rect.width(), None, options, theme::current_theme());
        let content_pad_y = metrics.scroll_pad_top + metrics.scroll_pad_bottom;
        let status_height = if options.show_status_line && doc.status.is_some() {
            metrics.status_height
        } else {
            0.0
        };
        let base_viewport_height = (full_rect.height() - status_height).max(0.0);
        let can_scroll_base =
            self.virtual_list.total_height() + content_pad_y > base_viewport_height + metrics.tail_threshold;
        let jump_strip_height = if can_scroll_base {
            chrome::jump_strip_height(base_viewport_height, metrics.zoom)
        } else {
            0.0
        };
        let viewport_height = (base_viewport_height - jump_strip_height).max(0.0);
        let step = nav_keys::page_scroll_step(viewport_height, metrics.body_line_height);
        let delta_y = match direction {
            PageScrollDirection::Up => -step,
            PageScrollDirection::Down => step,
        };
        self.virtual_list.scroll_by_page_anchor(
            delta_y,
            viewport_height,
            base_viewport_height,
            content_pad_y,
            metrics.scroll_pad_top,
            metrics.tail_threshold,
        )
    }

    /// Return whether a tool run block is currently expanded by user choice.
    #[must_use]
    pub fn is_tool_run_expanded(&self, block_id: BlockId, default_expanded: bool) -> bool {
        default_expanded ^ self.toggled_tool_runs.contains(&block_id)
    }

    /// Return whether a tool run block is drawn expanded (either by user choice
    /// or temporarily held open by find navigation).
    #[must_use]
    pub(super) fn is_tool_run_drawn_expanded(&self, block_id: BlockId, default_expanded: bool) -> bool {
        self.is_tool_run_expanded(block_id, default_expanded) || self.find_open_tool_run == Some(block_id)
    }

    /// Update the tool run temporarily held open by find navigation,
    /// invalidating the cached height of the old and new blocks on change.
    pub fn set_find_open_tool_run(&mut self, block_id: Option<BlockId>, scroll_pad_top: f32) {
        let old = self.find_open_tool_run;
        if old == block_id {
            return;
        }
        self.find_open_tool_run = block_id;
        if let Some(id) = old {
            self.virtual_list.invalidate_block_height(id, scroll_pad_top);
        }
        if let Some(id) = block_id {
            self.virtual_list.invalidate_block_height(id, scroll_pad_top);
        }
    }

    /// Render `doc` using the default [`PlaceholderEmbedPainter`].
    #[allow(dead_code)]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
    ) -> ConversationViewOutput {
        let mut painter = PlaceholderEmbedPainter;
        self.show_with_embed_painter(ui, doc, options, &mut painter)
    }

    /// Render `doc` with a custom [`EmbedPainter`] extension.
    #[allow(dead_code)]
    pub fn show_with_embed_painter(
        &mut self,
        ui: &mut Ui,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        embed_painter: &mut dyn EmbedPainter,
    ) -> ConversationViewOutput {
        self.show_with_embeds_and_find(ui, doc, options, embed_painter, None, None)
    }

    fn begin_frame_pass(&mut self, pass_index: usize) -> u64 {
        if pass_index == 0 {
            self.frame_counter = self.frame_counter.saturating_add(1);
            #[cfg(test)]
            {
                self.last_frame_shaped_galleys = 0;
                self.last_frame_offscreen_premeasures = 0;
            }
        }
        self.frame_counter
    }

    /// Render `doc` with a custom [`EmbedPainter`] and optional find highlight
    /// / scrollbar-mark pass.
    pub fn show_with_embeds_and_find(
        &mut self,
        ui: &mut Ui,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        embed_painter: &mut dyn EmbedPainter,
        find_paint: Option<&mut find::FindPaint<'_>>,
        find_marks: Option<find::ScrollbarFindMarks<'_>>,
    ) -> ConversationViewOutput {
        let pass_index = ui.ctx().current_pass_index();
        let frame = self.begin_frame_pass(pass_index);
        let atlas_epoch = crate::typeface::font_atlas_epoch(ui.ctx());
        let resolved_theme = theme::current_theme();
        let full_rect = ui.available_rect_before_wrap();
        let metrics = placed_frame_metrics(ui, full_rect, options, resolved_theme);
        if self.cache.sync_atlas_epoch(atlas_epoch) {
            self.virtual_list.invalidate_all_measured(metrics.scroll_pad_top);
        }

        embed_painter.begin_frame(ui.ctx());
        embed_painter.set_document_revision(doc.revision);

        let content_pad_y = metrics.scroll_pad_top + metrics.scroll_pad_bottom;
        self.set_find_open_tool_run(find_paint.as_ref().and_then(|fp| fp.find_open), metrics.scroll_pad_top);
        self.stage_frame_inputs(ui, full_rect, doc, options, metrics);
        let jumping_to_latest = self.virtual_list.is_jumping_to_latest();
        let rects = self.prepare_frame_rects(ui, full_rect, doc, options, &metrics, embed_painter, content_pad_y);

        let mut actions = Vec::new();
        let viewport_height = viewport::scroll_viewport_height(rects.scroll_rect);
        self.prepare_scroll_animation_for_frame(ui, viewport_height, content_pad_y, &metrics);
        let mut pass_out = self.run_scroll_viewport_pass(
            ui,
            &rects,
            viewport_height,
            rects.column_width,
            frame,
            atlas_epoch,
            doc,
            options,
            &metrics,
            embed_painter,
            content_pad_y,
            &mut actions,
            find_paint,
            find_marks,
        );
        embed_painter.end_frame();
        let thumb_held = self.correct_offset_of_held_thumb(ui, &mut pass_out);

        self.virtual_list.flush_offsets(metrics.block_gap);
        let user_scroll_delta = pass_out.actual_scroll_y - pass_out.painted_y;
        self.virtual_list.finish_scroll_frame(ScrollFrameFinish {
            actual_scroll_y: pass_out.actual_scroll_y,
            painted_y: pass_out.painted_y,
            actual_content_height: pass_out.actual_content_height,
            viewport_height,
            strip_height_on_scroll_down: rects.strip_height_on_scroll_down(ui, user_scroll_delta),
            content_pad_y,
            tail_threshold: metrics.tail_threshold,
            scrollbar_interacted: pass_out.scrollbar_interacted,
            any_height_changed: pass_out.any_height_changed,
        });
        let needs_same_frame_discard = pass_out.any_height_changed
            && self.reconcile_post_viewport_anchor(
                pass_out.painted_y,
                user_scroll_delta,
                pass_out.pre_viewport_anchor,
                viewport_height,
                content_pad_y,
                metrics.scroll_pad_top,
            );

        if !needs_same_frame_discard {
            self.virtual_list
                .note_painted_place(viewport_height, metrics.scroll_pad_top);
        }
        let pad_top = metrics.scroll_pad_top;
        self.trace_scroll_frame(ui, doc, rects.scroll_rect, pad_top, needs_same_frame_discard);
        let outline_has_focus = self.show_outline_for_frame(ui, rects.scroll_rect, atlas_epoch, options, &metrics);
        let chrome = self.paint_frame_chrome(ui, &rects, atlas_epoch, doc, options, &metrics);
        // Paging describes the frame we painted. Arm the new reading position only
        // after the collapsed layout has finished deciding whether it fits.
        let output = self.build_view_output(
            actions,
            pass_out.visible_block_count,
            &metrics,
            viewport_height,
            outline_has_focus,
            jumping_to_latest,
        );
        if options.pointer_interactive {
            self.apply_pointer_tool_run_toggles(&output.actions, doc, options.expand_tool_runs_by_default, pad_top);
        }
        let strip_closed = rects.jump_strip_rect.is_some() && self.virtual_list.is_following_tail();
        if (needs_same_frame_discard || strip_closed) && pass_index == 0 {
            ui.ctx().request_discard("conversation scroll anchor");
        } else if self.virtual_list.has_pending_scroll() {
            ui.ctx().request_repaint();
        }
        self.virtual_list.hold_offset(thumb_held);
        #[cfg(test)]
        self.record_test_layout(
            full_rect,
            rects.scroll_rect,
            pass_out.first_column_rect,
            pass_out.loading_row_rect,
            chrome,
            pass_out.actual_content_height,
        );
        #[cfg(not(test))]
        let _ = (pass_out.first_column_rect, chrome);

        output
    }

    fn apply_pointer_tool_run_toggles(
        &mut self,
        actions: &[ConversationAction],
        doc: &ConversationDocument,
        default_expanded: bool,
        scroll_pad_top: f32,
    ) {
        for action in actions {
            if let ConversationAction::ToolRunToggled { block_id, expanded } = action {
                if !*expanded
                    && self.find_open_tool_run == Some(*block_id)
                    && !self.is_tool_run_expanded(*block_id, default_expanded)
                {
                    self.find_open_tool_run = None;
                } else {
                    if !*expanded && self.find_open_tool_run == Some(*block_id) {
                        self.find_open_tool_run = None;
                    }
                    self.toggle_tool_run_choice(*block_id, doc);
                }
                if *expanded {
                    self.virtual_list.hold_opened_group(*block_id, scroll_pad_top);
                }
                self.virtual_list.invalidate_block_height(*block_id, scroll_pad_top);
            }
        }
    }

    fn build_view_output(
        &mut self,
        actions: Vec<ConversationAction>,
        visible_block_count: usize,
        metrics: &ConversationMetrics,
        viewport_height: f32,
        outline_has_focus: bool,
        jumping_to_latest: bool,
    ) -> ConversationViewOutput {
        let top = self.virtual_list.capture_anchor(metrics.scroll_pad_top);
        let visible_line_range = self
            .virtual_list
            .visible_line_range(metrics.scroll_pad_top, viewport_height);
        let total_height = self.virtual_list.total_height();
        let content_pad_y = metrics.scroll_pad_top + metrics.scroll_pad_bottom;
        // Match the one-point tolerance used when the virtual list resumes following the tail.
        let fits = total_height + content_pad_y - viewport_height <= 1.0;
        ConversationViewOutput {
            actions,
            is_at_bottom: self.virtual_list.is_following_tail(),
            visible_block_count,
            total_height,
            first_visible_block: top.map(|anchor| anchor.block_id),
            first_visible_fraction: top.map_or(0.0, |anchor| anchor.within_fraction),
            request_older_history: self.virtual_list.should_prefetch_older(
                metrics.scroll_pad_top,
                viewport_height,
                fits,
            ),
            visible_line_range,
            jumping_to_latest,
            scroll_viewport_height: viewport_height,
            scroll_pad_top: metrics.scroll_pad_top,
            user_scrolled_this_frame: self.virtual_list.take_user_moved_scroll_this_frame(),
            outline_has_focus,
        }
    }

    #[cfg(test)]
    fn apply_tool_run_toggles(&mut self, actions: &[ConversationAction], doc: &ConversationDocument) {
        for action in actions {
            if let ConversationAction::ToolRunToggled { block_id, .. } = action {
                self.toggle_tool_run_choice(*block_id, doc);
            }
        }
    }

    /// An open tool group stays open when the agent prints it again.
    fn keep_toggled_tool_runs(&mut self, doc: &ConversationDocument) {
        if !self.toggled_tool_runs.is_empty() && self.virtual_list.is_history_generation_new() {
            self.toggled_tool_runs = self.virtual_list.successors_of(&self.toggled_tool_runs, doc);
        }
    }

    /// Whether `doc` can show the text at the reading position at its place on
    /// the screen.
    pub(crate) fn place_fit(&self, doc: &ConversationDocument) -> PlaceFit {
        self.place_hold
            .metrics()
            .map_or(PlaceFit::Kept, |metrics| self.virtual_list.place_fit(doc, &metrics))
    }

    /// Whether `doc` is too short to keep the text of a view at the end.
    pub(crate) fn loses_tail_text(&self, doc: &ConversationDocument) -> bool {
        self.place_hold
            .metrics()
            .is_some_and(|metrics| self.virtual_list.loses_tail_text(doc, &metrics))
    }

    fn toggle_tool_run_choice(&mut self, block_id: BlockId, doc: &ConversationDocument) {
        if !self.toggled_tool_runs.remove(&block_id) {
            if self.toggled_tool_runs.len() >= MAX_TOGGLED_TOOL_RUNS {
                self.toggled_tool_runs
                    .retain(|id| doc.blocks.iter().any(|block| block.id == *id));
                while self.toggled_tool_runs.len() >= MAX_TOGGLED_TOOL_RUNS {
                    let Some(&oldest) = self.toggled_tool_runs.iter().min_by_key(|id| id.line()) else {
                        break;
                    };
                    self.toggled_tool_runs.remove(&oldest);
                }
            }
            self.toggled_tool_runs.insert(block_id);
        }
    }
}

/// Return `true` only when `response` is hovered with the pointer inside `rect`
/// (excluding egui's `interact_radius` halo outside the painted control).
pub(super) fn exact_hovered(response: &egui::Response, rect: Rect) -> bool {
    response.hovered() && response.hover_pos().is_some_and(|pos| rect.contains(pos))
}

/// Return `true` only when `response` was clicked inside `rect` (or activated
/// without a pointer position).
pub(super) fn exact_clicked(response: &egui::Response, rect: Rect) -> bool {
    response.clicked() && response.interact_pointer_pos().is_none_or(|pos| rect.contains(pos))
}

#[cfg(test)]
mod test_support;
