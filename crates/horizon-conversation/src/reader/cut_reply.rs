//! The rest of one long reply at the top of a cut window (CONV-126).
//!
//! A wide terminal gives the first read few rows. The marker of a long reply
//! then stays in the history above, and the window starts inside the reply.
//! The indent of the rows and the rows below prove whose text they are: a
//! prompt with its band, or the input field of the agent program, comes after
//! a reply. A later answer proves nothing: the rows above it can be a prompt.
//!
//! The rule reads no row below the first marker. A page and a longer window
//! with the same first rows thus give the same reply.

use super::agent_common::codex::drop_codex_tail_with_info;
use super::agent_common::tail::{drop_agent_tail, has_live_agy_composer};
use super::agent_common::{full_row_band_bg, parse_result_hook};
use super::common::trim_right;
use super::raw::{RawBlockContent, RawDocument};
use super::{OpenReply, ReaderLimits, TerminalLine, TerminalLines, claude};
use crate::AgentKind;

/// Columns that each agent program puts before the text of a reply. Tool
/// output and changed files have a larger indent.
const REPLY_INDENT: usize = 2;

/// Return the reply that the first line of a cut `input` continues, when the
/// rows prove one. `doc` is the document of the same input without it.
pub(super) fn find(kind: AgentKind, input: &TerminalLines, doc: &RawDocument) -> Option<OpenReply> {
    let start = input.lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
    let slice = &input.lines[start..];
    let window_base = input.base_line.saturating_add(start as u64);
    let first_marker = doc
        .blocks
        .iter()
        .find(|block| !matches!(block.content, RawBlockContent::Agent { is_monospace: true, .. }));
    let end = match first_marker {
        Some(block) => {
            let row = usize::try_from(block.id.checked_sub(window_base)?).ok()?;
            // A program that draws its prompts without a band gives no way to
            // tell the rest of a prompt from the rest of a reply (CONV-121).
            let banded_prompt =
                matches!(block.content, RawBlockContent::Person { .. }) && full_row_band_bg(slice.get(row)?).is_some();
            banded_prompt.then_some(row)?
        }
        None => input_frame_start(kind, slice)?,
    };
    is_reply_text(slice.get(..end)?).then_some(OpenReply {
        marker_line: window_base,
        fence: None,
    })
}

/// First row of the input field that the agent program draws at the bottom.
fn input_frame_start(kind: AgentKind, slice: &[TerminalLine]) -> Option<usize> {
    let plain: Vec<String> = slice.iter().map(|line| trim_right(&line.text)).collect();
    match kind {
        AgentKind::Claude => claude::input_box_span(&plain, slice).map(|(upper, _)| upper),
        AgentKind::Codex => {
            let tail = drop_codex_tail_with_info(slice, &plain);
            tail.stripped_composer_or_footer.then_some(tail.body_end)
        }
        AgentKind::Agy => has_live_agy_composer(slice, &plain).then(|| drop_agent_tail(slice, &plain, kind)),
        _ => None,
    }
}

fn is_reply_text(rows: &[TerminalLine]) -> bool {
    let mut smallest_indent = None;
    for line in rows {
        let text = trim_right(&line.text);
        if text.is_empty() {
            continue;
        }
        let indent = text.len() - text.trim_start_matches(' ').len();
        // A status of the program starts at the edge and ends the reply.
        if indent < REPLY_INDENT {
            break;
        }
        // A band is a prompt or a card. The first text can also be the rest
        // of the output of a tool.
        if full_row_band_bg(line).is_some() || (smallest_indent.is_none() && parse_result_hook(&text).is_some()) {
            return false;
        }
        smallest_indent = Some(smallest_indent.map_or(indent, |smallest: usize| smallest.min(indent)));
    }
    smallest_indent == Some(REPLY_INDENT)
}
