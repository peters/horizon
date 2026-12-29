//! What was true at the start of one read of the screen.

use std::time::Instant;

use horizon_conversation::reader::input_field::AgentInputField;
use horizon_conversation::{AgentKind, ConversationDocument};

use super::extract::ExtractedTerminalLines;
use super::free_field::shows_free_field;
use super::live_menu::menu_is_above_screen;
use super::source::ConversationSource;
use super::waiting_dialog::dialog_waits_below_view;
use crate::terminal::Terminal;

/// The start of the read that made a document. Newer output can follow a read, but the read stays true for this moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenRead {
    pub started_at: Instant,
    /// When the last input that can be an answer went to the process before this read, in Unix milliseconds.
    pub answer_at_millis: Option<i64>,
    /// The agent waits for a message: its input field shows and no menu is open above it.
    pub shows_free_field: bool,
    /// The document has an open menu, but its end is only in the scrollback. The live screen does not show it.
    pub menu_is_above_screen: bool,
    /// The program says that a dialog waits below the view on the screen.
    pub dialog_waits_below_view: bool,
}

impl ScreenRead {
    /// Call it before the copy of the screen. An input that comes during the copy then counts for the next read.
    pub(super) fn start(terminal: &Terminal, now: Instant) -> Self {
        Self {
            started_at: now,
            answer_at_millis: terminal.answer_at_millis(),
            shows_free_field: false,
            menu_is_above_screen: false,
            dialog_waits_below_view: false,
        }
    }

    pub(super) fn end(
        self,
        kind: AgentKind,
        screen: &ExtractedTerminalLines,
        document: &ConversationDocument,
        field: &AgentInputField,
    ) -> Self {
        Self {
            menu_is_above_screen: menu_is_above_screen(document, &screen.lines, screen.screen_start()),
            shows_free_field: shows_free_field(kind, &screen.lines, screen.screen_start(), field),
            dialog_waits_below_view: dialog_waits_below_view(kind, &screen.lines, screen.screen_start()),
            ..self
        }
    }
}

impl ConversationSource {
    /// The start of the read that made [`Self::current`].
    #[must_use]
    pub const fn screen_read(&self) -> Option<ScreenRead> {
        self.screen_read
    }
}
