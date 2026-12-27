//! Claude Code trailing input-box location, half-drawn box detection, and
//! tail chrome trimming.

use crate::reader::agent_common::full_row_band_bg;
use crate::reader::common::{
    is_border, is_drawn_empty_prompt, is_drawn_rule, is_hint_line, is_in_text_column, trim_spaces,
};
use crate::reader::input::{TerminalColor, TerminalLine};
use crate::reader::live_status::{parse_claude_completed_status, parse_claude_live_status};
use crate::reader::permission::is_prompt_option_line_in_list;
use crate::reader::wrap::{WrapInfo, compute_wrap_info};

use super::history::{all_visible_runs_match, floor_below_clear, is_muted_fg};
use super::{detect_marker, is_result_hook};

/// Maximum number of lines scanned upward from the lower border to locate the
/// upper border of Claude Code's input box.
pub(super) const MAX_INPUT_BOX_SCAN_LINES: usize = 64;
const MAX_INPUT_BOX_FOOTER_SCAN_LINES: usize = 24;

/// Return `true` when `plain` is an input-box chrome line (border, empty
/// prompt, or hint).
#[must_use]
pub(super) fn is_input_box_line(plain: &str) -> bool {
    is_drawn_rule(plain) || is_drawn_empty_prompt(plain) || is_hint_line(plain, detect_marker(plain, true).is_some())
}

/// A submitted prompt can keep the number of omitted lines inside a rule.
/// Preserve the program's text without inferring any of the missing content.
pub(super) fn hidden_line_count(plain: &str, line: &TerminalLine) -> bool {
    let rule = trim_spaces(plain);
    if !rule.starts_with('─') || !rule.ends_with('─') || !is_border(plain) || full_row_band_bg(line).is_none() {
        return false;
    }
    let label = trim_spaces(rule.trim_matches('─'));
    let Some((count, suffix)) = label.strip_prefix('(').and_then(|text| text.split_once(' ')) else {
        return false;
    };
    !count.is_empty()
        && !count.starts_with('0')
        && count.bytes().all(|byte| byte.is_ascii_digit())
        && matches!(suffix, "line hidden)" | "lines hidden)")
}

/// Return `true` when `line` carries a shaded background on its prompt cell or
/// across the full row (submitted Claude turns have a grey background even on
/// short lines under 20 characters, whereas live input boxes use default bg).
fn has_shaded_prompt_bg(line: Option<&TerminalLine>) -> bool {
    let Some(tl) = line else {
        return false;
    };
    full_row_band_bg(tl).is_some()
        || (tl.has_ansi()
            && tl
                .runs
                .first()
                .is_some_and(|run| run.bg != TerminalColor::DefaultBackground))
}

fn is_claude_card_marker(line: &str) -> bool {
    let trimmed = trim_spaces(line);
    trimmed == "Review your answers"
        || trimmed.starts_with("Ask · ")
        || trimmed.starts_with("←  ☐")
        || trimmed.starts_with("←  ☒")
        || trimmed.starts_with("┌─")
}

/// Return `true` when a styled Claude line starts with the live composer's
/// `❯\u{00A0}` (NBSP) prefix without a submitted-turn background band.
#[must_use]
pub(super) fn is_styled_unshaded_claude_live_draft(plain: &str, terminal_line: &TerminalLine) -> bool {
    plain.starts_with("❯\u{00A0}") && terminal_line.has_ansi() && !has_shaded_prompt_bg(Some(terminal_line))
}

/// Drop Claude Code's trailing input box (complete or half-drawn), popup, and
/// footer chrome, returning the exclusive end index of the conversation body.
#[must_use]
pub(super) fn body_end(lines: &[String], terminal_slice: &[TerminalLine], card_start: Option<usize>) -> usize {
    let Some(start) = card_start else {
        return drop_input_box_end(lines, terminal_slice);
    };
    lines[..start]
        .iter()
        .rposition(|row| !row.is_empty() && !is_border(row))
        .map_or(0, |row| row + 1)
}

