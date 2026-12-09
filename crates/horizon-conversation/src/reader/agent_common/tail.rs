//! Trailing composer-box, draft-prompt, and footer-hint trimming shared by
//! line-format and boxed-format readers.

use crate::AgentKind;
use crate::reader::common::{is_border, strip_left, trim_spaces};
use crate::reader::input::{TerminalLine, display_width};

use super::{full_row_band_bg, is_dim_placeholder, is_heavy_rail, parse_agent_status, strip_heavy_border};

const AGENT_FOOTER_HINTS: &[&str] = &[
    "? for shortcuts",
    "shift+tab",
    "ctrl+c",
    "ctrl+p",
    "tab agents",
    "context left",
    "ai credits:",
    "esc to interrupt",
    "tab to queue",
];

/// Drop trailing composer box, draft prompt, and footer hints from an agent window.
#[must_use]
pub(crate) fn drop_agent_tail(terminal_slice: &[TerminalLine], plain_slice: &[String], kind: AgentKind) -> usize {
    let trim_blanks = |end: usize| -> usize {
        plain_slice[..end]
            .iter()
            .rposition(|line| !line.is_empty())
            .map_or(0, |i| i + 1)
    };
    let walk_up_heavy = |mut top: usize| -> usize {
        while top > 0 && is_heavy_rail(&plain_slice[top - 1]) {
            top -= 1;
        }
        top
    };

    let tail = trim_blanks(plain_slice.len());
    if tail == 0 {
        return 0;
    }

    let is_open_code = matches!(kind, AgentKind::OpenCode | AgentKind::KiloCode);
    if is_open_code {
        let bar = (0..tail)
            .rev()
            .filter(|&i| !plain_slice[i].is_empty())
            .take(5)
            .find(|&i| open_code_composer_bottom_edge(&plain_slice[i]).is_some());
        if let Some(bar_idx) = bar {
            return trim_blanks(walk_up_heavy(bar_idx));
        }
    } else if let Some(box_start) = paired_composer_start(terminal_slice, plain_slice, tail, kind) {
        return trim_blanks(box_start);
    }

    let mut cut = tail;
    let mut dropped = false;
    let mut dropped_empty_prompt = false;
    for idx in (0..tail).rev() {
        let p = &plain_slice[idx];
        if p.is_empty() {
            continue;
        }
        let empty_prompt = is_agent_empty_prompt(p);
        let is_dim = dropped
            && (p.starts_with("› ") || p.starts_with("> ") || p.starts_with("❯ "))
            && is_dim_placeholder(&terminal_slice[idx]);
        let is_post = !dropped
            && idx >= tail.saturating_sub(2)
            && (idx.saturating_sub(3)..idx)
                .rev()
                .find(|&j| !plain_slice[j].is_empty())
                .is_some_and(|j| is_composer_rule(&plain_slice[j], kind) || is_agent_empty_prompt(&plain_slice[j]));
        let is_wrapped_footer = kind == AgentKind::Codex && is_codex_wrapped_footer_continuation(plain_slice, idx);
        if !(is_composer_rule(p, kind)
            || empty_prompt
            || is_agent_footer_hint(p, kind)
            || is_wrapped_footer
            || is_dim
            || is_post)
        {
            break;
        }
        cut = idx;
        dropped = true;
        if empty_prompt {
            dropped_empty_prompt = true;
        }
    }

    if dropped && is_open_code {
        let trimmed_cut = trim_blanks(cut);
        if trimmed_cut > 0 && is_heavy_rail(&plain_slice[trimmed_cut - 1]) {
            let top = walk_up_heavy(trimmed_cut);
            let inner: Vec<&str> = (top..trimmed_cut)
                .map(|i| trim_spaces(strip_heavy_border(&plain_slice[i]).body))
                .filter(|s| !s.is_empty())
                .collect();
            if inner.is_empty() || inner.last().is_some_and(|s| s.contains(" · ")) {
                cut = top;
            }
        }
    } else if dropped && !dropped_empty_prompt && matches!(kind, AgentKind::Codex | AgentKind::Grok) {
        let trimmed_cut = trim_blanks(cut);
        if trimmed_cut > 0 {
            let mut lead = trimmed_cut - 1;
            while lead > 0 && plain_slice[lead].starts_with("  ") && !is_draft_prompt_line(&plain_slice[lead], kind) {
                lead -= 1;
            }
            if is_draft_prompt_line(&plain_slice[lead], kind) {
                cut = lead;
            }
        }
    }
    trim_blanks(cut)
}

fn paired_composer_start(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    tail: usize,
    kind: AgentKind,
) -> Option<usize> {
    if kind == AgentKind::Grok
        && let Some(box_start) = grok_boxed_composer_start(plain_slice, tail)
    {
        return Some(box_start);
    }
    let lower_min = tail.saturating_sub(12);
    let lower = (lower_min..tail)
        .rev()
        .find(|&i| is_composer_rule(&plain_slice[i], kind))?;
    let footer_non_empty = ((lower + 1)..tail).filter(|&i| !plain_slice[i].is_empty()).count();
    if footer_non_empty > 4 {
        return None;
    }
    let upper_min = lower.saturating_sub(14);
    for upper in (upper_min..lower).rev() {
        if !is_composer_rule(&plain_slice[upper], kind) {
            continue;
        }
        let inner: Vec<usize> = ((upper + 1)..lower).filter(|&i| !plain_slice[i].is_empty()).collect();
        if kind == AgentKind::Pi {
            return inner
                .iter()
                .all(|&i| full_row_band_bg(&terminal_slice[i]).is_none())
                .then_some(upper);
        }
        if inner.is_empty() {
            return Some(upper);
        }
        let first = trim_spaces(&plain_slice[inner[0]]);
        let ok_lead = (kind == AgentKind::Agy && first.starts_with('>'))
            || (kind == AgentKind::Grok && (first.starts_with('❯') || first.starts_with('>')))
            || (kind == AgentKind::Codex && first.starts_with('›'));
        let wrapped_ok = inner[1..].iter().all(|&i| plain_slice[i].starts_with("  "));
        return (ok_lead && wrapped_ok).then_some(upper);
    }
    None
}

