//! Terminal conversation reader for the line-format agent family
//! (Codex, Agy, and Grok).

mod agy_rows;
mod unknown_prompt;

use agy_rows::{is_agy_blink_frame, is_agy_person_start, strip_agy_dot};

use crate::model::{AgentKind, PermissionPrompt, PermissionPromptKind};
use crate::reader::agent_common::codex::{
    drop_codex_tail_with_info, is_codex_live_composer_prompt, is_codex_model_change_notice,
    is_proved_codex_person_line, row_belongs_to_band_bg, skip_codex_model_change_notices, skip_codex_welcome_commands,
    strip_unproved_plain_codex_tail,
};
use crate::reader::agent_common::{
    AGENT_TOOL_VERBS, MAX_RAIL_INDENT, TranscriptBuilder, drop_agent_tail, full_row_band_bg, has_bold_text,
    is_agent_empty_prompt, is_heavy_rail, parse_result_hook, split_verb_arg,
};
use crate::reader::claude::is_known_tool_name;
use crate::reader::common::{
    ActiveBlock, PrefixKind, cut_line_prefix, hide_model_command_echoes, is_border, parse_tool_call,
    skip_leading_banner, strip_embedded_banners, strip_left, trim_right, trim_spaces,
};
use crate::reader::input::{CellAttributes, ReaderLimits, TerminalColor, TerminalLine, TerminalLines, is_zero_width};
use crate::reader::layout::{AnswerLine, LayoutColors, collapsed_tool, mark_layout};
use crate::reader::live_status::{
    has_codex_interrupt_footer, line_format_live_status_index, parse_line_format_live_status,
};
use crate::reader::permission::{
    extract_trailing_permission, is_prompt_option_line_in_list, strip_embedded_prompt_menus_for_kind,
};
use crate::reader::raw::{RawBlockContent, RawDocument, RawStatus};
use crate::reader::stability::ReaderStability;
use crate::reader::timing::{is_codex_timestamp_token, is_duration_token};
use crate::reader::wrap::compute_wrap_info_with_min_width;
use crate::reader::{OpenReply, ParseWindow};

mod codex_activity;
mod codex_cut_prompt;
mod codex_question_history;
mod codex_queue;
mod codex_rows;
mod codex_status;
mod codex_tool_header;
mod codex_tool_rows;
mod hook_notice;

use codex_queue::{PromptEffect, QuestionTail};
use codex_tool_rows::codex_tool_header;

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

