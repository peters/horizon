//! The newest row that proves the start of an agent session (CONV-291).

use super::starts_with_prompt_or_reply_marker;
use crate::model::AgentKind;
use crate::reader::claude::history::is_proved_compacted_notice_line;
use crate::reader::common::trim_spaces;
use crate::reader::input::TerminalLine;

/// Row index of the newest session start in the reader window.
#[derive(Default)]
pub(super) struct SessionStart {
    row: Option<usize>,
    /// The session start above `row`.
    before: Option<usize>,
    /// A message or a reply is below `row`.
    is_confirmed: bool,
}

impl SessionStart {
    pub(super) fn starts_at(&mut self, row: usize) {
        *self = Self {
            row: Some(row),
            before: self.row,
            is_confirmed: false,
        };
    }

    /// A message or a reply confirms the start above it. Claude draws its
    /// banner again when it compacts a session, and the session goes on: the
    /// notice withdraws a start that nothing confirmed.
    pub(super) fn read_row(&mut self, kind: AgentKind, line: &str, raw_line: &TerminalLine) {
        if starts_with_prompt_or_reply_marker(trim_spaces(line)) {
            self.is_confirmed = true;
        }
        if kind == AgentKind::Claude && !self.is_confirmed && is_proved_compacted_notice_line(line, raw_line) {
            self.row = self.before;
            self.is_confirmed = true;
        }
    }

    pub(super) fn row(&self) -> Option<usize> {
        self.row
    }
}