pub(crate) fn drop_input_box_end(lines: &[String], terminal_slice: &[TerminalLine]) -> usize {
    let wrap = compute_wrap_info(lines, terminal_slice, lines.len(), None, false);
    if let Some((upper, _lower)) = input_box_span(lines, terminal_slice) {
        return trim_borders_and_blanks_above(lines, upper, &wrap);
    }
    if let Some(upper) = unclosed_input_box_start(lines, terminal_slice) {
        return trim_borders_and_blanks_above(lines, upper, &wrap);
    }
    let mut tail = lines.len();
    while tail > 0 && lines[tail - 1].is_empty() {
        tail -= 1;
    }
    if tail == 0 {
        return 0;
    }
    if wrap.is_wrapped(tail - 1) || !is_input_box_line(&lines[tail - 1]) {
        tail = strip_trailing_footer_after_border(lines, terminal_slice, tail, &wrap);
    }

    let mut cut = tail;
    let mut idx = tail;
    while idx > 0 {
        idx -= 1;
        let line = &lines[idx];
        if line.is_empty() {
            continue;
        }
        if !wrap.is_wrapped(idx) && is_input_box_line(line) {
            cut = idx;
            continue;
        }
        break;
    }
    let mut end = cut;
    while end > 0 && lines[end - 1].is_empty() {
        end -= 1;
    }
    end
}

/// Claude Code paints a no-break space after the marker of its input box and an
/// ordinary space after the cursor of an option. Only this difference tells a
/// draft that starts with `1.` from the first option of a form.
fn has_composer_marker(line: &str) -> bool {
    line.starts_with("❯\u{00A0}")
}

/// Locate the `(upper_border, lower_border)` line indices of Claude Code's
/// trailing `❯` input box, if present.
#[must_use]
pub(crate) fn input_box_span(lines: &[String], terminal_slice: &[TerminalLine]) -> Option<(usize, usize)> {
    let mut non_empty_end = lines.len();
    while non_empty_end > 0 && lines[non_empty_end - 1].is_empty() {
        non_empty_end -= 1;
    }
    let min_lower = floor_below_clear(
        terminal_slice,
        non_empty_end.saturating_sub(MAX_INPUT_BOX_FOOTER_SCAN_LINES),
        non_empty_end,
    );
    let lower = (min_lower..non_empty_end).rev().find(|&i| is_drawn_rule(&lines[i]))?;
    if lower < 2 {
        return None;
    }
    if ((lower + 1)..non_empty_end).any(|i| {
        let l = &lines[i];
        l.starts_with("● ")
            || l.starts_with("⏺ ")
            || parse_claude_completed_status(l).is_some()
            || (l.starts_with('❯') && has_shaded_prompt_bg(terminal_slice.get(i)))
            || is_prompt_option_line_in_list(lines, i, non_empty_end, &['❯'])
            || is_claude_card_marker(l)
    }) {
        return None;
    }
    let min_upper = floor_below_clear(terminal_slice, lower.saturating_sub(MAX_INPUT_BOX_SCAN_LINES), lower);
    for upper in (min_upper..=(lower - 2)).rev() {
        if is_drawn_rule(&lines[upper]) {
            let draft = &lines[(upper + 1)..lower];
            let first_is_active_prompt = draft.first().is_some_and(|l| l.starts_with('❯'))
                && (has_composer_marker(&lines[upper + 1])
                    || !is_prompt_option_line_in_list(lines, upper + 1, lower, &['❯']))
                && !has_shaded_prompt_bg(terminal_slice.get(upper + 1));
            let rest_is_draft = draft[1..]
                .iter()
                .all(|l| l.is_empty() || (!l.starts_with('❯') && !l.starts_with("● ") && !l.starts_with("⏺ ")));
            return (first_is_active_prompt && rest_is_draft).then_some((upper, lower));
        }
    }
    None
}

