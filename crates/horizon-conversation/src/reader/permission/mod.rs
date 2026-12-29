//! Trailing permission and approval prompt extraction for conversation readers.
//!
//! Recognizes recorded interactive permission prompts for Claude Code and Codex,
//! and provides a conservative unknown-prompt safety net across all seven agent
//! kinds so an unrecognized interactive prompt never leaves the composer in a
//! state that accepts free text and sends Enter into it.

mod agy;
mod body;
mod codex_screens;
mod draft;
mod frame;
mod option_rows;
mod plan;
mod proceed;
mod rows;
mod unnumbered;

use crate::model::{
    AgentKind, DocumentLimits, PermissionPrompt, PermissionPromptCode, PermissionPromptField, PermissionPromptKind,
    PermissionPromptOption,
};
use crate::reader::agent_common::codex::{has_live_codex_composer, is_proved_codex_person_line};
use crate::reader::agent_common::has_live_agy_composer;
use crate::reader::claude::history::ClaudeLinePositions;
use crate::reader::claude::{ends_earlier_form, input_box_span};
use crate::reader::common::{STATUS_GLYPHS, is_border, is_hint_line, trim_spaces};
use crate::reader::input::{ReaderLimits, TerminalLine, clamp_utf8};
use crate::reader::line_format::is_proved_agy_person_line;

use body::{
    build_bounded_code, extract_codex_edit_metadata, extract_codex_permission_metadata,
    extract_command_target_and_description, extract_edit_target_and_diff, extract_plan_markdown,
    extract_tool_target_description_and_payload, strip_outer_dashed_rules, trim_outer_blank_lines,
};
pub(crate) use draft::menu_above_draft;
use frame::{claude_form_frame, is_opening_rule};
use plan::{is_claude_plan_prompt, name_change_field};
use proceed::claude_form;
use rows::{join_wrapped_labels, without_command_gutter};
use unnumbered::question_above_unnumbered_options;

pub(crate) use agy::{AgyForm, AgyFormContent, is_full_rule, open_agy_form};
pub(crate) use body::terminal_question;
pub use option_rows::join_codex_option_rows;

const TAIL_SCAN_LIMIT: usize = 80;

struct NumberedOption {
    line_idx: usize,
    number: usize,
    cursor: bool,
    label: String,
}

/// Extract a trailing permission or approval prompt from `plain_slice`.
///
/// Returns `Some((tail_start_line_index, prompt))` when a recognized permission
/// prompt or an unrecognized prompt-like tail is detected.
#[must_use]
pub(crate) fn extract_trailing_permission(
    kind: AgentKind,
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
) -> Option<(usize, PermissionPrompt)> {
    let claude_positions = (kind == AgentKind::Claude)
        .then(|| ClaudeLinePositions::classify(plain_slice, terminal_slice, plain_slice.len()));
    extract_trailing_permission_with_claude_positions(kind, terminal_slice, plain_slice, claude_positions.as_ref())
}

/// Extract a trailing permission or approval prompt using a precomputed
/// [`ClaudeLinePositions`] pass when `kind == AgentKind::Claude`.
#[must_use]
pub(crate) fn extract_trailing_permission_with_claude_positions(
    kind: AgentKind,
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    claude_positions: Option<&ClaudeLinePositions>,
) -> Option<(usize, PermissionPrompt)> {
    let last_idx = plain_slice
        .iter()
        .rposition(|l| !l.trim().is_empty() && !is_border(l))?;
    if kind == AgentKind::Claude && input_box_span(plain_slice, terminal_slice).is_some() {
        return menu_above_draft(terminal_slice, plain_slice);
    }
    if (kind == AgentKind::Codex && has_live_codex_composer(terminal_slice, plain_slice))
        || (kind == AgentKind::Agy && has_live_agy_composer(terminal_slice, plain_slice))
    {
        return None;
    }
    let lower_last = plain_slice[last_idx].to_lowercase();
    if lower_last.contains("? for shortcuts") || lower_last.contains("ctrl+p commands") {
        return None;
    }

    let tail_start = permission_tail_start(kind, plain_slice, last_idx);
    if tail_start > last_idx {
        return None;
    }
    let tail = &plain_slice[tail_start..=last_idx];
    let term_tail = &terminal_slice[tail_start..=last_idx];

    match kind {
        AgentKind::Claude => {
            if let Some((rel_start, overlay)) = parse_claude_agent_overlay(tail, tail_start, claude_positions) {
                return Some((tail_start + rel_start, overlay));
            }
            let is_open_above = tail_start > 0 && is_opening_rule(&plain_slice[tail_start - 1]);
            if let Some((rel_start, prompt)) = parse_claude_permission(tail, term_tail, is_open_above, 1) {
                return Some((tail_start + rel_start, prompt));
            }
        }
        AgentKind::Codex => {
            return codex_prompt(tail, term_tail).map(|(rel_start, prompt)| (tail_start + rel_start, prompt));
        }
        AgentKind::OpenCode | AgentKind::Agy | AgentKind::KiloCode | AgentKind::Pi | AgentKind::Grok => {}
    }

    detect_unknown_prompt_tail(tail).map(|(rel_start, prompt)| (tail_start + rel_start, prompt))
}

