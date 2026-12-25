//! What was true at the start of one read of the screen.

use std::time::Instant;

use super::source::ConversationSource;
use crate::terminal::Terminal;

/// The start of the read that made a document. Newer output can follow a read, but the read stays true for this moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenRead {
    pub started_at: Instant,
    /// When the last input that can be an answer went to the process before this read, in Unix milliseconds.
    pub answer_at_millis: Option<i64>,
}

impl ScreenRead {
    /// Call it before the copy of the screen. An input that comes during the copy then counts for the next read.
    pub(super) fn start(terminal: &Terminal, now: Instant) -> Self {
        Self {
            started_at: now,
            answer_at_millis: terminal.answer_at_millis(),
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
