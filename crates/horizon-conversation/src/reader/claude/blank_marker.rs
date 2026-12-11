//! Recovery of blinking-blank markers at the tail of a Claude Code session.

use crate::reader::common::{
    ActiveBlock, is_border, is_empty_prompt_line, is_hint_line, parse_status, parse_tool_call, trim_spaces,
};

use super::{ClaudeMarker, detect_marker, is_result_hook};

const KNOWN_TOOL_NAMES: &[&str] = &[
    "Agent",
    "AskUserQuestion",
    "Bash",
    "BashOutput",
    "Edit",
    "Fetch",
    "Glob",
    "Grep",
    "KillShell",
    "LS",
    "List",
    "MultiEdit",
    "NotebookEdit",
    "NotebookRead",
    "Read",
    "Search",
    "Skill",
    "Task",
    "TodoWrite",
    "Update",
    "WebFetch",
    "WebSearch",
    "Write",
];

pub(crate) fn promote_indented_tool_calls(plain_slice: &mut [String], body_end: usize) {
    for i in 1..body_end.max(1) {
        if i >= body_end {
            break;
        }
        if plain_slice[i - 1].is_empty()
            && let Some(rest) = plain_slice[i].strip_prefix("  ")
            && rest.chars().next().is_some_and(char::is_uppercase)
        {
            let wrap = ((i + 1)..body_end)
                .find(|&j| !plain_slice[j].starts_with("   "))
                .unwrap_or(body_end);
            let last = &plain_slice[wrap - 1];
            let next_raw = if wrap < body_end {
                plain_slice[wrap].as_str()
            } else {
                ""
            };
            let next = trim_spaces(next_raw);
            if parse_tool_call(rest).is_some() && (is_result_hook(next_raw) || (next.is_empty() && last.ends_with(')')))
            {
                plain_slice[i] = format!("● {rest}");
            }
        }
    }
}

#[must_use]
pub(crate) fn is_known_tool_name(name: &str) -> bool {
    KNOWN_TOOL_NAMES.contains(&name) || name.starts_with("mcp__")
}

#[must_use]
pub(crate) fn is_blank_marker_candidate(plain: &str) -> bool {
    let Some(rest) = plain.strip_prefix("  ") else {
        return false;
    };
    if is_hint_line(plain, detect_marker(plain, true).is_some()) {
        return false;
    }
    rest.chars().next().is_some_and(|ch| ch != ' ' && ch != '\t')
}

#[must_use]
pub(crate) fn find_blank_marker_index(lines: &[String], body_start: usize, body_end: usize) -> Option<usize> {
    if body_end <= body_start {
        return None;
    }
    let mut end = body_end - 1;
    loop {
        let plain = &lines[end];
        let skip = plain.is_empty()
            || is_border(plain)
            || is_empty_prompt_line(plain)
            || is_hint_line(plain, detect_marker(plain, true).is_some())
            || parse_status(plain).is_some();
        if !skip {
            break;
        }
        if end == body_start {
            return None;
        }
        end -= 1;
    }

    let mut last_marker: Option<(usize, ClaudeMarker)> = None;
    for i in (body_start..=end).rev() {
        let plain = &lines[i];
        if plain.is_empty() || is_border(plain) || is_empty_prompt_line(plain) {
            continue;
        }
        if let Some(marker) = detect_marker(plain, true) {
            last_marker = Some((i, marker));
            break;
        }
    }
    let (m_idx, marker) = last_marker?;

    match marker {
        ClaudeMarker::Result { .. } => {
            if m_idx < end {
                let mut saw_blank = false;
                for (i, plain) in lines.iter().enumerate().take(end + 1).skip(m_idx + 1) {
                    if plain.is_empty() {
                        saw_blank = true;
                        continue;
                    }
                    if saw_blank && is_blank_marker_candidate(plain) {
                        return Some(i);
                    }
                }
            }
            if m_idx == body_start {
                return None;
            }
            let mut tool_end = m_idx - 1;
            while !lines[tool_end].is_empty() {
                if matches!(detect_marker(&lines[tool_end], true), Some(ClaudeMarker::Result { .. })) {
                    if tool_end == body_start {
                        return None;
                    }
                    tool_end -= 1;
                    continue;
                }
                break;
            }
            if lines[tool_end].is_empty() {
                return None;
            }
            let mut tool_start = tool_end;
            while tool_start > body_start && !lines[tool_start - 1].is_empty() {
                if detect_marker(&lines[tool_start - 1], true).is_some() {
                    break;
                }
                tool_start -= 1;
            }
            let start_line = &lines[tool_start];
            if is_blank_marker_candidate(start_line)
                && start_line.strip_prefix("  ").and_then(parse_tool_call).is_some()
            {
                return Some(tool_start);
            }
            None
        }
        ClaudeMarker::Tool { .. } | ClaudeMarker::Status { .. } => {
            if m_idx >= end {
                return None;
            }
            ((m_idx + 1)..=end).find(|&i| !lines[i].is_empty() && is_blank_marker_candidate(&lines[i]))
        }
        ClaudeMarker::Person(_) | ClaudeMarker::Agent(_) => {
            let mut para_start = end;
            while para_start > m_idx && !lines[para_start - 1].is_empty() {
                para_start -= 1;
            }
            if para_start > m_idx && lines[para_start - 1].is_empty() && is_blank_marker_candidate(&lines[para_start]) {
                Some(para_start)
            } else {
                None
            }
        }
    }
}

#[must_use]
pub(crate) fn detect_blank_marker(plain: &str, active: Option<&ActiveBlock>) -> Option<ClaudeMarker> {
    if !is_blank_marker_candidate(plain) {
        return None;
    }
    let rest = plain.strip_prefix("  ")?;
    if let Some(active) = active {
        match active {
            ActiveBlock::PreMarker(_) => return None,
            ActiveBlock::Prose { new_para, .. } => {
                if !*new_para {
                    return None;
                }
                let (name, arg, closed) = parse_tool_call(rest)?;
                if closed && is_known_tool_name(&name) {
                    return Some(ClaudeMarker::Tool { name, arg, closed });
                }
                return None;
            }
            ActiveBlock::Tool { closed, .. } => {
                if !*closed {
                    return None;
                }
            }
            ActiveBlock::Result { .. } => {}
        }
    }
    if let Some((name, arg, closed)) = parse_tool_call(rest) {
        Some(ClaudeMarker::Tool { name, arg, closed })
    } else {
        Some(ClaudeMarker::Agent(rest.to_owned()))
    }
}
