//! Claude Code terminal conversation reader.

mod blank_marker;
pub(crate) mod history;
mod input_box;
mod question;

use std::ops::Range;

use crate::model::{AgentKind, PermissionPrompt, PermissionPromptKind};
use crate::reader::common::{
    ActiveBlock, PrefixCut, PrefixKind, STATUS_GLYPHS, cut_line_prefix, is_border, is_empty_prompt_line, is_hint_line,
    parse_tool_call, skip_leading_banner, trim_right, trim_spaces, update_fence,
};
use crate::reader::input::{ReaderLimits, TerminalLine, TerminalLines, clamp_utf8};
use crate::reader::layout::tables::clamp_pipe_table_columns;
use crate::reader::layout::{AnswerLine, LayoutColors, TABLE_RULE, collapsed_tool, mark_layout};
use crate::reader::live_status::{
    claude_live_status_span, has_claude_interrupt_footer, parse_claude_completed_status, parse_claude_live_status,
};
use crate::reader::permission::{
    extract_trailing_permission_with_claude_positions, is_prompt_option_line_in_list, permission_tail_lookback_start,
    strip_embedded_prompt_menus,
};
use crate::reader::program_notices::{
    background_notice_tool_name, is_claude_background_notice_pending_at_tail, is_claude_collapsed_thinking_line,
    is_claude_muted_agent_message_notice, parse_claude_background_notice, strip_program_key_hint_plain_and_raw,
};
use crate::reader::raw::{RawBlock, RawBlockContent, RawDocument, RawParagraph, RawQuestionState, RawStatus};
use crate::reader::stability::{ReaderStability, TurnDedupKey};
use crate::reader::wrap::is_pipe_table_row;

pub(crate) use blank_marker::is_known_tool_name;
use blank_marker::{detect_blank_marker, find_blank_marker_index};
use history::{
    CONVERSATION_CLEARED_LABEL, CONVERSATION_COMPACTED_LABEL, ClaudeHistoryPrepass, ClaudeLinePositions, ClaudeTurn,
    dedup_claude_redraw_turns, is_proved_compacted_saved_path_line, preprocess_claude_history,
};
use input_box::{MAX_INPUT_BOX_SCAN_LINES, is_input_box_line, is_styled_unshaded_claude_live_draft};
pub(crate) use input_box::{drop_input_box_end, input_box_span};
use question::extract_trailing_question;

const MARKER_SEARCH_WINDOW: usize = 200;
const MAX_RESULT_HOOK_INDENT: usize = 2;

pub(crate) enum ClaudeMarker {
    Person(String),
    Agent(String),
    Tool { name: String, arg: String, closed: bool },
    Result { plain: String, prefix_len: usize },
    Status { symbol: String, text: String },
}

const CLAUDE_RESULT_HOOK_PREFIX: PrefixKind<'static> = PrefixKind::Marker {
    max_indent: MAX_RESULT_HOOK_INDENT,
    glyphs: &['⎿'],
    require_space_after_glyph: true,
    max_padding: 2,
};

/// Match a Claude Code `⎿` result hook at the start of `plain` (at most
/// [`MAX_RESULT_HOOK_INDENT`] leading ASCII spaces, followed by a space or EOL),
/// returning the single [`PrefixCut`] used for both plain and raw forms.
#[must_use]
pub(crate) fn parse_result_hook(plain: &str) -> Option<PrefixCut<'_>> {
    cut_line_prefix(plain, CLAUDE_RESULT_HOOK_PREFIX)
}

#[must_use]
pub(crate) fn is_result_hook(plain: &str) -> bool {
    parse_result_hook(plain).is_some()
}

/// Parse a Claude Code terminal snapshot into a [`RawDocument`] together with
/// its [`ReaderStability`] metadata.
#[cfg(test)]
#[must_use]
pub(crate) fn read_with_stability(input: &TerminalLines) -> (RawDocument, ReaderStability) {
    read_with_stability_with_min_width(input, 0)
}

