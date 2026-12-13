//! CONV-129. Printed Codex question titles are prose within a reply.
//! A live queue or form is read before the line-format pass reaches here.

use super::LineFormatState;
use crate::model::AgentKind;
use crate::reader::agent_common::codex::is_chromatic_color;
use crate::reader::agent_common::full_row_band_bg;
use crate::reader::common::ActiveBlock;
use crate::reader::input::{CellAttributes, ReaderLimits, StyleRun, TerminalColor, TerminalLine};
use crate::reader::layout::CODE_MARK;
use crate::reader::raw::RawBlockContent;

// Stay inside the ordinary mutable tail, including the row after the gap.
const LOOKAHEAD: usize = 40;
const REPLY_ARROW: &str = "↪ ";

impl LineFormatState<'_, '_> {
    pub(super) fn take_question_title(
        &mut self,
        terminal: &[TerminalLine],
        lines: &[String],
        idx: usize,
        line_no: u64,
    ) -> bool {
        if self.kind != AgentKind::Codex
            || !lines[idx].starts_with(['?', '↪'])
            || self.builder.is_dry_run()
            || !self.builder.saw_marker
            || idx == 0
            || !lines[idx - 1].is_empty()
            || !terminal[idx - 1].text.trim().is_empty()
        {
            return false;
        }
        let in_reply = match &self.builder.active {
            Some(ActiveBlock::Prose {
                is_person: false,
                in_fence: None,
                ..
            }) => true,
            None => matches!(
                self.builder.blocks.last().map(|b| &b.content),
                Some(RawBlockContent::Person { .. })
            ),
            _ => false,
        };
        if !in_reply {
            return false;
        }
        let end = lines.len().min(idx + LOOKAHEAD);
        let Some((title, count)) = question_title(&terminal[idx..end], &lines[idx..end]) else {
            return false;
        };
        self.builder.append_plain_title(&title, line_no);
        self.boundary_rows_end = idx + count;
        true
    }
}

fn question_title(terminal: &[TerminalLine], lines: &[String]) -> Option<(String, usize)> {
    let first = lines.first()?;
    let gap = lines.iter().position(String::is_empty)?;
    let next = lines.get(gap + 1)?;
    if !terminal[gap].text.trim().is_empty() {
        return None;
    }
    let band = if let Some(text) = first.strip_prefix("? ") {
        if text.is_empty() || text.starts_with(' ') || next.strip_prefix("  • ")?.trim().is_empty() {
            return None;
        }
        TerminalColor::DefaultBackground
    } else {
        let text = first.strip_prefix(REPLY_ARROW)?.strip_prefix("Re: ")?;
        if text.is_empty() || text.starts_with(' ') || next.strip_prefix("  ")?.trim().is_empty() {
            return None;
        }
        full_row_band_bg(&terminal[gap + 1])?
    };

    // The arrow and its space can have their own run. Match the title
    // and all continuations against the style of the Re: label.
    let start = if band == TerminalColor::DefaultBackground {
        0
    } else {
        REPLY_ARROW.len()
    };
    let accent = terminal
        .first()?
        .runs
        .iter()
        .find(|run| run.start <= start && start < run.end)?;
    let dim_reply = band != TerminalColor::DefaultBackground && accent.attributes == CellAttributes::DIM;
    if !is_chromatic_color(accent.fg) || (!accent.attributes.is_empty() && !dim_reply) {
        return None;
    }
    let mut title = String::new();
    for (n, line) in terminal[..gap].iter().enumerate() {
        let text = line.text.trim_end_matches(' ');
        if text.contains(CODE_MARK)
            || (text != lines[n] && text != lines[n].replace(CODE_MARK, ""))
            || !uniform_title(line, accent, band, n == 0 && dim_reply)
        {
            return None;
        }
        let part = if n == 0 {
            text
        } else {
            let part = text.strip_prefix("  ")?;
            if part.is_empty()
                || part.starts_with([' ', '•', '└', '↪'])
                || part.starts_with("~~~")
                || part.starts_with("```")
            {
                return None;
            }
            title.push(' ');
            part
        };
        if title.len() + part.len() > ReaderLimits::MAX_TEXT_BYTES {
            return None;
        }
        title.push_str(part);
    }
    Some((title, gap))
}

fn uniform_title(line: &TerminalLine, accent: &StyleRun, band: TerminalColor, allow_plain_arrow: bool) -> bool {
    !line.has_links()
        && line.runs.last().is_some_and(|run| run.end == line.text.len())
        && line.runs.iter().all(|run| {
            line.text.get(run.start..run.end).is_some_and(|text| {
                let arrow = allow_plain_arrow && run.start == 0 && text == REPLY_ARROW && run.attributes.is_empty();
                text.trim().is_empty()
                    || (run.fg == accent.fg && run.bg == band && (arrow || run.attributes == accent.attributes))
            })
        })
}
