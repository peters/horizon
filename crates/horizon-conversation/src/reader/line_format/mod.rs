//! Terminal conversation reader for the line-format agent family
//! (Codex, Agy, and Grok).

use crate::model::{AgentKind, PermissionPromptKind};
use crate::reader::agent_common::{
    AGENT_TOOL_VERBS, MARKER_SEARCH_WINDOW, MAX_RAIL_INDENT, TranscriptBuilder, drop_agent_tail, full_row_band_bg,
    has_bold_text, is_agent_empty_prompt, is_heavy_rail, parse_agent_status, parse_result_hook, split_verb_arg,
};
use crate::reader::claude::is_known_tool_name;
use crate::reader::common::{
    ActiveBlock, PrefixKind, cut_line_prefix, hide_model_command_echoes, is_border, parse_tool_call,
    skip_leading_banner, strip_embedded_banners, strip_left, trim_right, trim_spaces,
};
use crate::reader::input::{CellAttributes, ReaderLimits, TerminalColor, TerminalLine, TerminalLines, is_zero_width};
use crate::reader::layout::{AnswerLine, CODE_MARK, LayoutColors, collapsed_tool, mark_layout};
use crate::reader::permission::{
    extract_trailing_permission, is_prompt_option_line_in_list, strip_embedded_prompt_menus,
};
use crate::reader::raw::{RawDocument, RawStatus};

const LINE_RESULT_CONTINUATION_PREFIX: PrefixKind<'static> = PrefixKind::Padding { max_spaces: 4 };

const GROK_TOOL_RAIL_PREFIX: PrefixKind<'static> = PrefixKind::Marker {
    max_indent: MAX_RAIL_INDENT,
    glyphs: &['┃'],
    require_space_after_glyph: false,
    max_padding: 3,
};

struct LineBullet {
    tool_name: Option<String>,
    text: String,
    closed: bool,
    has_rail: bool,
}

/// Parse a Codex, Agy, or Grok terminal snapshot into a [`RawDocument`].
#[must_use]
pub(crate) fn read(kind: AgentKind, input: &TerminalLines) -> RawDocument {
    if input.lines.is_empty() {
        return RawDocument::no_conversation_form();
    }
    let slice_start = input.lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
    let window_base = input.base_line.saturating_add(slice_start as u64);
    let terminal_slice: &[TerminalLine] = &input.lines[slice_start..];
    let mut plain_slice: Vec<String> = terminal_slice.iter().map(|line| trim_right(&line.text)).collect();

    let trailing_permission = extract_trailing_permission(kind, terminal_slice, &plain_slice);
    let body_end = if let Some((start_idx, prompt)) = &trailing_permission
        && prompt.kind != PermissionPromptKind::Unknown
    {
        (0..*start_idx)
            .rev()
            .find(|&i| !plain_slice[i].is_empty() && !is_border(&plain_slice[i]))
            .map_or(0, |i| i + 1)
    } else {
        drop_agent_tail(terminal_slice, &plain_slice, kind)
    };
    if body_end == 0 && trailing_permission.is_none() {
        return RawDocument::no_conversation_form();
    }

    let codex_tail_busy = kind == AgentKind::Codex
        && trailing_permission.is_none()
        && has_codex_interrupt_footer(&plain_slice[body_end..]);

    if kind == AgentKind::Agy {
        strip_agy_dismiss_tips(&mut plain_slice, body_end);
    }
    hide_model_command_echoes(&mut plain_slice, body_end);
    strip_embedded_banners(&mut plain_slice, body_end);
    strip_embedded_prompt_menus(&mut plain_slice, body_end);

    let mut doc = mark_layout(plain_slice, terminal_slice, body_end, |lines, colors, on_answer| {
        parse_line_format(terminal_slice, lines, body_end, window_base, kind, colors, on_answer)
    });
    if codex_tail_busy && doc.has_conversation_form && doc.status.is_none() {
        doc.status = Some(RawStatus {
            symbol: "•".to_owned(),
            text: "Working…".to_owned(),
        });
    }
    if let Some((_, prompt)) = trailing_permission {
        let recognized = prompt.kind != PermissionPromptKind::Unknown;
        if recognized || doc.has_conversation_form {
            if recognized {
                doc.has_conversation_form = true;
            }
            doc.permission_prompt = Some(prompt);
        }
    }
    doc
}