#[must_use]
pub(crate) fn read_with_stability_with_min_width(
    input: &TerminalLines,
    min_window_width: usize,
) -> (RawDocument, ReaderStability) {
    if input.lines.is_empty() {
        return (RawDocument::no_conversation_form(), ReaderStability::default());
    }
    let slice_start = input.lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
    let window_base = input.base_line.saturating_add(slice_start as u64);
    let terminal_slice: &[TerminalLine] = &input.lines[slice_start..];
    let mut plain_slice: Vec<String> = terminal_slice.iter().map(|line| trim_right(&line.text)).collect();
    let positions = ClaudeLinePositions::classify(&plain_slice, terminal_slice, plain_slice.len());

    let ClaudeTrailingCard {
        question: trailing_question,
        permission: trailing_permission,
    } = detect_claude_trailing_card(terminal_slice, &plain_slice, &positions);

    let body_end = if let Some((start_idx, _)) = &trailing_question {
        (0..*start_idx)
            .rev()
            .find(|&i| !plain_slice[i].is_empty() && !is_border(&plain_slice[i]))
            .map_or(0, |i| i + 1)
    } else if let Some((start_idx, prompt)) = &trailing_permission
        && prompt.kind != PermissionPromptKind::Unknown
    {
        (0..*start_idx)
            .rev()
            .find(|&i| !plain_slice[i].is_empty() && !is_border(&plain_slice[i]))
            .map_or(0, |i| i + 1)
    } else {
        drop_input_box_end(&plain_slice, terminal_slice)
    };

    if body_end == 0 && trailing_question.is_none() && trailing_permission.is_none() {
        return (RawDocument::no_conversation_form(), ReaderStability::default());
    }
    let claude_tail_busy = trailing_question.is_none()
        && trailing_permission.is_none()
        && has_claude_interrupt_footer(&plain_slice, terminal_slice, body_end);
    let prepass = preprocess_claude_history(&mut plain_slice, terminal_slice, &positions, body_end);
    let unstripped_menu_start = strip_embedded_prompt_menus(&mut plain_slice, body_end);
    promote_indented_tool_calls(&mut plain_slice, body_end);
    let permission_lookback_start = permission_tail_lookback_start(AgentKind::Claude, &plain_slice, body_end);

    let (mut body_out, layout) = mark_layout(
        plain_slice,
        terminal_slice,
        body_end,
        window_base,
        false,
        min_window_width,
        |lines, colors, on_answer| {
            parse_claude_body(
                terminal_slice,
                lines,
                body_end,
                window_base,
                &prepass,
                trailing_question.as_ref(),
                colors,
                on_answer,
            )
        },
    );
    apply_claude_tail_busy(&mut body_out.doc, claude_tail_busy);
    let perm_start = trailing_permission.as_ref().map(|(start, _)| *start);
    if let Some((_, prompt)) = trailing_permission {
        let recognized = prompt.kind != PermissionPromptKind::Unknown;
        if recognized || body_out.doc.has_conversation_form {
            if recognized {
                body_out.doc.has_conversation_form = true;
            }
            body_out.doc.permission_prompt = Some(prompt);
        }
    }

    let stability = build_claude_stability(
        window_base,
        body_end,
        &prepass,
        unstripped_menu_start,
        permission_lookback_start,
        trailing_question.as_ref().map(|(s, _)| *s),
        perm_start,
        &mut body_out,
        layout,
    );
    (body_out.doc, stability)
}

struct ClaudeTrailingCard {
    question: Option<(usize, RawQuestionState)>,
    permission: Option<(usize, PermissionPrompt)>,
}

fn detect_claude_trailing_card(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    positions: &ClaudeLinePositions,
) -> ClaudeTrailingCard {
    if input_box_span(plain_slice, terminal_slice).is_some() {
        return ClaudeTrailingCard {
            question: None,
            permission: None,
        };
    }
    let raw_question = extract_trailing_question(terminal_slice, plain_slice);
    match raw_question {
        Some((start, RawQuestionState::Parsed(form))) => ClaudeTrailingCard {
            question: Some((start, RawQuestionState::Parsed(form))),
            permission: None,
        },
        other_question => match extract_trailing_permission_with_claude_positions(
            AgentKind::Claude,
            terminal_slice,
            plain_slice,
            Some(positions),
        ) {
            Some((start, prompt)) if prompt.kind != PermissionPromptKind::Unknown => ClaudeTrailingCard {
                question: None,
                permission: Some((start, prompt)),
            },
            unknown_perm => {
                if other_question.is_some() {
                    ClaudeTrailingCard {
                        question: other_question,
                        permission: None,
                    }
                } else {
                    ClaudeTrailingCard {
                        question: None,
                        permission: unknown_perm,
                    }
                }
            }
        },
    }
}

