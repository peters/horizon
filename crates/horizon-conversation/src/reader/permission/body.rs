//! Body, command, diff, and dashed-rule extraction helpers for permission prompts.

use crate::model::{
    DocumentLimits, PermissionPrompt, PermissionPromptCode, PermissionPromptField, PermissionPromptKind,
};
use crate::reader::common::trim_spaces;
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine, clamp_utf8};

/// Strip a right-aligned key-hint suffix (such as `ctrl+x r to report unwanted prompt`)
/// from a permission prompt header line when separated by at least 4 spaces.
pub(super) fn strip_right_aligned_key_hint(line: &str) -> String {
    let trimmed = trim_spaces(line);
    if let Some((left, right)) = split_right_aligned_hint(trimmed)
        && is_header_key_hint(right)
    {
        return trim_spaces(left).to_owned();
    }
    trimmed.to_owned()
}

fn split_right_aligned_hint(trimmed: &str) -> Option<(&str, &str)> {
    let bytes = trimmed.as_bytes();
    let mut idx = bytes.len();
    // Walk backward past the trailing hint to find a run of >= 4 spaces.
    while idx > 0 {
        if bytes[idx - 1] == b' ' {
            let run_end = idx;
            while idx > 0 && bytes[idx - 1] == b' ' {
                idx -= 1;
            }
            if run_end - idx >= 4 {
                let left = &trimmed[..idx];
                let right = &trimmed[run_end..];
                if !left.trim().is_empty() && !right.trim().is_empty() {
                    return Some((left, right));
                }
            }
        } else {
            idx -= 1;
        }
    }
    None
}

