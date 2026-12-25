//! Calls of the turn outline from one frame of the conversation view.

use egui::{Rect, Ui};
use horizon_conversation::{BlockBody, ConversationDocument};

use super::super::style::{ConversationMetrics, ViewColumns};
use super::super::{BlockAlign, ConversationView, ConversationViewOptions, HistoryExtentInput, ScrollToBlock};
use super::OutlineFrame;

/// Whether the conversation has a message of the person, so the outline has a
/// turn to list. The answer selects the width of the text, so it changes only
/// on proof:
///
/// - It stays set while the history grows and when a message leaves the loaded
///   part.
/// - An agent that prints its transcript again starts a new history generation
///   with the last page. The answer of the old generation stays until the new
///   one shows a message, or shows its agent text from the start without one.
#[derive(Default)]
pub(super) struct TurnPresence {
    /// `(revision, history_generation, older history is not loaded)` of the
    /// document that was examined last.
    key: Option<(u64, u64, bool)>,
    seen: bool,
    /// `seen` comes from an earlier history generation.
    carried: bool,
}

impl TurnPresence {
    fn observe(&mut self, doc: &ConversationDocument, history: HistoryExtentInput) -> bool {
        let is_part = history.has_more_above || history.loading_older;
        let key = (doc.revision, history.history_generation, is_part);
        if self.key != Some(key) {
            let same_history = self
                .key
                .is_some_and(|(_, generation, _)| generation == history.history_generation);
            self.carried = self.seen && (self.carried || !same_history);
            let has = |wanted: fn(&BlockBody) -> bool| doc.blocks.iter().any(|block| wanted(&block.body));
            if has(|body| matches!(body, BlockBody::Person(_))) {
                self.seen = true;
                self.carried = false;
            } else if self.carried && !is_part && has(|body| matches!(body, BlockBody::Agent(_))) {
                self.seen = false;
                self.carried = false;
            }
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
        history: HistoryExtentInput,
        view_width: f32,
        text_factor: f32,
    ) -> ViewColumns {
        let columns = ViewColumns::for_view(view_width, text_factor);
        if self.outline.turns.observe(doc, history) {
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
            at_end: self.virtual_list.is_following_tail(),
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

    /// The first row of the turn outline that the last frame showed in full.
    #[cfg(test)]
    pub(crate) fn first_outline_row_for_test(&self) -> Option<(horizon_conversation::BlockId, Rect)> {
        let (list, header) = (self.outline.last_outline_rect()?, self.outline.last_header_rect()?);
        let mut rows = self.outline.last_row_rects().iter();
        rows.find(|(_, _, rect)| rect.top() >= header.bottom() && rect.bottom() <= list.bottom())
            .map(|(block, _, rect)| (*block, *rect))
    }
}
