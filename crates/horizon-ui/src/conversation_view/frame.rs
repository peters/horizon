use std::time::Duration;

use egui::{MouseWheelSource, Rect, Response, Ui, pos2};
use horizon_conversation::{BlockId, ConversationDocument};

use super::chrome::{
    JUMP_DIVIDER_WIDTH, TranscriptScrollIntent, classify_transcript_scroll_intent, jump_strip_height,
    paint_jump_to_live_strip, paint_status_line,
};
use super::style::ConversationMetrics;
use super::viewport::{ScrollViewportPassOutput, block_layout_cache_key, scroll_viewport_height};
use super::{ConversationView, ConversationViewOptions, EmbedPainter};

pub(super) struct FrameRects {
    pub(super) scroll_rect: Rect,
    pub(super) jump_strip_rect: Option<Rect>,
    pub(super) status_rect: Rect,
    pub(super) column_width: f32,
    scroll_intent: TranscriptScrollIntent,
    was_following_tail: bool,
    suppress_wheel_y: bool,
    pub(super) bar_held: bool,
}

impl FrameRects {
    pub(super) fn strip_height_on_scroll_down(&self, ui: &Ui, scroll_delta: f32) -> Option<f32> {
        // A held scroll bar keeps the strip open.
        let strip = self.jump_strip_rect.filter(|_| !self.bar_held)?;
        // A taller panel can leave the list at its limit. In that case the
        // wheel delta is still available unless a nested area took it.
        let down_at_limit = self.scroll_intent == TranscriptScrollIntent::DownwardVertical
            && ui.input(egui::InputState::smooth_scroll_delta).y < 0.0
            && ui.rect_contains_pointer(self.scroll_rect);
        (scroll_delta > 0.0 || down_at_limit).then(|| strip.height())
    }
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug)]
pub(super) struct FrameChromeState {
    pub(super) jump_rect: Option<Rect>,
    pub(super) painted_status_rect: Option<Rect>,
    #[cfg(test)]
    pub(super) painted_status_inner_rect: Option<Rect>,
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

    /// The vertical scroll bar while the person holds it. The frame of the release is a
    /// part of this, because egui moves the text to the pointer in that frame too.
    fn held_scroll_bar(&self, ui: &Ui) -> Option<Response> {
        let bar = ui.ctx().read_response(self.last_scroll_area_id?.with(1usize))?;
        bar.interact_pointer_pos().is_some().then_some(bar)
    }

    /// Correct the offset that egui gives for a held scroll bar. Returns whether it did.
    ///
    /// egui maps the pointer to an offset again in each frame of a drag, so a new
    /// total height alone moves its offset. Only a moved or pressed pointer scrolls.
    ///
    /// A press that ended the wait for older history took the thumb at the top of the
    /// bar, but the text is at the loaded top. This drag moves the text from there.
    /// The press itself does not move the text up, also when a page arrives in its frame.
    /// A press lower on the bar goes to that place.
    pub(super) fn correct_offset_of_held_thumb(&mut self, ui: &Ui, pass: &mut ScrollViewportPassOutput) -> bool {
        let Some(bar) = self.held_scroll_bar(ui) else {
            self.virtual_list.bar_ended_wait = false;
            return false;
        };
        let (pressed, delta) = ui.input(|input| (input.pointer.any_pressed(), input.pointer.delta()));
        if self.virtual_list.bar_ended_wait {
            pass.actual_scroll_y = if pressed {
                pass.actual_scroll_y.max(pass.painted_y)
            } else {
                pass.painted_y + delta.y * pass.actual_content_height / bar.rect.height()
            };
            pass.actual_scroll_y = pass.actual_scroll_y.max(self.virtual_list.top_reserve_height());
            return true;
        }
        let still = pass.visible_block_count > 0
            && (pass.actual_scroll_y - pass.painted_y).abs() > 0.5
            && !pressed
            && delta == egui::Vec2::ZERO;
        if still {
            pass.actual_scroll_y = pass.painted_y;
        }
        still
    }

    fn can_scroll_or_page_up(&self, max_scroll: f32, options: &ConversationViewOptions) -> bool {
        if max_scroll <= 1.0 {
            return options.history_paging_supported && options.history.has_more_above;
        }
        self.virtual_list.scroll_offset_y() > 0.5 || self.virtual_list.is_animating()
    }