fn strip_agy_dismiss_tips(plain_slice: &mut [String], body_end: usize) {
    let mut row = 0;
    while row < body_end {
        let run = plain_slice[row..body_end]
            .iter()
            .take_while(|line| is_heavy_rail(line))
            .count();
        if run > 0
            && plain_slice[row..row + run]
                .iter()
                .any(|line| line.ends_with("esc to dismiss"))
        {
            for line in &mut plain_slice[row..row + run] {
                line.clear();
            }
        }
        row += run.max(1);
    }
}

struct LineFormatState<'a, 'b> {
    kind: AgentKind,
    window_base: u64,
    builder: TranscriptBuilder<'a, 'b>,
    person_band_bg: Option<TerminalColor>,
    person_is_bold: bool,
    person_ended_sentence: bool,
    tool_has_rail: bool,
    tool_saw_blank: bool,
}

impl<'a, 'b> LineFormatState<'a, 'b> {
    fn new(
        kind: AgentKind,
        window_base: u64,
        colors: &'a LayoutColors,
        on_answer: Option<&'b mut dyn FnMut(AnswerLine)>,
    ) -> Self {
        Self {
            kind,
            window_base,
            builder: TranscriptBuilder::new(window_base, colors, on_answer),
            person_band_bg: None,
            person_is_bold: false,
            person_ended_sentence: false,
            tool_has_rail: false,
            tool_saw_blank: false,
        }
    }

    fn process_line(&mut self, terminal_slice: &[TerminalLine], plain_slice: &[String], body_end: usize, idx: usize) {
        let line_no = self.window_base.saturating_add(idx as u64);
        let plain = &plain_slice[idx];
        let terminal_line = &terminal_slice[idx];
        let trimmed = trim_spaces(plain);

        if plain.is_empty() {
            if self.kind == AgentKind::Grok
                && is_person_active(self.builder.active.as_ref())
                && let Some(bg) = self.person_band_bg
                && full_row_band_bg(terminal_line) == Some(bg)
            {
                return;
            }
            if let Some(active) = self.builder.active.as_mut() {
                if matches!(active, ActiveBlock::Tool { .. }) {
                    self.tool_saw_blank = true;
                }
                active.append_blank();
            }
            return;
        }
        if !is_person_active(self.builder.active.as_ref())
            && self.builder.active.as_ref().is_some_and(ActiveBlock::is_in_fence)
        {
            self.builder.append_agent(plain, terminal_line, line_no, false, false);
            return;
        }
        if self.builder.latest_status.is_some() && plain.starts_with(' ') {
            return;
        }
        if is_line_format_chrome(plain, trimmed, terminal_line, plain_slice, idx, body_end, self.kind) {
            if self.kind != AgentKind::Codex {
                self.builder.flush();
                self.tool_has_rail = false;
            }
            return;
        }
        if let Some(status) =
            parse_agent_status(plain).or_else(|| parse_wrapped_codex_status(self.kind, plain_slice, idx, body_end))
        {
            self.builder.flush();
            self.builder.latest_status = Some(status);
            self.tool_has_rail = false;
            self.tool_saw_blank = false;
            return;
        }
        if let Some(body) = parse_line_person(plain, terminal_line, plain_slice, idx, body_end, self.kind) {
            self.person_band_bg = if self.kind == AgentKind::Grok {
                full_row_band_bg(terminal_line)
            } else {
                None
            };
            self.person_is_bold = self.kind != AgentKind::Codex && has_bold_text(terminal_line);
            self.person_ended_sentence = body.chars().last().is_some_and(|c| matches!(c, '.' | '!' | '?'));
            self.tool_has_rail = false;
            self.builder.start_prose(true, &body, terminal_line, false, line_no);
            return;
        }
        if let Some(bullet) = parse_line_bullet(plain, terminal_line, plain_slice, idx, body_end, self.kind) {
            self.tool_has_rail = bullet.has_rail;
            self.tool_saw_blank = false;
            if let Some(name) = bullet.tool_name {
                self.builder.start_tool(name, bullet.text, bullet.closed, line_no);
            } else {
                self.builder
                    .start_prose(false, &bullet.text, terminal_line, false, line_no);
            }
            return;
        }
        if !self.builder.active.as_ref().is_some_and(ActiveBlock::is_result)
            && let Some((name, arg)) = collapsed_tool(plain)
        {
            self.builder.start_tool(name, arg, true, line_no);
            return;
        }
        if self.try_tool_or_result_continuation(plain, terminal_line, line_no)
            || self.try_person_continuation(plain, terminal_line, trimmed, idx)
        {
            return;
        }
        if self.builder.saw_marker {
            let allow_ascii = !is_person_active(self.builder.active.as_ref());
            self.builder
                .append_agent(plain, terminal_line, line_no, allow_ascii, self.kind == AgentKind::Grok);
        } else {
            self.builder.append_pre_marker(plain, terminal_line, line_no);
        }
    }

