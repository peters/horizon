//! Virtualized egui renderer for [`horizon_conversation::ConversationDocument`].
//!
//! Renders structured conversation blocks in a centered 720 pt reading column
//! with per-block layout caching, follow-the-tail scrolling, scroll stability,
//! text selection, and pure-data interaction outputs (the widget never mutates
//! domain state).

mod blocks;
mod cache;
mod chrome;
mod code;
mod embed;
pub mod image_budget;
pub mod image_cache;
mod inline;
mod question;
pub mod style;
mod table;
mod tool_run;
mod virtual_list;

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
mod scroll_input_tests;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::sync::Arc;

use egui::scroll_area::ScrollSource;
use egui::{Align, Layout, Rect, ScrollArea, Sense, Ui, Vec2, pos2};
use horizon_conversation::{AssetRef, BlockId, ConversationDocument, Embed};

use crate::theme;

use blocks::{BlockRenderCtx, render_block};
use cache::{
    BlockLayoutCache, CachedBlockLayout, LayoutCacheKey, LayoutInputs, LayoutKeyParams, STYLE_FLAG_EXPANDED,
    TAG_BLOCK_LAYOUT,
};
#[cfg(test)]
use chrome::JUMP_TO_LIVE_LABEL;
#[cfg(test)]
pub(super) use chrome::lookup_or_layout_status_galley;
use chrome::{
    JUMP_TO_LIVE_STRIP_HEIGHT, TranscriptScrollIntent, classify_transcript_scroll_intent, paint_jump_to_live_strip,
    paint_status_line,
};
use embed::paint_default_embed_placeholder;
use inline::GalleyPool;
use style::ConversationMetrics;
use virtual_list::VirtualListState;

pub use cache::{DEFAULT_CACHE_CAPACITY, DEFAULT_CACHE_MAX_BYTES, LayoutCacheStats};

/// Maximum number of per-panel tool-run toggle overrides kept in memory.
pub const MAX_TOGGLED_TOOL_RUNS: usize = 256;

/// Configuration passed into [`ConversationView::show`].
#[derive(Clone, Copy, Debug)]
pub struct ConversationViewOptions {
    /// Canvas or panel zoom scale (`1.0` = 100 %).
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
}

impl Default for ConversationViewOptions {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            expand_tool_runs_by_default: false,
            show_status_line: true,
            hide_trailing_question: false,
            pointer_interactive: true,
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
}

/// Extension point for painting [`Embed`] blocks (for example decoded images).
pub trait EmbedPainter {
    /// Called once at the start of each conversation frame before visible blocks render.
    fn begin_frame(&mut self, _ctx: &egui::Context) {}

    /// Notify the embed painter of the current document revision so transient
    /// missing-file failures can be re-probed off the UI thread when the
    /// document advances.
    fn set_document_revision(&mut self, _revision: u64) {}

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

struct FrameRects {
    scroll_rect: Rect,
    jump_strip_rect: Option<Rect>,
    status_rect: Rect,
    column_width: f32,
    scroll_intent: TranscriptScrollIntent,
    was_following_tail: bool,
    executing_explicit_jump: bool,
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug)]
struct FrameChromeState {
    jump_rect: Option<Rect>,
    painted_status_rect: Option<Rect>,
    status_rows: usize,
    status_elided: bool,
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
    toggled_tool_runs: HashSet<BlockId>,
    cached_status: Option<CachedStatusGalley>,
    frame_counter: u64,
    last_rendered_app_frame: u64,
    last_embed_check_revision: u64,
    last_doc_has_embeds: bool,
    #[cfg(test)]
    last_frame_shaped_galleys: usize,
    #[cfg(test)]
    last_layout: LastLayoutSnapshot,
}

