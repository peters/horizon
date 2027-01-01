//! Live status, tip, and queued-message tail rows that Antigravity CLI 1.6+
//! draws directly above its paired composer box.

use super::LineFormatState;
use super::agy_rows::parse_count;
use super::codex_rows::push_boundary_divider;
use crate::model::{AgentKind, DocumentLimits};
use crate::reader::agent_common::{MAX_RAIL_INDENT, MAX_RESULT_HOOK_INDENT, has_live_agy_composer};
use crate::reader::common::{ActiveBlock, is_border, pending_preview, strip_left, trim_spaces};
use crate::reader::input::TerminalLine;
use crate::reader::live_status::{is_completed_summary_text, parse_line_format_live_status};
use crate::reader::raw::RawStatus;

const AGY_QUEUE_MARKER: &str = "▸ ";
const AGY_QUEUE_HINT: &str = " (alt+m to send immediately)";
/// Stay inside the 26-row mutable tail of the line-format incremental reader.
const MAX_TAIL_ROWS: usize = 24;
/// The text after the hook below a queued message while Agy hands it to the agent.
const AGY_QUEUE_SENDING_TEXT: &str = "Sending to agent...";
const MAX_QUEUED_ENTRY_ROWS: usize = 8;
const MAX_TIP_CONT_ROWS: usize = 2;

pub(super) struct AgyLiveTail {
    pub start: usize,
    status: Option<RawStatus>,
    active_steps: Option<String>,
    queued_previews: Vec<String>,
}

impl AgyLiveTail {
    pub fn read(
        kind: AgentKind,
        terminal: &[TerminalLine],
        lines: &[String],
        end: usize,
        ended_with_completed: bool,
    ) -> Option<Self> {
        if kind != AgentKind::Agy || end == 0 || !has_live_agy_composer(terminal, lines) {
            return None;
        }
        let mut cut = trim_blank_end(lines, end);
        let first = cut.saturating_sub(MAX_TAIL_ROWS);
        let is_sending = cut > first && is_agy_queue_sending(&lines[cut - 1]);
        if is_sending {
            cut -= 1;
        }
        let mut queued_previews = Vec::new();
        while cut > first
            && queued_previews.len() < DocumentLimits::MAX_QUEUED_PREVIEWS
            // Agy 1.6.2 puts the key hint on the last entry only.
            && (is_sending || lines[cut - 1].ends_with(AGY_QUEUE_HINT) || !queued_previews.is_empty())
        {
            let Some((entry_start, preview)) = read_queued_entry(lines, first, cut) else {
                break;
            };
            queued_previews.push(preview);
            cut = entry_start;
        }
        if is_sending && queued_previews.is_empty() {
            return None;
        }
        cut = trim_blank_end(lines, cut);
        queued_previews.reverse();

        let mut status = None;
        let mut active_steps = None;
        if !ended_with_completed && cut > first {
            if let Some(below) = agy_tip_start(lines, first, cut).or_else(|| agy_task_list_start(lines, first, cut)) {
                if below > first
                    && let Some(parsed) = parse_line_format_live_status(AgentKind::Agy, &lines[below - 1])
                {
                    active_steps = active_step_label(&parsed.text, &lines[below..cut], &terminal[below..cut]);
                    status = Some(parsed);
                    cut = below - 1;
                }
            } else if let Some(parsed) = parse_line_format_live_status(AgentKind::Agy, &lines[cut - 1])
                && (!queued_previews.is_empty() || (cut >= 2 && !lines[cut - 2].is_empty()))
            {
                status = Some(parsed);
                cut -= 1;
            }
        }

        let start = cut;
        let consumed_end = trim_blank_end(lines, end);
        (start < consumed_end && (!queued_previews.is_empty() || status.is_some())).then_some(Self {
            start,
            status,
            active_steps,
            queued_previews,
        })
    }

    pub fn finish_at(&mut self, idx: usize, state: &mut LineFormatState<'_, '_>) -> bool {
        if self.start != idx || state.builder.active.as_ref().is_some_and(ActiveBlock::is_in_fence) {
            return false;
        }
        // The spinner row stays at the same line while the active step changes.
        // Leave the status itself intact: the Stop guard compares it.
        if let Some(label) = self.active_steps.take() {
            let line_no = state.window_base.saturating_add(idx as u64);
            push_boundary_divider(&mut state.builder, label, line_no);
        } else {
            state.builder.flush();
        }
        state.person_band_bg = None;
        state.tool_has_rail = false;
        if !self.queued_previews.is_empty() {
            state.builder.queued_previews = std::mem::take(&mut self.queued_previews);
        }
        if let Some(status) = self.status.take() {
            state.builder.latest_status = Some(status);
        }
        true
    }
}

fn trim_blank_end(lines: &[String], mut end: usize) -> usize {
    while end > 0 && lines[end - 1].is_empty() {
        end -= 1;
    }
    end
}