fn is_header_key_hint(text: &str) -> bool {
    let lower = trim_spaces(text).to_lowercase();
    let has_key_prefix = lower.starts_with("ctrl+")
        || lower.starts_with("ctrl-")
        || lower.starts_with("shift+tab ")
        || lower.starts_with("esc ")
        || lower.starts_with("tab ")
        || lower.starts_with("enter ");
    has_key_prefix && lower.contains(" to ")
}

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

    let first = strip_right_aligned_key_hint(trimmed[0].0);
    let first_lower = first.to_lowercase();
    let (target, body_slice) =
        if first_lower == "bash command" || first_lower == "run command" || first_lower == "shell command" {
            let skip = trimmed[1..]
                .iter()
                .position(|(l, _)| !l.trim().is_empty())
                .unwrap_or(trimmed.len() - 1);
            (Some(first), &trimmed[(1 + skip)..])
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
            let mut desc = join_description_lines(&body_slice[..first_rule]);
            if let Some(after) = join_description_lines(&body_slice[(last_rule + 1)..]) {
                desc = Some(match desc {
                    Some(before) if before.ends_with(['.', '!', '?', ':']) => format!("{before} {after}"),
                    Some(before) => format!("{before}. {after}"),
                    None => after,
                });
            }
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
        let header_clean = strip_right_aligned_key_hint(line);
        let lower = header_clean.to_lowercase();
        if header_clean.is_empty()
            || is_dashed_rule(line)
            || (target.is_none() && (lower == "edit file" || lower == "create file" || lower == "write file"))
        {
            diff_start = idx + 1;
            continue;
        }
        let raw_trimmed = trim_spaces(line);
        if target.is_none() && !looks_like_diff_line(raw_trimmed) {
            target = Some(raw_trimmed.to_owned());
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

/// Extract a Claude Code plan approval body as wrapped Markdown lines.
///
/// Reconstructs headings (`#`, `##`) and inline code spans from Claude Code's
/// SGR styles when present, and preserves literal Markdown when unstyled.
pub(super) fn extract_plan_markdown(pairs: &[(&str, &TerminalLine)]) -> Vec<String> {
    let plan_slice = if let Some(first_rule) = pairs.iter().position(|(l, _)| is_dashed_rule(l)) {
        let last_rule = pairs.iter().rposition(|(l, _)| is_dashed_rule(l)).unwrap_or(first_rule);
        if first_rule < last_rule {
            &pairs[(first_rule + 1)..last_rule]
        } else if pairs[(first_rule + 1)..].iter().any(|(l, _)| !l.trim().is_empty()) {
            &pairs[(first_rule + 1)..]
        } else {
            &pairs[..first_rule]
        }
    } else {
        let skip = pairs
            .iter()
            .position(|(l, _)| {
                let lower = trim_spaces(l).to_lowercase();
                !lower.is_empty() && lower != "ready to code?" && !lower.starts_with("here is claude's plan")
            })
            .unwrap_or(pairs.len());
        &pairs[skip..]
    };

    let start = plan_slice
        .iter()
        .position(|(l, _)| !l.trim().is_empty())
        .unwrap_or(plan_slice.len());
    let end = plan_slice
        .iter()
        .rposition(|(l, _)| !l.trim().is_empty())
        .map_or(start, |i| i + 1);
    let trimmed = &plan_slice[start..end];

    let mut out: Vec<String> = Vec::new();
    for &(plain, term) in trimmed {
        if plain.trim().is_empty() {
            if out.last().is_some_and(|l| !l.is_empty()) {
                out.push(String::new());
            }
            continue;
        }
        let leading_spaces = plain.bytes().take_while(|&b| b == b' ').count();
        let formatted = format_plan_line(plain, term);
        let is_list_item = starts_with_list_marker(&formatted);
        let is_heading = formatted.starts_with('#');
        if leading_spaces >= 3
            && !is_list_item
            && !is_heading
            && let Some(prev) = out.last_mut()
            && !prev.is_empty()
            && !prev.starts_with('#')
        {
            prev.push(' ');
            prev.push_str(formatted.trim_start());
        } else {
            out.push(formatted);
        }
    }
    out
}

fn format_plan_line(plain: &str, term: &TerminalLine) -> String {
    let trimmed = trim_spaces(plain);
    if !term.has_ansi() {
        return trimmed.to_owned();
    }
    let mut all_bold = true;
    let mut any_underline = false;
    let mut saw_visible = false;
    for run in &term.runs {
        let Some(slice) = term.text.get(run.start..run.end) else {
            continue;
        };
        if slice.trim().is_empty() {
            continue;
        }
        saw_visible = true;
        if !run.attributes.contains(CellAttributes::BOLD) {
            all_bold = false;
        }
        if run.attributes.contains(CellAttributes::UNDERLINE) {
            any_underline = true;
        }
    }
    if saw_visible && all_bold && !starts_with_list_marker(trimmed) {
        if any_underline {
            return format!("# {trimmed}");
        }
        if trimmed.len() <= 80 {
            return format!("## {trimmed}");
        }
    }

    // Reconstruct inline code spans from Claude Code's lavender-blue inline-code
    // SGR color (`rgb(177, 185, 249)`), merging adjacent code tokens separated
    // by single spaces into one backtick span.
    let mut out = String::with_capacity(trimmed.len() + 16);
    let mut in_code = false;
    let mut pending_spaces = String::new();
    for run in &term.runs {
        let Some(slice) = term.text.get(run.start..run.end) else {
            continue;
        };
        let is_code_color = matches!(run.fg, TerminalColor::Rgb(177, 185, 249));
        if slice.trim().is_empty() {
            if !out.is_empty() || in_code {
                pending_spaces.push_str(slice);
            }
            continue;
        }
        if is_code_color {
            // Claude Code can colour the space beside the code. It belongs
            // to the text, not to the span.
            let code = slice.trim_matches(' ');
            let leading = slice.len() - slice.trim_start_matches(' ').len();
            pending_spaces.push_str(&slice[..leading]);
            if in_code || !out.is_empty() {
                out.push_str(&pending_spaces);
            }
            pending_spaces.clear();
            if !in_code {
                out.push('`');
                in_code = true;
            }
            out.push_str(code);
            pending_spaces.push_str(&slice[leading + code.len()..]);
        } else {
            if in_code {
                out.push('`');
                in_code = false;
            }
            if !out.is_empty() {
                out.push_str(&pending_spaces);
            }
            pending_spaces.clear();
            out.push_str(slice);
        }
    }
    if in_code {
        out.push('`');
    }
    trim_spaces(&out).to_owned()
}

fn starts_with_list_marker(trimmed: &str) -> bool {
    if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
        return true;
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && trimmed[digits..].starts_with(". ")
}

/// Extract target, prose description, structured fields (for the proved
/// Claude Code `WebFetch` / `Fetch` form only), and verbatim fallback code
/// lines from a Claude Code tool permission prompt.
pub(super) fn extract_tool_target_description_and_payload(
    title_lower: &str,
    pairs: &[(&str, &TerminalLine)],
) -> (Option<String>, Option<String>, Vec<PermissionPromptField>, Vec<String>) {
    let start = pairs
        .iter()
        .position(|(l, _)| !l.trim().is_empty())
        .unwrap_or(pairs.len());
    let end = pairs
        .iter()
        .rposition(|(l, _)| !l.trim().is_empty())
        .map_or(start, |i| i + 1);
    let trimmed = &pairs[start..end];
    if trimmed.is_empty() {
        return (None, None, Vec::new(), Vec::new());
    }

    let first_clean = strip_right_aligned_key_hint(trimmed[0].0);
    let target = (!first_clean.is_empty()).then_some(first_clean);
    let rest = &trimmed[1..];

    let is_webfetch_form = target
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("fetch") || t.eq_ignore_ascii_case("webfetch"))
        && title_lower.starts_with("do you want to allow ")
        && title_lower.contains("fetch")
        && title_lower.ends_with('?');

    if let Some(first_rule) = rest.iter().position(|(l, _)| is_dashed_rule(l)) {
        let last_rule = rest.iter().rposition(|(l, _)| is_dashed_rule(l)).unwrap_or(first_rule);
        let trailing_non_empty = rest[(last_rule + 1)..].iter().any(|(l, _)| !l.trim().is_empty());
        if first_rule < last_rule && !trailing_non_empty {
            let description = join_description_lines(&rest[..first_rule]);
            let payload = &rest[(first_rule + 1)..last_rule];
            if is_webfetch_form && let Some(fields) = parse_webfetch_fields(payload) {
                return (target, description, fields, Vec::new());
            }
            let code_lines = clean_command_lines(payload);
            return (target, description, Vec::new(), code_lines);
        }
    }

    let rest_refs: Vec<&str> = rest.iter().map(|(l, _)| *l).collect();
    let code_lines = strip_outer_dashed_rules(&rest_refs);
    (target, None, Vec::new(), code_lines)
}

fn parse_webfetch_fields(slice: &[(&str, &TerminalLine)]) -> Option<Vec<PermissionPromptField>> {
    let mut fields: Vec<PermissionPromptField> = Vec::new();
    for &(line, _) in slice {
        let t = trim_spaces(line);
        if t.is_empty() {
            continue;
        }
        let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
        if leading_spaces <= 1
            && let Some((label, value)) = split_webfetch_field_line(t)
        {
            if fields.len() >= DocumentLimits::MAX_PERMISSION_FIELDS {
                break;
            }
            fields.push(PermissionPromptField {
                label: clamp_utf8(label, DocumentLimits::MAX_ASSET_REF_BYTES).to_owned(),
                value: clamp_utf8(value, DocumentLimits::MAX_TEXT_BYTES).to_owned(),
            });
        } else if leading_spaces >= 2
            && let Some(last) = fields.last_mut()
        {
            if !last.value.is_empty() && last.value.len() + 1 < DocumentLimits::MAX_TEXT_BYTES {
                last.value.push(' ');
            }
            let remaining = DocumentLimits::MAX_TEXT_BYTES.saturating_sub(last.value.len());
            last.value.push_str(clamp_utf8(t, remaining));
        } else {
            return None;
        }
    }
    let has_url = fields.iter().any(|f| f.label == "url" && !f.value.is_empty());
    if has_url { Some(fields) } else { None }
}

fn split_webfetch_field_line(trimmed: &str) -> Option<(&str, &str)> {
    let colon = trimmed.find(':')?;
    let key = &trimmed[..colon];
    if key != "url" && key != "prompt" {
        return None;
    }
    let after = &trimmed[(colon + 1)..];
    if !after.is_empty() && !after.starts_with(' ') {
        return None;
    }
    Some((key, trim_spaces(after)))
}

/// Separate leading Codex `Environment:` and `Reason:` metadata fields from
/// the command or diff lines that follow them.
///
/// Scanning stops as soon as a command (`$ ...`) or any non-metadata line is
/// reached so commands that print literal `Environment:` or `Reason:` text stay
/// verbatim inside the command box.
pub(super) fn extract_codex_permission_metadata(lines: &[String]) -> (Option<String>, Option<String>, Vec<String>) {
    let mut environment: Option<String> = None;
    let mut reason_parts: Vec<String> = Vec::new();
    let mut idx = 0usize;

    while idx < lines.len() {
        let trimmed = trim_spaces(&lines[idx]);
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }
        if trimmed.starts_with("$ ") {
            break;
        }
        if let Some(rest) = strip_ascii_prefix_ignore_case(trimmed, "environment:") {
            let val = trim_spaces(rest);
            if !val.is_empty() {
                environment = Some(val.to_owned());
            }
            idx += 1;
            continue;
        }
        if let Some(rest) = strip_ascii_prefix_ignore_case(trimmed, "reason:") {
            let first = trim_spaces(rest);
            if !first.is_empty() {
                reason_parts.push(first.to_owned());
            }
            idx += 1;
            while idx < lines.len() {
                let cont = trim_spaces(&lines[idx]);
                if cont.is_empty()
                    || cont.starts_with("$ ")
                    || strip_ascii_prefix_ignore_case(cont, "environment:").is_some()
                    || strip_ascii_prefix_ignore_case(cont, "reason:").is_some()
                    || looks_like_diff_line(cont)
                {
                    break;
                }
                reason_parts.push(cont.to_owned());
                idx += 1;
            }
            continue;
        }
        break;
    }

    let next_is_command = lines.get(idx).is_some_and(|line| trim_spaces(line).starts_with("$ "));
    if !next_is_command {
        return (None, None, lines.to_vec());
    }

    let remaining_refs: Vec<&str> = lines[idx..].iter().map(String::as_str).collect();
    let remaining = trim_outer_blank_lines(&remaining_refs);
    let reason = (!reason_parts.is_empty()).then(|| reason_parts.join(" "));
    (environment, reason, remaining)
}