fn promote_indented_tool_calls(plain_slice: &mut [String], body_end: usize) {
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

#[allow(clippy::too_many_arguments)]
fn build_claude_stability(
    window_base: u64,
    body_end: usize,
    prepass: &ClaudeHistoryPrepass,
    unstripped_menu_start: Option<usize>,
    permission_lookback_start: usize,
    question_start: Option<usize>,
    perm_start: Option<usize>,
    body_out: &mut ClaudeBodyOutput,
    layout: crate::reader::stability::LayoutStability,
) -> ReaderStability {
    let mut stability = ReaderStability {
        stable_before_line: Some(
            window_base.saturating_add(body_end.saturating_sub(MAX_INPUT_BOX_SCAN_LINES + 4) as u64),
        ),
        layout,
        invalidates_prefix: prepass.clear_divider_idx.is_some()
            || !prepass.compacted_divider_indices.is_empty()
            || prepass.fallback_compact_divider_idx.is_some()
            || !prepass.redrawn_banner_starts.is_empty()
            || !prepass.orphaned_local_command_results.is_empty()
            || prepass.starts_with_local_command_echo
            || body_out.has_early_option_lookback,
        has_open_fence: prepass.open_fence_start.is_some() || body_out.has_open_fence,
        sidebar_col: None,
        pi_user_band_bg: None,
        turn_keys: std::mem::take(&mut body_out.post_dedup_turn_keys),
        pre_dedup_turn_keys: std::mem::take(&mut body_out.pre_dedup_turn_keys),
    };
    for idx in [
        prepass.open_fence_start,
        prepass.overridden_fence_start,
        prepass.trailing_banner_start,
        prepass.fallback_compact_divider_idx,
        prepass.pending_compact_echo_start,
        prepass.pending_local_command_start,
        prepass.pending_orphan_result_start,
        prepass.pending_start_notice_start,
        unstripped_menu_start,
        Some(permission_lookback_start),
        body_out.blank_marker_idx,
        body_out.pending_background_notice_idx,
        question_start,
        perm_start,
    ]
    .into_iter()
    .flatten()
    {
        stability.clamp_stable_before(window_base.saturating_add(idx as u64));
    }
    if let Some(line) = body_out.last_active_start_line {
        stability.clamp_stable_before(line);
    }
    if let Some(line) = stability.layout.unstable_from_line {
        stability.clamp_stable_before(line);
    }
    stability
}

struct ClaudeParserState {
    turns: Vec<ClaudeTurn>,
    block_count: usize,
    active: Option<ActiveBlock>,
    active_start_line: u64,
    latest_status: Option<RawStatus>,
    latest_status_idx: Option<usize>,
    saw_marker: bool,
    skip_compacted_saved_path: bool,
    pending_redraw_seam: bool,
    active_is_bare_local_echo: bool,
}

struct ClaudeBodyCtx<'a> {
    plain_slice: &'a [String],
    body_end: usize,
    live_status_span: Option<Range<usize>>,
    prepass: &'a ClaudeHistoryPrepass,
    colors: &'a LayoutColors,
}

impl ClaudeParserState {
    fn new(window_base: u64) -> Self {
        Self {
            turns: Vec::new(),
            block_count: 0,
            active: None,
            active_start_line: window_base,
            latest_status: None,
            latest_status_idx: None,
            saw_marker: false,
            skip_compacted_saved_path: false,
            pending_redraw_seam: false,
            active_is_bare_local_echo: false,
        }
    }

    fn push_block(&mut self, block: RawBlock) {
        if self.block_count >= ReaderLimits::MAX_BLOCKS {
            return;
        }
        self.block_count += 1;
        let is_person = matches!(block.content, RawBlockContent::Person { .. });
        let is_boundary = matches!(
            block.content,
            RawBlockContent::Divider(_) | RawBlockContent::Question(_)
        );
        let starts_new_turn = is_person
            || is_boundary
            || self.turns.last().is_none_or(|last| {
                last.is_boundary
                    || (last.status.is_some() && matches!(block.content, RawBlockContent::Agent { .. }))
                    || (last.status.as_deref().is_some_and(history::dedup::is_completion_status)
                        && matches!(block.content, RawBlockContent::Tool { .. }))
            });
        if starts_new_turn {
            let had_redraw_seam_before = std::mem::take(&mut self.pending_redraw_seam);
            let is_proved_bare_local_command_echo = is_person && std::mem::take(&mut self.active_is_bare_local_echo);
            self.turns.push(ClaudeTurn {
                blocks: vec![block],
                status: None,
                starts_with_person: is_person,
                is_boundary,
                had_redraw_seam_before,
                had_orphan_suffix_stripped: false,
                is_proved_bare_local_command_echo,
            });
        } else if let Some(last) = self.turns.last_mut() {
            self.active_is_bare_local_echo = false;
            last.blocks.push(block);
        }
    }