    fn try_tool_or_result_continuation(&mut self, plain: &str, terminal_line: &TerminalLine, line_no: u64) -> bool {
        if !self.builder.active.as_ref().is_some_and(ActiveBlock::is_tool_or_result) {
            return false;
        }
        if matches!(self.builder.active, Some(ActiveBlock::Tool { closed: false, .. }))
            && parse_result_hook(plain).is_none()
        {
            if let Some(active) = self.builder.active.as_mut() {
                active.append_continuation(plain, terminal_line, &LayoutColors::default(), 0, None);
            }
            return true;
        }
        if let Some(cut) = parse_result_hook(plain) {
            self.tool_saw_blank = false;
            let (plain_part, raw_line) = cut.split_plain_and_raw(plain, terminal_line, self.builder.is_dry_run());
            self.builder.append_result(plain_part, &raw_line, line_no);
            return true;
        }
        if self.kind == AgentKind::Codex
            && !self.tool_saw_blank
            && matches!(self.builder.active, Some(ActiveBlock::Tool { closed: true, .. }))
            && let Some(cont_body) = codex_tool_command_continuation(plain)
        {
            if let Some(active) = self.builder.active.as_mut() {
                active.append_tool_arg_line(cont_body);
            }
            return true;
        }
        if self.kind == AgentKind::Grok
            && self.tool_has_rail
            && let Some(cut) = cut_line_prefix(plain, GROK_TOOL_RAIL_PREFIX)
        {
            let (plain_part, raw_line) = cut.split_plain_and_raw(plain, terminal_line, self.builder.is_dry_run());
            self.builder.append_result(plain_part, &raw_line, line_no);
            return true;
        }
        if self.builder.active.as_ref().is_some_and(ActiveBlock::is_result)
            && (self.kind == AgentKind::Codex || (self.kind == AgentKind::Grok && plain.starts_with("  ")))
            && let Some(cut) = cut_line_prefix(plain, LINE_RESULT_CONTINUATION_PREFIX)
        {
            let (plain_part, raw_line) = cut.split_plain_and_raw(plain, terminal_line, self.builder.is_dry_run());
            self.builder.append_result(plain_part, &raw_line, line_no);
            return true;
        }
        if self.kind != AgentKind::Codex {
            self.builder.flush();
            self.tool_has_rail = false;
        }
        false
    }

