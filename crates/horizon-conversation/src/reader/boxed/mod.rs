//! Terminal conversation reader for the boxed-format agent family
//! (`OpenCode`, Kilo Code, and Pi).

mod pi_queue;

use std::collections::HashMap;

use crate::model::{AgentKind, PermissionPromptKind};
use crate::reader::agent_common::{
    AGENT_TOOL_VERBS, SidebarCounts, TranscriptBuilder, drop_agent_tail, full_row_band_bg, is_heavy_rail,
    open_code_composer_bottom_edge, split_verb_arg, strip_heavy_border,
};
use crate::reader::common::{
    ActiveBlock, PrefixCut, PrefixKind, cut_line_prefix, hide_model_command_echoes, is_border, strip_embedded_banners,
    trim_right, trim_spaces, update_fence,
};
use crate::reader::input::{
    CellAttributes, ReaderLimits, TerminalColor, TerminalLine, TerminalLines, display_width, is_zero_width,
};
use crate::reader::layout::{AnswerLine, CodeStyle, LayoutColors, LayoutRules, mark_layout};
use crate::reader::live_status::parse_boxed_live_status;
use crate::reader::permission::{extract_trailing_permission, strip_embedded_prompt_menus};
use crate::reader::raw::RawDocument;
use crate::reader::stability::ReaderStability;
use crate::reader::wrap::{WrapInfo, compute_wrap_info_with_min_width};
use crate::reader::{OpenReply, ParseWindow};

/// Maximum leading spaces before an `OpenCode`/Kilo Code inline tool or footer marker.
const MAX_OPEN_CODE_MARGIN: usize = 5;

/// Fixed 1-column left padding inside a Pi full-row background band.
const PI_BAND_PREFIX: PrefixKind<'static> = PrefixKind::Padding { max_spaces: 1 };

const PI_TOOL_VERBS: &[&str] = &["bash", "edit", "find", "grep", "ls", "read", "write"];

const OPEN_CODE_INLINE_EXTRA_VERBS: &[&str] = &[
    "asking",
    "fetching",
    "finding",
    "loading",
    "preparing",
    "searching",
    "skill",
    "webfetch",
];

const OPEN_CODE_BOX_PREFIXES: &[(&str, &str)] = &[
    ("← Edit ", "Edit"),
    ("← Patched ", "Patch"),
    ("← Write ", "Write"),
    ("# Wrote ", "Write"),
    ("# Created ", "Write"),
    ("# Deleted ", "Delete"),
    ("# Patch failed", "Patch"),
    ("# Preparing edit", "Edit"),
    ("# Todos", "Todos"),
    ("# Questions", "Questions"),
];

struct BoxSpan {
    end: usize,
    bg: Option<TerminalColor>,
    rows: Vec<(usize, String, String)>,
}

