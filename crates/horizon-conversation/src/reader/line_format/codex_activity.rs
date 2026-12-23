//! Program controls from the full-screen transcript. The terminal has only
//! the count and the last label for a folded group. Do not invent calls.

use super::codex_status::{MAX_DETAIL_ROWS, cut_status, live_status_rows, status_text};
use super::{LineFormatState, is_all_dim};
use crate::model::AgentKind;
use crate::reader::agent_common::codex::{is_chromatic_color, locate_codex_composer_span};
use crate::reader::agent_common::{AGENT_TOOL_VERBS, full_row_band_bg, split_verb_arg};
use crate::reader::common::ActiveBlock;
use crate::reader::input::{CellAttributes, ReaderLimits, TerminalColor, TerminalLine, clamp_utf8};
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
    queued_previews: Vec<String>,
}

impl LiveTail {
    pub fn read(kind: AgentKind, terminal: &[TerminalLine], lines: &[String], end: usize) -> Option<Self> {
        if kind != AgentKind::Codex || end == 0 {
            return None;
        }
        let mut queued_previews = Vec::new();
        if let Some(start) =
            partial_status_bar(terminal, lines, end).or_else(|| activity_before_prompt(terminal, lines, end))
        {
            return Some(Self {
                start,
                status: None,
                queued_previews,
            });
        }
        if !terminal[end - 1].text.starts_with("  ") && !lines[end - 1].ends_with('…') {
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
            if let Some((start, mut entries)) = pending_section(&rows[..cut], header) {
                entries.append(&mut queued_previews);
                queued_previews = entries;
                cut = start;
                while cut > 0 && rows[cut - 1].text.trim().is_empty() {
                    cut -= 1;
                }
            }
        }
        let tip = tip_start(terminal, lines, first + cut, None).filter(|&start| start > first);
        if let Some(start) = tip {
            let rule = &lines[composer.box_start];
            let clipped = lines[start - 1].ends_with('…');
            if (!clipped || *rule == lines[composer.box_end - 1])
                && super::codex_queue::is_working(terminal, lines, start - 1, first + cut, rule)
            {
                // A shortened hint needs the width of the live box. The
                // ordinary status parser only sees the line on its own.
                let status = if clipped {
                    let (symbol, text) = lines[start - 1].split_once(' ')?;
                    Some(RawStatus {
                        symbol: symbol.to_owned(),
                        text: clamp_utf8(text, ReaderLimits::MAX_STATUS_BYTES).to_owned(),
                    })
                } else {
                    None
                };
                return Some(Self {
                    start: if clipped { start - 1 } else { start },
                    status,
                    queued_previews,
                });
            }
        }
        // While compacting, the detail and an optional gap precede the tip.
        // Consume the tip only with the complete activity above it.
        let activity_end = tip.map_or(cut, |start| {
            let gap = lines[start - 1].is_empty() && !terminal[start - 1].has_links();
            start - first - usize::from(gap)
        });
        let mut status = compaction(&rows[..activity_end]);
        if status.is_some() {
            cut = activity_end - 2;
        } else if let Some(start) = status_with_detail(terminal, lines, first, first + activity_end)
            .or_else(|| cut_status(terminal, lines, first + activity_end, &terminal[composer.box_start]))
        {
            status = status_text(lines, start);
            cut = start - first;
        }
        (cut < rows.len()).then_some(Self {
            start: first + cut,
            status,
            queued_previews,
        })
    }

    pub fn finish_at(&mut self, idx: usize, state: &mut LineFormatState<'_, '_>) -> bool {
        if self.start != idx || state.builder.active.as_ref().is_some_and(ActiveBlock::is_in_fence) {
            return false;
        }
        state.builder.queued_previews = std::mem::take(&mut self.queued_previews);
        if let Some(status) = self.status.take() {
            state.builder.flush();
            state.builder.latest_status = Some(status);
        }
        true
    }
}

