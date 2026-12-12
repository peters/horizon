//! Reading position of a local Conversation view through a restart of Horizon.
//!
//! The panel holds the position as a content anchor
//! ([`horizon_core::ReadingPosition`]), which the runtime state saves. This
//! module records the anchor after each frame and applies a saved anchor one
//! time, when the agent program ran on through the restart.

use horizon_conversation::ConversationDocument;
use horizon_core::Panel;

use crate::conversation_view::{ConversationView, ConversationViewOutput};

/// Apply the saved reading position of `panel` to `view`, one time.
///
/// The view stays at the live tail when the panel has no saved position, when
/// the agent program is a new one, or when `doc` does not hold the message.
pub(super) fn restore_reading_position(panel: &mut Panel, view: &mut ConversationView, doc: &ConversationDocument) {
    if let Some(target) = panel.take_restored_reading_target(doc) {
        view.restore_reading_position(target.block_id, target.fraction);
    }
}

/// Record the reading position of this frame on `panel`.
pub(super) fn record_reading_position(panel: &mut Panel, doc: &ConversationDocument, output: &ConversationViewOutput) {
    let top = if output.is_at_bottom {
        None
    } else {
        output
            .first_visible_block
            .map(|block_id| (block_id, output.first_visible_fraction))
    };
    panel.record_conversation_reading_position(doc, top);
}
