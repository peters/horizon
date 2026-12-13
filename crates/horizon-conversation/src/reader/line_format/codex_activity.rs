//! Program controls from the full-screen transcript. The terminal has only
//! the count and the last label for a folded group. Do not invent calls.

use super::{LineFormatState, is_all_dim};
use crate::model::AgentKind;
use crate::reader::agent_common::codex::locate_codex_composer_span;
use crate::reader::agent_common::{AGENT_TOOL_VERBS, full_row_band_bg, split_verb_arg};
use crate::reader::common::ActiveBlock;
use crate::reader::input::{CellAttributes, TerminalLine};
use crate::reader::raw::RawStatus;
use crate::reader::timing::is_duration_token;

const NEXT: &str = "• Messages to be submitted after next tool call";
const LATER: &str = "• Messages to be submitted at end of turn";
const HINT: &str = " (press esc to interrupt and send immediately)";
// Stay inside the 40 mutable rows of the incremental reader.
const MAX_ROWS: usize = 32;

pub(super) struct LiveTail {
    pub start: usize,
    status: Option<RawStatus>,
}

impl LiveTail {
    pub fn read(kind: AgentKind, terminal: &[TerminalLine], lines: &[String], end: usize) -> Option<Self> {
        if kind != AgentKind::Codex || end == 0 || !terminal[end - 1].text.starts_with("  ") {
            return None;
        }
        let composer = locate_codex_composer_span(terminal, lines)?;
        if end > composer.box_start {
            return None;
        }
        let first = end.saturating_sub(MAX_ROWS);
        let rows = &terminal[first..end];
        let mut cut = rows.len();
        // Both queues can be present at once, in this order on the way up.
        for header in [LATER, NEXT] {
            if let Some(start) = pending_section(&rows[..cut], header) {
                cut = start;
                while cut > 0 && rows[cut - 1].text.trim().is_empty() {
                    cut -= 1;
                }
            }
        }
        let status = compaction(&rows[..cut]);
        if status.is_some() {
            cut -= 2;
        }
        (cut < rows.len()).then_some(Self {
            start: first + cut,
            status,
        })
    }

    pub fn finish_at(&self, idx: usize, state: &mut LineFormatState<'_, '_>) -> bool {
        if self.start != idx || state.builder.active.as_ref().is_some_and(ActiveBlock::is_in_fence) {
            return false;
        }
        if let Some(status) = &self.status {
            state.builder.flush();
            state.builder.latest_status = Some(status.clone());
        }
        true
    }
}

fn pending_section(rows: &[TerminalLine], header: &str) -> Option<usize> {
    let start = rows.iter().rposition(|line| line.text.starts_with("• "))?;
    let (heading, previews) =
        rows[start..].split_at(rows[start..].iter().position(|line| line.text.starts_with("  ↳ "))?);
    let marker = heading.first()?.runs.first()?;
    if marker.start != 0
        || !marker.attributes.contains(CellAttributes::DIM)
        || heading.len() > 6
        || heading
            .iter()
            .any(|line| line.text.trim_end().len() > 160 || line.has_links())
    {
        return None;
    }
    let mut label = heading[0].text.trim_end().to_owned();
    for row in &heading[1..] {
        let continuation = row.text.strip_prefix("  ")?.trim_end();
        if continuation.is_empty() || continuation.starts_with(' ') {
            return None;
        }
        label.push(' ');
        label.push_str(continuation);
    }
    if label != header && !(header == NEXT && label.strip_suffix(HINT) == Some(NEXT)) {
        return None;
    }
    let mut extra = 0;
    for line in previews {
        if !is_all_dim(line) || line.has_links() {
            return None;
        }
        if let Some(text) = line.text.strip_prefix("  ↳ ") {
            if text.trim().is_empty() {
                return None;
            }
            extra = 0;
        } else {
            extra += 1;
            if !line.text.starts_with("    ") || extra > 3 || (extra == 3 && line.text.trim() != "…") {
                return None;
            }
        }
    }
    Some(start)
}

fn compaction(rows: &[TerminalLine]) -> Option<RawStatus> {
    let [.., status, detail] = rows else { return None };
    if detail.text.trim_end() != "  └ Making room to continue."
        || !is_all_dim(detail)
        || detail.has_links()
        || status.has_links()
    {
        return None;
    }
    let text = status.text.trim_end().strip_prefix("• ")?;
    let inside = text.strip_prefix("Compacting context (")?;
    let (duration, hint) = inside.split_once(" • ").or_else(|| inside.split_once(" · "))?;
    let full = "esc to interrupt)";
    if !is_duration_token(duration)
        || !(hint == full
            || hint
                .strip_suffix('…')
                .is_some_and(|s| s.starts_with("esc to ") && full.starts_with(s)))
    {
        return None;
    }
    Some(RawStatus {
        symbol: "•".to_owned(),
        text: text.to_owned(),
    })
}

impl LineFormatState<'_, '_> {
    pub(super) fn take_activity(&mut self, line: &TerminalLine, line_no: u64) -> bool {
        if self.kind != AgentKind::Codex
            || !self.builder.saw_marker
            || !line.text.starts_with("    ")
            || line.has_links()
            || !is_all_dim(line)
            || full_row_band_bg(line).is_some()
            || self.builder.active.as_ref().is_some_and(ActiveBlock::is_result)
        {
            return false;
        }
        let row = line.text.trim_end();
        let Some(label) = row.strip_prefix("    ▸ ").or_else(|| row.strip_prefix("    ⌕ ")) else {
            return false;
        };
        if let Some(count) = summary(label) {
            super::codex_rows::push_boundary_divider(&mut self.builder, count.to_owned(), line_no);
        } else if let Some((name, arg)) = split_verb_arg(label, AGENT_TOOL_VERBS, true) {
            self.builder.start_tool(name, arg, true, line_no);
        } else {
            return false;
        }
        self.person_band_bg = None;
        self.tool_has_rail = false;
        true
    }
}

fn summary(label: &str) -> Option<&str> {
    if let Some((title, last)) = label.split_once(" · ")
        && let Some(count) = title.strip_suffix(" tool calls")
    {
        if last.trim().is_empty() || number(count).is_none_or(|n| n < 2) {
            return None;
        }
        return Some(title);
    }
    if label == "Explored files" {
        return Some(label);
    }
    let run = label
        .strip_prefix("Ran ")
        .or_else(|| label.strip_prefix("Explored files · ran "))?;
    let (digits, noun) = run.split_once(' ')?;
    let count = number(digits)?;
    (noun == if count == 1 { "command" } else { "commands" }).then_some(label)
}

fn number(text: &str) -> Option<u32> {
    if text.starts_with('0') || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}
