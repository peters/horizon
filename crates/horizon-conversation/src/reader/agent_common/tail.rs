//! Trailing composer-box, draft-prompt, and footer-hint trimming shared by
//! line-format and boxed-format readers.

use crate::AgentKind;
use crate::reader::common::{is_border, strip_left, trim_spaces};
use crate::reader::input::{TerminalLine, display_width};

use crate::reader::live_status::is_live_status_line;

use super::codex::drop_codex_tail;
use super::{full_row_band_bg, is_dim_placeholder, is_heavy_rail, strip_heavy_border};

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

/// First footer segment of Agy below a composer that takes text: idle, working,
/// and with messages in its queue (Agy 1.6.2, and Agy 1.6.7 with the arrow).
const AGY_COMPOSER_FOOTERS: &[&str] = &[
    "? for shortcuts",
    "esc to cancel",
    "press up to edit queued messages",
    "press ↑ to edit queued messages",
];

/// Text of an Agy footer after its composer hint: the mode, model and effort.
#[must_use]
pub(crate) fn after_agy_footer_hint(footer: &str) -> &str {
    AGY_COMPOSER_FOOTERS
        .iter()
        .find_map(|hint| {
            let (head, rest) = footer.split_at_checked(hint.len())?;
            head.eq_ignore_ascii_case(hint).then(|| trim_spaces(rest))
        })
        .unwrap_or(footer)
}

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

    if kind == AgentKind::Codex {
        return drop_codex_tail(terminal_slice, plain_slice);
    }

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
        if !(is_composer_rule(p, kind) || empty_prompt || is_agent_footer_hint(p, kind) || is_dim || is_post) {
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

pub(crate) fn has_live_agy_composer(terminal_slice: &[TerminalLine], plain_slice: &[String]) -> bool {
    let Some(span) = paired_composer_span(terminal_slice, plain_slice, AgentKind::Agy) else {
        return false;
    };
    let inner_has_option = ((span.upper + 1)..span.inner_lower)
        .filter(|&i| !plain_slice[i].is_empty())
        .any(|i| starts_with_numbered_option(&plain_slice[i]));
    if inner_has_option {
        return false;
    }
    let footer = &plain_slice[(span.footer_lower + 1)..span.tail];
    let has_prompt_nav = footer.iter().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.contains("enter to select")
            || lower.contains("to navigate")
            || lower.contains("enter to confirm")
            || lower.contains("press enter to confirm")
    });
    if has_prompt_nav {
        return false;
    }
    footer.iter().any(|line| {
        trim_spaces(line).split("  ").flat_map(|col| col.split('·')).any(|seg| {
            let s = trim_spaces(seg);
            AGY_COMPOSER_FOOTERS.iter().any(|hint| s.eq_ignore_ascii_case(hint))
        })
    })
}

fn starts_with_numbered_option(plain: &str) -> bool {
    let trimmed = trim_spaces(plain);
    let rest = trimmed.strip_prefix('>').map_or(trimmed, trim_spaces);
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    (1..=2).contains(&digits) && rest.get(digits..).is_some_and(|after| after.starts_with(". "))
}

pub(crate) fn pi_composer_span(terminal_slice: &[TerminalLine], plain_slice: &[String]) -> Option<(usize, usize)> {
    paired_composer_span(terminal_slice, plain_slice, AgentKind::Pi).map(|span| (span.upper, span.inner_lower))
}

struct ComposerSpan {
    upper: usize,
    inner_lower: usize,
    footer_lower: usize,
    tail: usize,
}

fn paired_composer_start(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    tail: usize,
    kind: AgentKind,
) -> Option<usize> {
    paired_composer_span_with_tail(terminal_slice, plain_slice, tail, kind).map(|span| span.upper)
}