    fn try_person_continuation(
        &mut self,
        plain: &str,
        terminal_line: &TerminalLine,
        trimmed: &str,
        idx: usize,
    ) -> bool {
        let Some(ActiveBlock::Prose {
            is_person: true,
            new_para,
            ..
        }) = self.builder.active
        else {
            return false;
        };
        if self.kind == AgentKind::Codex {
            return false;
        }
        let band_continues = if self.kind == AgentKind::Grok {
            self.person_band_bg
                .map(|bg| full_row_band_bg(terminal_line) == Some(bg))
        } else {
            None
        };
        let continues = band_continues.unwrap_or_else(|| {
            !new_para
                && if self.person_is_bold {
                    has_bold_text(terminal_line)
                } else {
                    plain.starts_with("  ") && (self.kind != AgentKind::Agy || !self.person_ended_sentence)
                }
        });
        if continues {
            self.builder.append_person_continuation(trimmed, terminal_line, idx);
            self.person_ended_sentence = trimmed.chars().last().is_some_and(|c| matches!(c, '.' | '!' | '?'));
            return true;
        }
        self.builder.flush();
        false
    }
}

fn parse_line_format(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    body_end: usize,
    window_base: u64,
    kind: AgentKind,
    colors: &LayoutColors,
    on_answer: Option<&mut dyn FnMut(AnswerLine)>,
) -> RawDocument {
    let search_start = body_end.saturating_sub(MARKER_SEARCH_WINDOW);
    let has_marker = (search_start..body_end).any(|idx| {
        parse_line_person(
            &plain_slice[idx],
            &terminal_slice[idx],
            plain_slice,
            idx,
            body_end,
            kind,
        )
        .is_some()
            || parse_line_bullet(
                &plain_slice[idx],
                &terminal_slice[idx],
                plain_slice,
                idx,
                body_end,
                kind,
            )
            .is_some()
            || (kind == AgentKind::Codex && parse_agent_status(&plain_slice[idx]).is_some())
    });
    if !has_marker {
        return RawDocument::no_conversation_form();
    }

    let body_start = skip_leading_banner(plain_slice, body_end, |p| match kind {
        AgentKind::Codex => {
            p.starts_with("› ")
                || p.starts_with("›\u{00A0}")
                || p.starts_with("• ")
                || p.starts_with("● ")
                || parse_agent_status(p).is_some()
        }
        AgentKind::Agy => {
            is_agy_person_start(p)
                || parse_line_bullet(p, &TerminalLine::from_raw(""), &[], 0, 0, AgentKind::Agy).is_some()
        }
        _ => {
            let lead = strip_left(p, MAX_RAIL_INDENT);
            lead.starts_with("❯ ") || parse_grok_tool(p).is_some() || p.starts_with("> ")
        }
    });

    let mut state = LineFormatState::new(kind, window_base, colors, on_answer);
    for idx in body_start..body_end {
        state.process_line(terminal_slice, plain_slice, body_end, idx);
    }
    state.builder.finish()
}

fn is_line_format_chrome(
    plain: &str,
    trimmed: &str,
    terminal_line: &TerminalLine,
    plain_slice: &[String],
    idx: usize,
    body_end: usize,
    kind: AgentKind,
) -> bool {
    if is_border(plain) || is_agent_empty_prompt(plain) {
        return true;
    }
    let indent = plain.bytes().take_while(|&b| b == b' ').count();
    if indent > MAX_RAIL_INDENT {
        return false;
    }
    if let Some(rest) = ["▸ ", "▾ ", "○ ", "● "]
        .iter()
        .find_map(|prefix| trimmed.strip_prefix(prefix))
    {
        let timed = ["thought for ", "worked for "]
            .iter()
            .find_map(|prefix| {
                rest.get(..prefix.len())
                    .filter(|p| p.eq_ignore_ascii_case(prefix))
                    .map(|_| &rest[prefix.len()..])
            })
            .is_some_and(|tail| tail.chars().next().is_some_and(char::is_numeric));
        if timed {
            return true;
        }
    }
    if kind == AgentKind::Codex && is_codex_worked_timing_line(trimmed, terminal_line, plain_slice, idx, body_end) {
        return true;
    }
    kind == AgentKind::Grok && (trimmed.starts_with("╶╶ ") || trimmed.starts_with("▾ "))
}