/// The question, the list or the screen that Codex has open in these rows.
#[must_use]
pub(crate) fn codex_prompt(tail: &[String], term_tail: &[TerminalLine]) -> Option<(usize, PermissionPrompt)> {
    parse_codex_agent_overlay(tail)
        .or_else(|| codex_screens::open_screen(tail))
        .or_else(|| parse_codex_permission(tail, term_tail))
        .or_else(|| detect_unknown_prompt_tail(tail))
}

/// Whether `lines[idx]` is a cursor-prefixed numbered option or expandable menu
/// row belonging to an interactive prompt or question menu (never a user turn).
#[must_use]
pub(crate) fn is_prompt_option_line_in_list(lines: &[String], idx: usize, body_end: usize, cursors: &[char]) -> bool {
    if let Some(opt) = parse_numbered_option(&lines[idx], cursors) {
        if !opt.cursor {
            return false;
        }
        let look_ahead_end = body_end.min(idx.saturating_add(7));
        for line in &lines[(idx + 1)..look_ahead_end] {
            if let Some(next) = parse_numbered_option(line, cursors)
                && next.number == opt.number + 1
            {
                return true;
            }
            if is_prompt_key_hint_line(line) {
                return true;
            }
        }
        if opt.number > 1 {
            let look_back_start = idx.saturating_sub(6);
            for line in &lines[look_back_start..idx] {
                if let Some(prev) = parse_numbered_option(line, cursors)
                    && prev.number + 1 == opt.number
                {
                    return true;
                }
            }
        }
        return false;
    }

    // Cursor on an expandable/collapsible menu row (e.g. `❯ ▾ More models`)
    // embedded inside a numbered picker list.
    let trimmed = trim_spaces(&lines[idx]);
    let Some(first) = trimmed.chars().next() else {
        return false;
    };
    if !cursors.contains(&first) {
        return false;
    }
    let after_cursor = trim_spaces(&trimmed[first.len_utf8()..]);
    if !after_cursor.starts_with('▸') && !after_cursor.starts_with('▾') {
        return false;
    }
    let look_back_start = idx.saturating_sub(4);
    let has_prev_opt = lines[look_back_start..idx]
        .iter()
        .any(|line| parse_numbered_option(line, cursors).is_some());
    let look_ahead_end = body_end.min(idx.saturating_add(5));
    let has_next_opt_or_hint = lines[(idx + 1)..look_ahead_end]
        .iter()
        .any(|line| parse_numbered_option(line, cursors).is_some() || is_prompt_key_hint_line(line));
    has_prev_opt || has_next_opt_or_hint
}

/// Strip embedded (historical/answered) prompt option lists and key-hint
/// footers from `plain_slice[..body_end]` so answered prompts left in
/// scrollback never become user bubbles or agent prose.
///
/// Returns the earliest `menu_start` index of any prompt menu near the tail
/// that was NOT stripped only because no later content had appeared yet.
pub(crate) fn strip_embedded_prompt_menus(plain_slice: &mut [String], body_end: usize) -> Option<usize> {
    strip_embedded_prompt_menus_impl(None, plain_slice, body_end)
}

/// Same as [`strip_embedded_prompt_menus`] for a line-format agent. The style
/// of the rows tells a menu of Codex and Agy from text with numbers: a
/// submitted prompt that starts with `1. ` is not a menu, and a key hint
/// without a cursor on an option does not make a list a menu.
pub(crate) fn strip_embedded_prompt_menus_for_kind(
    kind: AgentKind,
    terminal_slice: &[TerminalLine],
    plain_slice: &mut [String],
    body_end: usize,
) -> Option<usize> {
    let is_styled =
        matches!(kind, AgentKind::Codex | AgentKind::Agy) && terminal_slice.iter().any(TerminalLine::has_ansi);
    strip_embedded_prompt_menus_impl(is_styled.then_some((kind, terminal_slice)), plain_slice, body_end)
}