fn trim_borders_and_blanks_above(lines: &[String], mut end: usize, wrap: &WrapInfo) -> usize {
    while end > 0 && (lines[end - 1].is_empty() || (!wrap.is_wrapped(end - 1) && is_drawn_rule(&lines[end - 1]))) {
        end -= 1;
    }
    end
}

/// Detect a half-drawn Claude Code input box at the tail (upper border drawn
/// above an unshaded `❯` draft, before the lower border has been rendered).
pub(super) fn unclosed_input_box_start(lines: &[String], terminal_slice: &[TerminalLine]) -> Option<usize> {
    let tail = lines.iter().rposition(|l| !l.is_empty()).map_or(0, |i| i + 1);
    if tail < 2 {
        return None;
    }
    let min_upper = floor_below_clear(terminal_slice, tail.saturating_sub(MAX_INPUT_BOX_SCAN_LINES), tail);
    for upper in (min_upper..(tail - 1)).rev() {
        if !is_drawn_rule(&lines[upper]) {
            continue;
        }
        let lower_rule = lines[upper].to_lowercase();
        if lower_rule.contains("cleared") || lower_rule.contains("compacted") {
            return None;
        }
        let first = &lines[upper + 1];
        let first_is_unshaded_draft = (has_composer_marker(first)
            || (first.starts_with("❯ ") && !is_prompt_option_line_in_list(lines, upper + 1, tail, &['❯'])))
            && !has_shaded_prompt_bg(terminal_slice.get(upper + 1));
        if !first_is_unshaded_draft {
            return None;
        }
        let rest_ok = lines[(upper + 2)..tail].iter().all(|l| {
            l.is_empty()
                || (!l.starts_with('❯')
                    && !l.starts_with("● ")
                    && !l.starts_with("⏺ ")
                    && !is_result_hook(l)
                    && parse_claude_completed_status(l).is_none()
                    && parse_claude_live_status(l).is_none())
        });
        return rest_ok.then_some(upper);
    }
    None
}

/// Below its detailed transcript, Claude Code draws one rule and this row in
/// place of the input box. A state before the label has an accent color. A
/// narrow window cuts the row and wraps its end.
fn is_transcript_footer(line: &TerminalLine) -> bool {
    let Some(text) = line.text.strip_prefix("  ") else {
        return false;
    };
    let label = ["working · ", "dialog waiting · "]
        .iter()
        .find_map(|state| text.strip_prefix(state))
        .unwrap_or(text);
    label.starts_with("Showing detailed")
        && all_visible_runs_match(line, line.text.len() - label.len(), line.text.len(), |run| {
            is_muted_fg(run.fg, run.attributes)
        })
}

fn strip_trailing_footer_after_border(
    lines: &[String],
    terminal_slice: &[TerminalLine],
    tail: usize,
    wrap: &WrapInfo,
) -> usize {
    let lower = floor_below_clear(terminal_slice, tail.saturating_sub(4), tail);
    let mut border_idx = None;
    for scan in (lower..tail).rev() {
        if !wrap.is_wrapped(scan) && is_drawn_rule(&lines[scan]) {
            border_idx = Some(scan);
            break;
        }
        if detect_marker(&lines[scan], true).is_some() {
            return tail;
        }
    }
    let Some(b) = border_idx else {
        return tail;
    };
    if !is_in_text_column(&lines[b]) && terminal_slice[b + 1..tail].first().is_some_and(is_transcript_footer) {
        return b + 1;
    }
    let above_low = b.saturating_sub(6);
    for scan in (above_low..b).rev() {
        let line = &lines[scan];
        if (!wrap.is_wrapped(scan) && is_drawn_rule(line)) || is_drawn_empty_prompt(line) {
            let floor = tail.saturating_sub(MAX_INPUT_BOX_SCAN_LINES);
            if crate::reader::layout::tables::has_aligned_record(&lines[floor..tail], b - floor) {
                return tail;
            }
            return b + 1;
        }
        if detect_marker(line, true).is_some() {
            return tail;
        }
    }
    tail
}