fn read_queued_entry(lines: &[String], first: usize, end: usize) -> Option<(usize, String)> {
    let last = end.checked_sub(1)?;
    if lines[last].is_empty() {
        return None;
    }
    let hinted = lines[last].ends_with(AGY_QUEUE_HINT);
    let entry_min = end.saturating_sub(MAX_QUEUED_ENTRY_ROWS).max(first);
    let mut start = None;
    for idx in (entry_min..=last).rev() {
        let row = &lines[idx];
        if idx < last && (row.is_empty() || is_border(row) || row.ends_with(AGY_QUEUE_HINT)) {
            return None;
        }
        if is_agy_queue_start(row, hinted) {
            start = Some(idx);
            break;
        }
        if (idx < last || !hinted)
            && (parse_line_format_live_status(AgentKind::Agy, row).is_some()
                || ["● ", "○ ", "⏺ ", "└ ", "⎿ ", "> "]
                    .iter()
                    .any(|prefix| strip_left(row, MAX_RESULT_HOOK_INDENT).starts_with(prefix)))
        {
            return None;
        }
    }
    let start = start?;
    let slice = &lines[start..=last];
    let mut joined = String::new();
    let mut prev_ends_tight = false;
    for (i, raw) in slice.iter().enumerate() {
        let mut part = raw.as_str();
        if i == 0 {
            part = strip_left(part, MAX_RAIL_INDENT).strip_prefix(AGY_QUEUE_MARKER)?;
        }
        let body_before_hint = if i + 1 == slice.len() {
            part.strip_suffix(AGY_QUEUE_HINT).unwrap_or(part)
        } else {
            part
        };
        let trimmed = trim_spaces(body_before_hint);
        if !trimmed.is_empty() {
            if !joined.is_empty() {
                let starts_tight = !body_before_hint.starts_with(char::is_whitespace);
                if !(prev_ends_tight && starts_tight) {
                    joined.push(' ');
                }
            }
            joined.push_str(trimmed);
            prev_ends_tight = body_before_hint.ends_with(['-', '/']);
        }
    }
    if joined.is_empty() {
        return None;
    }
    Some((start, pending_preview(&joined, false)))
}

/// A row without the key hint can be a finished turn (`▸ Worked for 12s`).
fn is_agy_queue_start(row: &str, hinted: bool) -> bool {
    strip_left(row, MAX_RAIL_INDENT)
        .strip_prefix(AGY_QUEUE_MARKER)
        .is_some_and(|text| hinted || !is_completed_summary_text(trim_spaces(text)))
}

fn agy_tip_start(lines: &[String], first: usize, end: usize) -> Option<usize> {
    let mut idx = end.checked_sub(1)?;
    for _ in 0..=MAX_TIP_CONT_ROWS {
        if idx < first {
            return None;
        }
        if is_agy_tip_head(&lines[idx]) {
            return Some(idx);
        }
        if !is_agy_tip_continuation(&lines[idx]) {
            return None;
        }
        idx = idx.checked_sub(1)?;
    }
    None
}

/// The task list that Agy 1.6 hangs below its live row. The row itself has the
/// count of the finished tasks. Agy 1.6.2 draws `⎿` and Agy 1.6.7 draws `└`.
fn agy_task_list_start(lines: &[String], first: usize, end: usize) -> Option<usize> {
    for idx in (first..end).rev() {
        let row = lines[idx].trim_start();
        if strip_agy_hook(&lines[idx]).is_some_and(is_task) {
            return Some(idx);
        }
        if !lines[idx].starts_with([' ', '\t']) || row.is_empty() {
            return None;
        }
    }
    None
}

fn is_task(text: &str) -> bool {
    ["● ", "○ ", "✓ ", "✗ ", "✘ ", "– ", "- ", "⊘ "]
        .iter()
        .any(|mark| text.starts_with(mark))
}

/// Only the solid dots in the task column name current work. Agy can run
/// several steps at once. The list ends before the first queued message.
fn active_step_label(status: &str, rows: &[String], terminal: &[TerminalLine]) -> Option<String> {
    let (progress, _) = status.split_once(" · ")?;
    let steps = progress
        .strip_suffix(" steps")
        .or_else(|| progress.strip_suffix(" step"))?;
    let (done, total) = steps.split_once('/')?;
    if parse_count(done)? >= parse_count(total)? {
        return None;
    }
    let first = strip_agy_hook(rows.first()?).filter(|text| is_task(text))?;
    let column = rows[0][..rows[0].len() - first.len()].chars().count();
    let mut label = String::new();
    for (idx, (row, line)) in rows.iter().zip(terminal).enumerate() {
        let item = if idx == 0 {
            first
        } else {
            let text = row.trim_start_matches(' ');
            if row.len() - text.len() != column {
                continue;
            }
            text
        };
        if let Some(name) = item.strip_prefix("● ").map(trim_spaces)
            && !name.is_empty()
            && !line.has_links()
        {
            if label.is_empty() {
                label.push_str("Now");
            }
            label.push_str(" · ");
            label.push_str(name);
            if label.len() > DocumentLimits::MAX_STATUS_BYTES {
                break;
            }
        }
    }
    (!label.is_empty()).then(|| pending_preview(&label, false))
}

fn strip_agy_hook(plain: &str) -> Option<&str> {
    let indent = plain.bytes().take_while(|&b| b == b' ').count();
    if indent > MAX_RESULT_HOOK_INDENT {
        return None;
    }
    let after_hook = plain[indent..].strip_prefix(['└', '⎿'])?;
    let pad = after_hook.bytes().take_while(|&b| b == b' ').count();
    (1..=2).contains(&pad).then_some(&after_hook[pad..])
}

fn is_agy_queue_sending(plain: &str) -> bool {
    strip_agy_hook(plain) == Some(AGY_QUEUE_SENDING_TEXT)
}

fn is_agy_tip_head(plain: &str) -> bool {
    strip_agy_hook(plain)
        .and_then(|rest| rest.strip_prefix("Tip: "))
        .is_some_and(|body| !trim_spaces(body).is_empty())
}

fn is_agy_tip_continuation(plain: &str) -> bool {
    let indent = plain.bytes().take_while(|&b| b == b' ').count();
    if indent < 4 {
        return false;
    }
    let rest = trim_spaces(&plain[indent..]);
    !rest.is_empty()
        && !["└", "⎿", "▸", "● ", "○ ", "⏺ ", "> "]
            .iter()
            .any(|p| rest.starts_with(p))
}