fn strip_embedded_prompt_menus_impl(
    styled: Option<(AgentKind, &[TerminalLine])>,
    plain_slice: &mut [String],
    body_end: usize,
) -> Option<usize> {
    const ALL_CURSORS: &[char] = &['❯', '›', '>'];
    let mut unstripped_tail_menu: Option<usize> = None;
    let mut idx = 0usize;
    while idx < body_end {
        if styled.is_some_and(|(kind, rows)| is_styled_person_row(kind, &plain_slice[idx], &rows[idx])) {
            idx += 1;
            continue;
        }
        let Some(first) = parse_numbered_option(&plain_slice[idx], ALL_CURSORS) else {
            idx += 1;
            continue;
        };
        if first.number != 1 {
            idx += 1;
            continue;
        }
        let mut expected = 2usize;
        let mut has_cursor = first.cursor;
        let mut last_opt_idx = idx;
        let mut scan = idx + 1;
        while scan < body_end {
            let line = &plain_slice[scan];
            if let Some(next) = parse_numbered_option(line, ALL_CURSORS) {
                if next.number == expected && expected <= DocumentLimits::MAX_PERMISSION_OPTIONS {
                    has_cursor |= next.cursor;
                    last_opt_idx = scan;
                    expected += 1;
                    scan += 1;
                    continue;
                }
                break;
            }
            if line.trim().is_empty() || line.starts_with("   ") {
                scan += 1;
                if scan > last_opt_idx + 4 {
                    break;
                }
                continue;
            }
            break;
        }
        let option_count = expected - 1;
        if option_count < 2 {
            idx += 1;
            continue;
        }
        let mut menu_end = last_opt_idx;
        let mut has_footer = false;
        let footer_limit = body_end.min(last_opt_idx + 5);
        for (offset, line) in plain_slice[(last_opt_idx + 1)..footer_limit].iter().enumerate() {
            let pos = last_opt_idx + 1 + offset;
            if is_prompt_key_hint_line(line) {
                has_footer = true;
                menu_end = pos;
                break;
            }
            if line.starts_with("   ") && !line.trim().is_empty() {
                menu_end = pos;
            } else if !line.trim().is_empty() {
                break;
            }
        }
        let has_later_content =
            ((menu_end + 1)..body_end).any(|j| !plain_slice[j].trim().is_empty() && !is_border(&plain_slice[j]));
        if (has_cursor || (has_footer && styled.is_none())) && has_later_content {
            let menu_start = find_embedded_prompt_heading_start(plain_slice, idx);
            for line in &mut plain_slice[menu_start..=menu_end] {
                line.clear();
            }
            idx = menu_end + 1;
        } else {
            if !has_later_content {
                let menu_start = find_embedded_prompt_heading_start(plain_slice, idx);
                unstripped_tail_menu = Some(unstripped_tail_menu.map_or(menu_start, |cur| cur.min(menu_start)));
            }
            idx += 1;
        }
    }
    unstripped_tail_menu
}

fn is_styled_person_row(kind: AgentKind, plain: &str, line: &TerminalLine) -> bool {
    match kind {
        AgentKind::Codex => line.has_ansi() && is_proved_codex_person_line(plain, line),
        AgentKind::Agy => is_proved_agy_person_line(plain, line),
        _ => false,
    }
}

fn find_embedded_prompt_heading_start(plain_slice: &[String], first_option_idx: usize) -> usize {
    let search_start = first_option_idx.saturating_sub(3);
    for pos in (search_start..first_option_idx).rev() {
        let trimmed = trim_spaces(&plain_slice[pos]);
        if trimmed.is_empty() || is_border(trimmed) {
            continue;
        }
        let lower = trimmed.to_lowercase();
        let is_prompt_heading = lower.ends_with('?')
            && (lower.contains("ready to code")
                || lower.contains("do you want to")
                || lower.contains("would you like to")
                || lower.contains("switch model")
                || lower.contains("do you trust"));
        if is_prompt_heading {
            return pos;
        }
        break;
    }
    first_option_idx
}

fn is_prompt_key_hint_line(line: &str) -> bool {
    let lower = trim_spaces(line).to_lowercase();
    lower.contains("esc to cancel")
        || lower.contains("enter to confirm")
        || lower.contains("enter to select")
        || lower.contains("ctrl-g to edit")
        || lower.contains("press enter to confirm")
        || lower.contains("tab to amend")
        || (lower.contains("to navigate") && lower.contains("cancel"))
}

/// Earliest line index in `lines[..body_end]` that a future trailing
/// permission prompt or agent overlay (including Rewind, up to
/// [`TAIL_SCAN_LIMIT`] = 80 lines plus preceding blank/border lines, and the
/// whole open Claude Code form) could consume when more lines are appended after `body_end`.
#[must_use]
pub(crate) fn permission_tail_lookback_start(kind: AgentKind, lines: &[String], body_end: usize) -> usize {
    if body_end == 0 {
        return 0;
    }
    let mut start = bounded_tail_start(kind, lines, body_end - 1);
    if kind == AgentKind::Claude
        && let Some(frame) = claude_form_frame(lines, body_end - 1)
    {
        // The terminal can still draw this form, so its dashed rules do not count yet.
        start = start.min(frame.start);
    }
    while start > 0 && (lines[start - 1].is_empty() || is_border(&lines[start - 1])) {
        start -= 1;
    }
    start
}