fn paired_composer_span(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    kind: AgentKind,
) -> Option<ComposerSpan> {
    let tail = plain_slice
        .iter()
        .rposition(|line| !line.is_empty())
        .map_or(0, |i| i + 1);
    (tail > 0)
        .then(|| paired_composer_span_with_tail(terminal_slice, plain_slice, tail, kind))
        .flatten()
}

fn paired_composer_span_with_tail(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    tail: usize,
    kind: AgentKind,
) -> Option<ComposerSpan> {
    if kind == AgentKind::Grok
        && let Some(box_start) = grok_boxed_composer_start(plain_slice, tail)
    {
        return Some(ComposerSpan {
            upper: box_start,
            inner_lower: box_start,
            footer_lower: box_start,
            tail,
        });
    }
    let menu_rule = (kind == AgentKind::Agy)
        .then(|| agy_command_menu_rule(plain_slice, tail))
        .flatten();
    let footer_lower = if let Some(rule) = menu_rule {
        rule
    } else {
        let lower_min = tail.saturating_sub(12);
        let rule = (lower_min..tail)
            .rev()
            .find(|&i| is_composer_rule(&plain_slice[i], kind))?;
        let footer_non_empty = ((rule + 1)..tail).filter(|&i| !plain_slice[i].is_empty()).count();
        if footer_non_empty > 4 {
            return None;
        }
        rule
    };
    let inner_lower = if kind == AgentKind::Agy {
        agy_task_strip_top(plain_slice, footer_lower).unwrap_or(footer_lower)
    } else {
        footer_lower
    };
    let upper_min = inner_lower.saturating_sub(14);
    for upper in (upper_min..inner_lower).rev() {
        if !is_composer_rule(&plain_slice[upper], kind) {
            continue;
        }
        let inner: Vec<usize> = ((upper + 1)..inner_lower)
            .filter(|&i| !plain_slice[i].is_empty())
            .collect();
        if kind == AgentKind::Pi {
            return inner
                .iter()
                .all(|&i| full_row_band_bg(&terminal_slice[i]).is_none())
                .then_some(ComposerSpan {
                    upper,
                    inner_lower,
                    footer_lower,
                    tail,
                });
        }
        if inner.is_empty() {
            return Some(ComposerSpan {
                upper,
                inner_lower,
                footer_lower,
                tail,
            });
        }
        let first = trim_spaces(&plain_slice[inner[0]]);
        let ok_lead = (kind == AgentKind::Agy && first.starts_with('>'))
            || (kind == AgentKind::Grok && (first.starts_with('❯') || first.starts_with('>')))
            || (kind == AgentKind::Codex && first.starts_with('›'));
        let wrapped_ok = inner[1..].iter().all(|&i| plain_slice[i].starts_with("  "));
        return (ok_lead && wrapped_ok).then_some(ComposerSpan {
            upper,
            inner_lower,
            footer_lower,
            tail,
        });
    }
    None
}

/// Agy 1.6 lists its commands below the composer while the draft starts with
/// `/`. The marker `> ` of the selected command is not a prompt of the person.
/// Return the composer rule above the list (CONV-177).
fn agy_command_menu_rule(plain_slice: &[String], tail: usize) -> Option<usize> {
    let keys = (tail.saturating_sub(AGY_MENU_FOOTER_ROWS)..tail)
        .rev()
        .find(|&idx| trim_spaces(&plain_slice[idx]) == AGY_MENU_KEYS)?;
    let rule = (keys.saturating_sub(AGY_MENU_MAX_ROWS)..keys)
        .rev()
        .find(|&idx| is_composer_rule(&plain_slice[idx], AgentKind::Agy))?;
    plain_slice[rule + 1..keys]
        .iter()
        .all(|row| row.is_empty() || row.starts_with("  ") || row.starts_with("> /"))
        .then_some(rule)
}

const AGY_MENU_KEYS: &str = "↑/↓ Navigate · enter Select · tab Complete";
const AGY_MENU_FOOTER_ROWS: usize = 4;
const AGY_MENU_MAX_ROWS: usize = 24;

