//! Virtualized egui renderer for [`horizon_conversation::ConversationDocument`].
//!
//! Renders structured conversation blocks in a centered 720 pt reading column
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
mod frame;
pub mod image_budget;
pub mod image_cache;
mod inline;
mod nav_keys;
mod premeasure;
mod question;
mod scroll_anim;
mod scrollbar_estimate;
pub mod style;
mod table;
mod tool_run;
mod viewport;
mod virtual_list;
pub mod why_strip;

#[cfg(test)]
mod anchor_tests;
#[cfg(test)]
mod chunk_key_tests;
#[cfg(test)]
mod contract_tests;
#[cfg(test)]
mod details_tests;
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
mod picture_placeholder_tests;
#[cfg(test)]
mod quiet_blocks_tests;
#[cfg(test)]
mod scroll_anim_tests;
#[cfg(test)]
mod scroll_input_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod why_strip_tests;

use std::collections::HashSet;
use std::sync::Arc;

use egui::{Align, Layout, Rect, Ui};
use horizon_conversation::{AssetRef, BlockId, ConversationDocument, Embed, LineRange};

use crate::theme;

#[cfg(test)]
use cache::CachedBlockLayout;
use cache::{BlockLayoutCache, LayoutInputs};
#[cfg(test)]
use chrome::JUMP_TO_LIVE_LABEL;
#[cfg(test)]
pub(super) use chrome::lookup_or_layout_status_galley;
use embed::{measure_default_embed_placeholder_height, paint_default_embed_placeholder};
#[cfg(test)]
use frame::FrameChromeState;
use style::ConversationMetrics;
#[cfg(test)]
use viewport::block_layout_cache_key;
use viewport::build_vertical_scroll_area;
use virtual_list::{ScrollAnchor, ScrollFrameFinish, VirtualListState};

pub use cache::{DEFAULT_CACHE_CAPACITY, DEFAULT_CACHE_MAX_BYTES, LayoutCacheStats};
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
pub(crate) use scrollbar_estimate::{ConversationPagingState, PrefetchTarget, ReflowRestoreState};
#[cfg(test)]
pub(crate) use tests::metrics_for_test;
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
    /// Whether to omit a trailing active `Question` block because the mounted
    /// composer renders it directly above the input field.
    pub hide_trailing_question: bool,
    /// Whether pointer scrolling and pointer actions are enabled for this frame.
    pub pointer_interactive: bool,
    /// Paged-history extent metadata for the current frame (`default` for unpaged/remote views).
    pub history: HistoryExtentInput,
}

impl Default for ConversationViewOptions {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            expand_tool_runs_by_default: false,
            show_status_line: true,
            hide_trailing_question: false,
            pointer_interactive: true,
            history: HistoryExtentInput::default(),
        }
    }
}

/// User interaction emitted by [`ConversationView::show`] as pure data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversationAction {
    /// The person clicked an `https://` hyperlink.
    LinkClicked(String),
    /// The person clicked **Copy** on a code block; carries the exact code text.
    CopyCode { block_id: BlockId, text: String },
    /// The person toggled a tool run summary row.
    ToolRunToggled { block_id: BlockId, expanded: bool },
    /// The person clicked an option inside a question card.
    QuestionOptionChosen { block_id: BlockId, option_index: usize },
    /// The person clicked **Open** on an embed placeholder.
    EmbedOpenRequested { block_id: BlockId, asset: AssetRef },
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
    /// `true` when the viewport is scrolled up within the prefetch threshold of
    /// the top of loaded content while older history remains above.
    pub request_older_history: bool,
    /// Half-open absolute line range currently visible in the scroll viewport
    /// (`None` when the viewport is strictly inside the unloaded top reserve).
    pub visible_line_range: Option<LineRange>,
    /// Scroll viewport height in logical points for this frame.
    pub scroll_viewport_height: f32,
    /// Top scroll padding in logical points for this frame.
    pub scroll_pad_top: f32,
    /// `true` when the person moved the transcript scroll position this frame.
    pub user_scrolled_this_frame: bool,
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