fn is_codex_worked_timing_line(
    trimmed: &str,
    terminal_line: &TerminalLine,
    plain_slice: &[String],
    idx: usize,
    body_end: usize,
) -> bool {
    let isolated =
        (idx == 0 || plain_slice[idx - 1].is_empty()) && (idx + 1 == body_end || plain_slice[idx + 1].is_empty());
    if !isolated || !is_all_dim(terminal_line) {
        return false;
    }
    let Some(rest) = trimmed.strip_prefix("Worked for ") else {
        return false;
    };
    let Some((duration, time_part)) = rest.split_once(" • ").or_else(|| rest.split_once(" · ")) else {
        return false;
    };
    is_duration_token(trim_spaces(duration)) && is_clock_time_token(trim_spaces(time_part))
}

fn is_all_dim(line: &TerminalLine) -> bool {
    if !line.has_ansi() {
        return false;
    }
    let mut saw_visible = false;
    for run in &line.runs {
        let Some(slice) = line.text.get(run.start..run.end) else {
            continue;
        };
        if slice.chars().any(|ch| !ch.is_whitespace() && !is_zero_width(ch)) {
            if !run.attributes.contains(CellAttributes::DIM) && run.fg != TerminalColor::Ansi(8) {
                return false;
            }
            saw_visible = true;
        }
    }
    saw_visible
}

fn is_duration_token(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_digit)
        && bytes.last().is_some_and(u8::is_ascii_alphabetic)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'.' || *b == b' ')
}

fn is_clock_time_token(s: &str) -> bool {
    let Some((hour, rest)) = s.split_once(':') else {
        return false;
    };
    if !(1..=2).contains(&hour.len()) || !hour.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Some(minute) = rest.get(..2) else {
        return false;
    };
    if !minute.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let suffix = &rest[2..];
    suffix.is_empty() || suffix.eq_ignore_ascii_case(" am") || suffix.eq_ignore_ascii_case(" pm")
}

fn parse_line_person(
    plain: &str,
    terminal_line: &TerminalLine,
    plain_slice: &[String],
    idx: usize,
    body_end: usize,
    kind: AgentKind,
) -> Option<String> {
    if kind == AgentKind::Codex {
        let rest = plain.strip_prefix("› ").or_else(|| plain.strip_prefix("›\u{00A0}"))?;
        let body = trim_spaces(rest);
        if body.is_empty() || is_prompt_option_line_in_list(plain_slice, idx, body_end, &['›', '❯']) {
            return None;
        }
        return Some(body.to_owned());
    }
    if kind == AgentKind::Agy {
        if !is_agy_person_start(plain) || is_prompt_option_line_in_list(plain_slice, idx, body_end, &['>', '❯', '›'])
        {
            return None;
        }
        let rest = plain
            .strip_prefix("> ")
            .or_else(|| plain.strip_prefix(">\u{00A0}"))
            .unwrap_or("");
        return Some(trim_spaces(rest).to_owned());
    }
    let lead = strip_left(plain, 2);
    if let Some(rest) = lead.strip_prefix("❯ ").or_else(|| lead.strip_prefix("❯\u{00A0}")) {
        let body = trim_spaces(rest);
        if body.is_empty() || is_prompt_option_line_in_list(plain_slice, idx, body_end, &['❯', '›', '>']) {
            return None;
        }
        return Some(body.to_owned());
    }
    if let Some(rest) = plain.strip_prefix("> ")
        && (has_bold_text(terminal_line) || full_row_band_bg(terminal_line).is_some())
    {
        let body = trim_spaces(rest);
        return (!body.is_empty()).then(|| body.to_owned());
    }
    None
}

