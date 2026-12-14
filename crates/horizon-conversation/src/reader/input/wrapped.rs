//! Terminal soft wraps join parts of one physical message line. Only the
//! paragraph builder sees the full text. Marker, tool and control detection
//! use the original prefix, including its original style runs.

use std::sync::Arc;

use super::{ReaderLimits, TerminalCell, TerminalLine, append_cells};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WrappedMessage {
    line: TerminalLine,
    clipped: bool,
}

impl TerminalLine {
    /// Append one bounded part from a soft wrap without adding a reader line.
    /// The extra text cannot introduce a turn boundary or a prompt.
    pub fn append_wrapped_cells(&mut self, cells: &[TerminalCell]) {
        if cells.is_empty() {
            return;
        }
        if self.message.is_none() {
            let mut line = self.clone();
            line.raw = String::new();
            self.message = Some(Arc::new(WrappedMessage { line, clipped: false }));
        }
        let Some(message) = self.message.as_mut().map(Arc::make_mut) else {
            return;
        };
        if message.clipped {
            return;
        }
        let line = &mut message.line;
        let limit = (line.text.len() + ReaderLimits::MAX_LINE_BYTES).min(ReaderLimits::MAX_TEXT_BYTES);
        message.clipped = append_cells(&mut line.text, &mut line.runs, &mut line.has_links, cells, limit);
        line.has_ansi |= cells.iter().take(ReaderLimits::MAX_CELLS_PER_LINE).any(|cell| {
            cell.fg != super::TerminalColor::DefaultForeground
                || cell.bg != super::TerminalColor::DefaultBackground
                || !cell.attributes.is_empty()
                || cell.link_uri.is_some()
        });
    }

    /// The display copy has the same row ID, but no raw escape sequences.
    pub(crate) fn wrapped_message(&self) -> Option<(&Self, bool)> {
        self.message.as_deref().map(|message| (&message.line, message.clipped))
    }
}
