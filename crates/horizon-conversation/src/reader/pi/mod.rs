//! Terminal conversation reader for Pi, which draws messages and tools as
//! full-row background bands.

mod queue;

use std::collections::HashMap;

use crate::model::{AgentKind, PermissionPromptKind};
use crate::reader::agent_common::{TranscriptBuilder, drop_agent_tail, full_row_band_bg, split_verb_arg};
use crate::reader::common::{
    ActiveBlock, PrefixCut, PrefixKind, cut_line_prefix, hide_model_command_echoes, is_border, strip_embedded_banners,
    trim_right, trim_spaces,
};
use crate::reader::input::{
    CellAttributes, ReaderLimits, TerminalColor, TerminalLine, TerminalLines, display_width, is_zero_width,
};
use crate::reader::layout::{AnswerLine, CodeStyle, LayoutColors, LayoutRules, mark_layout};
use crate::reader::live_status::parse_pi_live_status;
use crate::reader::permission::{extract_trailing_permission, strip_embedded_prompt_menus};
use crate::reader::raw::RawDocument;
use crate::reader::stability::ReaderStability;
use crate::reader::wrap::compute_wrap_info_with_min_width;
use crate::reader::{OpenReply, ParseWindow};

/// Fixed 1-column left padding inside a Pi full-row background band.
const PI_BAND_PREFIX: PrefixKind<'static> = PrefixKind::Padding { max_spaces: 1 };

const PI_TOOL_VERBS: &[&str] = &["bash", "edit", "find", "grep", "ls", "read", "write"];

struct BoxSpan {
    end: usize,
    bg: TerminalColor,
    rows: Vec<(usize, String, String)>,
}

