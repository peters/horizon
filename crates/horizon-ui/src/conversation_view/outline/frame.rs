//! Calls of the turn outline from one frame of the conversation view.

use egui::{Rect, Ui};
use horizon_conversation::ConversationDocument;

use super::super::style::ConversationMetrics;
use super::super::{BlockAlign, ConversationView, ConversationViewOptions, ScrollToBlock};
use super::OutlineFrame;

impl ConversationView {
    pub(in crate::conversation_view) fn prepare_outline_for_frame(
        &mut self,
        ui: &Ui,
        doc: &ConversationDocument,
        scroll_rect: Rect,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
    ) {
        if metrics.wide.is_some() {
            self.outline
                .sync(doc, options.history.history_generation, self.virtual_list.slots());
            self.outline
                .consume_wheel_if_hovered(ui, scroll_rect, metrics, options.pointer_interactive);
        }
    }

    pub(in crate::conversation_view) fn show_outline_for_frame(
        &mut self,
        ui: &mut Ui,
        scroll_rect: Rect,
        atlas_epoch: u64,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
    ) -> bool {
        let frame = OutlineFrame {
            id_salt: self.id_salt,
            scroll_rect,
            first_visible_block: self.virtual_list.block_at_reading_line(metrics.scroll_pad_top),
            atlas_epoch,
            pointer_interactive: options.pointer_interactive,
            metrics,
        };
        let outline_out = self.outline.show(ui, &frame);
        if let Some(target_block) = outline_out.clicked_block
            && self.animate_scroll_to_block(target_block, BlockAlign::TopInset) == ScrollToBlock::Scheduled
        {
            ui.ctx().request_repaint();
        }
        outline_out.has_focus
    }
}
