use std::sync::Arc;

use egui::Rect;
use horizon_conversation::BlockId;

use super::ConversationView;
use super::cache::CachedBlockLayout;
use super::chrome::JUMP_TO_LIVE_LABEL;
use super::frame::FrameChromeState;

#[derive(Clone, Copy, Debug)]
pub(crate) struct LastLayoutSnapshot {
    pub full_rect: Rect,
    pub scroll_rect: Rect,
    pub column_rect: Option<Rect>,
    pub status_rect: Option<Rect>,
    pub status_inner_rect: Option<Rect>,
    pub status_rows: usize,
    pub status_elided: bool,
    pub jump_to_live_rect: Option<Rect>,
    pub jump_to_live_label: Option<&'static str>,
    pub actual_content_height: f32,
    pub loading_row_rect: Option<Rect>,
}

impl Default for LastLayoutSnapshot {
    fn default() -> Self {
        Self {
            full_rect: Rect::NOTHING,
            scroll_rect: Rect::NOTHING,
            column_rect: None,
            status_rect: None,
            status_inner_rect: None,
            status_rows: 0,
            status_elided: false,
            jump_to_live_rect: None,
            jump_to_live_label: None,
            actual_content_height: 0.0,
            loading_row_rect: None,
        }
    }
}

impl ConversationView {
    pub(crate) const fn top_reserve_height(&self) -> f32 {
        self.virtual_list.top_reserve_height()
    }

    pub(crate) const fn last_loading_row_rect(&self) -> Option<Rect> {
        self.last_layout.loading_row_rect
    }

    pub(crate) const fn last_layout(&self) -> LastLayoutSnapshot {
        self.last_layout
    }

    pub(crate) const fn last_scroll_area_id_for_test(&self) -> Option<egui::Id> {
        self.last_scroll_area_id
    }

    pub(crate) const fn last_scroll_rect(&self) -> Rect {
        self.last_layout.scroll_rect
    }

    pub(crate) const fn last_jump_to_live_rect(&self) -> Option<Rect> {
        self.last_layout.jump_to_live_rect
    }

    #[must_use]
    pub const fn last_frame_shaped_galleys(&self) -> usize {
        self.last_frame_shaped_galleys
    }

    #[must_use]
    pub const fn last_frame_offscreen_premeasures(&self) -> usize {
        self.last_frame_offscreen_premeasures
    }

    #[must_use]
    pub(super) fn cached_block_galleys(&self, block_id: BlockId) -> Option<Arc<CachedBlockLayout>> {
        self.cache.peek(block_id)
    }

    #[must_use]
    pub(super) fn cached_status_galley(&self) -> Option<Arc<egui::Galley>> {
        self.cached_status.as_ref().map(|entry| Arc::clone(&entry.galley))
    }

    /// Number of per-panel tool-run toggle overrides currently stored.
    #[must_use]
    pub fn toggled_tool_run_count(&self) -> usize {
        self.toggled_tool_runs.len()
    }

    pub(super) fn outline_state(&self) -> &super::outline::TurnOutlineState {
        &self.outline
    }

    pub(super) fn outline_state_mut(&mut self) -> &mut super::outline::TurnOutlineState {
        &mut self.outline
    }

    pub(super) fn record_test_layout(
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
            status_inner_rect: chrome.painted_status_inner_rect,
            status_rows: chrome.status_rows,
            status_elided: chrome.status_elided,
            jump_to_live_rect: chrome.jump_rect,
            jump_to_live_label: chrome.jump_rect.map(|_| JUMP_TO_LIVE_LABEL),
            actual_content_height,
            loading_row_rect,
        };
    }
}