fn grok_boxed_composer_start(plain_slice: &[String], tail: usize) -> Option<usize> {
    let is_box_edge = |line: &str, left: &[char], right: &[char]| -> bool {
        let t = trim_spaces(line);
        let mut chars = t.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        let last = chars.next_back().unwrap_or(first);
        if !left.contains(&first) || !right.contains(&last) {
            return false;
        }
        t.chars().filter(|&ch| ch == '─' || ch == '━').count() >= 8
    };

    let lower_min = tail.saturating_sub(8);
    let lower = (lower_min..tail)
        .rev()
        .find(|&i| is_box_edge(&plain_slice[i], &['╰', '└'], &['╯', '┘']))?;
    let footer_non_empty = ((lower + 1)..tail).filter(|&i| !plain_slice[i].is_empty()).count();
    if footer_non_empty > 3 {
        return None;
    }
    let upper_min = lower.saturating_sub(14);
    for upper in (upper_min..lower).rev() {
        if !is_box_edge(&plain_slice[upper], &['╭', '┌'], &['╮', '┐']) {
            continue;
        }
        let mid: Vec<&str> = ((upper + 1)..lower).map(|i| trim_spaces(&plain_slice[i])).collect();
        if mid.is_empty()
            || !mid
                .iter()
                .all(|line| line.starts_with('│') && line.ends_with('│') && line.chars().count() >= 2)
        {
            return None;
        }
        let inner: Vec<&str> = mid
            .iter()
            .map(|line| {
                let without_left = line.strip_prefix('│').unwrap_or(line);
                let without_both = without_left.strip_suffix('│').unwrap_or(without_left);
                trim_spaces(without_both)
            })
            .filter(|s| !s.is_empty())
            .collect();
        if inner.is_empty() || inner[0].starts_with('❯') || inner[0].starts_with('>') {
            return Some(upper);
        }
        return None;
    }
    None
}

fn is_composer_rule(plain: &str, kind: AgentKind) -> bool {
    is_border(plain) && (kind != AgentKind::Pi || !plain.starts_with(' '))
}

fn is_draft_prompt_line(plain: &str, kind: AgentKind) -> bool {
    if kind == AgentKind::Codex {
        return plain.starts_with("› ") || plain.starts_with("›\u{00A0}");
    }
    let lead = strip_left(plain, 2);
    lead.starts_with("❯ ") || lead.starts_with("❯\u{00A0}")
}

/// Detect the bottom edge (`╹▀▀▀▀...`) of an `OpenCode`/Kilo Code composer rail,
/// returning the column index immediately past the last block glyph.
#[must_use]
pub(crate) fn open_code_composer_bottom_edge(line: &str) -> Option<usize> {
    let mut col = 0usize;
    let mut saw_corner = false;
    let mut blocks = 0usize;
    let mut last_end = 0usize;
    for ch in line.chars() {
        let w = display_width(ch);
        if !saw_corner {
            if ch != '\u{2579}' && ch != ' ' {
                return None;
            }
            saw_corner = ch == '\u{2579}';
        } else if ch == '\u{2580}' {
            blocks += 1;
            last_end = col + w;
        } else if blocks > 0 {
            break;
        } else {
            return None;
        }
        col += w;
    }
    (blocks >= 16).then_some(last_end)
}

/// Return `true` when `plain` is an empty prompt glyph (`❯`, `>`, or `›`).
#[must_use]
pub(crate) fn is_agent_empty_prompt(plain: &str) -> bool {
    matches!(trim_spaces(plain), "❯" | ">" | "›")
}

/// Return `true` when `plain` is a footer shortcut or session-info hint line.
#[must_use]
pub(crate) fn is_agent_footer_hint(plain: &str, kind: AgentKind) -> bool {
    if parse_agent_status(plain).is_some() {
        return false;
    }
    let t = trim_spaces(plain);
    if t.is_empty() || ["• ", "● ", "› ", "❯ "].iter().any(|p| t.starts_with(p)) {
        return false;
    }
    let lower = t.to_lowercase();
    if AGENT_FOOTER_HINTS.iter().any(|h| lower.contains(h)) || (kind == AgentKind::Grok && t.contains('⇣')) {
        return true;
    }
    matches!(kind, AgentKind::Codex | AgentKind::Grok) && (t.contains(" · /") || t.contains(" · ~/"))
}

fn is_codex_wrapped_footer_continuation(plain_slice: &[String], idx: usize) -> bool {
    if !plain_slice[idx].starts_with("  ") {
        return false;
    }
    let min_start = idx.saturating_sub(8);
    let mut start = idx;
    while start > min_start && plain_slice[start - 1].starts_with("  ") {
        start -= 1;
    }
    let max_end = plain_slice.len().min(start + 9);
    let mut end = idx + 1;
    while end < max_end && plain_slice[end].starts_with("  ") {
        end += 1;
    }
    if end - start < 2 {
        return false;
    }
    if (start..end).any(|j| j != idx && is_agent_footer_hint(&plain_slice[j], AgentKind::Codex)) {
        return true;
    }
    let joined: String = plain_slice[start..end]
        .iter()
        .map(|s| trim_spaces(s))
        .collect::<Vec<_>>()
        .join(" ");
    is_agent_footer_hint(&joined, AgentKind::Codex)
}