fn parse_line_bullet(
    plain: &str,
    terminal_line: &TerminalLine,
    plain_slice: &[String],
    idx: usize,
    body_end: usize,
    kind: AgentKind,
) -> Option<LineBullet> {
    if kind == AgentKind::Grok {
        let (name, arg, has_rail) = parse_grok_tool(plain)?;
        return Some(LineBullet {
            tool_name: Some(name),
            text: arg,
            closed: true,
            has_rail,
        });
    }
    let lead = if kind == AgentKind::Agy {
        strip_left(plain, 2)
    } else {
        plain
    };
    let rest_raw = match kind {
        AgentKind::Codex => lead.strip_prefix("• ").or_else(|| lead.strip_prefix("● "))?,
        AgentKind::Agy => lead.strip_prefix("● ").or_else(|| lead.strip_prefix("⏺ "))?,
        _ => return None,
    };
    let rest = trim_spaces(rest_raw);
    if rest.is_empty() {
        return None;
    }
    if kind == AgentKind::Codex {
        for prefix in ["Called ", "Calling "] {
            if let Some(after) = rest.strip_prefix(prefix) {
                let tail = trim_spaces(after);
                let (name, arg, closed) =
                    parse_tool_call(tail).unwrap_or_else(|| (prefix.trim_end().to_owned(), tail.to_owned(), true));
                return Some(LineBullet {
                    tool_name: Some(name),
                    text: arg,
                    closed,
                    has_rail: false,
                });
            }
        }
        if let Some((name, arg, closed)) = parse_tool_call(rest)
            && is_known_tool_name(&name)
        {
            return Some(LineBullet {
                tool_name: Some(name),
                text: arg,
                closed,
                has_rail: false,
            });
        }
        if let Some((verb, arg)) = split_verb_arg(rest, AGENT_TOOL_VERBS, false) {
            let has_result_hook = codex_has_result_hook_after_tool(plain_slice, idx, body_end);
            if has_result_hook || is_codex_styled_tool_header(terminal_line, &verb, &arg) {
                return Some(LineBullet {
                    tool_name: Some(verb),
                    text: arg,
                    closed: true,
                    has_rail: false,
                });
            }
        }
        return Some(LineBullet {
            tool_name: None,
            text: rest.to_owned(),
            closed: true,
            has_rail: false,
        });
    }
    if let Some((name, arg, closed)) = parse_tool_call(rest) {
        return Some(LineBullet {
            tool_name: Some(name),
            text: arg,
            closed,
            has_rail: false,
        });
    }
    if let Some((verb, arg)) = split_verb_arg(rest, AGENT_TOOL_VERBS, true) {
        Some(LineBullet {
            tool_name: Some(verb),
            text: arg,
            closed: true,
            has_rail: false,
        })
    } else {
        Some(LineBullet {
            tool_name: None,
            text: rest.to_owned(),
            closed: true,
            has_rail: false,
        })
    }
}

fn parse_grok_tool(plain: &str) -> Option<(String, String, bool)> {
    let indent = plain.bytes().take_while(|&b| b == b' ').count();
    if indent > MAX_RAIL_INDENT {
        return None;
    }
    let mut s = &plain[indent..];
    let has_rail = s.starts_with('┃');
    if let Some(after) = s.strip_prefix('┃') {
        s = trim_spaces(after);
    }
    let rest_raw = ["◆ ", "◇ ", "◈ ", "✓ ", "✗ ", "● ", "• "]
        .iter()
        .find_map(|glyph| s.strip_prefix(glyph))?;
    let rest = trim_spaces(rest_raw);
    if rest.is_empty() {
        return None;
    }
    if let Some((name, arg, _)) = parse_tool_call(rest) {
        return Some((name, arg, has_rail));
    }
    split_verb_arg(rest, AGENT_TOOL_VERBS, true).map(|(verb, arg)| (verb, arg, has_rail))
}