    fn push_divider(&mut self, line_no: u64, label: &str) {
        self.flush();
        self.latest_status = None;
        self.saw_marker = true;
        self.push_block(RawBlock {
            id: line_no,
            content: RawBlockContent::Divider(label.to_owned()),
        });
    }

    fn push_background_notice(&mut self, line_no: u64, label: String, result: &str) {
        self.flush();
        self.latest_status = None;
        self.latest_status_idx = None;
        self.saw_marker = true;
        self.active_start_line = line_no;
        self.active = Some(ActiveBlock::Tool {
            name: background_notice_tool_name().to_owned(),
            arg: label,
            closed: true,
        });
        self.flush();
        if !result.is_empty() {
            self.active_start_line = line_no;
            self.active = Some(ActiveBlock::Result {
                plain: vec![clamp_utf8(result, ReaderLimits::MAX_TEXT_BYTES).to_owned()],
                raw: vec![clamp_utf8(result, ReaderLimits::MAX_TEXT_BYTES).to_owned()],
            });
            self.flush();
        }
    }

    fn flush(&mut self) {
        if let Some(block) = self.active.take()
            && let Some(content) = block.finish()
        {
            self.push_block(RawBlock {
                id: self.active_start_line,
                content,
            });
        }
    }

    fn finish_blocks_and_keys(self, dedup: bool) -> (Vec<RawBlock>, Vec<TurnDedupKey>, Vec<TurnDedupKey>) {
        let pre_keys: Vec<TurnDedupKey> = if dedup {
            self.turns.iter().filter_map(ClaudeTurn::dedup_key).collect()
        } else {
            Vec::new()
        };
        let turns = if dedup {
            dedup_claude_redraw_turns(self.turns)
        } else {
            self.turns
        };
        let post_keys: Vec<TurnDedupKey> = if dedup {
            turns.iter().filter_map(ClaudeTurn::dedup_key).collect()
        } else {
            Vec::new()
        };
        let mut blocks = Vec::with_capacity(self.block_count);
        for turn in turns {
            for block in turn.blocks {
                if blocks.len() >= ReaderLimits::MAX_BLOCKS {
                    return (blocks, pre_keys, post_keys);
                }
                blocks.push(block);
            }
        }
        (blocks, pre_keys, post_keys)
    }

    #[cfg(test)]
    fn finish_blocks(self, dedup: bool) -> Vec<RawBlock> {
        self.finish_blocks_and_keys(dedup).0
    }

    fn apply_marker(
        &mut self,
        marker: ClaudeMarker,
        idx: usize,
        line_no: u64,
        terminal_line: &TerminalLine,
        ctx: &ClaudeBodyCtx<'_>,
        on_answer: &mut Option<&mut dyn FnMut(AnswerLine)>,
    ) {
        self.saw_marker = true;
        if let ClaudeMarker::Result {
            plain: first_plain,
            prefix_len,
        } = &marker
            && self.active.as_ref().is_some_and(ActiveBlock::is_result)
        {
            if let Some(block) = self.active.as_mut() {
                let cut = PrefixCut {
                    cut: *prefix_len,
                    body: first_plain,
                };
                let (plain_part, raw_line) =
                    cut.split_plain_and_raw(&ctx.plain_slice[idx], terminal_line, on_answer.is_some());
                let (clean_plain, clean_raw) =
                    strip_program_key_hint_plain_and_raw(plain_part, &raw_line, Some(terminal_line));
                block.append_result(clean_plain, &clean_raw);
            }
            return;
        }
        if let ClaudeMarker::Status { symbol, text } = marker {
            self.flush();
            let bounded_text = clamp_utf8(&text, ReaderLimits::MAX_STATUS_BYTES).to_owned();
            if let Some(last) = self.turns.last_mut()
                && !last.is_boundary
            {
                last.status = Some(bounded_text.clone());
            }
            self.latest_status = Some(RawStatus {
                symbol,
                text: bounded_text,
            });
            self.latest_status_idx = Some(idx);
            return;
        }
        self.flush();
        self.latest_status = None;
        self.latest_status_idx = None;
        self.active_start_line = line_no;
        let line_for_para = if on_answer.is_none() { Some(terminal_line) } else { None };
        match marker {
            ClaudeMarker::Person(text) => {
                self.active_is_bare_local_echo = ctx.prepass.is_orphan_bare_local_command_echo(idx);
                self.start_prose(true, &text, idx, line_for_para, ctx);
            }
            ClaudeMarker::Agent(text)
                if text.chars().count() <= 40
                    && idx + 1 < ctx.body_end
                    && is_result_hook(&ctx.plain_slice[idx + 1]) =>
            {
                self.active = Some(ActiveBlock::Tool {
                    name: text,
                    arg: String::new(),
                    closed: true,
                });
            }
            ClaudeMarker::Agent(text) => {
                let is_table = is_pipe_table_row(&text);
                let bounded_text = if is_table {
                    clamp_pipe_table_columns(&text)
                } else {
                    std::borrow::Cow::Borrowed(text.as_str())
                };
                if let Some(sink) = on_answer.as_deref_mut()
                    && !bounded_text.is_empty()
                    && !is_table
                {
                    sink(AnswerLine {
                        index: idx,
                        text: bounded_text.clone().into_owned(),
                        quoted: false,
                    });
                }
                self.start_prose(false, &bounded_text, idx, line_for_para, ctx);
            }
            ClaudeMarker::Tool { name, arg, closed } => {
                self.active = Some(ActiveBlock::Tool { name, arg, closed });
            }
            ClaudeMarker::Result {
                plain: first_plain,
                prefix_len,
            } => {
                let cut = PrefixCut {
                    cut: prefix_len,
                    body: &first_plain,
                };
                let (_, raw_line) = cut.split_plain_and_raw(&ctx.plain_slice[idx], terminal_line, on_answer.is_some());
                let (clean_plain, clean_raw) =
                    strip_program_key_hint_plain_and_raw(&first_plain, &raw_line, Some(terminal_line));
                self.active = Some(ActiveBlock::Result {
                    plain: vec![clean_plain.to_owned()],
                    raw: vec![clean_raw],
                });
            }
            ClaudeMarker::Status { .. } => {}
        }
    }