/// Agy lists its running tasks and subagents between the composer and the
/// footer rule: `● [18:07:26] <command> running`, `● Agent(<role>) · …`, and
/// `↓ <n> more`. Return the composer rule above one or two such strips, so the
/// strips are cut with the composer (CONV-143, CONV-147).
fn agy_task_strip_top(plain_slice: &[String], lower: usize) -> Option<usize> {
    let first = agy_single_strip_top(plain_slice, lower)?;
    Some(agy_single_strip_top(plain_slice, first).unwrap_or(first))
}

const AGY_STRIP_SECTION_MAX_ROWS: usize = 4;

fn agy_single_strip_top(plain_slice: &[String], lower: usize) -> Option<usize> {
    let mut task_rows = 0usize;
    let mut subagent_rows = 0usize;
    let mut pending_more = false;
    for idx in (0..lower).rev() {
        let plain = &plain_slice[idx];
        if is_composer_rule(plain, AgentKind::Agy) {
            return (!pending_more && (task_rows > 0 || subagent_rows > 0)).then_some(idx);
        }
        if is_agy_strip_more_row(plain) {
            if pending_more {
                return None;
            }
            pending_more = true;
        } else if is_agy_task_row(plain) {
            task_rows += 1 + usize::from(std::mem::replace(&mut pending_more, false));
            if task_rows > AGY_STRIP_SECTION_MAX_ROWS {
                return None;
            }
        } else if is_agy_subagent_row(plain) {
            subagent_rows += 1 + usize::from(std::mem::replace(&mut pending_more, false));
            if subagent_rows > AGY_STRIP_SECTION_MAX_ROWS {
                return None;
            }
        } else {
            return None;
        }
    }
    None
}

/// `● [HH:MM:SS] <command> <state>`. The dot blinks to `○` or is not drawn.
fn is_agy_task_row(plain: &str) -> bool {
    if plain.bytes().take_while(|&b| b == b' ').count() > 2 {
        return false;
    }
    let row = trim_spaces(plain);
    let rest = ["● ", "○ "]
        .iter()
        .find_map(|glyph| row.strip_prefix(glyph))
        .unwrap_or(row);
    let Some((clock, command)) = rest.strip_prefix('[').and_then(|r| r.split_once("] ")) else {
        return false;
    };
    let is_clock = clock.len() == 8
        && clock.bytes().enumerate().all(|(i, b)| {
            if i == 2 || i == 5 {
                b == b':'
            } else {
                b.is_ascii_digit()
            }
        });
    is_clock && !trim_spaces(command).is_empty()
}

/// `● Agent(<type>: <role>) · <model>  <activity> · <duration>`. The dot can
/// blink or show completion, and a narrow screen can cut the right end.
fn is_agy_subagent_row(plain: &str) -> bool {
    if plain.bytes().take_while(|&b| b == b' ').count() > 2 {
        return false;
    }
    let row = trim_spaces(plain);
    let rest = ["● ", "○ ", "✓ ", "✗ ", "✘ "]
        .iter()
        .find_map(|glyph| row.strip_prefix(glyph))
        .unwrap_or(row);
    let Some(inside) = rest.strip_prefix("Agent(") else {
        return false;
    };
    inside.starts_with(|ch: char| ch.is_ascii_alphanumeric() || ch == '_')
        && (inside.contains(')') || inside.ends_with("...") || inside.ends_with('…'))
}

/// `  ↓ 1 more` at the bottom of a task or subagent strip.
fn is_agy_strip_more_row(plain: &str) -> bool {
    if plain.bytes().take_while(|&b| b == b' ').count() > 4 {
        return false;
    }
    trim_spaces(plain)
        .strip_prefix("↓ ")
        .and_then(|rest| rest.strip_suffix(" more"))
        .is_some_and(|count| !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit()))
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
    if is_live_status_line(kind, plain) {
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
