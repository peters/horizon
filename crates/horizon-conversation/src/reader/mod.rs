//! Terminal conversation readers and shared layout passes.

pub(crate) mod active_block;
pub(crate) mod agent_common;
pub mod boxed;
pub mod claude;
pub(crate) mod common;
mod cut_reply;
pub mod input;
pub mod input_field;
pub mod interrupt;
pub mod layout;
pub mod line_format;
pub(crate) mod live_status;
pub mod model_info;
pub(crate) mod open_reply;
pub mod permission;
pub(crate) mod program_notices;
pub mod prompt_suggestion;
pub mod raw;
mod split_words;
pub(crate) mod stability;
pub mod start_screen;
pub(crate) mod timing;
pub(crate) mod wrap;

use crate::AgentKind;

pub use common::format_queued_preview;
pub use input::{CellAttributes, ReaderLimits, StyleRun, TerminalCell, TerminalColor, TerminalLine, TerminalLines};
pub use input_field::{AgentInputField, extract_agent_input_field};
pub use interrupt::{InterruptMarker, InterruptMarkerKind, extract_interrupt_marker};
pub use line_format::AgyCoveredRows;
pub use model_info::{
    MAX_EFFORT_BYTES, MAX_MODEL_NAME_BYTES, ModelInfo, extract_model_info, read_model_and_session_start,
};
pub(crate) use open_reply::{OpenReply, ParseWindow};
pub use prompt_suggestion::MAX_PROMPT_SUGGESTION_BYTES;
pub(crate) use raw::is_review_options;
pub use raw::{
    RawBlock, RawBlockContent, RawDocument, RawInlineRun, RawParagraph, RawParagraphRow, RawQuestionForm,
    RawQuestionOption, RawQuestionReview, RawQuestionState, RawQuestionTab, RawReviewAnswer, RawStatus,
    parse_inline_markdown,
};
pub(crate) use stability::ReaderStability;

/// Read terminal lines for `kind` into a [`RawDocument`].
#[must_use]
pub fn read(kind: AgentKind, input: &TerminalLines) -> RawDocument {
    read_with_stability(kind, input).0
}

/// Read terminal lines for `kind` into a [`RawDocument`] together with the
/// reader's [`ReaderStability`] metadata for incremental document construction.
#[must_use]
pub(crate) fn read_with_stability(kind: AgentKind, input: &TerminalLines) -> (RawDocument, ReaderStability) {
    read_with_stability_for_older_page(kind, input, false)
}

/// Same as [`read_with_stability`], marking a trailing boundary sentinel
/// appended by older-page history parsing as already proved.
#[must_use]
pub(crate) fn read_with_stability_for_older_page(
    kind: AgentKind,
    input: &TerminalLines,
    has_trailing_sentinel: bool,
) -> (RawDocument, ReaderStability) {
    read_with_stability_with_min_width(kind, input, has_trailing_sentinel, 0, None)
}

/// Same as [`read_with_stability_for_older_page`], applying a proved lower bound
/// `min_window_width` on the enclosing window's maximum display width.
///
/// `open_reply` is the reply that continues from above the parse window. Only
/// a caller that saw the marker of that reply in an earlier, contiguous build
/// can supply it.
#[must_use]
pub(crate) fn read_with_stability_with_min_width(
    kind: AgentKind,
    input: &TerminalLines,
    has_trailing_sentinel: bool,
    min_window_width: usize,
    open_reply: Option<OpenReply>,
) -> (RawDocument, ReaderStability) {
    let (mut doc, stability) = read_window_rows(kind, input, has_trailing_sentinel, min_window_width, open_reply);
    let start = window_start(kind, input);
    if !input.clipped_start() && start == 0 {
        return (doc, stability);
    }
    if open_reply.is_none()
        && let Some(cut) = cut_reply::find(kind, input, &doc)
    {
        return read_window_rows(kind, input, has_trailing_sentinel, min_window_width, Some(cut));
    }
    hold_unproved_start(&mut doc, input.base_line.saturating_add(start as u64));
    (doc, stability)
}

/// First row of `input` that the reader of `kind` parses. A row above it was
/// dropped at the limit, or it is not part of the conversation.
fn window_start(kind: AgentKind, input: &TerminalLines) -> usize {
    let limit = input.lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
    match kind {
        AgentKind::Codex => limit + line_format::replay_start(&input.lines[limit..]).unwrap_or(0),
        _ => limit,
    }
}

fn read_window_rows(
    kind: AgentKind,
    input: &TerminalLines,
    has_trailing_sentinel: bool,
    min_window_width: usize,
    open_reply: Option<OpenReply>,
) -> (RawDocument, ReaderStability) {
    match kind {
        AgentKind::Claude => claude::read_with_stability_with_min_width(input, min_window_width, open_reply),
        AgentKind::Codex | AgentKind::Agy | AgentKind::Grok => line_format::read_with_stability_with_min_width(
            kind,
            input,
            has_trailing_sentinel,
            min_window_width,
            open_reply,
        ),
        AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Pi => {
            boxed::read_with_stability_with_min_width(kind, input, min_window_width, open_reply)
        }
    }
}

/// Remove the first rows of a cut window that no marker proves.
fn hold_unproved_start(doc: &mut RawDocument, window_base: u64) {
    // Only PreMarker emits a monospace agent block. A later marker
    // proves its own start and says nothing about the rows above it.
    let held = doc
        .blocks
        .iter()
        .take_while(|block| matches!(block.content, RawBlockContent::Agent { is_monospace: true, .. }))
        .count();
    if held > 0 {
        doc.blocks.drain(..held);
    }

    // A result at the cut belongs above the next command. Let a wider
    // page supply its header instead of creating an extra unnamed call.
    if let [first, next, ..] = doc.blocks.as_slice()
        && matches!(first.content, RawBlockContent::Result { .. })
        && matches!(next.content, RawBlockContent::Tool { .. })
        && first.id == window_base
    {
        doc.blocks.remove(0);
    }
}
