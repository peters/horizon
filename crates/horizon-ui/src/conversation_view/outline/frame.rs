//! Calls of the turn outline from one frame of the conversation view.

use egui::{Rect, Ui};
use horizon_conversation::{BlockBody, ConversationDocument};

use super::super::style::{ConversationMetrics, ViewColumns};
use super::super::{BlockAlign, ConversationView, ConversationViewOptions, ScrollToBlock};
use super::OutlineFrame;

/// Whether the loaded history has had a message of the person. It stays set
/// while the history grows, so a message that leaves the loaded part does not
/// change the width of the text. A new history generation starts again.
#[derive(Default)]
pub(super) struct TurnPresence {
    /// `(revision, history_generation)` of the document that was examined last.
    key: Option<(u64, u64)>,
    seen: bool,
}

impl TurnPresence {
    fn observe(&mut self, doc: &ConversationDocument, history_generation: u64) -> bool {
        let key = (doc.revision, history_generation);
        if self.key != Some(key) {
            let same_history = self.key.is_some_and(|(_, generation)| generation == history_generation);
            self.seen = (self.seen && same_history)
                || doc
                    .blocks
                    .iter()
                    .any(|block| matches!(block.body, BlockBody::Person(_)));
            self.key = Some(key);
        }
        self.seen
    }
}

impl ConversationView {
    /// Horizontal geometry of this view while it shows `doc`. Without a message
    /// of the person the outline has no rows, so the text gets its space.
    pub fn columns_for_document(
        &mut self,
        doc: &ConversationDocument,
        history_generation: u64,
        view_width: f32,
        text_factor: f32,
    ) -> ViewColumns {
        let columns = ViewColumns::for_view(view_width, text_factor);
        if self.outline.turns.observe(doc, history_generation) {
            columns
        } else {
            columns.without_outline()
        }
    }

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