fn is_agy_person_start(plain: &str) -> bool {
    plain
        .strip_prefix("> ")
        .or_else(|| plain.strip_prefix(">\u{00A0}"))
        .is_some_and(|rest| !trim_spaces(rest).is_empty())
}

const fn is_person_active(active: Option<&ActiveBlock>) -> bool {
    matches!(active, Some(ActiveBlock::Prose { is_person: true, .. }))
}

fn has_codex_interrupt_footer(tail: &[String]) -> bool {
    let scan_start = tail
        .iter()
        .rposition(|line| {
            let t = trim_spaces(line);
            t == "›" || t.starts_with("› ") || t.starts_with("›\u{00A0}")
        })
        .map_or(0, |prompt_idx| {
            tail[prompt_idx + 1..]
                .iter()
                .position(|line| trim_spaces(line).is_empty() || is_border(line))
                .map_or(tail.len(), |sep| prompt_idx + 1 + sep + 1)
        });

    let footer_lines = &tail[scan_start..];
    let joined_footer = join_indented_footer_lines(footer_lines);
    if footer_lines
        .iter()
        .chain(joined_footer.iter())
        .any(|line| is_codex_footer_segment(line, "? for shortcuts"))
    {
        return false;
    }
    footer_lines
        .iter()
        .chain(joined_footer.iter())
        .any(|line| is_codex_footer_segment(line, "esc to interrupt"))
}