fn permission_tail_start(kind: AgentKind, lines: &[String], last_idx: usize) -> usize {
    if kind == AgentKind::Claude
        && let Some(frame) = claude_form_frame(lines, last_idx)
        && frame.has_payload
    {
        return frame.start;
    }
    bounded_tail_start(kind, lines, last_idx)
}

fn bounded_tail_start(kind: AgentKind, lines: &[String], last_idx: usize) -> usize {
    let win = last_idx.saturating_sub(TAIL_SCAN_LIMIT);
    (win..=last_idx)
        .rev()
        .find(|&i| {
            let s = &lines[i];
            let t = trim_spaces(s);
            match kind {
                AgentKind::Claude => {
                    s.starts_with("● ")
                        || s.starts_with("⏺ ")
                        || t.starts_with('⎿')
                        || ends_earlier_form(&lines[..=last_idx], i)
                        || STATUS_GLYPHS
                            .iter()
                            .any(|g| s.starts_with(g) && s[g.len()..].starts_with(' '))
                        || ((t == "❯" || s.starts_with("❯ ")) && parse_numbered_option(s, &['❯']).is_none())
                }
                AgentKind::Codex => {
                    ["• ", "✔ ", "✗ "].iter().any(|mark| s.starts_with(mark))
                        || ((t == "›" || s.starts_with("› ")) && parse_numbered_option(s, &['›']).is_none())
                }
                AgentKind::Agy | AgentKind::Grok => {
                    s.starts_with("● ")
                        || ((t == ">" || t == "❯" || s.starts_with("> ") || s.starts_with("❯ "))
                            && parse_numbered_option(s, &['❯', '›', '>']).is_none())
                }
                AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Pi => false,
            }
        })
        .map_or(win, |i| i + 1)
}

fn parse_claude_agent_overlay(
    tail: &[String],
    tail_start: usize,
    claude_positions: Option<&ClaudeLinePositions>,
) -> Option<(usize, PermissionPrompt)> {
    let last_idx = tail.iter().rposition(|l| !l.trim().is_empty() && !is_border(l))?;
    if claude_positions.is_some_and(|pos| !pos.is_boundary_or_preamble(tail_start + last_idx)) {
        return None;
    }
    let last_lower = trim_spaces(&tail[last_idx]).to_lowercase();

    // `Esc` first leaves the search field of a menu with tabs ("esc to go
    // back", or "esc to clear" after text). The menu itself stays open.
    let is_close_overlay_footer = last_lower.contains("esc to close")
        || (last_lower.contains("to navigate") && last_lower.contains("to switch tabs"));
    let is_nav_continue_overlay_footer = last_lower.contains("esc to cancel")
        && last_lower.contains("to navigate")
        && last_lower.contains("enter to continue");
    let is_picker_overlay_footer = last_lower.contains("esc to cancel")
        && (last_lower.contains("enter to save")
            || last_lower.contains("enter to collapse")
            || last_lower.contains("enter to expand")
            || last_lower.contains("to use this session only")
            || last_lower.contains("←/→ to adjust")
            || last_lower.contains("←/→ to switch"));

    if !is_close_overlay_footer && !is_nav_continue_overlay_footer && !is_picker_overlay_footer {
        return None;
    }
    if last_lower.contains("enter to select") {
        return None;
    }

    let border_idx = tail[..last_idx].iter().rposition(|l| is_border(l));
    if (is_close_overlay_footer || is_nav_continue_overlay_footer)
        && !border_idx.is_some_and(|b| {
            !tail[b].starts_with(' ') && claude_positions.is_none_or(|pos| pos.is_boundary_or_preamble(tail_start + b))
        })
    {
        return None;
    }
    let content_start_search = border_idx.map_or(0, |b| b + 1);
    let title_idx = (content_start_search..last_idx).find(|&i| !tail[i].trim().is_empty() && !is_border(&tail[i]))?;
    if claude_positions.is_some_and(|pos| !pos.is_boundary_or_preamble(tail_start + title_idx)) {
        return None;
    }
    let raw_title = trim_spaces(&tail[title_idx]);
    let title_lower = raw_title.to_lowercase();

    // Never treat an AskUserQuestion, a permission approval prompt, or an idle
    // composer mode/hint footer (left above a ghost overlay key-hint line) as
    // an agent overlay.
    if title_lower.ends_with('?')
        || is_hint_line(raw_title, false)
        || raw_title.starts_with("Ask · ")
        || title_lower.contains("do you want to")
        || title_lower.contains("would you like to")
        || title_lower.contains("do you trust")
        || title_lower.contains("ready to code")
        || title_lower.contains("allow ")
        || title_lower.starts_with("bash command")
        || title_lower.starts_with("edit file")
        || title_lower.starts_with("create file")
        || title_lower.starts_with("write file")
    {
        return None;
    }

    let title = format_overlay_title(raw_title);
    Some((
        title_idx,
        PermissionPrompt {
            kind: PermissionPromptKind::AgentOverlay,
            title: clamp_text(&title),
            target: None,
            environment: None,
            description: None,
            fields: Vec::new(),
            code: None,
            options: Vec::new(),
            default_option: None,
        },
    ))
}