/// Default embed painter that reserves aspect-correct space and displays fallback text.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlaceholderEmbedPainter;

impl EmbedPainter for PlaceholderEmbedPainter {
    fn measure_embed_height(
        &self,
        ui: &mut Ui,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<f32> {
        Some(measure_default_embed_placeholder_height(ui, embed, max_width, metrics))
    }

    fn paint_embed(
        &mut self,
        ui: &mut Ui,
        block_id: BlockId,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<ConversationAction> {
        paint_default_embed_placeholder(ui, block_id, embed, max_width, metrics)
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(super) struct LastLayoutSnapshot {
    pub full_rect: Rect,
    pub scroll_rect: Rect,
    pub column_rect: Option<Rect>,
    pub status_rect: Option<Rect>,
    pub status_rows: usize,
    pub status_elided: bool,
    pub jump_to_live_rect: Option<Rect>,
    pub jump_to_live_label: Option<&'static str>,
    pub actual_content_height: f32,
    pub loading_row_rect: Option<Rect>,
}

#[cfg(test)]
impl Default for LastLayoutSnapshot {
    fn default() -> Self {
        Self {
            full_rect: Rect::NOTHING,
            scroll_rect: Rect::NOTHING,
            column_rect: None,
            status_rect: None,
            status_rows: 0,
            status_elided: false,
            jump_to_live_rect: None,
            jump_to_live_label: None,
            actual_content_height: 0.0,
            loading_row_rect: None,
        }
    }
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
    why_strip: why_strip::WhyStripState,
    toggled_tool_runs: HashSet<BlockId>,
    cached_status: Option<CachedStatusGalley>,
    cached_loading_row: Option<CachedStatusGalley>,
    frame_counter: u64,
    last_rendered_app_frame: u64,
    last_embed_check_key: Option<(u64, u64)>,
    last_doc_has_embeds: bool,
    last_scroll_area_id: Option<egui::Id>,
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

struct ScrollViewportPassOutput {
    visible_block_count: usize,
    any_height_changed: bool,
    first_column_rect: Option<Rect>,
    #[cfg(test)]
    loading_row_rect: Option<Rect>,
    painted_y: f32,
    pre_viewport_anchor: Option<ScrollAnchor>,
    actual_scroll_y: f32,
    actual_content_height: f32,
    scrollbar_interacted: bool,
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
            why_strip: why_strip::WhyStripState::default(),
            toggled_tool_runs: HashSet::new(),
            cached_status: None,
            cached_loading_row: None,
            frame_counter: 0,
            last_rendered_app_frame: 0,
            last_embed_check_key: None,
            last_doc_has_embeds: false,
            last_scroll_area_id: None,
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

    #[cfg(test)]
    pub(crate) const fn top_reserve_height(&self) -> f32 {
        self.virtual_list.top_reserve_height()
    }

    #[cfg(test)]
    pub(crate) const fn last_loading_row_rect(&self) -> Option<Rect> {
        self.last_layout.loading_row_rect
    }

    #[cfg(test)]
    pub(super) const fn last_layout(&self) -> LastLayoutSnapshot {
        self.last_layout
    }

    #[cfg(test)]
    pub(crate) const fn last_scroll_rect(&self) -> Rect {
        self.last_layout.scroll_rect
    }

    #[cfg(test)]
    pub(crate) const fn last_jump_to_live_rect(&self) -> Option<Rect> {
        self.last_layout.jump_to_live_rect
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

    #[cfg(test)]
    #[must_use]
    pub const fn last_frame_shaped_galleys(&self) -> usize {
        self.last_frame_shaped_galleys
    }

    #[cfg(test)]
    #[must_use]
    pub const fn last_frame_offscreen_premeasures(&self) -> usize {
        self.last_frame_offscreen_premeasures
    }

    #[cfg(test)]
    #[must_use]
    pub(super) fn cached_block_galleys(&self, block_id: BlockId) -> Option<Arc<CachedBlockLayout>> {
        self.cache.peek(block_id)
    }

    #[cfg(test)]
    #[must_use]
    pub(super) fn cached_status_galley(&self) -> Option<Arc<egui::Galley>> {
        self.cached_status.as_ref().map(|entry| Arc::clone(&entry.galley))
    }

    /// Number of per-panel tool-run toggle overrides currently stored.
    #[cfg(test)]
    #[must_use]
    pub fn toggled_tool_run_count(&self) -> usize {
        self.toggled_tool_runs.len()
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
    #[allow(dead_code)]
    pub fn scroll_to_block(&mut self, block_id: BlockId, align: BlockAlign) -> ScrollToBlock {
        self.virtual_list.scroll_to_block(block_id, align)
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

    /// Smoothly animate to the first loaded block at the top of the viewport
    /// (or jump immediately under reduced motion).
    pub fn animate_to_loaded_top(&mut self) -> ScrollToBlock {
        self.virtual_list.animate_to_loaded_top()
    }

    /// Whether a scroll animation is currently pending or running.
    #[allow(dead_code)]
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
        let metrics = ConversationMetrics::for_view(full_rect.width(), options.zoom, theme::current_theme());
        let content_pad_y = metrics.scroll_pad_top + metrics.scroll_pad_bottom;
        let status_height = if options.show_status_line && doc.status.is_some() {
            metrics.status_height
        } else {
            0.0
        };
        let base_viewport_height = (full_rect.height() - status_height).max(1.0);
        let can_scroll_base =
            self.virtual_list.total_height() + content_pad_y > base_viewport_height + metrics.tail_threshold;
        let jump_strip_height = if can_scroll_base {
            (chrome::JUMP_TO_LIVE_STRIP_HEIGHT * metrics.zoom).min((base_viewport_height * 0.35).max(0.0))
        } else {
            0.0
        };
        let viewport_height = (base_viewport_height - jump_strip_height).max(1.0);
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

    /// Return whether a tool run block is currently expanded.
    #[must_use]
    pub fn is_tool_run_expanded(&self, block_id: BlockId, default_expanded: bool) -> bool {
        default_expanded ^ self.toggled_tool_runs.contains(&block_id)
    }

    /// Render `doc` using the default [`PlaceholderEmbedPainter`].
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
    pub fn show_with_embed_painter(
        &mut self,
        ui: &mut Ui,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        embed_painter: &mut dyn EmbedPainter,
    ) -> ConversationViewOutput {
        let pass_index = ui.ctx().current_pass_index();
        if pass_index == 0 {
            self.frame_counter = self.frame_counter.saturating_add(1);
            #[cfg(test)]
            {
                self.last_frame_shaped_galleys = 0;
                self.last_frame_offscreen_premeasures = 0;
            }
        }
        let frame = self.frame_counter;
        let atlas_epoch = crate::typeface::font_atlas_epoch(ui.ctx());
        let resolved_theme = theme::current_theme();
        let full_rect = ui.available_rect_before_wrap();
        let metrics = ConversationMetrics::for_view(full_rect.width(), options.zoom, resolved_theme)
            .with_italic_face(crate::typeface::has_italic_face(ui.ctx()));
        if self.cache.sync_atlas_epoch(atlas_epoch) {
            self.virtual_list.invalidate_all_measured(metrics.scroll_pad_top);
        }

        embed_painter.begin_frame(ui.ctx());
        embed_painter.set_document_revision(doc.revision);

        let content_pad_y = metrics.scroll_pad_top + metrics.scroll_pad_bottom;
        self.virtual_list.stage_history_inputs(options.history);
        let rects = self.prepare_frame_rects(ui, full_rect, doc, options, &metrics, embed_painter, content_pad_y);
        let scroll_rect = rects.scroll_rect;
        let column_width = rects.column_width;

        let mut actions = Vec::new();
        let viewport_height = scroll_rect.height().max(1.0);
        self.prepare_scroll_animation_for_frame(ui, viewport_height, content_pad_y, &metrics);
        let pass_out = self.run_scroll_viewport_pass(
            ui,
            &rects,
            column_width,
            frame,
            atlas_epoch,
            doc,
            options,
            &metrics,
            embed_painter,
            content_pad_y,
            &mut actions,
        );
        embed_painter.end_frame();

        if options.pointer_interactive {
            self.apply_pointer_tool_run_toggles(&actions, doc, metrics.scroll_pad_top);
        }
        self.virtual_list.flush_offsets(metrics.block_gap);
        let user_scroll_delta = pass_out.actual_scroll_y - pass_out.painted_y;
        self.virtual_list.finish_scroll_frame(ScrollFrameFinish {
            actual_scroll_y: pass_out.actual_scroll_y,
            painted_y: pass_out.painted_y,
            actual_content_height: pass_out.actual_content_height,
            viewport_height,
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

        let chrome = self.paint_frame_chrome(
            ui,
            rects.jump_strip_rect,
            rects.status_rect,
            atlas_epoch,
            doc,
            options,
            &metrics,
        );
        if needs_same_frame_discard && pass_index == 0 {
            ui.ctx().request_discard("conversation scroll anchor");
        } else if self.virtual_list.has_pending_scroll() {
            ui.ctx().request_repaint();
        }
        #[cfg(test)]
        self.record_test_layout(
            full_rect,
            scroll_rect,
            pass_out.first_column_rect,
            pass_out.loading_row_rect,
            chrome,
            pass_out.actual_content_height,
        );
        #[cfg(not(test))]
        let _ = (pass_out.first_column_rect, chrome);

        self.build_view_output(actions, pass_out.visible_block_count, &metrics, viewport_height)
    }

    fn apply_pointer_tool_run_toggles(
        &mut self,
        actions: &[ConversationAction],
        doc: &ConversationDocument,
        scroll_pad_top: f32,
    ) {
        self.apply_tool_run_toggles(actions, doc);
        for action in actions {
            if let ConversationAction::ToolRunToggled { block_id, .. } = action {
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
    ) -> ConversationViewOutput {
        ConversationViewOutput {
            actions,
            is_at_bottom: self.virtual_list.is_following_tail(),
            visible_block_count,
            total_height: self.virtual_list.total_height(),
            first_visible_block: self.virtual_list.first_visible_block(metrics.scroll_pad_top),
            request_older_history: self
                .virtual_list
                .should_prefetch_older(metrics.scroll_pad_top, viewport_height),
            visible_line_range: self
                .virtual_list
                .visible_line_range(metrics.scroll_pad_top, viewport_height),
            scroll_viewport_height: viewport_height,
            scroll_pad_top: metrics.scroll_pad_top,
            user_scrolled_this_frame: self.virtual_list.take_user_moved_scroll_this_frame(),
        }
    }

    fn prepare_scroll_animation_for_frame(
        &mut self,
        ui: &Ui,
        viewport_height: f32,
        content_pad_y: f32,
        metrics: &ConversationMetrics,
    ) {
        let now_secs = ui.input(|input| input.time);
        let reduced_motion = ui.style().animation_time <= 0.0;
        self.virtual_list
            .sync_viewport_height(viewport_height, metrics.scroll_pad_top);
        self.virtual_list.step_scroll_animation(
            now_secs,
            reduced_motion,
            viewport_height,
            content_pad_y,
            metrics.scroll_pad_top,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn run_scroll_viewport_pass(
        &mut self,
        ui: &mut Ui,
        rects: &frame::FrameRects,
        column_width: f32,
        frame: u64,
        atlas_epoch: u64,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
        embed_painter: &mut dyn EmbedPainter,
        content_pad_y: f32,
        actions: &mut Vec<ConversationAction>,
    ) -> ScrollViewportPassOutput {
        let scroll_rect = rects.scroll_rect;
        let viewport_height = scroll_rect.height().max(1.0);
        let full_w = scroll_rect.width().max(column_width);
        let mut visible_block_count = 0usize;
        let mut any_height_changed = false;
        let mut first_column_rect: Option<Rect> = None;
        #[cfg(test)]
        let mut loading_row_rect: Option<Rect> = None;
        let mut painted_y = 0.0_f32;
        let mut pre_viewport_anchor: Option<ScrollAnchor> = None;

        let scroll_out = ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(scroll_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(scroll_rect));
                let converged_y = self.converge_visible_heights_before_paint(
                    ui,
                    viewport_height,
                    full_w,
                    column_width,
                    frame,
                    doc,
                    options,
                    metrics,
                    embed_painter,
                    content_pad_y,
                );
                let scroll_override =
                    self.virtual_list
                        .take_scroll_override(viewport_height, content_pad_y, metrics.scroll_pad_top);
                painted_y = scroll_override.unwrap_or(converged_y);
                if !self.virtual_list.is_following_tail() && !self.virtual_list.has_active_pin() {
                    pre_viewport_anchor = self.virtual_list.capture_anchor_at_viewport(
                        painted_y,
                        viewport_height,
                        metrics.scroll_pad_top,
                    );
                }
                let scroll = build_vertical_scroll_area(ui, self.id_salt, options.pointer_interactive, scroll_override);
                scroll.show_viewport(ui, |ui, viewport| {
                    let vp = self.render_visible_viewport(
                        ui,
                        viewport,
                        scroll_rect.min.y,
                        full_w,
                        column_width,
                        frame,
                        atlas_epoch,
                        doc,
                        options,
                        metrics,
                        embed_painter,
                        actions,
                    );
                    visible_block_count = vp.visible_count;
                    any_height_changed = vp.any_height_changed;
                    first_column_rect = vp.first_column_rect;
                    #[cfg(test)]
                    {
                        loading_row_rect = vp.loading_row_rect;
                    }
                    self.reconcile_post_viewport_scroll_intent(ui, rects);
                })
            },
        );

        let scroll_area_id = scroll_out.inner.id;
        self.last_scroll_area_id = Some(scroll_area_id);
        let scrollbar_interacted = options.pointer_interactive
            && (self.virtual_list.is_animating() || self.virtual_list.applied_scroll_to_bottom_this_frame())
            && vertical_scrollbar_interacted(ui, scroll_area_id);

        ScrollViewportPassOutput {
            visible_block_count,
            any_height_changed,
            first_column_rect,
            #[cfg(test)]
            loading_row_rect,
            painted_y,
            pre_viewport_anchor,
            actual_scroll_y: scroll_out.inner.state.clamped_offset().y,
            actual_content_height: scroll_out.inner.content_size.y,
            scrollbar_interacted,
        }
    }

    fn apply_tool_run_toggles(&mut self, actions: &[ConversationAction], doc: &ConversationDocument) {
        for action in actions {
            if let ConversationAction::ToolRunToggled { block_id, .. } = action
                && !self.toggled_tool_runs.remove(block_id)
            {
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
                self.toggled_tool_runs.insert(*block_id);
            }
        }
    }

    #[cfg(test)]
    fn record_test_layout(
        &mut self,
        full_rect: Rect,
        scroll_rect: Rect,
        first_column_rect: Option<Rect>,
        loading_row_rect: Option<Rect>,
        chrome: FrameChromeState,
        actual_content_height: f32,
    ) {
        self.last_layout = LastLayoutSnapshot {
            full_rect,
            scroll_rect,
            column_rect: first_column_rect,
            status_rect: chrome.painted_status_rect,
            status_rows: chrome.status_rows,
            status_elided: chrome.status_elided,
            jump_to_live_rect: chrome.jump_rect,
            jump_to_live_label: chrome.jump_rect.map(|_| JUMP_TO_LIVE_LABEL),
            actual_content_height,
            loading_row_rect,
        };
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

/// Return `true` when the person pressed, clicked, or dragged the vertical
/// scrollbar (`d == 1`) of `scroll_area_id` during the current pass.
fn vertical_scrollbar_interacted(ui: &Ui, scroll_area_id: egui::Id) -> bool {
    let v_bar_id = scroll_area_id.with(1usize);
    ui.ctx().is_being_dragged(v_bar_id)
        || ui
            .ctx()
            .read_response(v_bar_id)
            .is_some_and(|resp| resp.is_pointer_button_down_on() || resp.dragged() || resp.clicked())
}