/// Parse an `OpenCode`, Kilo Code, or Pi terminal snapshot into a [`RawDocument`]
/// together with its [`ReaderStability`] metadata.
#[must_use]
pub(crate) fn read_with_stability_with_min_width(
    kind: AgentKind,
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
    let borrowed_slice: &[TerminalLine] = &input.lines[slice_start..];

    let sidebar_col = if matches!(kind, AgentKind::OpenCode | AgentKind::KiloCode) {
        detect_sidebar_column(borrowed_slice)
    } else {
        None
    };
    let cropped_storage: Option<Vec<TerminalLine>> =
        sidebar_col.map(|crop| borrowed_slice.iter().map(|line| line.crop_to_cols(crop)).collect());

    let terminal_slice: &[TerminalLine] = cropped_storage.as_deref().unwrap_or(borrowed_slice);
    let mut plain_slice: Vec<String> = terminal_slice.iter().map(|line| trim_right(&line.text)).collect();

    let trailing_permission = extract_trailing_permission(kind, terminal_slice, &plain_slice);
    let raw_body_end = drop_agent_tail(terminal_slice, &plain_slice, kind);
    let (body_end, pi_queued) = pi_queue::extract_pi_queued_tail(kind, terminal_slice, &plain_slice, raw_body_end)
        .unwrap_or((raw_body_end, Vec::new()));
    if body_end == 0 {
        if pi_queued.is_empty() {
            return (RawDocument::no_conversation_form(), ReaderStability::default());
        }
        let mut doc = RawDocument::no_conversation_form();
        doc.has_conversation_form = true;
        doc.queued_previews = pi_queued;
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
        |lines, colors, on_answer| parse_boxed_format(terminal_slice, lines, body_end, window, kind, colors, on_answer),
    );
    let pi_queue_start = (!pi_queued.is_empty()).then_some(body_end);
    if !pi_queued.is_empty() {
        body_out.doc.has_conversation_form = true;
        body_out.doc.queued_previews = pi_queued;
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

    // `permission_tail_start` scans up to 80 lines without stopping at markers
    // for OpenCode/KiloCode/Pi, and `detect_sidebar_column` inspects the last 80
    // lines of the window.
    let mut stability = ReaderStability {
        stable_before_line: Some(window_base.saturating_add(body_end.saturating_sub(80) as u64)),
        layout,
        invalidates_prefix: sidebar_col.is_some(),
        has_open_fence: banner_open_fence.is_some() || body_out.box_open_fence.is_some() || body_out.has_open_fence,
        sidebar_col,
        pi_user_band_bg: body_out.pi_user_band_bg,
        turn_keys: Vec::new(),
        pre_dedup_turn_keys: Vec::new(),
    };
    for idx in [
        pending_model_echo,
        banner_open_fence,
        unstripped_menu_start,
        body_out.box_open_fence,
        body_out.trailing_box_start,
        pi_queue_start,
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

fn detect_sidebar_column(terminal_slice: &[TerminalLine]) -> Option<usize> {
    let tail_start = terminal_slice.len().saturating_sub(80);
    let tail = &terminal_slice[tail_start..];
    let max_cols = tail
        .iter()
        .map(|line| line.text.chars().map(display_width).sum::<usize>())
        .max()
        .unwrap_or(0);

    for line in tail.iter().rev() {
        if let Some(bar_end) = open_code_composer_bottom_edge(&line.text) {
            let has_right = tail.iter().any(|row| {
                let mut col = 0usize;
                for ch in row.text.chars() {
                    let hit = col >= bar_end + 4 && ch != ' ' && ch != '\t';
                    col += display_width(ch);
                    if hit {
                        return true;
                    }
                }
                false
            });
            return (has_right || max_cols >= bar_end + 16).then_some(bar_end + 2);
        }
    }

    if max_cols < 80 {
        return None;
    }

    let mut counts = SidebarCounts::new();
    let mut inspected = 0usize;
    for line in tail {
        if !line.has_ansi() {
            continue;
        }
        let Some((total_cols, split, edge_bg)) = trailing_bg_band(line, 260) else {
            continue;
        };
        if total_cols < 80 {
            continue;
        }
        inspected += 1;
        if edge_bg == TerminalColor::DefaultBackground {
            continue;
        }
        if split >= 40 && total_cols - split >= 20 {
            match counts.get_mut(&split) {
                Some((count, bg)) if *bg == edge_bg => {
                    *count += 1;
                }
                None => {
                    counts.insert(split, (1, edge_bg));
                }
                Some(_) => {}
            }
        }
    }

    if inspected < 6 {
        return None;
    }
    let (&best_col, &(best_count, _)) = counts
        .iter()
        .max_by(|a, b| a.1.0.cmp(&b.1.0).then_with(|| a.0.cmp(b.0)))?;
    (best_count * 10 >= inspected * 6).then_some(best_col)
}

/// Inspect up to `max_cols` columns of a pre-parsed line and return
/// `(total_cols, last_bg_start_col, last_bg)`.
fn trailing_bg_band(line: &TerminalLine, max_cols: usize) -> Option<(usize, usize, TerminalColor)> {
    let mut col = 0usize;
    let mut cur_bg: Option<TerminalColor> = None;
    let mut cur_bg_start = 0usize;
    for run in &line.runs {
        let Some(slice) = line.text.get(run.start..run.end) else {
            continue;
        };
        let mut run_cols = 0usize;
        for ch in slice.chars() {
            if is_zero_width(ch) {
                continue;
            }
            let w = display_width(ch);
            if col + run_cols + w > max_cols {
                break;
            }
            run_cols += w;
        }
        if run_cols == 0 {
            if col >= max_cols {
                break;
            }
            continue;
        }
        if cur_bg != Some(run.bg) {
            cur_bg = Some(run.bg);
            cur_bg_start = col;
        }
        col += run_cols;
        if col >= max_cols {
            break;
        }
    }
    cur_bg.map(|bg| (col, cur_bg_start, bg))
}

fn collect_boxes(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    body_end: usize,
    is_pi: bool,
    skip_raw: bool,
    wrap: &WrapInfo,
) -> (HashMap<usize, BoxSpan>, Option<usize>, Option<usize>) {
    let mut boxes = HashMap::new();
    let band_bgs: Vec<Option<TerminalColor>> = if is_pi {
        (0..body_end).map(|i| full_row_band_bg(&terminal_slice[i])).collect()
    } else {
        Vec::new()
    };

    let mut in_fence: Option<(char, usize)> = None;
    let mut open_fence_start: Option<usize> = None;
    let mut trailing_box_start: Option<usize> = None;
    let mut scan = 0usize;
    while scan < body_end {
        if is_pi {
            let Some(bg) = band_bgs[scan] else {
                scan += 1;
                continue;
            };
            let mut end = scan;
            while end + 1 < body_end && band_bgs[end + 1] == Some(bg) {
                end += 1;
            }
            if end + 1 >= body_end {
                trailing_box_start = Some(trailing_box_start.map_or(scan, |cur| cur.min(scan)));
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
                boxes.insert(
                    scan,
                    BoxSpan {
                        end,
                        bg: Some(bg),
                        rows,
                    },
                );
            }
            scan = end + 1;
        } else if in_fence.is_none() && is_heavy_rail(&plain_slice[scan]) {
            let mut end = scan;
            while end + 1 < body_end && is_heavy_rail(&plain_slice[end + 1]) {
                end += 1;
            }
            if end + 1 >= body_end {
                trailing_box_start = Some(trailing_box_start.map_or(scan, |cur| cur.min(scan)));
            }
            let stripped: Vec<PrefixCut<'_>> = (scan..=end).map(|i| strip_heavy_border(&plain_slice[i])).collect();
            let rows = if let (Some(lo), Some(hi)) = (
                stripped.iter().position(|cut| !trim_spaces(cut.body).is_empty()),
                stripped.iter().rposition(|cut| !trim_spaces(cut.body).is_empty()),
            ) {
                (lo..=hi)
                    .map(|offset| {
                        let i = scan + offset;
                        let cut = stripped[offset];
                        let (body, raw) = cut.split_plain_and_raw(&plain_slice[i], &terminal_slice[i], skip_raw);
                        (i, body.to_owned(), raw)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            boxes.insert(scan, BoxSpan { end, bg: None, rows });
            scan = end + 1;
        } else {
            let fence_before = in_fence;
            if !wrap.is_wrapped(scan) {
                update_fence(&mut in_fence, trim_spaces(&plain_slice[scan]));
            }
            if in_fence != fence_before {
                open_fence_start = if in_fence.is_some() { Some(scan) } else { None };
            }
            scan += 1;
        }
    }
    (boxes, open_fence_start, trailing_box_start)
}

struct BoxedBodyOutput {
    doc: RawDocument,
    last_active_start_line: Option<u64>,
    has_open_fence: bool,
    box_open_fence: Option<usize>,
    trailing_box_start: Option<usize>,
    pi_user_band_bg: Option<TerminalColor>,
}

fn parse_boxed_format(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    body_end: usize,
    window: ParseWindow,
    kind: AgentKind,
    colors: &LayoutColors,
    on_answer: Option<&mut dyn FnMut(AnswerLine)>,
) -> BoxedBodyOutput {
    let window_base = window.base;
    let is_pi = kind == AgentKind::Pi;
    let skip_raw = on_answer.is_some();
    let (boxes, box_open_fence, trailing_box_start) =
        collect_boxes(terminal_slice, plain_slice, body_end, is_pi, skip_raw, &colors.wrap);
    // The whole reader input counts: a long reply keeps its one marker far
    // above the tail (CONV-06).
    let has_marker = window.open_reply.is_some()
        || !boxes.is_empty()
        || (!is_pi
            && (0..body_end).any(|idx| {
                is_open_code_footer(&plain_slice[idx]) || parse_open_code_inline_tool(&plain_slice[idx]).is_some()
            }));
    if !has_marker {
        return BoxedBodyOutput {
            doc: RawDocument::no_conversation_form(),
            last_active_start_line: None,
            has_open_fence: false,
            box_open_fence,
            trailing_box_start,
            pi_user_band_bg: None,
        };
    }

    let live_status_idx = boxed_live_status_index(kind, plain_slice, &boxes, body_end, is_pi);

    let mut builder = TranscriptBuilder::new(window_base, colors, on_answer);
    if let Some(open) = window.open_reply {
        builder.continue_open_reply(open);
    }
    let mut user_band_bg: Option<TerminalColor> = None;
    let mut idx = 0usize;

    while idx < body_end {
        if let Some(span) = boxes.get(&idx) {
            emit_boxed_span(
                span,
                terminal_slice,
                window_base,
                is_pi,
                &mut user_band_bg,
                &mut builder,
            );
            idx = span.end + 1;
            continue;
        }

        let cur_idx = idx;
        let line_no = window_base.saturating_add(idx as u64);
        let plain = &plain_slice[idx];
        let terminal_line = &terminal_slice[idx];
        let trimmed = trim_spaces(plain);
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
        } else if !is_pi && (is_open_code_footer(plain) || is_open_code_thought(plain, trimmed)) {
            builder.flush();
            builder.saw_marker = true;
        } else if live_status_idx == Some(cur_idx)
            && let Some(status) = parse_boxed_live_status(kind, plain)
        {
            builder.flush();
            builder.latest_status = Some(status);
        } else if !is_pi && let Some((name, arg)) = parse_open_code_inline_tool(plain) {
            builder.start_tool(name, arg, true, line_no);
            builder.flush();
        } else if !builder.saw_marker {
            builder.append_pre_marker(plain, terminal_line, line_no);
        } else {
            builder.append_agent(plain, terminal_line, line_no, false, false);
        }
    }

    let has_open_fence = builder.active.as_ref().is_some_and(ActiveBlock::is_in_fence);
    let last_active_start_line = builder.active_start_line();
    BoxedBodyOutput {
        doc: builder.finish(),
        last_active_start_line,
        has_open_fence,
        box_open_fence,
        trailing_box_start,
        pi_user_band_bg: user_band_bg,
    }
}

fn emit_boxed_span(
    span: &BoxSpan,
    terminal_slice: &[TerminalLine],
    window_base: u64,
    is_pi: bool,
    user_band_bg: &mut Option<TerminalColor>,
    builder: &mut TranscriptBuilder<'_, '_>,
) {
    let Some(first) = span.rows.first() else {
        return;
    };
    let header = trim_spaces(&first.1);
    let tool = if is_pi {
        let is_different_bg = user_band_bg.is_some() && span.bg != *user_band_bg;
        let has_expanded_body = span.rows[1..].iter().any(|r| !trim_spaces(&r.1).is_empty());
        parse_pi_tool_header(header, &terminal_slice[first.0], is_different_bg, has_expanded_body)
    } else {
        parse_open_code_box_tool(header)
    };
    if tool.is_some() {
        builder.emit_box(&span.rows, terminal_slice, tool);
    } else if !is_pi || user_band_bg.is_none() || span.bg == *user_band_bg {
        if is_pi {
            *user_band_bg = span.bg;
        }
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

fn boxed_live_status_index(
    kind: AgentKind,
    plain_slice: &[String],
    boxes: &HashMap<usize, BoxSpan>,
    body_end: usize,
    is_pi: bool,
) -> Option<usize> {
    let last = (0..body_end).rev().find(|&i| !plain_slice[i].is_empty())?;
    let in_box = boxes.iter().any(|(&start, span)| start <= last && last <= span.end);
    let isolated_above = last == 0 || plain_slice[last - 1].is_empty();
    let is_open_code_chrome = !is_pi
        && (is_open_code_footer(&plain_slice[last])
            || is_open_code_thought(&plain_slice[last], trim_spaces(&plain_slice[last])));
    (!in_box && isolated_above && !is_open_code_chrome && parse_boxed_live_status(kind, &plain_slice[last]).is_some())
        .then_some(last)
}

fn parse_open_code_box_tool(header: &str) -> Option<(String, String)> {
    if let Some(bash) = parse_dollar_bash(header) {
        return Some(bash);
    }
    for &(prefix, name) in OPEN_CODE_BOX_PREFIXES {
        if let Some(rest) = header.strip_prefix(prefix) {
            return Some((name.to_owned(), trim_spaces(rest).to_owned()));
        }
    }
    header
        .strip_prefix("# ")
        .and_then(|rest| split_verb_arg(trim_spaces(rest), AGENT_TOOL_VERBS, false))
}

fn parse_open_code_inline_tool(plain: &str) -> Option<(String, String)> {
    let indent = plain.bytes().take_while(|&b| b == b' ').count();
    if indent > MAX_OPEN_CODE_MARGIN {
        return None;
    }
    let trimmed = trim_spaces(&plain[indent..]);
    if let Some(bash) = parse_dollar_bash(trimmed) {
        return Some(bash);
    }
    let (icon, rest_raw) = ["→ ", "✱ ", "← ", "% ", "◈ ", "⚙ "]
        .iter()
        .find_map(|&icon| trimmed.strip_prefix(icon).map(|rest| (icon, rest)))?;
    let rest = trim_spaces(rest_raw);
    if icon == "⚙ " {
        let mut parts = rest.split_whitespace();
        let head = parts.next()?;
        let head_offset = rest.find(head).unwrap_or(0) + head.len();
        let arg = trim_spaces(&rest[head_offset..]);
        return Some((head.to_owned(), arg.to_owned()));
    }
    split_verb_arg(rest, AGENT_TOOL_VERBS, false).or_else(|| split_verb_arg(rest, OPEN_CODE_INLINE_EXTRA_VERBS, false))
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

fn is_open_code_footer(plain: &str) -> bool {
    let indent = plain.bytes().take_while(|&b| b == b' ').count();
    if indent > MAX_OPEN_CODE_MARGIN {
        return false;
    }
    let trimmed = trim_spaces(&plain[indent..]);
    trimmed.starts_with("▣ ") || trimmed.starts_with("▣\u{00A0}") || trimmed == "▣"
}

fn is_open_code_thought(plain: &str, trimmed: &str) -> bool {
    let indent = plain.bytes().take_while(|&b| b == b' ').count();
    indent <= MAX_OPEN_CODE_MARGIN && trimmed.starts_with("+ Thought")
}