fn format_overlay_title(raw: &str) -> String {
    let words: Vec<&str> = raw.split_whitespace().collect();
    if words.len() >= 3 && words[0].eq_ignore_ascii_case("settings") {
        return "Settings".to_owned();
    }
    words.join(" ")
}

/// `markers` is the number of options that have the cursor `❯`: one, or none while the field below has it.
fn parse_claude_permission(
    tail: &[String],
    term_tail: &[TerminalLine],
    is_open_above: bool,
    markers: usize,
) -> Option<(usize, PermissionPrompt)> {
    if let Some(question) = question_above_unnumbered_options(tail) {
        let above = &without_command_gutter(tail, question)[..=question];
        return claude_form(above, term_tail, question, is_open_above, &[]);
    }
    let mut options = collect_numbered_options(tail, &['❯']);
    if options.len() < 2 {
        return None;
    }
    let cursor_count = options.iter().filter(|o| o.cursor).count();
    if cursor_count != markers {
        return None;
    }
    let first_opt_idx = options[0].line_idx;
    let last_opt_idx = options[options.len() - 1].line_idx;

    let footer_slice = &tail[(last_opt_idx + 1)..];
    // "Enter to submit" is the footer while an own answer is in the edit row.
    let is_ask_user_question = footer_slice.iter().any(|l| {
        let lower = l.to_lowercase();
        lower.contains("enter to select") || lower.contains("enter to submit")
    }) || options
        .iter()
        .any(|o| o.label.starts_with("[ ] ") || o.label.starts_with("[✔] ") || o.label.starts_with("[x] "));
    if is_ask_user_question {
        return None;
    }

    let plain = without_command_gutter(tail, first_opt_idx);
    let header_lines = &plain[..first_opt_idx];
    let title_idx = header_lines
        .iter()
        .rposition(|l| {
            let t = trim_spaces(l);
            !t.is_empty() && !is_border(l) && t.ends_with('?')
        })
        .or_else(|| header_lines.iter().rposition(|l| !l.trim().is_empty() && !is_border(l)))?;
    let title_text = trim_spaces(&header_lines[title_idx]);
    let title_lower = title_text.to_lowercase();

    let is_known_heading = title_lower.contains("do you want to")
        || title_lower.contains("would you like to")
        || title_lower.contains("do you trust")
        || title_lower.contains("switch model")
        || title_lower.contains("ready to code")
        || title_lower.contains("allow ")
        || title_lower.ends_with('?');

    if !is_known_heading {
        return None;
    }

    // Do not intercept Claude AskUserQuestion forms (which carry "Type something.").
    if options.iter().any(|o| {
        let lower = o.label.to_lowercase();
        matches!(
            lower.as_str(),
            "type something." | "type something" | "type something else." | "type something else"
        )
    }) {
        return None;
    }

    let (start, mut prompt) = claude_form(header_lines, term_tail, title_idx, is_open_above, &options)?;
    join_wrapped_labels(&mut options, tail, term_tail, None);
    name_change_field(&mut options, tail);
    (prompt.options, prompt.default_option) = build_numbered_prompt_options(&options);
    Some((start, prompt))
}

type ClaudeCard = (
    PermissionPromptKind,
    Option<String>,
    Option<String>,
    Vec<PermissionPromptField>,
    Option<PermissionPromptCode>,
);

fn is_command_heading(row: &str) -> bool {
    let row = trim_spaces(row).to_lowercase();
    ["bash command", "run command", "shell command"]
        .iter()
        .any(|heading| row.starts_with(heading))
}