/// Parse a Pi terminal snapshot into a [`RawDocument`]
/// together with its [`ReaderStability`] metadata.
#[must_use]
pub(crate) fn read_with_stability_with_min_width(
    input: &TerminalLines,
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

    let trailing_permission = extract_trailing_permission(AgentKind::Pi, terminal_slice, &plain_slice);
    let raw_body_end = drop_agent_tail(terminal_slice, &plain_slice, AgentKind::Pi);
    let (body_end, queued) =
        queue::extract_queued_tail(terminal_slice, &plain_slice, raw_body_end).unwrap_or((raw_body_end, Vec::new()));
    if body_end == 0 {
        if queued.is_empty() {
            return (RawDocument::no_conversation_form(), ReaderStability::default());
        }
        let mut doc = RawDocument::no_conversation_form();
        doc.has_conversation_form = true;
        doc.queued_previews = queued;
        return (
            doc,
            ReaderStability {
                stable_before_line: Some(window_base),
                ..ReaderStability::default()
            },
        );
    }

    let pre_wrap =
        compute_wrap_info_with_min_width(&plain_slice, terminal_slice, body_end, None, true, min_window_width);
    let pending_model_echo = hide_model_command_echoes(&mut plain_slice, body_end, &pre_wrap);
    let banner_open_fence = strip_embedded_banners(&mut plain_slice, body_end, &pre_wrap);
    let unstripped_menu_start = strip_embedded_prompt_menus(&mut plain_slice, body_end);

    let (mut body_out, layout) = mark_layout(
        plain_slice,
        terminal_slice,
        body_end,
        window_base,
        LayoutRules {
            allow_col0_prose: true,
            code_style: CodeStyle::Colored,
            min_window_width,
        },
        |lines, colors, on_answer| parse_bands(terminal_slice, lines, body_end, window, colors, on_answer),
    );
    let queue_start = (!queued.is_empty()).then_some(body_end);
    if !queued.is_empty() {
        body_out.doc.has_conversation_form = true;
        body_out.doc.queued_previews = queued;
    }
    let perm_start = trailing_permission.as_ref().map(|(s, _)| *s);
    if let Some((_, prompt)) = trailing_permission {
        let recognized = prompt.kind != PermissionPromptKind::Unknown;
        if recognized || body_out.doc.has_conversation_form {
            if recognized {
                body_out.doc.has_conversation_form = true;
            }
            body_out.doc.permission_prompt = Some(prompt);
        }
    }

    // `permission_tail_start` scans up to 80 lines without stopping at markers.
    let mut stability = ReaderStability {
        stable_before_line: Some(window_base.saturating_add(body_end.saturating_sub(80) as u64)),
        layout,
        invalidates_prefix: false,
        has_open_fence: banner_open_fence.is_some() || body_out.has_open_fence,
        pi_user_band_bg: body_out.pi_user_band_bg,
        turn_keys: Vec::new(),
        pre_dedup_turn_keys: Vec::new(),
    };
    for idx in [
        pending_model_echo,
        banner_open_fence,
        unstripped_menu_start,
        body_out.trailing_box_start,
        queue_start,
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
    (body_out.doc, stability)
}

/// Collect the full-row bands by their first row, and the start of a band that
/// reaches `body_end`.
fn collect_boxes(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    body_end: usize,
    skip_raw: bool,
) -> (HashMap<usize, BoxSpan>, Option<usize>) {
    let band_bgs: Vec<Option<TerminalColor>> = terminal_slice[..body_end].iter().map(full_row_band_bg).collect();
    let mut boxes = HashMap::new();
    let mut trailing_box_start = None;
    let mut scan = 0usize;
    while scan < body_end {
        let Some(bg) = band_bgs[scan] else {
            scan += 1;
            continue;
        };
        let mut end = scan;
        while end + 1 < body_end && band_bgs[end + 1] == Some(bg) {
            end += 1;
        }
        if end + 1 >= body_end {
            trailing_box_start = Some(scan);
        }
        if end > scan
            && (scan..=end).any(|i| plain_slice[i].is_empty())
            && let Some(lo) = (scan..=end).find(|&i| !trim_spaces(&plain_slice[i]).is_empty())
            && let Some(hi) = (scan..=end).rfind(|&i| !trim_spaces(&plain_slice[i]).is_empty())
        {
            let rows = (lo..=hi)
                .map(|i| {
                    let plain = &plain_slice[i];
                    let cut = cut_line_prefix(plain, PI_BAND_PREFIX).unwrap_or(PrefixCut { cut: 0, body: plain });
                    let (body, raw) = cut.split_plain_and_raw(plain, &terminal_slice[i], skip_raw);
                    (i, body.to_owned(), raw)
                })
                .collect();
            boxes.insert(scan, BoxSpan { end, bg, rows });
        }
        scan = end + 1;
    }
    (boxes, trailing_box_start)
}

struct BodyOutput {
    doc: RawDocument,
    last_active_start_line: Option<u64>,
    has_open_fence: bool,
    trailing_box_start: Option<usize>,
    pi_user_band_bg: Option<TerminalColor>,
}

fn parse_bands(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    body_end: usize,
    window: ParseWindow,
    colors: &LayoutColors,
    on_answer: Option<&mut dyn FnMut(AnswerLine)>,
) -> BodyOutput {
    let window_base = window.base;
    let (boxes, trailing_box_start) = collect_boxes(terminal_slice, plain_slice, body_end, on_answer.is_some());
    // The whole reader input counts: a long reply keeps its one marker far
    // above the tail (CONV-06).
    if window.open_reply.is_none() && boxes.is_empty() {
        return BodyOutput {
            doc: RawDocument::no_conversation_form(),
            last_active_start_line: None,
            has_open_fence: false,
            trailing_box_start,
            pi_user_band_bg: None,
        };
    }

    let live_status_idx = live_status_index(plain_slice, &boxes, body_end);

    let mut builder = TranscriptBuilder::new(window_base, colors, on_answer);
    if let Some(open) = window.open_reply {
        builder.continue_open_reply(open);
    }
    let mut user_band_bg: Option<TerminalColor> = None;
    let mut idx = 0usize;

    while idx < body_end {
        if let Some(span) = boxes.get(&idx) {
            emit_box_span(span, terminal_slice, window_base, &mut user_band_bg, &mut builder);
            idx = span.end + 1;
            continue;
        }

        let cur_idx = idx;
        let line_no = window_base.saturating_add(idx as u64);
        let plain = &plain_slice[idx];
        let terminal_line = &terminal_slice[idx];
        idx += 1;

        if plain.is_empty() {
            if let Some(active) = builder.active.as_mut() {
                active.append_blank();
            }
        } else if builder.active_prose_can_wrap() && colors.wrap.is_wrapped(cur_idx) {
            builder.append_agent(plain, terminal_line, line_no, false, false);
        } else if is_border(plain) {
            if let Some(active) = builder.active.as_mut() {
                active.append_blank();
            }
        } else if builder.active.as_ref().is_some_and(ActiveBlock::is_in_fence) {
            builder.append_agent(plain, terminal_line, line_no, false, false);
        } else if live_status_idx == Some(cur_idx)
            && let Some(status) = parse_pi_live_status(plain)
        {
            builder.flush();
            builder.latest_status = Some(status);
        } else if !builder.saw_marker {
            builder.append_pre_marker(plain, terminal_line, line_no);
        } else {
            builder.append_agent(plain, terminal_line, line_no, false, false);
        }
    }

    let has_open_fence = builder.active.as_ref().is_some_and(ActiveBlock::is_in_fence);
    let last_active_start_line = builder.active_start_line();
    BodyOutput {
        doc: builder.finish(),
        last_active_start_line,
        has_open_fence,
        trailing_box_start,
        pi_user_band_bg: user_band_bg,
    }
}

fn emit_box_span(
    span: &BoxSpan,
    terminal_slice: &[TerminalLine],
    window_base: u64,
    user_band_bg: &mut Option<TerminalColor>,
    builder: &mut TranscriptBuilder<'_, '_>,
) {
    let Some(first) = span.rows.first() else {
        return;
    };
    let header = trim_spaces(&first.1);
    let is_different_bg = user_band_bg.is_some_and(|bg| bg != span.bg);
    let has_expanded_body = span.rows[1..].iter().any(|r| !trim_spaces(&r.1).is_empty());
    let tool = parse_pi_tool_header(header, &terminal_slice[first.0], is_different_bg, has_expanded_body);
    if tool.is_some() {
        builder.emit_box(&span.rows, terminal_slice, tool);
    } else if !is_different_bg {
        *user_band_bg = Some(span.bg);
        builder.emit_box(&span.rows, terminal_slice, None);
    } else if builder.saw_marker {
        for row in &span.rows {
            if trim_spaces(&row.1).is_empty() {
                if let Some(active) = builder.active.as_mut() {
                    active.append_blank();
                }
            } else {
                builder.append_agent(
                    &row.1,
                    &terminal_slice[row.0],
                    window_base.saturating_add(row.0 as u64),
                    false,
                    false,
                );
            }
        }
    }
}

fn live_status_index(plain_slice: &[String], boxes: &HashMap<usize, BoxSpan>, body_end: usize) -> Option<usize> {
    let last = (0..body_end).rev().find(|&i| !plain_slice[i].is_empty())?;
    let in_box = boxes.iter().any(|(&start, span)| start <= last && last <= span.end);
    let isolated_above = last == 0 || plain_slice[last - 1].is_empty();
    (!in_box && isolated_above && parse_pi_live_status(&plain_slice[last]).is_some()).then_some(last)
}

fn parse_pi_tool_header(
    plain: &str,
    line: &TerminalLine,
    is_different_bg: bool,
    has_expanded_body: bool,
) -> Option<(String, String)> {
    if let Some(bash) = parse_dollar_bash(plain) {
        return Some(bash);
    }
    let (verb, arg) = split_verb_arg(plain, PI_TOOL_VERBS, true)?;
    if !(is_different_bg || has_expanded_body || has_distinct_pi_tool_styling(line, verb.chars().count())) {
        return None;
    }
    let mut chars = verb.chars();
    let titled = match chars.next() {
        Some(first) => {
            let mut out = first.to_uppercase().to_string();
            out.push_str(&chars.as_str().to_lowercase());
            out
        }
        None => String::new(),
    };
    Some((titled, arg))
}

fn has_distinct_pi_tool_styling(line: &TerminalLine, verb_len: usize) -> bool {
    if !line.has_ansi() {
        return false;
    }
    let mut col = 0usize;
    let mut cell_idx = 0usize;
    let mut first_cell: Option<(usize, TerminalColor)> = None;
    for run in &line.runs {
        let Some(slice) = line.text.get(run.start..run.end) else {
            continue;
        };
        for ch in slice.chars() {
            if is_zero_width(ch) {
                continue;
            }
            let w = display_width(ch);
            if col + w > 160 {
                return false;
            }
            if let Some((start_cell, first_fg)) = first_cell {
                if cell_idx >= start_cell + verb_len && ch != ' ' {
                    return run.fg != first_fg;
                }
            } else if ch != ' ' {
                if run.attributes.contains(CellAttributes::BOLD) {
                    return true;
                }
                first_cell = Some((cell_idx, run.fg));
            }
            col += w;
            cell_idx += 1;
        }
    }
    false
}

fn parse_dollar_bash(text: &str) -> Option<(String, String)> {
    let cmd = trim_spaces(text.strip_prefix("$ ")?);
    (!cmd.is_empty()).then(|| ("Bash".to_owned(), cmd.to_owned()))
}