    /// End a jump when the person takes the scroll bar. A press on the transcript ends
    /// only a jump to the top, and then shows the oldest loaded message, because the
    /// view can rest above the loaded text.
    fn end_jump_on_press(&mut self, ui: &Ui, scroll_rect: Rect, bar_held: bool) {
        if bar_held {
            self.virtual_list.bar_ended_wait = self.virtual_list.is_waiting_for_history();
            self.virtual_list.cancel_scroll_animation();
        } else if self.virtual_list.is_going_to_top()
            && ui.input(|input| {
                input.pointer.primary_pressed()
                    && input
                        .pointer
                        .interact_pos()
                        .is_some_and(|pos| scroll_rect.contains(pos))
            })
        {
            let _ = self.virtual_list.scroll_to_loaded_top();
        }
    }

    /// Record what the caller gave for this frame before the layout uses it.
    pub(super) fn stage_frame_inputs(
        &mut self,
        ui: &Ui,
        full_rect: Rect,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: ConversationMetrics,
    ) {
        if let Some(left) = self.place_hold.note_frame(metrics, ui.input(|input| input.time)) {
            ui.ctx().request_repaint_after(Duration::from_secs_f64(left));
        }
        self.virtual_list
            .note_panel_height(options.panel_height.unwrap_or(full_rect.height()));
        self.virtual_list.note_list_top(options.list_top);
        self.virtual_list.note_list_end(options.list_end);
        self.virtual_list.stage_history_inputs(options.history);
        self.virtual_list
            .note_history_paging_supported(options.history_paging_supported && !options.history_stalled);
        self.keep_toggled_tool_runs(doc);
        self.keep_selection(ui, doc, options);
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
        let (base_scroll_rect, _, _) = split_view_rects(full_rect, 0.0, status_height);
        let was_following_tail = self.virtual_list.is_following_tail();
        let executing_explicit_jump = self.virtual_list.take_pending_explicit_jump();
        let bar_held = self.held_scroll_bar(ui).is_some();
        // The bar decides while the person holds it, so an earlier wheel movement ends there.
        if executing_explicit_jump || bar_held {
            self.ignoring_wheel_coast = true;
        } else if self.ignoring_wheel_coast && has_new_wheel_event(ui) {
            self.ignoring_wheel_coast = false;
        }
        let suppress_wheel_y = self.ignoring_wheel_coast;
        let base_viewport_height = scroll_viewport_height(base_scroll_rect);
        let current_max_scroll = (self.virtual_list.total_height() + content_pad_y - base_viewport_height).max(0.0);
        let can_scroll_up = self.can_scroll_or_page_up(current_max_scroll, &options);
        let outline_wheel_rect = self.outline.wheel_rect(base_scroll_rect, metrics);
        let scroll_intent = if options.pointer_interactive && !suppress_wheel_y {
            classify_transcript_scroll_intent(ui, base_scroll_rect, outline_wheel_rect, can_scroll_up)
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
        if options.pointer_interactive && self.virtual_list.is_animating() {
            self.end_jump_on_press(ui, base_scroll_rect, bar_held);
        }
        let column_width = metrics.column_width;
        let viewport_inputs = block_layout_cache_key(
            BlockId(0),
            0,
            column_width,
            ui.ctx().pixels_per_point(),
            false,
            options.lane_rows,
            metrics,
        )
        .inputs;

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

        // Opening a group can make a short page scrollable. Measure it before
        // allocating Jump to live so the first frame uses the final viewport.
        let opening = self.measure_opening_group(ui, base_scroll_rect.width(), doc, options, metrics, embed_painter);
        let can_scroll_base =
            self.virtual_list.total_height() + content_pad_y > base_viewport_height + metrics.tail_threshold;
        // The strip changes the length of the scroll bar, and egui then gives the same
        // pointer another place in the text. So the strip waits for the release.
        if !bar_held {
            self.jump_strip_open = can_scroll_base
                && !self.virtual_list.is_following_tail()
                && !self.virtual_list.is_animating_to_bottom();
        }
        let jump_strip_height = if self.jump_strip_open {
            jump_strip_height(base_scroll_rect.height(), metrics.zoom)
        } else {
            0.0
        };
        let (scroll_rect, jump_strip_rect, status_rect) = split_view_rects(full_rect, jump_strip_height, status_height);
        if let Some(bottom) = opening {
            self.virtual_list
                .reveal_opened_group(bottom, visible_text_height(scroll_rect, jump_strip_rect));
        }
        self.prepare_outline_for_frame(ui, doc, scroll_rect, options, metrics);
        FrameRects {
            scroll_rect,
            jump_strip_rect,
            status_rect,
            column_width,
            scroll_intent,
            was_following_tail,
            suppress_wheel_y,
            bar_held,
        }
    }

    pub(super) fn paint_frame_chrome(
        &mut self,
        ui: &mut Ui,
        rects: &FrameRects,
        atlas_epoch: u64,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
    ) -> FrameChromeState {
        let mut jump_rect = None;
        if let Some(strip_rect) = rects.jump_strip_rect
            && !self.virtual_list.is_following_tail()
            && !self.virtual_list.is_animating_to_bottom()
            && let Some((clicked, rect)) = paint_jump_to_live_strip(ui, strip_rect, metrics)
        {
            jump_rect = Some(rect);
            if options.pointer_interactive && clicked {
                self.note_navigation();
                self.virtual_list.animate_to_latest();
            }
        }

        let mut status_rect = rects.status_rect;
        let mut painted_status_rect = None;
        #[cfg(test)]
        let mut painted_status_inner_rect = None;
        let mut status_rows = 0usize;
        let mut status_elided = false;
        if let Some(status) = &doc.status
            && options.show_status_line
            && status_rect.height() >= 1.0
        {
            if rects.scroll_rect.height() <= 0.0 && options.status_top_padding > 0.0 {
                let missing = (metrics.status_height - status_rect.height()).max(0.0);
                status_rect.min.y -= missing.min(options.status_top_padding);
            }
            let (rows, elided, inner_rect) =
                paint_status_line(ui, status_rect, status, atlas_epoch, metrics, &mut self.cached_status);
            painted_status_rect = Some(status_rect);
            #[cfg(test)]
            {
                painted_status_inner_rect = inner_rect;
            }
            #[cfg(not(test))]
            let _ = inner_rect;
            status_rows = rows;
            status_elided = elided;
        }

        FrameChromeState {
            jump_rect,
            painted_status_rect,
            #[cfg(test)]
            painted_status_inner_rect,
            status_rows,
            status_elided,
        }
    }
}

fn visible_text_height(scroll: Rect, jump_strip: Option<Rect>) -> f32 {
    // The divider is centered on the upper edge of the strip.
    let edge = jump_strip.map_or(0.0, |_| JUMP_DIVIDER_WIDTH * 0.5);
    scroll_viewport_height(scroll) - edge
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

/// Whether this frame has a wheel event that the person made. The momentum that
/// macOS sends after the fingers left the trackpad is not one.
fn has_new_wheel_event(ui: &Ui) -> bool {
    ui.input(|input| {
        input.events.iter().any(
            |event| matches!(event, egui::Event::MouseWheel { source, .. } if *source != MouseWheelSource::Momentum),
        )
    })
}

#[cfg(test)]
mod tests {
    use egui::{Context, Pos2, RawInput, Rect, Vec2};
    use horizon_conversation::{
        Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node, StatusLine,
    };

    use super::*;
    use crate::conversation_view::PlaceholderEmbedPainter;
    use crate::test_egui::{DiscardTextures as _, with_theme};
    use crate::theme::ResolvedTheme;

    #[test]
    fn prepare_frame_rects_keeps_full_rect_width_and_uses_metrics_column_width() {
        let _guard = with_theme(ResolvedTheme::Dark);
        let ctx = Context::default();
        let doc = ConversationDocument::from_parts(
            true,
            vec![Block {
                id: BlockId::new(1),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                    text: "Tide gauge reading.".to_owned(),
                    style: InlineStyle::NONE,
                    link: None,
                }])]),
            }],
            Some(StatusLine {
                text: "Working...".to_owned(),
            }),
            1,
            Vec::new(),
        );
        let options = ConversationViewOptions::default();
        let painter = PlaceholderEmbedPainter;

        for width in [476.0_f32, 700.0, 936.0, 1280.0] {
            let full_rect = Rect::from_min_size(pos2(12.0, 24.0), Vec2::new(width, 400.0));
            let metrics = ConversationMetrics::for_view(full_rect.width(), options.zoom, ResolvedTheme::Dark);
            let mut view = ConversationView::new(77);
            let mut rects_out = None;
            let _ = ctx
                .run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width + 40.0, 500.0))),
                        ..RawInput::default()
                    },
                    |ui| {
                        let content_pad_y = metrics.scroll_pad_top + metrics.scroll_pad_bottom;
                        rects_out = Some(view.prepare_frame_rects(
                            ui,
                            full_rect,
                            &doc,
                            options,
                            &metrics,
                            &painter,
                            content_pad_y,
                        ));
                    },
                )
                .discard_textures();
            let rects = rects_out.expect("frame rects");
            assert_eq!(rects.scroll_rect.min.x, full_rect.min.x);
            assert_eq!(rects.scroll_rect.max.x, full_rect.max.x);
            assert_eq!(rects.scroll_rect.width(), full_rect.width());
            assert_eq!(rects.status_rect.width(), full_rect.width());
            assert_eq!(rects.column_width, metrics.column_width);
        }
    }
}