/// `None` means that the rows ask to proceed but are not a complete form.
fn classify_claude_prompt(
    title: &str,
    body: &[String],
    body_terms: &[TerminalLine],
    options: &[NumberedOption],
) -> Option<ClaudeCard> {
    let title_lower = title.to_lowercase();
    let non_border_pairs: Vec<(&str, &TerminalLine)> = body
        .iter()
        .zip(body_terms.iter())
        .filter(|(l, _)| !is_border(l))
        .map(|(l, t)| (l.as_str(), t))
        .collect();
    let non_border: Vec<&str> = non_border_pairs.iter().map(|(l, _)| *l).collect();
    let first_non_empty = non_border.iter().copied().find(|l| !l.trim().is_empty());
    let first_lower = first_non_empty.map(|l| trim_spaces(l).to_lowercase());

    if title_lower.contains("trust the files")
        || title_lower.contains("trust this folder")
        || first_lower
            .as_deref()
            .is_some_and(|l| l.contains("quick safety check") || l.contains("trust the files"))
    {
        let target = non_border
            .iter()
            .copied()
            .map(trim_spaces)
            .find(|l| l.starts_with('/') || l.starts_with("~/"))
            .map(str::to_owned);
        return Some((PermissionPromptKind::TrustFolder, target, None, Vec::new(), None));
    }

    let is_edit = title_lower.contains("edit")
        || title_lower.contains("create ")
        || title_lower.contains("write ")
        || first_lower
            .as_deref()
            .is_some_and(|l| l.starts_with("edit file") || l.starts_with("create file") || l.starts_with("write file"));
    if is_edit {
        let (target, code_lines) = extract_edit_target_and_diff(&non_border);
        let code = build_bounded_code(Some("diff"), &code_lines);
        return Some((PermissionPromptKind::Edit, target, None, Vec::new(), code));
    }

    if is_claude_plan_prompt(&title_lower, &non_border, options) {
        let plan_lines = extract_plan_markdown(&non_border_pairs);
        let code = build_bounded_code(Some("markdown"), &plan_lines);
        return Some((PermissionPromptKind::Plan, None, None, Vec::new(), code));
    }
    if title_lower == "would you like to proceed?" {
        // A short terminal does not hold the plan. The first answer still proves the form.
        return PermissionPrompt::is_plan_answer(&options.first()?.label)
            .then(|| (PermissionPromptKind::Tool, None, None, Vec::new(), None));
    }

    if first_non_empty.is_some_and(is_command_heading) {
        let (target, cmd_lines, description) = extract_command_target_and_description(&non_border_pairs);
        if !cmd_lines.is_empty() {
            let code = build_bounded_code(Some("bash"), &cmd_lines);
            return Some((PermissionPromptKind::Command, target, description, Vec::new(), code));
        }
    }

    let (target, description, fields, code_lines) =
        extract_tool_target_description_and_payload(&title_lower, &non_border_pairs);
    let code = build_bounded_code(None, &code_lines);
    Some((PermissionPromptKind::Tool, target, description, fields, code))
}

fn parse_codex_agent_overlay(tail: &[String]) -> Option<(usize, PermissionPrompt)> {
    let last_idx = tail.iter().rposition(|l| !l.trim().is_empty() && !is_border(l))?;
    let last_trimmed = trim_spaces(&tail[last_idx]);
    if ["• ", "● ", "› ", "❯ ", "└", "⎿"]
        .iter()
        .any(|p| last_trimmed.starts_with(p))
    {
        return None;
    }
    let last_lower = last_trimmed.to_lowercase();

    // Recorded Codex picker footers (`codex-model-picker-open.txt`, `codex-effort-picker-open.txt`):
    //   `enter select · esc back`
    //   `enter default · s session · esc back`
    let is_overlay_footer = last_lower.starts_with("enter ")
        && (last_lower.ends_with("· esc back") || last_lower.ends_with("· esc to close"))
        && !last_lower.contains("press enter to confirm")
        && !last_lower.contains("esc to cancel")
        && last_lower.split('·').all(|seg| {
            let s = trim_spaces(seg);
            !s.is_empty() && !s.ends_with('.') && s.split_whitespace().count() <= 4
        });
    if !is_overlay_footer {
        return None;
    }

    let options = collect_numbered_options(&tail[..last_idx], &['›', '❯']);
    if options.len() < 2 || options.iter().filter(|o| o.cursor).count() != 1 {
        return None;
    }

    let last_opt_idx = options.last()?.line_idx;
    if tail[last_opt_idx + 1..last_idx].iter().any(|l| {
        let trimmed = trim_spaces(l);
        !trimmed.is_empty() && !is_border(l) && !matches!(trimmed, "↓" | "↑")
    }) {
        return None;
    }

    let first_opt_idx = options[0].line_idx;
    let title_idx = tail[..first_opt_idx]
        .iter()
        .rposition(|l| !l.trim().is_empty() && !is_border(l))?;
    let raw_title = trim_spaces(&tail[title_idx]);
    if !tail[title_idx].starts_with("  ")
        || ["• ", "● ", "› ", "❯ ", "└", "⎿"]
            .iter()
            .any(|p| raw_title.starts_with(p))
    {
        return None;
    }
    let title_lower = raw_title.to_lowercase();
    if title_lower.ends_with('?')
        || title_lower.ends_with(':')
        || title_lower.ends_with('.')
        || title_lower.contains("would you like to")
        || title_lower.contains("approve")
    {
        return None;
    }

    Some((
        title_idx,
        PermissionPrompt {
            kind: PermissionPromptKind::AgentOverlay,
            title: clamp_text(raw_title),
            target: None,
            environment: None,
            description: None,
            fields: Vec::new(),
            code: None,
            options: Vec::new(),
            default_option: None,
        },
    ))
}