/// A tip is part of the activity row only at the proved end of a live
/// panel. Plain examples elsewhere must keep both lines.
fn tip_start(terminal: &[TerminalLine], lines: &[String], end: usize, counter: Option<TerminalColor>) -> Option<usize> {
    const PREFIX: &str = "  └ Tip: ";
    const INDENT: &str = "    ";
    let mut all_dim = true;
    let mut start = end.checked_sub(1)?;
    for _ in 0..3 {
        let row = &terminal[start];
        // A dim tool summary or a quotation can follow an example.
        let continuation = lines[start]
            .strip_prefix(INDENT)
            .is_some_and(|text| text.starts_with(char::is_alphanumeric) || text.starts_with('/'));
        if !continuation || row.has_links() {
            break;
        }
        all_dim &= is_all_dim(row);
        start = start.checked_sub(1)?;
    }
    let body = lines[start].strip_prefix(PREFIX)?;
    if body.trim().is_empty() || terminal[start].has_links() {
        return None;
    }
    if !all_dim {
        // Only a partial footer can supply this color. The whole tip must
        // match, so an unrelated indented line cannot extend a plain tip.
        let color = counter?;
        let gap = start.checked_sub(2)?;
        if !lines[gap].is_empty() || terminal[gap].has_links() || full_row_band_bg(&terminal[gap + 1]).is_some() {
            return None;
        }
        for (i, row) in terminal[start..end].iter().enumerate() {
            let prefix = if i == 0 { PREFIX } else { INDENT };
            let text = row.text.trim_end_matches(' ');
            if !text.starts_with(prefix)
                || accent_color(row, prefix.len(), text.len())? != color
                || full_row_band_bg(row).is_some()
            {
                return None;
            }
        }
    }
    Some(start)
}

fn accent_color(row: &TerminalLine, start: usize, end: usize) -> Option<TerminalColor> {
    row.runs
        .iter()
        .find(|r| r.start <= start && r.end >= end && is_chromatic_color(r.fg))
        .map(|r| r.fg)
}

fn blank(row: &TerminalLine) -> bool {
    row.text.trim_end_matches(' ').is_empty() && !row.has_links()
}

/// A redraw can stop after a dim tip or compaction detail, before the
/// input field appears. A trimmed prompt, menu or question below the
/// activity rules this out. Leave the timer for the normal status reader.
fn activity_before_prompt(terminal: &[TerminalLine], lines: &[String], end: usize) -> Option<usize> {
    let last = end.checked_sub(1)?;
    if !lines[last].starts_with("  └ ") || !is_all_dim(&terminal[last]) {
        return None;
    }
    let mut activity_end = end;
    if tip_start(terminal, lines, end, None) == Some(last) {
        activity_end = last;
        if blank(&terminal[last.checked_sub(1)?]) {
            activity_end -= 1;
        }
    }
    let row = activity_end.checked_sub(1)?;
    let timer = if activity_end == last
        && lines[row]
            .rsplit_once(" (")
            .is_some_and(|(label, _)| matches!(label.trim_end(), "• Working" | "◦ Working"))
        && super::codex_queue::is_working(terminal, lines, row, end, "")
    {
        row
    } else {
        let start = row.checked_sub(1)?;
        compaction(&terminal[start..activity_end])?;
        start
    };
    (blank(&terminal[timer.checked_sub(1)?])
        && terminal[timer..end].iter().all(|row| full_row_band_bg(row).is_none())
        && terminal[end..].iter().all(blank)
        && super::parse_line_format_live_status(AgentKind::Codex, &lines[timer]).is_some())
    .then_some(timer + 1)
}