/// Parse a Codex, Agy, or Grok terminal snapshot into a [`RawDocument`]
/// together with its [`ReaderStability`] metadata.
///
/// `has_trailing_sentinel` is set only when `parse_older_history_page` appends
/// a newer page's already-proved person boundary line at the tail.
#[must_use]
pub(crate) fn read_with_stability_with_min_width(
    kind: AgentKind,
    input: &TerminalLines,
    has_trailing_sentinel: bool,
    min_window_width: usize,
    open_reply: Option<OpenReply>,
) -> (RawDocument, ReaderStability) {
    if input.lines.is_empty() {
        return (RawDocument::no_conversation_form(), ReaderStability::default());
    }
    let slice_start = input.lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
    let window_base = input.base_line.saturating_add(slice_start as u64);
    let window = ParseWindow::new(window_base, open_reply);
    let terminal_slice: &[TerminalLine] = &input.lines[slice_start..];
    let mut plain_slice: Vec<String> = terminal_slice.iter().map(|line| trim_right(&line.text)).collect();

    let trailing_permission = extract_trailing_permission(kind, terminal_slice, &plain_slice);
    let trailing = trailing_permission.as_ref();
    let recognized_permission_start = trailing
        .filter(|(_, prompt)| prompt.kind != PermissionPromptKind::Unknown)
        .map(|(start_idx, _)| *start_idx);
    let (body_end, unproved_plain_tail_cut) = resolve_line_format_body_end(
        kind,
        terminal_slice,
        &plain_slice,
        recognized_permission_start,
        has_trailing_sentinel,
    );
    let body_end = unknown_prompt::body_end_above_question_form(&plain_slice, body_end, trailing);
    if body_end == 0 && trailing_permission.is_none() {
        let mut stability = ReaderStability::default();
        if let Some(idx) = unproved_plain_tail_cut {
            stability.clamp_stable_before(window_base.saturating_add(idx as u64));
        }
        return (RawDocument::no_conversation_form(), stability);
    }

    let codex_tail_busy = kind == AgentKind::Codex
        && trailing_permission.is_none()
        && has_codex_interrupt_footer(terminal_slice, &plain_slice, body_end);

    let agy_trailing_rail_start = if kind == AgentKind::Agy {
        strip_agy_dismiss_tips(&mut plain_slice, body_end)
    } else {
        None
    };
    let allow_col0_prose = kind != AgentKind::Codex;
    // Menu cleanup can erase the selected option from an open form.
    let opened = QuestionTail::opened(kind, terminal_slice, &plain_slice, body_end, trailing);

    let pre_wrap = compute_wrap_info_with_min_width(
        &plain_slice,
        terminal_slice,
        body_end,
        None,
        allow_col0_prose,
        min_window_width,
    );
    let pending_model_echo = hide_model_command_echoes(&mut plain_slice, body_end, &pre_wrap);
    if kind == AgentKind::Codex {
        codex_rows::clear_codex_startup_tips(&mut plain_slice, body_end, &pre_wrap);
    }
    let banner_open_fence = strip_embedded_banners(&mut plain_slice, body_end, &pre_wrap);
    let unstripped_menu_start = strip_embedded_prompt_menus_for_kind(kind, terminal_slice, &mut plain_slice, body_end);

    // As before, read waiting previews after menu cleanup and before
    // layout can mistake the indented queue rows for a code block.
    let queued = if kind == AgentKind::Codex && trailing_permission.is_none() {
        QuestionTail::waiting(terminal_slice, &plain_slice, body_end)
    } else {
        opened
    };
    let tail_margin = match kind {
        AgentKind::Codex => codex_queue::tail_margin(&plain_slice[..body_end]),
        _ => 26,
    };
    let (mut body_out, layout) = mark_layout(
        plain_slice,
        terminal_slice,
        body_end,
        window_base,
        allow_col0_prose,
        min_window_width,
        |lines, colors, on_answer| {
            let state = LineFormatState::new(kind, window_base, colors, on_answer);
            parse_line_format(terminal_slice, lines, body_end, window, state, queued.as_ref())
        },
    );
    let perm_start = apply_line_format_tail_state(&mut body_out, codex_tail_busy, trailing_permission);

    let stability = ReaderStability::for_line_format(
        window_base,
        body_end.saturating_sub(tail_margin),
        layout,
        body_out.has_early_option_lookback,
        banner_open_fence.is_some() || body_out.has_open_fence,
        &[
            agy_trailing_rail_start,
            pending_model_echo,
            banner_open_fence,
            unstripped_menu_start,
            perm_start,
            unproved_plain_tail_cut,
        ],
        body_out.last_active_start_line,
    );
    (body_out.doc, stability)
}

fn apply_line_format_tail_state(
    body_out: &mut LineFormatBodyOutput,
    codex_tail_busy: bool,
    trailing_permission: Option<(usize, PermissionPrompt)>,
) -> Option<usize> {
    if codex_tail_busy
        && !body_out.ended_with_completed_marker
        && !matches!(
            body_out.doc.blocks.last().map(|b| &b.content),
            Some(RawBlockContent::Question(_))
        )
        && body_out.doc.has_conversation_form
        && body_out.doc.status.is_none()
    {
        body_out.doc.status = Some(RawStatus {
            symbol: "•".to_owned(),
            text: "Working…".to_owned(),
        });
    }
    let perm_start = trailing_permission.as_ref().map(|(s, _)| *s);
    if let Some((_, mut prompt)) = trailing_permission {
        let recognized = prompt.kind != PermissionPromptKind::Unknown;
        if recognized || body_out.doc.has_conversation_form {
            if recognized {
                body_out.doc.has_conversation_form = true;
            } else {
                match body_out.prompt_effect {
                    PromptEffect::Keep => {}
                    PromptEffect::Title(title) => title.clone_into(&mut prompt.title),
                    // The question card owns the form and its choices.
                    PromptEffect::Replaced => return perm_start,
                }
            }
            body_out.doc.permission_prompt = Some(prompt);
        }
    }
    perm_start
}