    fn start_prose(
        &mut self,
        is_person: bool,
        text: &str,
        idx: usize,
        terminal_line: Option<&TerminalLine>,
        ctx: &ClaudeBodyCtx<'_>,
    ) {
        let is_table = !is_person && is_pipe_table_row(text);
        let bounded = if is_table {
            clamp_pipe_table_columns(text)
        } else {
            std::borrow::Cow::Borrowed(text)
        };
        let reference = if is_person { None } else { ctx.colors.prose };
        let paragraph = ctx
            .colors
            .linked_tables
            .get(&idx)
            .cloned()
            .unwrap_or_else(|| RawParagraph::new_with_kind(&bounded, terminal_line, false, is_table, reference));
        let last_table = is_table;
        let table_rows = usize::from(last_table && bounded.as_ref() != TABLE_RULE);
        let last_len = bounded.chars().count();
        let mut in_fence = None;
        update_fence(&mut in_fence, bounded.as_ref());
        self.active = Some(ActiveBlock::Prose {
            is_person,
            paragraphs: vec![paragraph],
            new_para: false,
            last_table,
            table_rows,
            last_len,
            in_fence,
        });
    }

    fn apply_non_marker(
        &mut self,
        idx: usize,
        line_no: u64,
        terminal_line: &TerminalLine,
        ctx: &ClaudeBodyCtx<'_>,
        is_wrapped: bool,
        on_answer: &mut Option<&mut dyn FnMut(AnswerLine)>,
    ) {
        let plain = &ctx.plain_slice[idx];
        let colors = ctx.colors;
        if !is_wrapped
            && !self.active.as_ref().is_some_and(ActiveBlock::is_result)
            && let Some((name, arg)) = collapsed_tool(plain)
        {
            self.flush();
            self.saw_marker = true;
            self.active_start_line = line_no;
            self.active = Some(ActiveBlock::Tool {
                name,
                arg,
                closed: true,
            });
            return;
        }

        if !is_wrapped
            && self.saw_marker
            && let Some(glyph) = STATUS_GLYPHS
                .iter()
                .copied()
                .find(|g| plain.starts_with(g) && plain[g.len()..].starts_with(' '))
        {
            let notice = trim_spaces(&plain[glyph.len() + 1..]);
            self.flush();
            self.latest_status = None;
            self.active_start_line = line_no;
            let line_for_para = if on_answer.is_none() { Some(terminal_line) } else { None };
            let last_len = notice.chars().count();
            self.active = Some(ActiveBlock::Prose {
                is_person: false,
                paragraphs: vec![RawParagraph::new(notice, line_for_para, false, None)],
                new_para: false,
                last_table: false,
                table_rows: 0,
                last_len,
                in_fence: None,
            });
            return;
        }

        if let Some(block) = self.active.as_mut() {
            if let Some(sink) = on_answer.as_deref_mut() {
                let mut forward = |text: &str, quoted: bool| {
                    sink(AnswerLine {
                        index: idx,
                        text: text.to_owned(),
                        quoted,
                    });
                };
                block.append_continuation(plain, terminal_line, colors, idx, Some(&mut forward));
            } else {
                block.append_continuation(plain, terminal_line, colors, idx, None);
            }
        } else {
            self.latest_status = None;
            self.active_start_line = line_no;
            let line_for_para = if on_answer.is_none() { Some(terminal_line) } else { None };
            self.active = Some(ActiveBlock::PreMarker(vec![RawParagraph::new(
                plain,
                line_for_para,
                false,
                None,
            )]));
        }
    }
    fn process_body_line(
        &mut self,
        idx: usize,
        line_no: u64,
        terminal_line: &TerminalLine,
        blank_marker_idx: Option<usize>,
        ctx: &ClaudeBodyCtx<'_>,
        on_answer: &mut Option<&mut dyn FnMut(AnswerLine)>,
    ) {
        let plain = &ctx.plain_slice[idx];
        if self.skip_compacted_saved_path {
            self.skip_compacted_saved_path = false;
            if is_proved_compacted_saved_path_line(plain, terminal_line) {
                return;
            }
        }
        if plain.is_empty() {
            if let Some(block) = self.active.as_mut() {
                block.append_blank();
            }
            return;
        }
        if self.active.as_ref().is_some_and(ActiveBlock::can_wrap_prose) && ctx.colors.wrap.is_wrapped(idx) {
            self.apply_non_marker(idx, line_no, terminal_line, ctx, true, on_answer);
            return;
        }
        if is_border(plain) || is_empty_prompt_line(plain) {
            return;
        }
        let in_prose = matches!(self.active, Some(ActiveBlock::Prose { .. }));
        let in_fence = self.active.as_ref().is_some_and(ActiveBlock::is_in_fence);
        let allow_bare_thought_for = !matches!(
            self.active,
            Some(ActiveBlock::Prose {
                is_person: false,
                new_para: false,
                ..
            })
        );
        if is_claude_collapsed_thinking_line(plain, terminal_line, in_fence, allow_bare_thought_for)
            || is_claude_muted_agent_message_notice(plain, terminal_line, in_fence)
        {
            return;
        }
        if !in_prose && !in_fence && ctx.prepass.is_compacted_divider(idx) {
            self.push_divider(line_no, CONVERSATION_COMPACTED_LABEL);
            self.skip_compacted_saved_path = true;
            return;
        }
        let allow_completed_status = !in_fence;
        let is_live_status_row = ctx.live_status_span.as_ref().is_some_and(|span| span.start == idx);
        let allow_live_status = !in_fence
            && (is_live_status_row || !matches!(self.active, Some(ActiveBlock::Prose { is_person: false, .. })));
        let detected = detect_marker_at(plain, !in_fence, allow_completed_status, allow_live_status).filter(|marker| {
            !matches!(marker, ClaudeMarker::Person(_))
                || (!is_styled_unshaded_claude_live_draft(plain, terminal_line)
                    && !is_prompt_option_line_in_list(ctx.plain_slice, idx, ctx.body_end, &['❯']))
        });
        if self.active.is_none() && is_hint_line(plain, detected.is_some()) {
            return;
        }
        let in_live_status_sublines = ctx
            .live_status_span
            .as_ref()
            .is_some_and(|span| self.latest_status_idx == Some(span.start) && idx > span.start && idx < span.end);
        let in_completed_status_sublines = self.latest_status_idx.is_some_and(|s_idx| idx <= s_idx + 2);
        if self.latest_status.is_some()
            && plain.starts_with(' ')
            && (in_live_status_sublines || in_completed_status_sublines)
        {
            return;
        }
        let marker = detected.or_else(|| {
            if Some(idx) == blank_marker_idx {
                detect_blank_marker(plain, self.active.as_ref())
            } else {
                None
            }
        });
        if let Some(marker) = marker {
            self.apply_marker(marker, idx, line_no, terminal_line, ctx, on_answer);
        } else {
            self.apply_non_marker(idx, line_no, terminal_line, ctx, false, on_answer);
        }
    }
}

