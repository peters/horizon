//! Adjacent complete repaints of a single, growing plain-text reply.
//!
//! A cleared screen can enter history with the cursor still in its empty
//! composer. Keep the new physical row numbers. Never match a partial line.

use super::history::{ClaudeLinePosition, ClaudeLinePositions};
use super::input_box::is_styled_unshaded_claude_live_draft;
use crate::reader::agent_common::full_row_band_bg;
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine, is_chromatic_color};
use crate::reader::wrap::str_display_width;

const FOOTER_ROWS: usize = 4;
const TIP: &str = "  ? for shortcuts";

fn empty_field(field: &TerminalLine) -> bool {
    let [marker, cursor] = field.runs.as_slice() else {
        return false;
    };
    field.text == "❯\u{a0} "
        && is_styled_unshaded_claude_live_draft(&field.text, field)
        && marker.start == 0
        && marker.end == "❯\u{a0}".len()
        && cursor.start == marker.end
        && cursor.end == field.text.len()
        && cursor.attributes == CellAttributes::INVERSE
        && cursor.bg == TerminalColor::DefaultBackground
        && cursor.fg == TerminalColor::DefaultForeground
}

#[derive(Clone, Copy)]
struct Frame {
    start: usize,
    end: usize,
}

impl Frame {
    fn before_tip(rows: &[TerminalLine], positions: &ClaudeLinePositions, start: usize, end: usize) -> Option<Self> {
        let upper = end.checked_sub(FOOTER_ROWS)?;
        let [top, _, bottom, _] = rows.get(upper..end)? else {
            return None;
        };
        if top != bottom || !top.text.chars().all(|c| c == '─') {
            return None;
        }
        let [prompt, gap, reply, tail @ ..] = rows.get(start..upper)? else {
            return None;
        };
        let request = prompt.text.strip_prefix("❯ ")?.trim();
        let band = full_row_band_bg(prompt)?;
        if !matches!(
            positions.at(start),
            ClaudeLinePosition::PersonMessage
                | ClaudeLinePosition::LeadingPreamble
                | ClaudeLinePosition::TurnBoundary
                | ClaudeLinePosition::AgentProse
        ) || request.is_empty()
            || request.starts_with(['/', '!'])
            || is_chromatic_color(band)
            || str_display_width(&prompt.text) != top.text.chars().count()
            || prompt.runs.last()?.end != prompt.text.len()
            || prompt
                .runs
                .iter()
                .any(|run| run.bg != band || is_chromatic_color(run.fg) || !run.attributes.is_empty())
            || !gap.text.is_empty()
            || !(reply.text.starts_with("● ") || reply.text.starts_with("⏺ "))
            || reply.text.trim_end().chars().nth(1).is_none()
            || tail
                .iter()
                .any(|row| !row.text.is_empty() && (!row.text.starts_with("  ") || super::is_result_hook(&row.text)))
            || (start + 2..=upper).any(|i| positions.at(i) != ClaudeLinePosition::AgentProse)
            || rows[start..end]
                .iter()
                .any(|row| row.has_links() || row.wrapped_message().is_some())
        {
            return None;
        }
        Some(Self { start, end })
    }

    fn extends(self, prev: Self, rows: &[TerminalLine]) -> bool {
        let old_body = &rows[prev.start..prev.end - FOOTER_ROWS];
        let body = &rows[self.start..self.end - FOOTER_ROWS];
        prev.end == self.start
            && body.len() > old_body.len()
            && body.starts_with(old_body)
            && body[old_body.len()..].iter().any(|line| !line.text.trim().is_empty())
            && rows[prev.end - FOOTER_ROWS..prev.end] == rows[self.end - FOOTER_ROWS..self.end]
    }
}

pub(super) fn remove_superseded(
    lines: &mut [String],
    rows: &[TerminalLine],
    positions: &ClaudeLinePositions,
    body_end: usize,
) -> Option<usize> {
    // A real reply can quote the tip. Require the exact empty field before
    // consuming a candidate. Each pair of adjacent frames is checked once.
    let mut previous = None;
    let mut first = None;
    let mut prompt = None;
    for (idx, row) in rows.iter().take(body_end + FOOTER_ROWS).enumerate() {
        if row.text.starts_with("❯ ") {
            prompt = Some(idx);
        }
        if row.text != TIP || idx < FOOTER_ROWS - 1 || !empty_field(&rows[idx - 2]) {
            continue;
        }
        let Some(start) = prompt.take() else {
            continue;
        };
        let Some(next) = Frame::before_tip(rows, positions, start, idx + 1) else {
            continue;
        };
        if let Some(prev) = previous
            && next.extends(prev, rows)
        {
            first.get_or_insert(prev.start);
            for line in &mut lines[prev.start..prev.end] {
                line.clear();
            }
        }
        previous = Some(next);
    }
    first
}