fn strip_ascii_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then_some(&text[prefix.len()..])
}

/// Reads `Description:` and `Destination:` when they are all that a Codex edit
/// prompt holds. The diff itself stands in the conversation above the prompt.
pub(super) fn extract_codex_edit_metadata(lines: &[String]) -> Option<(String, PermissionPromptField)> {
    let mut rows = lines.iter().map(|line| trim_spaces(line)).filter(|row| !row.is_empty());
    let mut description = trim_spaces(rows.next()?.strip_prefix("Description:")?).to_owned();
    let mut destination: Option<String> = None;
    for row in rows {
        if looks_like_diff_line(row) {
            return None;
        }
        if destination.is_none()
            && let Some(first) = row.strip_prefix("Destination:")
        {
            destination = Some(trim_spaces(first).to_owned());
            continue;
        }
        let part = destination.as_mut().unwrap_or(&mut description);
        if !part.is_empty() {
            part.push(' ');
        }
        part.push_str(row);
    }
    let value = destination.filter(|value| !value.is_empty())?;
    Some((
        description,
        PermissionPromptField {
            label: "Destination".to_owned(),
            value,
        },
    ))
}

/// Read-only card for a question whose `rows` do not prove the answers. It
/// shows the rows and opens the terminal.
pub(crate) fn terminal_question(rows: &[String]) -> PermissionPrompt {
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    PermissionPrompt {
        kind: PermissionPromptKind::Unknown,
        title: PermissionPrompt::TERMINAL_QUESTION_TITLE.to_owned(),
        target: None,
        environment: None,
        description: None,
        fields: Vec::new(),
        code: build_bounded_code(None, &trim_outer_blank_lines(&rows)),
        options: Vec::new(),
        default_option: None,
    }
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