struct ClaudeBodyOutput {
    doc: RawDocument,
    pre_dedup_turn_keys: Vec<TurnDedupKey>,
    post_dedup_turn_keys: Vec<TurnDedupKey>,
    blank_marker_idx: Option<usize>,
    pending_background_notice_idx: Option<usize>,
    last_active_start_line: Option<u64>,
    has_open_fence: bool,
    has_early_option_lookback: bool,
}

#[allow(clippy::too_many_arguments)]
fn parse_claude_body(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    body_end: usize,
    window_base: u64,
    prepass: &ClaudeHistoryPrepass,
    trailing_question: Option<&(usize, RawQuestionState)>,
    colors: &LayoutColors,
    mut on_answer: Option<&mut dyn FnMut(AnswerLine)>,
) -> ClaudeBodyOutput {
    let search_start = body_end.saturating_sub(MARKER_SEARCH_WINDOW);
    let found_marker = prepass.clear_divider_idx.is_some()
        || !prepass.compacted_divider_indices.is_empty()
        || prepass.fallback_compact_divider_idx.is_some()
        || trailing_question.is_some()
        || (search_start..body_end).any(|i| {
            let line = &plain_slice[i];
            !line.is_empty()
                && !is_input_box_line(line)
                && !is_styled_unshaded_claude_live_draft(line, &terminal_slice[i])
                && detect_marker(line, true).is_some()
        });
    if !found_marker {
        return ClaudeBodyOutput {
            doc: RawDocument::no_conversation_form(),
            pre_dedup_turn_keys: Vec::new(),
            post_dedup_turn_keys: Vec::new(),
            blank_marker_idx: None,
            pending_background_notice_idx: None,
            last_active_start_line: None,
            has_open_fence: false,
            has_early_option_lookback: false,
        };
    }

    let body_start = if let Some(clear_idx) = prepass.clear_divider_idx {
        (clear_idx + 1).min(body_end)
    } else {
        let first_compacted = prepass.compacted_divider_indices.first().copied();
        let leading = skip_leading_banner(plain_slice, body_end, |line| detect_marker(line, false).is_some());
        first_compacted.map_or(leading, |idx| leading.min(idx))
    };
    let blank_marker_idx = find_blank_marker_index(plain_slice, body_start, body_end);
    let has_early_option_lookback = detect_early_option_lookback(plain_slice, body_start, body_end);
    let live_status_span = claude_live_status_span(plain_slice, body_start, body_end);
    let live_status_idx = live_status_span.as_ref().map(|span| span.start);
    let ctx = ClaudeBodyCtx {
        plain_slice,
        body_end,
        live_status_span,
        prepass,
        colors,
    };
    let mut state = ClaudeParserState::new(window_base);
    if let Some(clear_idx) = prepass.clear_divider_idx {
        state.push_divider(window_base.saturating_add(clear_idx as u64), CONVERSATION_CLEARED_LABEL);
    }

    let pending_background_notice_idx = scan_claude_body_lines(
        &mut state,
        terminal_slice,
        body_start,
        window_base,
        blank_marker_idx,
        &ctx,
        &mut on_answer,
    );

    let has_open_fence = state.active.as_ref().is_some_and(ActiveBlock::is_in_fence);
    let last_active_start_line = state.active.as_ref().map(|_| state.active_start_line);
    state.flush();
    if on_answer.is_none()
        && let Some((start_idx, q_state)) = trailing_question
    {
        state.latest_status = None;
        state.push_block(RawBlock {
            id: window_base.saturating_add(*start_idx as u64),
            content: RawBlockContent::Question(q_state.clone()),
        });
    }

    let latest_status = state.latest_status.clone().filter(|status| {
        crate::reader::live_status::is_completed_summary_text(&status.text)
            || state.latest_status_idx == live_status_idx
    });
    let (blocks, pre_dedup_turn_keys, post_dedup_turn_keys) = state.finish_blocks_and_keys(on_answer.is_none());
    let doc = if blocks.is_empty() && latest_status.is_none() {
        RawDocument::no_conversation_form()
    } else {
        RawDocument {
            has_conversation_form: true,
            blocks,
            status: latest_status,
            permission_prompt: None,
        }
    };
    ClaudeBodyOutput {
        doc,
        pre_dedup_turn_keys,
        post_dedup_turn_keys,
        blank_marker_idx,
        pending_background_notice_idx,
        last_active_start_line,
        has_open_fence,
        has_early_option_lookback,
    }
}