/// During a redraw the prompt and the two colored counters can be all
/// that remains of the input box. This is display evidence only.
fn partial_status_bar(terminal: &[TerminalLine], lines: &[String], end: usize) -> Option<usize> {
    // A painted space can keep many empty screen rows in the snapshot.
    // Only search the same window for controls. Later rows can veto the match.
    let first = end.saturating_sub(3);
    let tail = lines.get(first..)?;
    let mut last = first + tail.iter().take(MAX_ROWS).rposition(|line| !line.is_empty())?;
    let padding = &terminal[last + 1..];
    if lines[last] == "  ← for agents · ? for shortcuts" {
        if terminal[last].has_links() {
            return None;
        }
        last = last.checked_sub(1)?;
    }
    let left = last.checked_sub(1)?;
    if left >= end || last.abs_diff(end) > 2 {
        return None;
    }
    let row = terminal[left].text.trim_end_matches(' ');
    let labeled = row.strip_suffix("% left ·");
    let remaining = labeled.unwrap_or(row);
    let digits = remaining.trim_start_matches(' ');
    let indent = remaining.len() - digits.len();
    if indent < 8 {
        return None;
    }
    let available = percentage(digits)?;
    let value = terminal[last].text.trim_end_matches(' ').strip_prefix("  ")?;
    let n = value.find('%').unwrap_or(value.len());
    let used = percentage(&value[..n])?;
    if labeled.is_some() {
        if !matches!(&value[n..], "" | "% used · Fast · No changes") || available.checked_add(used)? != 100 {
            return None;
        }
    } else {
        // A differential repaint can leave only the two changed digits.
        let sum = if digits.len() == 1 && n == 1 { 10 } else { 100 };
        if n != value.len() || available.checked_add(used)? != sum {
            return None;
        }
    }
    let counter = accent_color(&terminal[left], indent, indent + digits.len())?;
    if counter != accent_color(&terminal[last], 2, 2 + n)? {
        return None;
    }
    let mut prompt = left.checked_sub(1)?;
    if lines[prompt].is_empty() {
        if terminal[prompt].has_links() {
            return None;
        }
        prompt = prompt.checked_sub(1)?;
    }
    let row = terminal[prompt].text.trim_end_matches(' ');
    let text = row.strip_prefix("› ").or_else(|| row.strip_prefix("  "))?;
    if !matches!(text, "Ask Codex anything" | "Ask Codex to do anything")
        || terminal[prompt..=last].iter().any(TerminalLine::has_links)
        || !lines[prompt.checked_sub(1)?].is_empty()
    {
        return None;
    }
    let above = prompt - 1;
    if terminal[above].has_links() {
        return None;
    }
    let tip = tip_start(terminal, lines, above, Some(counter));
    if (labeled.is_none() && tip.is_none()) || !padding.iter().all(blank) {
        return None;
    }
    let status_end = tip.unwrap_or(above);
    super::codex_queue::is_working(terminal, lines, status_end.checked_sub(1)?, above, "")
        .then_some(tip.unwrap_or(prompt))
}

