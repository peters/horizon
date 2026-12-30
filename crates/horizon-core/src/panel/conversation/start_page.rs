//! The empty Conversation page of an agent that is ready for its first message.

use horizon_conversation::reader::TerminalLines;
use horizon_conversation::reader::input_field::AgentControls;
use horizon_conversation::reader::start_screen::read_start_screen;
use horizon_conversation::{AgentKind, ConversationDocument};

use super::source::{AgentProcessLife, ConversationSource};
use crate::panel::PanelId;

/// Set [`AgentControls::start_screen`]. The previous read of the same program tells if the field was empty before.
pub(super) fn note_start_screen(
    controls: &mut AgentControls,
    previous: Option<&AgentControls>,
    document: &ConversationDocument,
    kind: AgentKind,
    (lines, screen_start): (&TerminalLines, usize),
) {
    if document.has_conversation_form {
        return;
    }
    let previous = previous.map(|controls| controls.start_screen).unwrap_or_default();
    controls.start_screen = read_start_screen(kind, lines, screen_start, &controls.input_field).after(previous);
}

impl ConversationSource {
    /// Whether [`Self::current`] is an empty conversation: the live agent is ready for its first message.
    #[must_use]
    pub fn shows_start_page(&self) -> bool {
        self.controls.start_screen.is_open() && self.process_life != AgentProcessLife::Ended
    }
}