fn scan_claude_body_lines(
    state: &mut ClaudeParserState,
    terminal_slice: &[TerminalLine],
    body_start: usize,
    window_base: u64,
    blank_marker_idx: Option<usize>,
    ctx: &ClaudeBodyCtx<'_>,
    on_answer: &mut Option<&mut dyn FnMut(AnswerLine)>,
) -> Option<usize> {
    let mut pending_background_notice_idx: Option<usize> = None;
    let mut idx = body_start;
    while idx < ctx.body_end {
        let terminal_line = &terminal_slice[idx];
        let line_no = window_base.saturating_add(idx as u64);
        if ctx.prepass.is_orphaned_local_command_result(idx) {
            state.pending_redraw_seam = true;
        }
        if ctx.prepass.is_redrawn_banner_start(idx) {
            state.flush();
            state.latest_status = None;
            state.pending_redraw_seam = true;
        }
        if ctx.prepass.fallback_compact_divider_idx == Some(idx) {
            state.push_divider(line_no, CONVERSATION_COMPACTED_LABEL);
            idx += 1;
            continue;
        }
        let in_fence = state.active.as_ref().is_some_and(ActiveBlock::is_in_fence);
        if let Some(notice) =
            parse_claude_background_notice(ctx.plain_slice, terminal_slice, idx, ctx.body_end, in_fence)
        {
            state.push_background_notice(line_no, notice.label, &notice.result);
            idx = notice.next_idx;
            continue;
        }
        if !in_fence && is_claude_background_notice_pending_at_tail(ctx.plain_slice, terminal_slice, idx, ctx.body_end)
        {
            pending_background_notice_idx = Some(pending_background_notice_idx.map_or(idx, |cur| cur.min(idx)));
        }
        state.process_body_line(idx, line_no, terminal_line, blank_marker_idx, ctx, on_answer);
        idx += 1;
    }
    pending_background_notice_idx
}