fn parse_codex_permission(tail: &[String], term_tail: &[TerminalLine]) -> Option<(usize, PermissionPrompt)> {
    let mut options = collect_numbered_options(tail, &['›', '❯']);
    if options.len() < 2 {
        return None;
    }
    let cursor_count = options.iter().filter(|o| o.cursor).count();
    if cursor_count != 1 {
        return None;
    }
    let first_opt_idx = options[0].line_idx;
    let last_opt_idx = options[options.len() - 1].line_idx;

    let footer_slice = &tail[(last_opt_idx + 1)..];
    let has_codex_footer = footer_slice.iter().any(|l| {
        let lower = l.to_lowercase();
        lower.contains("press enter to confirm") || lower.contains("esc to cancel")
    });

    let header_lines = &tail[..first_opt_idx];
    let title_idx = header_lines.iter().position(|l| {
        let lower = trim_spaces(l).to_lowercase();
        lower.contains("would you like to run")
            || lower.contains("would you like to make")
            || lower.contains("would you like to apply")
            || lower.contains("approve")
    })?;
    if !has_codex_footer {
        return None;
    }

    let title_text = trim_spaces(&header_lines[title_idx]);
    let title_lower = title_text.to_lowercase();
    let detail_lines: Vec<&str> = header_lines[(title_idx + 1)..]
        .iter()
        .map(String::as_str)
        .filter(|l| !is_border(l))
        .collect();
    let trimmed_detail = trim_outer_blank_lines(&detail_lines);
    let (environment, mut description, mut body_lines) = extract_codex_permission_metadata(&trimmed_detail);
    let mut fields = Vec::new();
    if let Some((text, destination)) = extract_codex_edit_metadata(&body_lines) {
        description = Some(text);
        fields.push(destination);
        body_lines.clear();
    }

    let (kind, language, code_lines) = if title_lower.contains("edit") || title_lower.contains("apply") {
        (PermissionPromptKind::Edit, Some("diff"), body_lines)
    } else {
        let cleaned: Vec<String> = body_lines
            .into_iter()
            .map(|line| {
                // The program puts `$ ` or two spaces before each row.
                let t = line.trim_end();
                let t = t.strip_prefix("  ").unwrap_or(t);
                t.strip_prefix("$ ").unwrap_or(t).to_owned()
            })
            .collect();
        (PermissionPromptKind::Command, Some("bash"), cleaned)
    };

    let code = build_bounded_code(language, &code_lines);
    let command = code.as_ref().map(|code| code.text.as_str());
    join_wrapped_labels(&mut options, tail, term_tail, command);
    let (prompt_options, default_option) = build_numbered_prompt_options(&options);

    Some((
        title_idx,
        PermissionPrompt {
            kind,
            title: clamp_text(title_text),
            target: Some("Codex".to_owned()),
            environment: environment.map(|e| clamp_text(&e)),
            description: description.map(|d| clamp_text(&d)),
            fields,
            code,
            options: prompt_options,
            default_option,
        },
    ))
}

fn detect_unknown_prompt_tail(tail: &[String]) -> Option<(usize, PermissionPrompt)> {
    let last_non_empty = tail.iter().rposition(|l| !l.trim().is_empty() && !is_border(l))?;
    let last_trimmed = trim_spaces(&tail[last_non_empty]);
    let last_lower = last_trimmed.to_lowercase();

    let has_prompt_footer = last_lower.contains("esc to cancel")
        || last_lower.contains("press enter to confirm")
        || (last_lower.contains("enter to select") && last_lower.contains("to navigate"))
        || (last_lower.contains("enter to confirm") && last_lower.contains("cancel"));

    let has_yn_prompt = last_trimmed.ends_with("[y/N]")
        || last_trimmed.ends_with("[Y/n]")
        || last_trimmed.ends_with("(y/n)")
        || last_trimmed.ends_with("(Y/n)")
        || last_trimmed.ends_with("(y/N)");

    let options = collect_numbered_options(tail, &['❯', '›', '>']);
    let has_cursor_options = options.len() >= 2 && options.iter().any(|o| o.cursor);

    if !has_prompt_footer && !has_yn_prompt && !has_cursor_options {
        return None;
    }

    // A lone ghost overlay key-hint line left below an idle composer hint
    // (`⏵⏵ auto mode on (shift+tab to cycle)`) with no prompt content or
    // options is not an active prompt.
    if !has_yn_prompt && !has_cursor_options {
        let non_empty_above: Vec<&String> = tail[..last_non_empty]
            .iter()
            .filter(|l| !l.trim().is_empty() && !is_border(l))
            .collect();
        if !non_empty_above.is_empty() && non_empty_above.iter().all(|l| is_hint_line(l, false)) {
            return None;
        }
    }

    let start = if let Some(first_opt) = options.first() {
        find_unknown_prompt_start(tail, first_opt.line_idx)
    } else {
        last_non_empty.saturating_sub(8)
    };
    let raw_lines: Vec<&str> = tail[start..=last_non_empty]
        .iter()
        .map(String::as_str)
        .filter(|l| !is_border(l))
        .collect();
    let code = build_bounded_code(None, &strip_outer_dashed_rules(&raw_lines));

    Some((
        start,
        PermissionPrompt {
            kind: PermissionPromptKind::Unknown,
            title: "Unrecognized prompt".to_owned(),
            target: None,
            environment: None,
            description: None,
            fields: Vec::new(),
            code,
            options: Vec::new(),
            default_option: None,
        },
    ))
}

