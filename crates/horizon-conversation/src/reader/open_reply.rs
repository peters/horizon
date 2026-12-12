//! The reply that continues from above the parse window.

/// A reply whose marker line is above the parse window.
///
/// The reader cannot find that marker in its input. The document builder
/// keeps the marker line from the build that still saw it and gives it back
/// here. The reader then appends the first lines of the window to the same
/// agent block instead of reporting no conversation form (CONV-59).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OpenReply {
    /// Absolute line of the marker that started the reply.
    pub marker_line: u64,
    /// Code fence that is open at the first line of the window.
    pub fence: Option<(char, usize)>,
}

/// Position of one parse window in the terminal lines.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ParseWindow {
    /// Absolute line of the first line of the window.
    pub base: u64,
    /// The reply that continues from above the window, when the caller
    /// proved one.
    pub open_reply: Option<OpenReply>,
}

impl ParseWindow {
    #[must_use]
    pub(crate) const fn new(base: u64, open_reply: Option<OpenReply>) -> Self {
        Self { base, open_reply }
    }
}