fn resolve_line_format_body_end(
    kind: AgentKind,
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    recognized_permission_start: Option<usize>,
    has_trailing_sentinel: bool,
) -> (usize, Option<usize>) {
    if let Some(start_idx) = recognized_permission_start {
        let body_end = (0..start_idx)
            .rev()
            .find(|&i| !plain_slice[i].is_empty() && !is_border(&plain_slice[i]))
            .map_or(0, |i| i + 1);
        return (body_end, None);
    }
    if kind == AgentKind::Codex {
        let trim = drop_codex_tail_with_info(terminal_slice, plain_slice);
        if !trim.stripped_composer_or_footer && !has_trailing_sentinel {
            let pruned = strip_unproved_plain_codex_tail(terminal_slice, plain_slice, trim.body_end);
            let cut = (pruned < trim.body_end).then_some(pruned);
            return (pruned, cut);
        }
        return (trim.body_end, None);
    }
    (drop_agent_tail(terminal_slice, plain_slice, kind), None)
}

fn strip_agy_dismiss_tips(plain_slice: &mut [String], body_end: usize) -> Option<usize> {
    let mut trailing_rail_start = None;
    let mut row = 0;
    while row < body_end {
        let run = plain_slice[row..body_end]
            .iter()
            .take_while(|line| is_heavy_rail(line))
            .count();
        if run > 0 {
            if plain_slice[row..row + run]
                .iter()
                .any(|line| line.ends_with("esc to dismiss"))
            {
                for line in &mut plain_slice[row..row + run] {
                    line.clear();
                }
            } else if row + run >= body_end {
                trailing_rail_start = Some(row);
            }
        }
        row += run.max(1);
    }
    trailing_rail_start
}