impl Default for ConversationView {
    fn default() -> Self {
        Self::new(0)
    }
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
            toggled_tool_runs: HashSet::new(),
            cached_status: None,
            frame_counter: 0,
            last_rendered_app_frame: 0,
            last_embed_check_revision: 0,
            last_doc_has_embeds: false,
            #[cfg(test)]
            last_frame_shaped_galleys: 0,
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
    }

    /// Return whether `doc` contains any embed nodes, caching the result per
    /// `doc.revision` so idle frames do O(1) work with zero allocations.
    pub fn document_has_embeds(&mut self, doc: &ConversationDocument) -> bool {
        if self.last_embed_check_revision != doc.revision {
            self.last_embed_check_revision = doc.revision;
            self.last_doc_has_embeds = doc.has_embeds();
        }
        self.last_doc_has_embeds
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

    /// Programmatically set the vertical scroll offset (for tests or restored state).
    #[allow(dead_code)]
    pub fn set_scroll_offset_y(&mut self, offset: f32) {
        self.virtual_list.set_scroll_offset_y(offset);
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
        self.frame_counter = self.frame_counter.saturating_add(1);
        #[cfg(test)]
        {
            self.last_frame_shaped_galleys = 0;
        }
        let frame = self.frame_counter;
        let atlas_epoch = crate::typeface::font_atlas_epoch(ui.ctx());
        self.cache.sync_atlas_epoch(atlas_epoch);
        let resolved_theme = theme::current_theme();
        let metrics = ConversationMetrics::for_zoom(options.zoom, resolved_theme);
        let full_rect = ui.available_rect_before_wrap();

        let content_pad_y = metrics.scroll_pad_top + metrics.scroll_pad_bottom;
        let rects = self.prepare_frame_rects(ui, full_rect, doc, options, &metrics, content_pad_y);
        let scroll_rect = rects.scroll_rect;
        let column_width = rects.column_width;

        let mut actions = Vec::new();
        let mut visible_block_count = 0usize;
        let mut above_height_delta = 0.0_f32;
        let mut first_column_rect: Option<Rect> = None;
        let viewport_height = scroll_rect.height().max(1.0);
        self.virtual_list.sync_viewport_height(viewport_height);
        let scroll_override = self.virtual_list.take_scroll_override(viewport_height, content_pad_y);

        embed_painter.begin_frame(ui.ctx());
        embed_painter.set_document_revision(doc.revision);
        let scroll_out = ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(scroll_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(scroll_rect));
                let scroll = build_vertical_scroll_area(ui, self.id_salt, options.pointer_interactive, scroll_override);
                scroll.show_viewport(ui, |ui, viewport| {
                    let (count, delta, col_rect) = self.render_visible_viewport(
                        ui,
                        viewport,
                        scroll_rect.width().max(column_width),
                        column_width,
                        frame,
                        doc,
                        options,
                        &metrics,
                        embed_painter,
                        &mut actions,
                    );
                    visible_block_count = count;
                    above_height_delta = delta;
                    first_column_rect = col_rect;
                    self.reconcile_post_viewport_scroll_intent(ui, &rects);
                })
            },
        );
        embed_painter.end_frame();

        if options.pointer_interactive {
            self.apply_tool_run_toggles(&actions, doc);
        }
        self.virtual_list.flush_offsets(metrics.block_gap);
        self.virtual_list.finish_scroll_frame(
            scroll_out.inner.state.clamped_offset().y,
            scroll_out.inner.content_size.y,
            viewport_height,
            content_pad_y,
            above_height_delta,
            metrics.tail_threshold,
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
        if self.virtual_list.has_pending_scroll() {
            ui.ctx().request_repaint();
        }
        #[cfg(test)]
        self.record_test_layout(full_rect, scroll_rect, first_column_rect, chrome);
        #[cfg(not(test))]
        let _ = (first_column_rect, chrome);

        ConversationViewOutput {
            actions,
            is_at_bottom: self.virtual_list.is_following_tail(),
            visible_block_count,
            total_height: self.virtual_list.total_height(),
        }
    }

    fn reconcile_post_viewport_scroll_intent(&mut self, ui: &Ui, rects: &FrameRects) {
        if rects.executing_explicit_jump {
            ui.input_mut(|input| {
                input.smooth_scroll_delta.y = 0.0;
            });
            return;
        }
        match rects.scroll_intent {
            TranscriptScrollIntent::HorizontalDominant => {
                ui.input_mut(|input| {
                    input.smooth_scroll_delta.y = 0.0;
                });
            }
            TranscriptScrollIntent::UpwardVertical => {
                let remaining_y = ui.input(egui::InputState::smooth_scroll_delta).y;
                if remaining_y <= 0.0 {
                    self.virtual_list.cancel_user_scroll_up(rects.was_following_tail);
                }
            }
            TranscriptScrollIntent::None => {}
        }
    }

    fn prepare_frame_rects(
        &mut self,
        ui: &Ui,
        full_rect: Rect,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
        content_pad_y: f32,
    ) -> FrameRects {
        let status_height = if options.show_status_line && doc.status.is_some() {
            metrics.status_height
        } else {
            0.0
        };
        let base_scroll_rect = Rect::from_min_max(
            full_rect.min,
            pos2(full_rect.max.x, (full_rect.max.y - status_height).max(full_rect.min.y)),
        );
        let was_following_tail = self.virtual_list.is_following_tail();
        let executing_explicit_jump = self.virtual_list.take_pending_explicit_jump();
        let current_max_scroll =
            (self.virtual_list.total_height() + content_pad_y - base_scroll_rect.height().max(1.0)).max(0.0);
        let can_scroll_up = current_max_scroll > 1.0 && self.virtual_list.scroll_offset_y() > 0.5;
        let scroll_intent = if options.pointer_interactive && !executing_explicit_jump {
            classify_transcript_scroll_intent(ui, base_scroll_rect, can_scroll_up)
        } else {
            TranscriptScrollIntent::None
        };
        if scroll_intent == TranscriptScrollIntent::UpwardVertical {
            self.virtual_list.on_user_scroll_up();
        }
        let inner_width = (base_scroll_rect.width() - metrics.scroll_pad_x * 2.0).max(80.0);
        let column_width = inner_width.min(metrics.max_column_width);
        let viewport_inputs =
            block_layout_cache_key(BlockId(0), 0, column_width, ui.ctx().pixels_per_point(), false, metrics).inputs;

        self.virtual_list
            .sync_document(doc, viewport_inputs, options.hide_trailing_question, metrics);

        let can_scroll_base = self.virtual_list.total_height() + content_pad_y
            > base_scroll_rect.height().max(1.0) + metrics.tail_threshold;
        let jump_strip_height = if can_scroll_base && !self.virtual_list.is_following_tail() {
            (JUMP_TO_LIVE_STRIP_HEIGHT * metrics.zoom).min((base_scroll_rect.height() * 0.35).max(0.0))
        } else {
            0.0
        };
        let (scroll_rect, jump_strip_rect, status_rect) = split_view_rects(full_rect, jump_strip_height, status_height);
        FrameRects {
            scroll_rect,
            jump_strip_rect,
            status_rect,
            column_width,
            scroll_intent,
            was_following_tail,
            executing_explicit_jump,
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

    #[allow(clippy::too_many_arguments)]
    fn paint_frame_chrome(
        &mut self,
        ui: &mut Ui,
        jump_strip_rect: Option<Rect>,
        status_rect: Rect,
        atlas_epoch: u64,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
    ) -> FrameChromeState {
        let mut jump_rect = None;
        if let Some(strip_rect) = jump_strip_rect
            && !self.virtual_list.is_following_tail()
        {
            let (clicked, rect) = paint_jump_to_live_strip(ui, strip_rect, metrics);
            jump_rect = Some(rect);
            if options.pointer_interactive && clicked {
                self.virtual_list.jump_to_latest();
            }
        }

        let mut painted_status_rect = None;
        let mut status_rows = 0usize;
        let mut status_elided = false;
        if let Some(status) = &doc.status
            && options.show_status_line
            && status_rect.height() >= 1.0
        {
            let (rows, elided) =
                paint_status_line(ui, status_rect, status, atlas_epoch, metrics, &mut self.cached_status);
            painted_status_rect = Some(status_rect);
            status_rows = rows;
            status_elided = elided;
        }

        FrameChromeState {
            jump_rect,
            painted_status_rect,
            status_rows,
            status_elided,
        }
    }

    #[cfg(test)]
    fn record_test_layout(
        &mut self,
        full_rect: Rect,
        scroll_rect: Rect,
        first_column_rect: Option<Rect>,
        chrome: FrameChromeState,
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
        };
    }

    #[allow(clippy::too_many_arguments)]
    fn render_visible_viewport(
        &mut self,
        ui: &mut Ui,
        viewport: Rect,
        full_w: f32,
        column_width: f32,
        frame: u64,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
        embed_painter: &mut dyn EmbedPainter,
        actions: &mut Vec<ConversationAction>,
    ) -> (usize, f32, Option<Rect>) {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let total_height = self.virtual_list.total_height();
        ui.allocate_exact_size(Vec2::new(full_w, metrics.scroll_pad_top), Sense::hover());

        let adj_min_y = (viewport.min.y - metrics.scroll_pad_top).max(0.0);
        let adj_max_y = (viewport.max.y - metrics.scroll_pad_top).max(adj_min_y);
        let visible = self.virtual_list.visible_range(adj_min_y, adj_max_y, metrics.overscan);
        let visible_count = visible.len();

        let top_spacer = self
            .virtual_list
            .slots()
            .get(visible.start)
            .map_or(0.0, |slot| slot.y_start);
        if top_spacer > 0.0 {
            ui.allocate_exact_size(Vec2::new(full_w, top_spacer), Sense::hover());
        }

        let side_margin = ((full_w - column_width) * 0.5).max(metrics.scroll_pad_x);
        let mut rendered_bottom = top_spacer;
        let mut above_height_delta = 0.0_f32;
        let mut first_column_rect: Option<Rect> = None;

        let pixels_per_point = ui.ctx().pixels_per_point();

        for idx in visible {
            let Some(block) = doc.blocks.get(idx) else {
                continue;
            };
            let Some(slot) = self.virtual_list.slots().get(idx).copied() else {
                continue;
            };
            if options.hide_trailing_question
                && idx + 1 == doc.blocks.len()
                && matches!(block.body, horizon_conversation::BlockBody::Question(_))
            {
                rendered_bottom = slot.y_start;
                continue;
            }
            if idx > 0 && rendered_bottom > top_spacer {
                ui.allocate_exact_size(Vec2::new(full_w, metrics.block_gap), Sense::hover());
            }

            let expanded = self.is_tool_run_expanded(block.id, options.expand_tool_runs_by_default);
            let cache_key = block_layout_cache_key(
                block.id,
                slot.content_hash,
                column_width,
                pixels_per_point,
                expanded,
                metrics,
            );

            let cached_hit = self.cache.get(&cache_key, frame);
            let streaming_prev = if cached_hit.is_none() {
                self.cache.get_for_streaming_reuse(&cache_key)
            } else {
                None
            };
            let mut pool = match (&cached_hit, &streaming_prev) {
                (Some(cached), _) => GalleyPool::hit(&cached.galleys),
                (None, Some(prev)) => GalleyPool::miss_with_reuse(&prev.galleys),
                (None, None) => GalleyPool::miss(),
            };

            let mut block_col_rect = None;
            let block_resp = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                ui.add_space(side_margin);
                let col_resp = ui.vertical(|ui| {
                    ui.set_width(column_width);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let mut render_ctx = BlockRenderCtx {
                        block_id: block.id,
                        column_width,
                        metrics,
                        tool_expanded: expanded,
                        pool: &mut pool,
                        embed_painter,
                        actions,
                    };
                    render_block(ui, block, &mut render_ctx);
                });
                block_col_rect = Some(col_resp.response.rect);
            });
            if first_column_rect.is_none() {
                first_column_rect = block_col_rect;
            }

            #[cfg(test)]
            {
                self.last_frame_shaped_galleys = self.last_frame_shaped_galleys.saturating_add(pool.shaped_count());
            }
            if let Some(galleys) = pool.into_galleys() {
                self.cache.insert(cache_key, CachedBlockLayout { galleys }, frame);
            }

            let measured_h = block_resp.response.rect.height();
            above_height_delta += self.virtual_list.record_measured_height(idx, measured_h, adj_min_y);
            rendered_bottom = slot.y_start + measured_h;
        }

        self.cache.trim_to_budget(frame);

        let remaining = (total_height - rendered_bottom).max(0.0) + metrics.scroll_pad_bottom;
        if remaining > 0.0 {
            ui.allocate_exact_size(Vec2::new(full_w, remaining), Sense::hover());
        }

        (visible_count, above_height_delta, first_column_rect)
    }
}

