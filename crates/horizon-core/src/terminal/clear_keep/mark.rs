//! The row that proves a clear.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use horizon_conversation::reader::TerminalLine;

#[cfg(any(test, feature = "test-support"))]
use crate::terminal::Terminal;

/// The scheme of the link on the row. Nothing opens it, so a click on the row does nothing.
const LINK_SCHEME: &str = "horizon-clear:";

/// The row that Horizon writes into the history of one terminal at a clear of its program.
///
/// The text is ordinary, so the link is the proof: it holds a value that Horizon makes for this terminal and gives to
/// no program. The same text without that link, or with the link of another terminal, is output of a program.
#[derive(Clone, Debug)]
pub(crate) struct ClearMark(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    link: Box<str>,
    /// Whether this terminal had a clear. The holder of the terminal lock reads and writes it.
    written: AtomicBool,
}

impl ClearMark {
    /// The text of the row, from column 0.
    pub(crate) const TEXT: &str = "Conversation cleared";

    pub(crate) fn new() -> Self {
        Self(Arc::new(Shared {
            link: format!("{LINK_SCHEME}{}", uuid::Uuid::new_v4().simple()).into_boxed_str(),
            written: AtomicBool::new(false),
        }))
    }

    /// The link of each cell of the text.
    pub(crate) fn link(&self) -> &str {
        &self.0.link
    }

    pub(super) fn is_written(&self) -> bool {
        self.0.written.load(Ordering::Relaxed)
    }

    pub(super) fn set_written(&self) {
        self.0.written.store(true, Ordering::Relaxed);
    }

    /// Tell the reader which of `lines` are this row. The link stays here: a line has only the answer.
    pub(crate) fn mark_lines(&self, lines: &mut [TerminalLine]) {
        for line in lines {
            if self.is_on(line) {
                line.mark_clear();
            }
        }
    }

    fn is_on(&self, line: &TerminalLine) -> bool {
        line.text == Self::TEXT
            && !line.runs.is_empty()
            && line.runs.iter().all(|run| run.link_uri.as_deref() == Some(self.link()))
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Terminal {
    /// The bytes of the row that Horizon writes into this terminal at a clear, without a line end.
    #[must_use]
    pub fn clear_row_for_test(&self) -> String {
        format!(
            "\x1b]8;;{}\x1b\\{}\x1b]8;;\x1b\\",
            self.clear_mark.link(),
            ClearMark::TEXT
        )
    }

    /// Keep the rows in view now, as at the marker of a clear.
    #[cfg(test)]
    pub(crate) fn clear_for_test(&self) {
        super::keep::keep_view(&mut *self.term.lock(), &self.clear_mark);
    }
}
