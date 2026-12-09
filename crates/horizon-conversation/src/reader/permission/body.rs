//! Body, command, diff, and dashed-rule extraction helpers for permission prompts.

use crate::model::{DocumentLimits, PermissionPromptCode};
use crate::reader::common::trim_spaces;
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine, clamp_utf8};

pub(super) fn extract_command_target_and_description(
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

    // 0. Column-0 dashed separator rules (`╌`, `┄`, `┈`, etc.) bracket the exact
    //    command in real Claude Code permission prompts, with the agent
    //    description placed above the opening rule. Interior lines stay verbatim.
    if let Some(first_rule) = body_slice.iter().position(|(l, _)| is_dashed_rule(l)) {
        let last_rule = body_slice
            .iter()
            .rposition(|(l, _)| is_dashed_rule(l))
            .unwrap_or(first_rule);
        if first_rule < last_rule {
            let cmd_lines = clean_command_lines(&body_slice[(first_rule + 1)..last_rule]);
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

pub(super) fn is_dashed_rule(line: &str) -> bool {
    if line.starts_with(' ') || line.starts_with('\t') {
        return false;
    }
    let trimmed = line.trim_end_matches([' ', '\t', '\r', '\u{00A0}']);
    let mut rule_count = 0usize;
    for ch in trimmed.chars() {
        if matches!(ch, '╌' | '╍' | '┄' | '┅' | '┈' | '┉') {
            rule_count += 1;
        } else {
            return false;
        }
    }
    rule_count >= 8
}

pub(super) fn strip_outer_dashed_rules(lines: &[&str]) -> Vec<String> {
    let mut start = 0usize;
    let mut end = lines.len();
    while start < end && (lines[start].trim().is_empty() || is_dashed_rule(lines[start])) {
        start += 1;
    }
    while end > start && (lines[end - 1].trim().is_empty() || is_dashed_rule(lines[end - 1])) {
        end -= 1;
    }
    lines[start..end].iter().map(|s| (*s).to_owned()).collect()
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
        let dim_color = matches!(run.fg, TerminalColor::Ansi(8 | 240..=250));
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

pub(super) fn extract_edit_target_and_diff(lines: &[&str]) -> (Option<String>, Vec<String>) {
    let trimmed = trim_outer_blank_lines(lines);
    let mut target: Option<String> = None;
    let mut diff_start = 0usize;

    for (idx, line) in trimmed.iter().enumerate() {
        let t = trim_spaces(line);
        let lower = t.to_lowercase();
        if t.is_empty()
            || is_dashed_rule(line)
            || lower == "edit file"
            || lower == "create file"
            || lower == "write file"
        {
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

    let diff_refs: Vec<&str> = trimmed[diff_start..].iter().map(String::as_str).collect();
    let diff_lines = strip_outer_dashed_rules(&diff_refs);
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

pub(super) fn trim_outer_blank_lines(lines: &[&str]) -> Vec<String> {
    let start = lines.iter().position(|l| !l.trim().is_empty()).unwrap_or(lines.len());
    let end = lines
        .iter()
        .rposition(|l| !l.trim().is_empty())
        .map_or(start, |idx| idx + 1);
    lines[start..end].iter().map(|s| (*s).to_owned()).collect()
}

pub(super) fn build_bounded_code(language: Option<&str>, lines: &[String]) -> Option<PermissionPromptCode> {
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