fn detect_early_option_lookback(plain_slice: &[String], body_start: usize, body_end: usize) -> bool {
    (body_start..body_end.min(6)).any(|i| {
        plain_slice[i]
            .trim_start_matches(' ')
            .strip_prefix('❯')
            .is_some_and(|rest| {
                let after = trim_spaces(rest);
                after.starts_with(['▸', '▾']) || after.chars().next().is_some_and(|c| c.is_ascii_digit() && c != '1')
            })
    })
}

#[must_use]
pub(crate) fn detect_marker(plain: &str, allow_result: bool) -> Option<ClaudeMarker> {
    detect_marker_at(plain, allow_result, true, true)
}

#[must_use]
fn detect_marker_at(
    plain: &str,
    allow_result: bool,
    allow_completed_status: bool,
    allow_live_status: bool,
) -> Option<ClaudeMarker> {
    if let Some(rest) = plain.strip_prefix("❯ ").or_else(|| plain.strip_prefix("❯\u{00A0}")) {
        let body = trim_spaces(rest);
        return if body.is_empty() {
            None
        } else {
            Some(ClaudeMarker::Person(body.to_owned()))
        };
    }
    if let Some(rest) = plain.strip_prefix("● ").or_else(|| plain.strip_prefix("⏺ ")) {
        if let Some((name, arg, closed)) = parse_tool_call(rest) {
            return Some(ClaudeMarker::Tool { name, arg, closed });
        }
        let trimmed = trim_spaces(rest);
        return if trimmed.is_empty() {
            None
        } else {
            Some(ClaudeMarker::Agent(trimmed.to_owned()))
        };
    }
    if allow_result && let Some(cut) = parse_result_hook(plain) {
        return Some(ClaudeMarker::Result {
            plain: cut.body.to_owned(),
            prefix_len: cut.cut,
        });
    }
    if allow_completed_status && let Some(status) = parse_claude_completed_status(plain) {
        return Some(ClaudeMarker::Status {
            symbol: status.symbol,
            text: status.text,
        });
    }
    if allow_live_status && let Some(status) = parse_claude_live_status(plain) {
        return Some(ClaudeMarker::Status {
            symbol: status.symbol,
            text: status.text,
        });
    }
    None
}

fn apply_claude_tail_busy(doc: &mut RawDocument, claude_tail_busy: bool) {
    if claude_tail_busy && doc.has_conversation_form && doc.status.is_none() {
        doc.status = Some(RawStatus {
            symbol: "✽".to_owned(),
            text: "Working…".to_owned(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_state_cuts_blocks_at_max_blocks() {
        let mut state = ClaudeParserState::new(0);
        for idx in 0..(ReaderLimits::MAX_BLOCKS + 10) {
            state.active_start_line = idx as u64;
            state.active = Some(ActiveBlock::Prose {
                is_person: false,
                paragraphs: vec![RawParagraph::plain("msg")],
                new_para: false,
                last_table: false,
                table_rows: 0,
                last_len: 3,
                in_fence: None,
            });
            state.flush();
        }
        let blocks = state.finish_blocks(false);
        assert_eq!(blocks.len(), ReaderLimits::MAX_BLOCKS);
        assert_eq!(blocks[0].id, 0);
        assert_eq!(blocks.last().map(|b| b.id), Some((ReaderLimits::MAX_BLOCKS - 1) as u64));
    }
}
