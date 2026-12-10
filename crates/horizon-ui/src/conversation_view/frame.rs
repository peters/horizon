use egui::{Rect, Ui, pos2};
use horizon_conversation::{BlockId, ConversationDocument};

use super::chrome::{
    JUMP_TO_LIVE_STRIP_HEIGHT, TranscriptScrollIntent, classify_transcript_scroll_intent, paint_jump_to_live_strip,
    paint_status_line,
};
use super::style::ConversationMetrics;
use super::viewport::block_layout_cache_key;
use super::{ConversationView, ConversationViewOptions, EmbedPainter};

pub(super) struct FrameRects {
    pub(super) scroll_rect: Rect,
    pub(super) jump_strip_rect: Option<Rect>,
    pub(super) status_rect: Rect,
    pub(super) column_width: f32,
    scroll_intent: TranscriptScrollIntent,
    was_following_tail: bool,
    suppress_wheel_y: bool,
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug)]
pub(super) struct FrameChromeState {
    pub(super) jump_rect: Option<Rect>,
    pub(super) painted_status_rect: Option<Rect>,
    pub(super) status_rows: usize,
    pub(super) status_elided: bool,
}

impl ConversationView {
    pub(super) fn reconcile_post_viewport_scroll_intent(&mut self, ui: &Ui, rects: &FrameRects) {
        if rects.suppress_wheel_y {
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
            TranscriptScrollIntent::None | TranscriptScrollIntent::DownwardVertical => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_frame_rects(
        &mut self,
        ui: &Ui,
        full_rect: Rect,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
        embed_painter: &dyn EmbedPainter,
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
        let smooth_delta_y = ui.input(egui::InputState::smooth_scroll_delta).y;
        if executing_explicit_jump {
            self.virtual_list
                .set_ignoring_stale_wheel_coast(smooth_delta_y.abs() > 0.0);
        } else if self.virtual_list.ignoring_stale_wheel_coast() {
            let has_new_wheel_event = ui.input(|input| {
                input
                    .events
                    .iter()
                    .any(|event| matches!(event, egui::Event::MouseWheel { .. }))
            });
            if has_new_wheel_event || smooth_delta_y == 0.0 || !self.virtual_list.is_animating() {
                self.virtual_list.set_ignoring_stale_wheel_coast(false);
            }
        }
        let suppress_wheel_y = executing_explicit_jump || self.virtual_list.ignoring_stale_wheel_coast();
        let current_max_scroll =
            (self.virtual_list.total_height() + content_pad_y - base_scroll_rect.height().max(1.0)).max(0.0);
        let can_scroll_up =
            current_max_scroll > 1.0 && (self.virtual_list.scroll_offset_y() > 0.5 || self.virtual_list.is_animating());
        let scroll_intent = if options.pointer_interactive && !suppress_wheel_y {
            classify_transcript_scroll_intent(ui, base_scroll_rect, can_scroll_up)
        } else {
            TranscriptScrollIntent::None
        };
        match scroll_intent {
            TranscriptScrollIntent::UpwardVertical => {
                self.virtual_list.on_user_scroll_up();
            }
            TranscriptScrollIntent::DownwardVertical if self.virtual_list.is_animating() => {
                self.virtual_list.cancel_scroll_animation();
            }
            TranscriptScrollIntent::None
            | TranscriptScrollIntent::HorizontalDominant
            | TranscriptScrollIntent::DownwardVertical => {}
        }
        let inner_width = (base_scroll_rect.width() - metrics.scroll_pad_x * 2.0).max(80.0);
        let column_width = inner_width.min(metrics.max_column_width);
        let viewport_inputs =
            block_layout_cache_key(BlockId(0), 0, column_width, ui.ctx().pixels_per_point(), false, metrics).inputs;

        self.virtual_list.sync_document_with_embed_sizes(
            doc,
            viewport_inputs,
            options.hide_trailing_question,
            metrics,
            |asset| embed_painter.known_image_size(asset),
        );
        self.virtual_list.sync_expand_tool_runs_by_default(
            doc,
            options.expand_tool_runs_by_default,
            metrics.scroll_pad_top,
        );

        let can_scroll_base = self.virtual_list.total_height() + content_pad_y
            > base_scroll_rect.height().max(1.0) + metrics.tail_threshold;
        let jump_strip_height =
            if can_scroll_base && !self.virtual_list.is_following_tail() && !self.virtual_list.is_animating_to_bottom()
            {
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
            suppress_wheel_y,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_frame_chrome(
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
            && !self.virtual_list.is_animating_to_bottom()
        {
            let (clicked, rect) = paint_jump_to_live_strip(ui, strip_rect, metrics);
            jump_rect = Some(rect);
            if options.pointer_interactive && clicked {
                self.virtual_list.animate_to_latest();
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