fn block_layout_cache_key(
    block_id: BlockId,
    content_hash: u64,
    column_width: f32,
    pixels_per_point: f32,
    expanded: bool,
    metrics: &ConversationMetrics,
) -> LayoutCacheKey {
    let body_font = metrics.body_font();
    LayoutCacheKey {
        block_id,
        inputs: LayoutInputs::from_params(LayoutKeyParams {
            tag: TAG_BLOCK_LAYOUT,
            content_hash,
            wrap_width: column_width,
            font: &body_font,
            line_height: metrics.body_line_height,
            text_color: theme::FG(),
            bg_color: theme::BG(),
            theme: metrics.theme,
            zoom: metrics.zoom,
            pixels_per_point,
            indent: 0.0,
            marker_width: 0.0,
            style_flags: if expanded { STYLE_FLAG_EXPANDED } else { 0 },
        }),
    }
}

fn build_vertical_scroll_area(
    ui: &mut Ui,
    id_salt: u64,
    pointer_interactive: bool,
    scroll_override: Option<f32>,
) -> ScrollArea {
    ui.spacing_mut().scroll.kinetic.rubber_band = false;
    let scroll_source = if pointer_interactive {
        ScrollSource::SCROLL_BAR | ScrollSource::MOUSE_WHEEL
    } else {
        ScrollSource::NONE
    };
    let mut scroll = ScrollArea::vertical()
        .id_salt(("horizon_conversation_scroll", id_salt))
        .auto_shrink([false, false])
        .animated(false)
        .scroll_source(scroll_source);
    if let Some(offset) = scroll_override {
        scroll = scroll.vertical_scroll_offset(offset);
    }
    scroll
}

fn split_view_rects(full_rect: Rect, jump_strip_height: f32, status_height: f32) -> (Rect, Option<Rect>, Rect) {
    let status_top = (full_rect.max.y - status_height).max(full_rect.min.y);
    let scroll_bottom = (status_top - jump_strip_height).max(full_rect.min.y);
    let scroll_rect = Rect::from_min_max(full_rect.min, pos2(full_rect.max.x, scroll_bottom));
    let jump_strip_rect = (jump_strip_height >= 1.0 && status_top > scroll_bottom)
        .then(|| Rect::from_min_max(pos2(full_rect.min.x, scroll_bottom), pos2(full_rect.max.x, status_top)));
    let status_rect = Rect::from_min_max(pos2(full_rect.min.x, status_top), full_rect.max);
    (scroll_rect, jump_strip_rect, status_rect)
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
