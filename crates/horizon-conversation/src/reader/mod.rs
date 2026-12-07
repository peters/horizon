//! Terminal conversation readers and shared layout passes.

pub mod claude;
pub(crate) mod common;
pub mod input;
pub mod layout;
pub mod raw;

use crate::AgentKind;

pub use input::{CellAttributes, ReaderLimits, StyleRun, TerminalCell, TerminalColor, TerminalLine, TerminalLines};
pub use raw::{
    RawBlock, RawBlockContent, RawDocument, RawInlineRun, RawParagraph, RawParagraphRow, RawQuestionForm,
    RawQuestionOption, RawQuestionReview, RawQuestionState, RawQuestionTab, RawReviewAnswer, RawStatus,
    parse_inline_markdown,
};

/// Read terminal lines for `kind` into a [`RawDocument`].
///
/// Agent formats not yet implemented return [`RawDocument::no_conversation_form`].
#[must_use]
pub fn read(kind: AgentKind, input: &TerminalLines) -> RawDocument {
    match kind {
        AgentKind::Claude => claude::read(input),
        AgentKind::Codex
        | AgentKind::OpenCode
        | AgentKind::Agy
        | AgentKind::KiloCode
        | AgentKind::Pi
        | AgentKind::Grok => RawDocument::no_conversation_form(),
    }
}