fn percentage(text: &str) -> Option<u8> {
    if text.len() > 3 || (text.len() > 1 && text.starts_with('0')) || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The tail trimmer already excluded this older widget from the reply.
/// Read only the rows between the recognized live status and input box.
pub(super) fn read_edit_queue(
    state: &mut LineFormatState<'_, '_>,
    terminal: &[TerminalLine],
    lines: &[String],
    status: usize,
    end: usize,
) {
    if state.kind == AgentKind::Codex
        && status + 1 == end
        && lines.get(end + 1).is_some_and(|s| s == "• Queued follow-up inputs")
        && let Some(entries) = edit_queue(terminal, lines, status)
    {
        state.builder.queued_previews = entries;
    }
}

fn edit_queue(terminal: &[TerminalLine], lines: &[String], status: usize) -> Option<Vec<String>> {
    let box_start = locate_codex_composer_span(terminal, lines)?.box_start;
    let group = terminal.get(status..box_start)?;
    let [timer, gap, _, rows @ .., hint] = group else {
        return None;
    };
    let esc = lines[status].strip_suffix("esc to interrupt)")?.len();
    let shortcut = hint
        .text
        .trim_end_matches(' ')
        .strip_suffix(" edit last queued message")?;
    let key = |line: &TerminalLine, start, end| {
        line.runs.iter().any(|run| {
            run.start == start
                && run.end == end
                && run.attributes == CellAttributes::BOLD
                && !is_chromatic_color(run.fg)
        })
    };
    if group.len() > MAX_ROWS
        || rows.is_empty()
        || !gap.text.trim_end_matches(' ').is_empty()
        || group
            .iter()
            .any(|row| row.has_links() || full_row_band_bg(row).is_some())
        || !super::codex_queue::is_working(terminal, lines, status, status + 1, "")
        || !key(timer, esc, esc + "esc".len())
        || !matches!(shortcut, "    shift+←" | "    ⇧←")
        || !key(hint, 4, shortcut.len())
    {
        return None;
    }
    pending_rows(rows, true)
}

fn pending_section(rows: &[TerminalLine], header: &str) -> Option<(usize, Vec<String>)> {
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
    Some((start, pending_rows(previews, false)?))
}

fn pending_rows(previews: &[TerminalLine], editable: bool) -> Option<Vec<String>> {
    let mut entries = Vec::new();
    let mut extra = 0;
    for line in previews {
        let plain_entry = editable && !line.has_ansi() && line.text.starts_with("  ↳ ");
        if (!plain_entry && !is_all_dim(line)) || line.has_links() {
            return None;
        }
        if let Some(text) = line.text.strip_prefix("  ↳ ") {
            if text.trim().is_empty() {
                return None;
            }
            entries.push(text.trim().to_owned());
            extra = 0;
        } else {
            extra += 1;
            let rest = line.text.strip_prefix("    ")?.trim();
            if extra > 3 || (extra == 3 && rest != "…") {
                return None;
            }
            if !rest.is_empty() {
                let current = entries.last_mut()?;
                current.push(' ');
                current.push_str(rest);
            }
        }
    }
    for text in &mut entries {
        *text = crate::reader::common::pending_preview(text, false);
    }
    Some(entries)
}

/// A live status whose dim detail rows end the activity at `end`. A status
/// without a detail is left for the normal status reader.
fn status_with_detail(terminal: &[TerminalLine], lines: &[String], first: usize, end: usize) -> Option<usize> {
    (2..=1 + MAX_DETAIL_ROWS)
        .filter_map(|rows| end.checked_sub(rows).filter(|&start| start >= first))
        .find(|&start| live_status_rows(terminal, lines, start, end) == Some(end - start))
}

/// The dim row that Codex draws below `• Compacting context (…)`.
pub(super) fn is_compaction_detail(detail: &TerminalLine) -> bool {
    detail.text.trim_end() == "  └ Making room to continue." && is_all_dim(detail) && !detail.has_links()
}

fn compaction(rows: &[TerminalLine]) -> Option<RawStatus> {
    let [.., status, detail] = rows else { return None };
    if !is_compaction_detail(detail) || status.has_links() {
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
        if let Some(summary) = summary(label) {
            super::codex_rows::push_boundary_divider(&mut self.builder, summary, line_no);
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

fn summary(label: &str) -> Option<String> {
    const SUFFIX: &str = " · Earlier calls hidden";

    let (title, last) = label
        .split_once(" · ")
        .map_or((label, None), |(title, last)| (title, Some(last)));
    if let Some(count) = title.strip_suffix(" tool calls") {
        if number(count)? < 2 {
            return None;
        }
        // A divider travels to every client as one plain line.
        let Some(last) = last.filter(|text| {
            !text
                .chars()
                .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
        }) else {
            return Some(format!("{title} · Details unavailable"));
        };
        if last.trim().is_empty() {
            return None;
        }
        // Keep only the action the terminal actually showed, even if it contains another separator.
        let limit = ReaderLimits::MAX_STATUS_BYTES - SUFFIX.len();
        if label.len() > limit {
            let start = clamp_utf8(label, limit - '…'.len_utf8());
            return Some(format!("{start}…{SUFFIX}"));
        }
        return Some(format!("{label}{SUFFIX}"));
    }
    if label == "Explored files" {
        return Some(label.to_owned());
    }
    let run = label
        .strip_prefix("Ran ")
        .or_else(|| label.strip_prefix("Explored files · ran "))?;
    let (digits, noun) = run.split_once(' ')?;
    let count = number(digits)?;
    (noun == if count == 1 { "command" } else { "commands" }).then(|| format!("{label} · Details unavailable"))
}

fn number(text: &str) -> Option<u32> {
    if text.starts_with('0') || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}