struct LineFormatState<'a, 'b> {
    kind: AgentKind,
    window_base: u64,
    builder: TranscriptBuilder<'a, 'b>,
    person_band_bg: Option<TerminalColor>,
    person_is_bold: bool,
    person_ended_sentence: bool,
    tool_has_rail: bool,
    /// First row after the last Codex boundary, notice or question title.
    boundary_rows_end: usize,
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
            boundary_rows_end: 0,
        }
    }

    fn handle_blank_line(&mut self, terminal_line: &TerminalLine) {
        if self.kind == AgentKind::Codex && is_person_active(self.builder.active.as_ref()) {
            if let Some(bg) = self.person_band_bg {
                if row_belongs_to_band_bg(terminal_line, bg) {
                    if let Some(active) = self.builder.active.as_mut() {
                        active.append_blank();
                    }
                } else {
                    self.builder.flush();
                    self.person_band_bg = None;
                }
            } else if let Some(active) = self.builder.active.as_mut() {
                active.append_blank();
            }
            return;
        }
        if self.kind == AgentKind::Grok
            && is_person_active(self.builder.active.as_ref())
            && let Some(bg) = self.person_band_bg
            && full_row_band_bg(terminal_line) == Some(bg)
        {
            return;
        }
        if let Some(active) = self.builder.active.as_mut() {
            active.append_blank();
        }
    }

    fn process_line(&mut self, terminal_slice: &[TerminalLine], plain_slice: &[String], body_end: usize, idx: usize) {
        let line_no = self.window_base.saturating_add(idx as u64);
        let plain = &plain_slice[idx];
        let terminal_line = &terminal_slice[idx];
        let trimmed = trim_spaces(plain);

        if idx < self.boundary_rows_end {
            return;
        }
        if plain.is_empty() {
            self.handle_blank_line(terminal_line);
            return;
        }
        if !is_person_active(self.builder.active.as_ref())
            && self.builder.active.as_ref().is_some_and(ActiveBlock::is_in_fence)
        {
            self.builder.append_agent(plain, terminal_line, line_no, false, false);
            return;
        }
        let is_wrapped = self.builder.active_prose_can_wrap() && self.builder.wrap().is_wrapped(idx);
        if !is_wrapped
            && (self.take_activity(terminal_line, line_no)
                || self.take_hook_notice(&terminal_slice[..body_end], idx, line_no)
                || self.take_codex_boundary_row(plain_slice, terminal_line, idx, body_end, line_no))
        {
            return;
        }
        if is_wrapped {
            if is_person_active(self.builder.active.as_ref()) {
                if self.try_person_continuation(plain, terminal_line, trimmed, idx) {
                    return;
                }
            } else {
                self.builder
                    .append_agent(plain, terminal_line, line_no, true, self.kind == AgentKind::Grok);
                return;
            }
        }
        let in_codex_person_band = self.kind == AgentKind::Codex
            && is_person_active(self.builder.active.as_ref())
            && self
                .person_band_bg
                .is_some_and(|bg| row_belongs_to_band_bg(terminal_line, bg));
        if !in_codex_person_band
            && is_line_format_chrome(plain, trimmed, terminal_line, plain_slice, idx, body_end, self.kind)
        {
            if self.kind != AgentKind::Codex || is_person_active(self.builder.active.as_ref()) {
                self.builder.flush();
                self.person_band_bg = None;
                self.tool_has_rail = false;
            }
            return;
        }
        if self.kind == AgentKind::Codex
            && !in_codex_person_band
            && terminal_line.has_ansi()
            && is_codex_live_composer_prompt(plain, terminal_line)
        {
            self.builder.flush();
            self.person_band_bg = None;
            self.tool_has_rail = false;
            return;
        }
        if let Some(body) = parse_line_person(plain, terminal_line, plain_slice, idx, body_end, self.kind) {
            self.person_band_bg = if matches!(self.kind, AgentKind::Grok | AgentKind::Codex) {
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
            self.person_band_bg = None;
            self.tool_has_rail = bullet.has_rail;
            if let Some(name) = bullet.tool_name {
                self.builder.start_tool(name, bullet.text, bullet.closed, line_no);
            } else {
                self.builder
                    .start_prose(false, &bullet.text, terminal_line, false, line_no);
            }
            return;
        }
        if !in_codex_person_band
            && !self.builder.active.as_ref().is_some_and(ActiveBlock::is_result)
            && let Some((name, arg)) = collapsed_tool(plain)
        {
            self.person_band_bg = None;
            self.builder.start_tool(name, arg, true, line_no);
            return;
        }
        if self.try_tool_or_result_continuation(plain, terminal_line, line_no)
            || self.try_person_continuation(plain, terminal_line, trimmed, idx)
        {
            return;
        }
        if !self.take_question_title(terminal_slice, &plain_slice[..body_end], idx, line_no) {
            self.append_text_row(plain, terminal_line, line_no);
        }
    }

    fn append_text_row(&mut self, plain: &str, terminal_line: &TerminalLine, line_no: u64) {
        if self.builder.saw_marker {
            let allow_ascii = !is_person_active(self.builder.active.as_ref());
            let record = self.kind == AgentKind::Codex && !self.builder.is_dry_run();
            let before = if record {
                self.builder
                    .active
                    .as_mut()
                    .and_then(|active| active.prepare_list_row(plain))
            } else {
                None
            };
            self.builder
                .append_agent(plain, terminal_line, line_no, allow_ascii, self.kind == AgentKind::Grok);
            if record && let Some(active) = self.builder.active.as_mut() {
                active.record_list_indent(plain, before);
            }
        } else {
            self.builder.append_pre_marker(plain, terminal_line, line_no);
        }
    }

    fn try_tool_or_result_continuation(&mut self, plain: &str, terminal_line: &TerminalLine, line_no: u64) -> bool {
        if !self.builder.active.as_ref().is_some_and(ActiveBlock::is_tool_or_result) {
            return false;
        }
        if self.try_codex_tool_row(plain, terminal_line, line_no) {
            return true;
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
            self.append_result_row(&cut, plain, terminal_line, line_no);
            return true;
        }
        if self.kind == AgentKind::Grok
            && self.tool_has_rail
            && let Some(cut) = cut_line_prefix(plain, GROK_TOOL_RAIL_PREFIX)
        {
            self.append_result_row(&cut, plain, terminal_line, line_no);
            return true;
        }
        if self.builder.active.as_ref().is_some_and(ActiveBlock::is_result)
            && (self.kind == AgentKind::Codex || (self.kind == AgentKind::Grok && plain.starts_with("  ")))
            && let Some(cut) = cut_line_prefix(plain, LINE_RESULT_CONTINUATION_PREFIX)
        {
            self.append_result_row(&cut, plain, terminal_line, line_no);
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
            let continues = if let Some(bg) = self.person_band_bg {
                row_belongs_to_band_bg(terminal_line, bg)
            } else {
                plain.starts_with("  ")
            };
            if continues {
                self.builder.append_person_continuation(trimmed, terminal_line, idx);
                return true;
            }
            self.builder.flush();
            self.person_band_bg = None;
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

struct LineFormatBodyOutput {
    doc: RawDocument,
    last_active_start_line: Option<u64>,
    has_open_fence: bool,
    has_early_option_lookback: bool,
    ended_with_completed_marker: bool,
    prompt_effect: PromptEffect,
}

fn ends_with_line_format_completed_marker(
    kind: AgentKind,
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    body_end: usize,
) -> bool {
    let Some(last_idx) = (0..body_end).rev().find(|&i| !plain_slice[i].is_empty()) else {
        return false;
    };
    let plain = &plain_slice[last_idx];
    let trimmed = trim_spaces(plain);
    let indent = plain.bytes().take_while(|&b| b == b' ').count();
    if indent > MAX_RAIL_INDENT {
        return false;
    }
    if kind == AgentKind::Codex
        && is_codex_worked_timing_line(trimmed, &terminal_slice[last_idx], plain_slice, last_idx, body_end)
    {
        return true;
    }
    is_timed_progress_chrome(trimmed)
}

fn find_line_format_body_start(
    kind: AgentKind,
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    body_end: usize,
    tail_live_status: Option<usize>,
) -> usize {
    if kind == AgentKind::Codex {
        let first_marker = (0..body_end)
            .find(|&idx| {
                parse_line_person(
                    &plain_slice[idx],
                    &terminal_slice[idx],
                    plain_slice,
                    idx,
                    body_end,
                    AgentKind::Codex,
                )
                .is_some()
                    || parse_line_bullet(
                        &plain_slice[idx],
                        &terminal_slice[idx],
                        plain_slice,
                        idx,
                        body_end,
                        AgentKind::Codex,
                    )
                    .is_some_and(|_| !is_codex_model_change_notice(&plain_slice[idx]))
                    || tail_live_status == Some(idx)
            })
            .unwrap_or(body_end);
        let after_banner = skip_leading_banner(plain_slice, first_marker, |_| false);
        let after_welcome = skip_codex_welcome_commands(plain_slice, after_banner, first_marker);
        return skip_codex_model_change_notices(plain_slice, after_welcome, first_marker);
    }
    skip_leading_banner(plain_slice, body_end, |p| {
        if kind == AgentKind::Agy {
            is_agy_person_start(p)
                || parse_line_bullet(p, &TerminalLine::from_raw(""), &[], 0, 0, AgentKind::Agy).is_some()
        } else {
            let lead = strip_left(p, MAX_RAIL_INDENT);
            lead.starts_with("❯ ") || parse_grok_tool(p).is_some() || p.starts_with("> ")
        }
    })
}

fn parse_line_format(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    body_end: usize,
    window: ParseWindow,
    mut state: LineFormatState<'_, '_>,
    queued: Option<&QuestionTail>,
) -> LineFormatBodyOutput {
    let kind = state.kind;
    let mut widgets = codex_activity::LiveTail::read(kind, terminal_slice, plain_slice, body_end);
    let status_end = widgets.as_ref().map_or(body_end, |tail| tail.start);
    let ended_with_completed_marker =
        ends_with_line_format_completed_marker(kind, terminal_slice, plain_slice, body_end);
    let tail_live_status = line_format_live_status_index(kind, plain_slice, 0, status_end, ended_with_completed_marker);
    // The whole reader input counts: a long reply keeps its one marker far
    // above the tail (CONV-06).
    let has_marker = window.open_reply.is_some()
        || (0..body_end).any(|idx| {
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
                .is_some_and(|_| kind != AgentKind::Codex || !is_codex_model_change_notice(&plain_slice[idx]))
                || (kind == AgentKind::Codex && tail_live_status == Some(idx))
        });
    if !has_marker {
        return LineFormatBodyOutput {
            doc: RawDocument::no_conversation_form(),
            last_active_start_line: None,
            has_open_fence: false,
            has_early_option_lookback: false,
            ended_with_completed_marker,
            prompt_effect: PromptEffect::Keep,
        };
    }

    let cut_prompt = if kind == AgentKind::Codex && window.open_reply.is_none() {
        codex_cut_prompt::find_cut_prompt(terminal_slice, plain_slice, body_end, tail_live_status)
    } else {
        None
    };
    let body_start = if window.open_reply.is_some() || cut_prompt.is_some() {
        0
    } else {
        find_line_format_body_start(kind, terminal_slice, plain_slice, body_end, tail_live_status)
    };
    let live_status_idx =
        line_format_live_status_index(kind, plain_slice, body_start, status_end, ended_with_completed_marker);

    let has_early_option_lookback = (body_start..body_end.min(6)).any(|i| {
        plain_slice[i]
            .trim_start_matches(' ')
            .strip_prefix(['❯', '›', '>'])
            .is_some_and(|rest| {
                let after = trim_spaces(rest);
                after.starts_with(['▸', '▾']) || after.chars().next().is_some_and(|c| c.is_ascii_digit() && c != '1')
            })
    });

    if let Some(open) = window.open_reply {
        state.builder.continue_open_reply(open);
    }
    let first_row = cut_prompt.map_or(body_start, |cut| {
        state.start_cut_prompt(cut, terminal_slice, plain_slice)
    });
    let mut prompt_effect = PromptEffect::Keep;
    for idx in first_row..body_end {
        if widgets.as_mut().is_some_and(|tail| tail.finish_at(idx, &mut state)) {
            break;
        }
        if let Some(group) = queued.filter(|group| group.matches(idx, &state.builder, window.base)) {
            prompt_effect = group.append(&mut state.builder, window.base);
            break;
        }
        if live_status_idx == Some(idx)
            && !state.builder.active.as_ref().is_some_and(ActiveBlock::is_in_fence)
            && let Some(status) = parse_line_format_live_status(kind, &plain_slice[idx])
        {
            state.builder.flush();
            state.person_band_bg = None;
            state.builder.latest_status = Some(status);
            codex_activity::read_edit_queue(&mut state, terminal_slice, plain_slice, idx, body_end);
            state.tool_has_rail = false;
            continue;
        }
        state.process_line(terminal_slice, plain_slice, body_end, idx);
    }
    let has_open_fence = state.builder.active.as_ref().is_some_and(ActiveBlock::is_in_fence);
    let last_active_start_line = state.builder.active_start_line();
    LineFormatBodyOutput {
        doc: state.builder.finish(),
        last_active_start_line,
        has_open_fence,
        has_early_option_lookback,
        ended_with_completed_marker,
        prompt_effect,
    }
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
    if is_timed_progress_chrome(trimmed) {
        return true;
    }
    if kind == AgentKind::Codex && is_codex_worked_timing_line(trimmed, terminal_line, plain_slice, idx, body_end) {
        return true;
    }
    kind == AgentKind::Grok && (trimmed.starts_with("╶╶ ") || trimmed.starts_with("▾ "))
}

fn is_timed_progress_chrome(trimmed: &str) -> bool {
    let Some(rest) = ["▸ ", "▾ ", "○ ", "● "]
        .iter()
        .find_map(|prefix| trimmed.strip_prefix(prefix))
    else {
        return false;
    };
    ["thought for ", "worked for "]
        .iter()
        .find_map(|prefix| {
            rest.get(..prefix.len())
                .filter(|p| p.eq_ignore_ascii_case(prefix))
                .map(|_| &rest[prefix.len()..])
        })
        .is_some_and(|tail| {
            let duration = tail.split(['•', '·', ',', '(']).next().map_or("", trim_spaces);
            is_duration_token(duration)
        })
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
        return codex_rows::is_restored_clock_row(&plain_slice[idx]);
    };
    if let Some((duration, time_part)) = rest.split_once(" • ").or_else(|| rest.split_once(" · ")) {
        is_duration_token(trim_spaces(duration)) && is_codex_timestamp_token(trim_spaces(time_part))
    } else {
        is_duration_token(trim_spaces(rest))
    }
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
        if body.is_empty() || !is_proved_codex_person_line(plain, terminal_line) {
            return None;
        }
        if !terminal_line.has_ansi() && is_prompt_option_line_in_list(plain_slice, idx, body_end, &['›', '❯']) {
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
        AgentKind::Codex => lead
            .strip_prefix("• ")
            .or_else(|| lead.strip_prefix("● "))
            .or_else(|| {
                full_row_band_bg(terminal_line)
                    .is_none()
                    .then(|| lead.strip_prefix("■ "))
                    .flatten()
            })?,
        AgentKind::Agy => strip_agy_dot(lead)?,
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
        if let Some((name, arg)) = codex_tool_header(rest, terminal_line, plain_slice, idx, body_end) {
            return Some(LineBullet {
                tool_name: Some(name),
                text: arg,
                closed: true,
                has_rail: false,
            });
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
        (!is_agy_blink_frame(kind, lead)).then(|| LineBullet {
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

const fn is_person_active(active: Option<&ActiveBlock>) -> bool {
    matches!(active, Some(ActiveBlock::Prose { is_person: true, .. }))
}

#[cfg(test)]
mod tests;
