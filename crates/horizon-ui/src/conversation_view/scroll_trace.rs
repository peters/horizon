//! One trace event for each frame, so a run of the real application can measure
//! how the text moves on the screen. `RUST_LOG=horizon::conversation_scroll=trace`
//! turns it on. An event holds positions and content hashes, and no text.

use std::fmt::Write as _;

use egui::{Event, Rect, Ui};
use horizon_conversation::ConversationDocument;

use super::ConversationView;

const TARGET: &str = "horizon::conversation_scroll";
/// Visible messages in one event. A reader sees fewer at the usual text sizes.
const MAX_BLOCKS: usize = 24;

impl ConversationView {
    /// Report where each visible message is after this frame.
    pub(super) fn trace_scroll_frame(
        &self,
        ui: &Ui,
        doc: &ConversationDocument,
        scroll_rect: Rect,
        scroll_pad_top: f32,
        discarded: bool,
    ) {
        if !tracing::enabled!(target: TARGET, tracing::Level::TRACE) {
            return;
        }
        let list = &self.virtual_list;
        let offset = list.scroll_offset_y();
        // A slot position starts below the top pad, which follows the text size,
        // and the space for older history.
        let origin = scroll_pad_top + list.top_reserve_height() - offset;
        let mut blocks = String::new();
        let visible = list.slots().iter().filter(|slot| {
            let top = slot.y_start + origin;
            slot.height > 0.0 && top + slot.height > 0.0 && top < scroll_rect.height()
        });
        for slot in visible.take(MAX_BLOCKS) {
            let _ = write!(
                blocks,
                "{:016x}@{:.1} ",
                slot.content_hash,
                scroll_rect.top() + slot.y_start + origin
            );
        }
        let (time, wheel) = ui.input(|input| {
            // The scroll area already took the scroll delta of this frame.
            let wheel = input
                .events
                .iter()
                .any(|event| matches!(event, Event::MouseWheel { .. }));
            (input.time, wheel)
        });
        tracing::trace!(
            target: TARGET,
            frame = ui.ctx().cumulative_frame_nr(),
            time,
            wheel,
            discarded,
            following = list.is_following_tail(),
            animating = list.is_animating(),
            offset,
            total = list.total_height(),
            viewport = scroll_rect.height(),
            revision = doc.revision,
            blocks,
        );
    }
}