fn join_indented_footer_lines(lines: &[String]) -> Vec<String> {
    let mut joined = Vec::new();
    let mut current = String::new();
    for line in lines {
        let trimmed = trim_spaces(line);
        if trimmed.is_empty()
            || ["• ", "● ", "› ", "❯ ", "└", "⎿"]
                .iter()
                .any(|prefix| trimmed.starts_with(prefix))
        {
            if !current.is_empty() {
                joined.push(std::mem::take(&mut current));
            }
            continue;
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(trimmed);
    }
    if !current.is_empty() {
        joined.push(current);
    }
    joined
}

fn codex_tool_command_continuation(plain: &str) -> Option<&str> {
    if !plain.starts_with("  ") || parse_result_hook(plain).is_some() || is_border(plain) {
        return None;
    }
    let trimmed = trim_spaces(plain);
    let body = trimmed.strip_prefix(CODE_MARK).map_or(trimmed, trim_spaces);
    if body.is_empty() || ["• ", "● ", "› ", "❯ "].iter().any(|prefix| body.starts_with(prefix)) {
        return None;
    }
    if let Some(after_rail) = body.strip_prefix("│ ").or_else(|| body.strip_prefix('│')) {
        return Some(trim_spaces(after_rail));
    }
    Some(body)
}

fn codex_has_result_hook_after_tool(plain_slice: &[String], idx: usize, body_end: usize) -> bool {
    let limit = body_end.min(idx.saturating_add(14));
    let mut scan = idx + 1;
    while scan < limit && codex_tool_command_continuation(&plain_slice[scan]).is_some() {
        scan += 1;
    }
    (scan..limit.min(scan + 2))
        .find(|&j| !plain_slice[j].is_empty())
        .is_some_and(|next| parse_result_hook(&plain_slice[next]).is_some())
}

fn parse_wrapped_codex_status(
    kind: AgentKind,
    plain_slice: &[String],
    idx: usize,
    body_end: usize,
) -> Option<RawStatus> {
    if kind != AgentKind::Codex || idx + 1 >= body_end {
        return None;
    }
    let first = trim_spaces(&plain_slice[idx]);
    let after_bullet = first
        .strip_prefix("• ")
        .or_else(|| first.strip_prefix("● "))
        .unwrap_or(first);
    let after_lower = after_bullet.to_lowercase();
    let starts_status_word =
        after_lower.starts_with("working") || after_lower.starts_with("thinking") || after_lower.starts_with("running");
    if !starts_status_word {
        return None;
    }
    let next = &plain_slice[idx + 1];
    if !next.starts_with("  ") {
        return None;
    }
    let next_trimmed = trim_spaces(next);
    if next_trimmed.is_empty() {
        return None;
    }
    let joined = format!("{first} {next_trimmed}");
    parse_agent_status(&joined)
}

fn is_codex_footer_segment(line: &str, expected: &str) -> bool {
    let trimmed = trim_spaces(line);
    if trimmed.is_empty()
        || ["• ", "● ", "› ", "❯ ", "└", "⎿"]
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
    {
        return false;
    }
    trimmed
        .split("  ")
        .flat_map(|col| col.split('·'))
        .any(|seg| trim_spaces(seg).eq_ignore_ascii_case(expected))
}

/// Return `true` when a hookless Codex bullet line matches the recorded styled
/// tool-header form (for example `• Running echo "low tide" > scratch.txt` in
/// `codex-perm-command-open.txt` and `• Ran ...` in `codex-tool-rows.txt`):
///
/// 1. The bullet glyph (`•` / `●`) is a non-dim, explicitly colored status dot
///    (green, red, or bright active foreground), never the dim default-fg prose
///    bullet (`\x1b[2m• \x1b[0m`).
/// 2. The tool verb token is bold with default foreground (and not dim/italic),
///    never colored markdown bold.
/// 3. The trailing argument is non-empty, non-bold, and syntax-highlighted with
///    at least one explicit foreground color.
///
/// Ordinary prose starting with a bold verb (such as `• **Updated** the config...`)
/// fails these checks and stays agent prose.
fn is_codex_styled_tool_header(line: &TerminalLine, verb: &str, arg: &str) -> bool {
    if !line.has_ansi() || verb.is_empty() || arg.is_empty() {
        return false;
    }
    let bullet_len = if line.text.starts_with("• ") {
        '•'.len_utf8()
    } else if line.text.starts_with("● ") {
        '●'.len_utf8()
    } else {
        return false;
    };
    let rest_offset = bullet_len + 1;
    let rest = &line.text[rest_offset..];
    let trimmed_rest = rest.trim_start_matches(' ');
    let verb_start = rest_offset + (rest.len() - trimmed_rest.len());
    let verb_end = verb_start + verb.len();
    if line.text.get(verb_start..verb_end) != Some(verb) {
        return false;
    }

    let mut bullet_colored_non_dim = false;
    let mut verb_covered_default_bold = false;
    let mut arg_has_color = false;
    for run in &line.runs {
        if run.end > 0 && run.start < bullet_len {
            if run.attributes.contains(CellAttributes::DIM) || run.fg == TerminalColor::DefaultForeground {
                return false;
            }
            bullet_colored_non_dim = true;
        }
        if run.end > verb_start && run.start < verb_end {
            if !run.attributes.contains(CellAttributes::BOLD)
                || run.attributes.contains(CellAttributes::DIM)
                || run.attributes.contains(CellAttributes::ITALIC)
                || run.fg != TerminalColor::DefaultForeground
            {
                return false;
            }
            verb_covered_default_bold = true;
        }
        if run.end > verb_end {
            let slice_start = run.start.max(verb_end);
            if let Some(slice) = line.text.get(slice_start..run.end)
                && slice.chars().any(|ch| !ch.is_whitespace() && !is_zero_width(ch))
            {
                if run.attributes.contains(CellAttributes::BOLD) {
                    return false;
                }
                if run.fg != TerminalColor::DefaultForeground {
                    arg_has_color = true;
                }
            }
        }
    }
    bullet_colored_non_dim && verb_covered_default_bold && arg_has_color
}

#[cfg(test)]
mod tests;