fn find_prompt_block_start(header_lines: &[String], anchor: usize) -> usize {
    let limit = anchor.min(header_lines.len());
    // Stop at the earliest border line inside the prompt region or the start of `header_lines`.
    header_lines[..limit]
        .iter()
        .position(|l| !l.trim().is_empty() && !is_border(l))
        .unwrap_or(limit)
}

fn find_unknown_prompt_start(tail: &[String], anchor: usize) -> usize {
    let limit = anchor.min(tail.len());
    let mut blank_run = 0usize;
    let mut start = 0usize;
    for i in (0..limit).rev() {
        if tail[i].trim().is_empty() {
            blank_run += 1;
            if blank_run >= 2 {
                start = i + 1;
                break;
            }
        } else {
            blank_run = 0;
        }
    }
    tail[start..limit]
        .iter()
        .position(|l| !l.trim().is_empty() && !is_border(l))
        .map_or(limit, |rel| start + rel)
}

fn collect_numbered_options(tail: &[String], cursors: &[char]) -> Vec<NumberedOption> {
    let mut found = Vec::new();
    for (idx, line) in tail.iter().enumerate() {
        if let Some(opt) = parse_numbered_option(line, cursors) {
            if opt.number == found.len() + 1 && opt.number <= DocumentLimits::MAX_PERMISSION_OPTIONS {
                found.push(NumberedOption {
                    line_idx: idx,
                    number: opt.number,
                    cursor: opt.cursor,
                    label: opt.label,
                });
            } else if opt.number == 1 {
                found.clear();
                found.push(NumberedOption {
                    line_idx: idx,
                    number: opt.number,
                    cursor: opt.cursor,
                    label: opt.label,
                });
            }
        }
    }
    found
}

struct ParsedNumberedLine {
    number: usize,
    cursor: bool,
    label: String,
}

fn parse_numbered_option(line: &str, cursors: &[char]) -> Option<ParsedNumberedLine> {
    let trimmed = trim_spaces(line);
    let (cursor, rest) = if let Some(first) = trimmed.chars().next()
        && cursors.contains(&first)
    {
        (true, trim_spaces(&trimmed[first.len_utf8()..]))
    } else {
        (false, trimmed)
    };
    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 || digits_len > 2 {
        return None;
    }
    let after_digits = rest.get(digits_len..)?;
    let label = after_digits.strip_prefix(". ")?;
    let label = trim_spaces(label);
    if label.is_empty() {
        return None;
    }
    let number = rest[..digits_len].parse::<usize>().ok()?;
    Some(ParsedNumberedLine {
        number,
        cursor,
        label: clamp_utf8(label, ReaderLimits::MAX_TEXT_BYTES).to_owned(),
    })
}

fn build_numbered_prompt_options(options: &[NumberedOption]) -> (Vec<PermissionPromptOption>, Option<usize>) {
    let mut default_option = None;
    let built = options
        .iter()
        .enumerate()
        .take(DocumentLimits::MAX_PERMISSION_OPTIONS)
        .map(|(idx, opt)| {
            if opt.cursor && default_option.is_none() {
                default_option = Some(idx);
            }
            let key = opt.number.to_string();
            let send_bytes = key.as_bytes().to_vec();
            PermissionPromptOption {
                key,
                send_bytes,
                label: clamp_text(&opt.label),
                is_default: opt.cursor,
            }
        })
        .collect();
    (built, default_option)
}

fn clamp_text(text: &str) -> String {
    clamp_utf8(text, DocumentLimits::MAX_TEXT_BYTES).to_owned()
}
