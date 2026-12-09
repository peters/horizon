//! Trailing permission and approval prompt extraction for conversation readers.
//!
//! Recognizes recorded interactive permission prompts for Claude Code and Codex,
//! and provides a conservative unknown-prompt safety net across all seven agent
//! kinds so an unrecognized interactive prompt never leaves the composer in a
//! state that accepts free text and sends Enter into it.

use crate::model::{
    AgentKind, DocumentLimits, PermissionPrompt, PermissionPromptCode, PermissionPromptKind, PermissionPromptOption,
};
use crate::reader::common::{STATUS_GLYPHS, is_border, trim_spaces};
use crate::reader::input::{CellAttributes, ReaderLimits, TerminalColor, TerminalLine, clamp_utf8};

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
    let last_idx = plain_slice
        .iter()
        .rposition(|l| !l.trim().is_empty() && !is_border(l))?;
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
            if let Some((rel_start, overlay)) = parse_claude_agent_overlay(tail) {
                return Some((tail_start + rel_start, overlay));
            }
            if let Some((rel_start, prompt)) = parse_claude_permission(tail, term_tail) {
                return Some((tail_start + rel_start, prompt));
            }
        }
        AgentKind::Codex => {
            if let Some((rel_start, prompt)) = parse_codex_permission(tail) {
                return Some((tail_start + rel_start, prompt));
            }
        }
        AgentKind::OpenCode | AgentKind::Agy | AgentKind::KiloCode | AgentKind::Pi | AgentKind::Grok => {}
    }

    detect_unknown_prompt_tail(tail).map(|(rel_start, prompt)| (tail_start + rel_start, prompt))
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
pub(crate) fn strip_embedded_prompt_menus(plain_slice: &mut [String], body_end: usize) {
    const ALL_CURSORS: &[char] = &['❯', '›', '>'];
    let mut idx = 0usize;
    while idx < body_end {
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
        if (has_cursor || has_footer) && has_later_content {
            let menu_start = find_embedded_prompt_heading_start(plain_slice, idx);
            for line in &mut plain_slice[menu_start..=menu_end] {
                line.clear();
            }
            idx = menu_end + 1;
        } else {
            idx += 1;
        }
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

fn permission_tail_start(kind: AgentKind, lines: &[String], last_idx: usize) -> usize {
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
                        || STATUS_GLYPHS
                            .iter()
                            .any(|g| s.starts_with(g) && s[g.len()..].starts_with(' '))
                        || ((t == "❯" || s.starts_with("❯ ")) && parse_numbered_option(s, &['❯']).is_none())
                }
                AgentKind::Codex => {
                    s.starts_with("• ")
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

fn parse_claude_agent_overlay(tail: &[String]) -> Option<(usize, PermissionPrompt)> {
    let last_idx = tail.iter().rposition(|l| !l.trim().is_empty() && !is_border(l))?;
    let last_lower = trim_spaces(&tail[last_idx]).to_lowercase();

    let is_close_overlay_footer = last_lower.contains("esc to close");
    let is_picker_overlay_footer = last_lower.contains("esc to cancel")
        && (last_lower.contains("enter to save")
            || last_lower.contains("enter to collapse")
            || last_lower.contains("enter to expand")
            || last_lower.contains("to use this session only")
            || last_lower.contains("←/→ to adjust")
            || last_lower.contains("←/→ to switch"));

    if !is_close_overlay_footer && !is_picker_overlay_footer {
        return None;
    }
    if last_lower.contains("enter to select") {
        return None;
    }

    let border_idx = tail[..last_idx].iter().rposition(|l| is_border(l));
    if is_close_overlay_footer && border_idx.is_none() {
        return None;
    }
    let content_start_search = border_idx.map_or(0, |b| b + 1);
    let title_idx = (content_start_search..last_idx).find(|&i| !tail[i].trim().is_empty() && !is_border(&tail[i]))?;
    let raw_title = trim_spaces(&tail[title_idx]);
    let title_lower = raw_title.to_lowercase();

    // Never treat an AskUserQuestion or a permission approval prompt as an agent overlay.
    if title_lower.ends_with('?')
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
            description: None,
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

fn parse_claude_permission(tail: &[String], term_tail: &[TerminalLine]) -> Option<(usize, PermissionPrompt)> {
    let options = collect_numbered_options(tail, &['❯']);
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
    let is_ask_user_question = footer_slice
        .iter()
        .any(|l| l.to_lowercase().contains("enter to select"))
        || options
            .iter()
            .any(|o| o.label.starts_with("[ ] ") || o.label.starts_with("[✔] ") || o.label.starts_with("[x] "))
        || tail[..first_opt_idx].iter().any(|l| {
            let lead = trim_spaces(l).chars().next().unwrap_or(' ');
            matches!(lead, '┌' | '╭' | '│' | '└' | '╰')
        });
    if is_ask_user_question {
        return None;
    }

    let has_footer = footer_slice.iter().any(|l| {
        let lower = l.to_lowercase();
        lower.contains("esc to cancel") || lower.contains("enter to confirm") || lower.contains("ctrl-g to edit")
    });

    let header_lines = &tail[..first_opt_idx];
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
    let _ = has_footer;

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

    let start = find_prompt_block_start(header_lines, title_idx);
    let body_before_title = &header_lines[start..title_idx];
    let term_before_title = &term_tail[start..title_idx];

    let (kind, target, description, code) = classify_claude_prompt(title_text, body_before_title, term_before_title);
    let (prompt_options, default_option) = build_numbered_prompt_options(&options);

    Some((
        start,
        PermissionPrompt {
            kind,
            title: clamp_text(title_text),
            target: target.map(|t| clamp_text(&t)),
            description: description.map(|d| clamp_text(&d)),
            code,
            options: prompt_options,
            default_option,
        },
    ))
}

fn classify_claude_prompt(
    title: &str,
    body: &[String],
    body_terms: &[TerminalLine],
) -> (
    PermissionPromptKind,
    Option<String>,
    Option<String>,
    Option<PermissionPromptCode>,
) {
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
        return (PermissionPromptKind::TrustFolder, target, None, None);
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
        return (PermissionPromptKind::Edit, target, None, code);
    }

    let is_plan = title_lower.contains("plan")
        || title_lower.contains("ready to code")
        || first_lower.as_deref().is_some_and(|l| l.contains("plan"));
    if is_plan {
        let filtered: Vec<&str> = non_border.iter().copied().filter(|l| !is_dashed_rule(l)).collect();
        let code = build_bounded_code(None, &trim_outer_blank_lines(&filtered));
        return (PermissionPromptKind::Plan, Some("Plan".to_owned()), None, code);
    }

    let is_command = first_lower
        .as_deref()
        .is_some_and(|l| l.starts_with("bash") || l.starts_with("run command") || l.starts_with("shell"))
        || title_lower.contains("run ")
        || title_lower.contains("proceed");
    if is_command {
        let (target, cmd_lines, description) = extract_command_target_and_description(&non_border_pairs);
        if !cmd_lines.is_empty() {
            let code = build_bounded_code(Some("bash"), &cmd_lines);
            return (PermissionPromptKind::Command, target, description, code);
        }
    }

    let filtered: Vec<&str> = non_border.iter().copied().filter(|l| !is_dashed_rule(l)).collect();
    let code = build_bounded_code(None, &trim_outer_blank_lines(&filtered));
    let target = first_non_empty.map(|l| trim_spaces(l).to_owned());
    (PermissionPromptKind::Tool, target, None, code)
}

fn parse_codex_permission(tail: &[String]) -> Option<(usize, PermissionPrompt)> {
    let options = collect_numbered_options(tail, &['›', '❯']);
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

    let (kind, language, code_lines) = if title_lower.contains("edit") || title_lower.contains("apply") {
        (PermissionPromptKind::Edit, Some("diff"), trimmed_detail)
    } else {
        let cleaned: Vec<String> = trimmed_detail
            .into_iter()
            .map(|line| {
                let t = trim_spaces(&line);
                t.strip_prefix("$ ").unwrap_or(t).to_owned()
            })
            .collect();
        (PermissionPromptKind::Command, Some("bash"), cleaned)
    };

    let code = build_bounded_code(language, &code_lines);
    let (prompt_options, default_option) = build_numbered_prompt_options(&options);

    Some((
        title_idx,
        PermissionPrompt {
            kind,
            title: clamp_text(title_text),
            target: Some("Codex".to_owned()),
            description: None,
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

    let start = if let Some(first_opt) = options.first() {
        find_unknown_prompt_start(tail, first_opt.line_idx)
    } else {
        last_non_empty.saturating_sub(8)
    };
    let raw_lines: Vec<&str> = tail[start..=last_non_empty]
        .iter()
        .map(String::as_str)
        .filter(|l| !is_border(l) && !is_dashed_rule(l))
        .collect();
    let code = build_bounded_code(None, &trim_outer_blank_lines(&raw_lines));

    Some((
        start,
        PermissionPrompt {
            kind: PermissionPromptKind::Unknown,
            title: "Unrecognized prompt".to_owned(),
            target: None,
            description: None,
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

fn extract_command_target_and_description(
    pairs: &[(&str, &TerminalLine)],
) -> (Option<String>, Vec<String>, Option<String>) {
    let start = pairs
        .iter()
        .position(|(l, _)| !l.trim().is_empty())
        .unwrap_or(pairs.len());
    let end = pairs
        .iter()
        .rposition(|(l, _)| !l.trim().is_empty())
        .map_or(start, |idx| idx + 1);
    let trimmed = &pairs[start..end];
    if trimmed.is_empty() {
        return (None, Vec::new(), None);
    }

    let first = trim_spaces(trimmed[0].0);
    let first_lower = first.to_lowercase();
    let (target, body_slice) =
        if first_lower == "bash command" || first_lower == "run command" || first_lower == "shell command" {
            let skip = trimmed[1..]
                .iter()
                .position(|(l, _)| !l.trim().is_empty())
                .unwrap_or(trimmed.len() - 1);
            (Some(first.to_owned()), &trimmed[(1 + skip)..])
        } else {
            (Some("Bash".to_owned()), trimmed)
        };

    if body_slice.is_empty() {
        return (target, Vec::new(), None);
    }

    // 0. Dashed separator rules (`╌`, `┄`, `┈`, etc.) bracket the exact command
    //    in real Claude Code permission prompts, with the agent description
    //    placed above the opening rule.
    if let Some(first_rule) = body_slice.iter().position(|(l, _)| is_dashed_rule(l)) {
        let last_rule = body_slice
            .iter()
            .rposition(|(l, _)| is_dashed_rule(l))
            .unwrap_or(first_rule);
        if first_rule < last_rule {
            let cmd_pairs: Vec<(&str, &TerminalLine)> = body_slice[(first_rule + 1)..last_rule]
                .iter()
                .copied()
                .filter(|(l, _)| !is_dashed_rule(l))
                .collect();
            let cmd_lines = clean_command_lines(&cmd_pairs);
            let mut desc_parts = Vec::new();
            if let Some(before) = join_description_lines(&body_slice[..first_rule]) {
                desc_parts.push(before);
            }
            if let Some(after) = join_description_lines(&body_slice[(last_rule + 1)..]) {
                desc_parts.push(after);
            }
            let desc = if desc_parts.is_empty() {
                None
            } else {
                Some(desc_parts.join(" "))
            };
            return (target, cmd_lines, desc);
        }
        let after = &body_slice[(first_rule + 1)..];
        if after.iter().any(|(l, _)| !l.trim().is_empty()) {
            let cmd_lines = clean_command_lines(after);
            let desc = join_description_lines(&body_slice[..first_rule]);
            return (target, cmd_lines, desc);
        }
        let cmd_lines = clean_command_lines(&body_slice[..first_rule]);
        return (target, cmd_lines, None);
    }

    // 1. ANSI dim/muted styling separates Claude Code's agent description from
    //    the exact command regardless of description text (even if it looks
    //    like shell syntax such as `&& curl ...`).
    let mut dim_split = body_slice.len();
    while dim_split > 0 {
        let (plain, term) = body_slice[dim_split - 1];
        if plain.trim().is_empty() || is_dim_terminal_line(term) {
            dim_split -= 1;
        } else {
            break;
        }
    }
    if dim_split > 0 && dim_split < body_slice.len() {
        let cmd_lines = clean_command_lines(&body_slice[..dim_split]);
        let desc = join_description_lines(&body_slice[dim_split..]);
        return (target, cmd_lines, desc);
    }

    // 2. Unstyled fallback: split a trailing plain-prose description separated
    //    by a blank line or appearing as the final non-continuation sentence.
    let any_ansi = body_slice.iter().any(|(_, t)| t.has_ansi());
    if !any_ansi && body_slice.len() >= 2 {
        let last_plain = body_slice[body_slice.len() - 1].0;
        let prev_plain = body_slice[body_slice.len() - 2].0;
        let after_blank = prev_plain.trim().is_empty();
        if looks_like_plain_description(last_plain) && (after_blank || !line_continues_shell_command(prev_plain)) {
            let cmd_lines = clean_command_lines(&body_slice[..(body_slice.len() - 1)]);
            let desc = join_description_lines(&body_slice[(body_slice.len() - 1)..]);
            return (target, cmd_lines, desc);
        }
    }

    (target, clean_command_lines(body_slice), None)
}

fn clean_command_lines(slice: &[(&str, &TerminalLine)]) -> Vec<String> {
    let start = slice
        .iter()
        .position(|(l, _)| !l.trim().is_empty())
        .unwrap_or(slice.len());
    let end = slice
        .iter()
        .rposition(|(l, _)| !l.trim().is_empty())
        .map_or(start, |i| i + 1);
    let trimmed = &slice[start..end];
    let min_indent = trimmed
        .iter()
        .filter(|(l, _)| !l.trim().is_empty())
        .map(|(l, _)| l.bytes().take_while(|&b| b == b' ').count())
        .min()
        .unwrap_or(0)
        .min(2);
    trimmed
        .iter()
        .map(|(l, _)| {
            let strip = min_indent.min(l.bytes().take_while(|&b| b == b' ').count());
            l[strip..].to_owned()
        })
        .collect()
}

fn is_dashed_rule(line: &str) -> bool {
    let trimmed = trim_spaces(line);
    if trimmed.chars().count() < 8 {
        return false;
    }
    let mut rule_count = 0usize;
    for ch in trimmed.chars() {
        if matches!(ch, '╌' | '╍' | '┄' | '┅' | '┈' | '┉') {
            rule_count += 1;
        } else if ch != ' ' {
            return false;
        }
    }
    rule_count >= 8
}

fn join_description_lines(slice: &[(&str, &TerminalLine)]) -> Option<String> {
    let parts: Vec<&str> = slice
        .iter()
        .map(|(l, _)| trim_spaces(l))
        .filter(|l| !l.is_empty())
        .collect();
    if parts.is_empty() { None } else { Some(parts.join(" ")) }
}

fn is_dim_terminal_line(line: &TerminalLine) -> bool {
    if !line.has_ansi() {
        return false;
    }
    let mut saw_visible = false;
    for run in &line.runs {
        let Some(slice) = line.text.get(run.start..run.end) else {
            continue;
        };
        if slice.trim().is_empty() {
            continue;
        }
        saw_visible = true;
        let dim_attr = run.attributes.contains(CellAttributes::DIM);
        let dim_color = matches!(run.fg, TerminalColor::Ansi(8 | 240..=250))
            || matches!(run.fg, TerminalColor::Rgb(r, g, b) if r == g && g == b && (110..=180).contains(&r));
        if !dim_attr && !dim_color {
            return false;
        }
    }
    saw_visible
}

fn looks_like_plain_description(line: &str) -> bool {
    let trimmed = trim_spaces(line);
    let Some(first) = trimmed.chars().next() else {
        return false;
    };
    if !first.is_ascii_uppercase() {
        return false;
    }
    if ["&&", "||", "|", ";", "$(", "`", ">", "<", "="]
        .iter()
        .any(|op| trimmed.contains(op))
    {
        return false;
    }
    trimmed
        .split_whitespace()
        .skip(1)
        .any(|word| word.chars().next().is_some_and(|c| c.is_ascii_lowercase()))
}

fn line_continues_shell_command(line: &str) -> bool {
    let trimmed = trim_spaces(line);
    trimmed.ends_with('\\')
        || trimmed.ends_with("&&")
        || trimmed.ends_with("||")
        || trimmed.ends_with('|')
        || trimmed.ends_with(';')
        || trimmed.ends_with('{')
        || trimmed.ends_with('(')
        || trimmed.ends_with(" then")
        || trimmed.ends_with(" do")
        || trimmed.ends_with(" else")
}

fn extract_edit_target_and_diff(lines: &[&str]) -> (Option<String>, Vec<String>) {
    let filtered: Vec<&str> = lines.iter().copied().filter(|l| !is_dashed_rule(l)).collect();
    let trimmed = trim_outer_blank_lines(&filtered);
    let mut target: Option<String> = None;
    let mut diff_start = 0usize;

    for (idx, line) in trimmed.iter().enumerate() {
        let t = trim_spaces(line);
        let lower = t.to_lowercase();
        if t.is_empty() || lower == "edit file" || lower == "create file" || lower == "write file" {
            diff_start = idx + 1;
            continue;
        }
        if target.is_none() && !looks_like_diff_line(t) {
            target = Some(t.to_owned());
            diff_start = idx + 1;
            continue;
        }
        break;
    }

    let diff_lines: Vec<String> = trimmed[diff_start..]
        .iter()
        .skip_while(|l| l.trim().is_empty())
        .cloned()
        .collect();
    (target, diff_lines)
}

fn looks_like_diff_line(trimmed: &str) -> bool {
    trimmed.starts_with("@@")
        || trimmed.starts_with('+')
        || trimmed.starts_with('-')
        || trimmed
            .split_whitespace()
            .next()
            .is_some_and(|tok| !tok.is_empty() && tok.bytes().all(|b| b.is_ascii_digit()))
}

fn trim_outer_blank_lines(lines: &[&str]) -> Vec<String> {
    let start = lines.iter().position(|l| !l.trim().is_empty()).unwrap_or(lines.len());
    let end = lines
        .iter()
        .rposition(|l| !l.trim().is_empty())
        .map_or(start, |idx| idx + 1);
    lines[start..end].iter().map(|s| (*s).to_owned()).collect()
}

fn build_bounded_code(language: Option<&str>, lines: &[String]) -> Option<PermissionPromptCode> {
    if lines.is_empty() {
        return None;
    }
    let mut text = String::new();
    let mut truncated = lines.len() > DocumentLimits::MAX_PERMISSION_CODE_LINES;
    for line in lines.iter().take(DocumentLimits::MAX_PERMISSION_CODE_LINES) {
        if !text.is_empty() {
            if text.len() + 1 > DocumentLimits::MAX_TEXT_BYTES {
                truncated = true;
                break;
            }
            text.push('\n');
        }
        let remaining = DocumentLimits::MAX_TEXT_BYTES.saturating_sub(text.len());
        if line.len() > remaining {
            text.push_str(clamp_utf8(line, remaining));
            truncated = true;
            break;
        }
        text.push_str(line);
    }
    if text.is_empty() {
        return None;
    }
    Some(PermissionPromptCode {
        language: language.map(str::to_owned),
        text,
        truncated,
    })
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
