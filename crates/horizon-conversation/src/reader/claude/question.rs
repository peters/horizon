//! Interactive trailing question card and answer-review parser for Claude Code.

use super::is_result_hook;
use crate::reader::common::{STATUS_GLYPHS, is_border, trim_spaces};
use crate::reader::input::{CellAttributes, ReaderLimits, StyleRun, TerminalLine, clamp_utf8, push_bounded};
use crate::reader::raw::{
    RawQuestionForm, RawQuestionOption, RawQuestionReview, RawQuestionState, RawQuestionTab, RawReviewAnswer,
};

fn is_box_char(ch: char) -> bool {
    matches!(ch, '│' | '┌' | '┐' | '└' | '┘' | '╭' | '╮' | '╰' | '╯')
}

struct ParsedOption {
    num: usize,
    cursor: bool,
    has_box: bool,
    checked: bool,
    label: String,
}

/// Extract a trailing interactive question card from `lines`, returning its
/// starting line index and parsed (or fallback) state.
#[must_use]
pub(crate) fn extract_trailing_question(
    terminal_slice: &[TerminalLine],
    lines: &[String],
) -> Option<(usize, RawQuestionState)> {
    let last_idx = lines.iter().rposition(|l| !l.is_empty() && !is_border(l))?;
    let (footer_start, lower_footer) = question_footer_span(lines, last_idx);
    if lower_footer.contains("? for shortcuts") {
        return None;
    }

    let tail_start = question_tail_start(lines, last_idx);
    if tail_start > last_idx {
        return None;
    }
    let tail = &lines[tail_start..=last_idx];
    let terminal_tail = &terminal_slice[tail_start..=last_idx];
    let footer_start_in_tail = footer_start.saturating_sub(tail_start);

    let first_box = tail.iter().position(|l| is_box_lead(l));
    let first_opt = tail.iter().position(|l| parse_option(l).is_some());
    let opts: Vec<ParsedOption> = tail.iter().filter_map(|l| parse_option(l)).collect();
    let has_footer = lower_footer.contains("esc to cancel")
        || (lower_footer.contains("to select")
            && (lower_footer.contains("to navigate") || lower_footer.contains("to confirm")));
    let has_arrow_tab_switch = lower_footer.contains("←/→ to switch");
    let has_tab_switch_footer = has_arrow_tab_switch || lower_footer.contains("tab to switch");
    let unclosed_box = first_box.is_some_and(|i| {
        let lead = trim_spaces(&tail[i]).chars().next().unwrap_or(' ');
        matches!(lead, '┌' | '╭')
            && !tail[i + 1..]
                .iter()
                .any(|l| matches!(trim_spaces(l).chars().next().unwrap_or(' '), '└' | '╰'))
    });
    let has_other = opts.iter().any(|o| is_other_option_label(&o.label));
    let review = if opts.len() == 2 && opts[0].label == "Submit answers" && opts[1].label == "Cancel" {
        (0..tail.len()).rev().find_map(|i| {
            if trim_spaces(&tail[i]) == "Review your answers" {
                Some((i, 1))
            } else if has_tab_switch_footer
                && let Some((tabs, _, span)) = parse_ask_tabs_block(&tail[i..], &terminal_tail[i..], false)
                && tabs.iter().all(|tab| tab.is_answered)
            {
                Some((i, span))
            } else {
                None
            }
        })
    } else {
        None
    };

    let looks_like_question = review.is_some()
        || (first_box.is_some() && (first_opt.is_some() || unclosed_box))
        || (opts.iter().any(|o| o.cursor) && (has_other || has_footer));
    if !looks_like_question {
        return None;
    }

    let start = question_start_in_tail(
        tail,
        first_box,
        first_opt,
        review.map(|(idx, _)| idx),
        has_tab_switch_footer,
    );
    if let (Some((rev_idx, rev_span)), Some(first_o)) = (review, first_opt)
        && rev_idx + rev_span <= first_o
    {
        return Some((
            tail_start + start,
            build_review_state(
                terminal_tail,
                tail,
                start,
                rev_idx..(rev_idx + rev_span),
                first_o,
                opts,
                has_arrow_tab_switch,
            ),
        ));
    }

    if has_footer
        && let Some(form) = parse_strict(
            &terminal_tail[start..],
            &tail[start..],
            footer_start_in_tail.saturating_sub(start),
            has_tab_switch_footer,
            has_arrow_tab_switch,
        )
    {
        return Some((tail_start + start, RawQuestionState::Parsed(form)));
    }

    let mut raw: Vec<String> = tail[start..]
        .iter()
        .filter(|l| !is_border(l))
        .map(|l| clamp_utf8(l, ReaderLimits::MAX_TEXT_BYTES).to_owned())
        .collect();
    let leading_empty = raw.iter().take_while(|l| l.is_empty()).count();
    raw.drain(..leading_empty);
    while raw.last().is_some_and(String::is_empty) {
        raw.pop();
    }
    raw.truncate(ReaderLimits::MAX_RESULT_LINES);
    Some((tail_start + start, RawQuestionState::Fallback { raw_lines: raw }))
}

fn is_question_footer_fragment(line: &str) -> bool {
    let lower = line.to_lowercase();
    lower.contains("to navigate")
        || lower.contains("to switch")
        || lower.contains("to select")
        || lower.contains("to confirm")
        || lower.contains("esc to")
        || lower.contains('·')
        || lower.contains("↑/↓")
        || lower.contains("←/→")
        || lower.contains("? for")
        || lower.contains("for shortcuts")
}

/// Collect a trailing key-hint footer that may wrap across up to 4 contiguous
/// non-empty, non-border lines at narrow widths.
fn question_footer_span(lines: &[String], last_idx: usize) -> (usize, String) {
    let min_start = last_idx.saturating_sub(3);
    let mut start = last_idx;
    while start > min_start {
        let prev = start - 1;
        let line = &lines[prev];
        if line.is_empty()
            || is_border(line)
            || parse_option(line).is_some()
            || is_box_lead(line)
            || !is_question_footer_fragment(line)
        {
            break;
        }
        start = prev;
    }
    let joined = lines[start..=last_idx]
        .iter()
        .map(|l| trim_spaces(l))
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    (start, joined)
}

fn question_tail_start(lines: &[String], last_idx: usize) -> usize {
    let win = last_idx.saturating_sub(60);
    (win..=last_idx)
        .rev()
        .find(|&i| {
            let s = &lines[i];
            let t = trim_spaces(s);
            s.starts_with("● ")
                || s.starts_with("⏺ ")
                || STATUS_GLYPHS
                    .iter()
                    .any(|g| s.starts_with(g) && s[g.len()..].starts_with(' '))
                || is_result_hook(s)
                || ((t == "❯" || s.starts_with("❯ ")) && parse_option(s).is_none())
        })
        .map_or(win, |i| i + 1)
}

fn question_start_in_tail(
    tail: &[String],
    first_box: Option<usize>,
    first_opt: Option<usize>,
    review: Option<usize>,
    has_tab_switch_footer: bool,
) -> usize {
    let header_limit = first_opt.unwrap_or(tail.len()).max(review.unwrap_or(0)).min(tail.len());
    let mut is_header = vec![false; header_limit];
    let mut idx = 0;
    while idx < header_limit {
        if is_question_header_line(&tail[idx], has_tab_switch_footer) {
            is_header[idx] = true;
            idx += 1;
        } else if has_tab_switch_footer
            && let Some((_, _, span)) = parse_ask_tabs_block(&tail[idx..header_limit], &[], false)
        {
            for flag in &mut is_header[idx..idx + span] {
                *flag = true;
            }
            idx += span;
        } else {
            idx += 1;
        }
    }
    let is_hdr = |i: usize| is_header.get(i).copied().unwrap_or(false);

    let question_idx = first_opt.map(|o| {
        let last_non_empty = (0..o).rev().find(|&i| !tail[i].is_empty());
        last_non_empty.map_or(o, |e| {
            let mut cur = e;
            while cur > 0 {
                let prev = cur - 1;
                if !tail[prev].is_empty() && !is_hdr(prev) && !is_border(&tail[prev]) {
                    cur = prev;
                } else {
                    break;
                }
            }
            if !tail[e].is_empty() && !is_hdr(e) && !is_border(&tail[e]) {
                cur
            } else {
                o
            }
        })
    });
    let anchor = review.unwrap_or_else(|| first_box.unwrap_or(tail.len()).min(question_idx.unwrap_or(tail.len())));
    let before = (0..anchor)
        .rev()
        .find_map(|i| {
            if is_border(&tail[i]) {
                Some(i)
            } else if !tail[i].is_empty() && !is_hdr(i) {
                Some(i + 1)
            } else {
                None
            }
        })
        .unwrap_or(0);
    tail[before..]
        .iter()
        .position(|l| !l.is_empty())
        .map_or(before, |rel| before + rel)
}

fn build_review_state(
    terminal_tail: &[TerminalLine],
    tail: &[String],
    start: usize,
    rev_range: std::ops::Range<usize>,
    first_o: usize,
    opts: Vec<ParsedOption>,
    has_arrow_tab_switch: bool,
) -> RawQuestionState {
    let body_start = rev_range.end;
    let mut summary = String::new();
    for line in &tail[body_start..first_o] {
        let mut part = trim_spaces(line);
        if let Some(after) = part.strip_prefix('│') {
            part = trim_spaces(after.strip_suffix('│').unwrap_or(after));
        }
        if let Some(after) = part.strip_prefix('●') {
            part = trim_spaces(after);
        }
        push_bounded(&mut summary, &normalized(part), " ", ReaderLimits::MAX_TEXT_BYTES);
    }
    let bounded_opts: Vec<ParsedOption> = opts.into_iter().take(ReaderLimits::MAX_QUESTION_OPTIONS).collect();
    let cursor_nums: Vec<usize> = bounded_opts.iter().filter(|o| o.cursor).map(|o| o.num).collect();
    let cursor_number = if cursor_nums.len() == 1 {
        Some(cursor_nums[0])
    } else {
        None
    };
    let options = bounded_opts
        .into_iter()
        .map(|o| RawQuestionOption {
            number: o.num,
            label: clamp_utf8(&o.label, ReaderLimits::MAX_TEXT_BYTES).to_owned(),
            description: if o.num == 1 { summary.clone() } else { String::new() },
            is_checked: false,
        })
        .collect();
    let (ask_tabs, active_tab) = parse_ask_tabs_block(
        &tail[rev_range.clone()],
        &terminal_tail[rev_range],
        has_arrow_tab_switch,
    )
    .map_or_else(
        || (Vec::new(), None),
        |(tabs, active, _)| {
            let review_active = active.filter(|&idx| idx == tabs.len());
            (tabs, review_active)
        },
    );
    let confirmed = if ask_tabs.is_empty() {
        read_question_review(&tail[start..])
    } else {
        read_ask_question_review(&tail[body_start..first_o], &ask_tabs)
    };
    RawQuestionState::Parsed(RawQuestionForm {
        tabs: ask_tabs,
        active_tab,
        question: "Review your answers".to_owned(),
        options,
        other_option_number: None,
        submit_option_number: None,
        is_multi_select: false,
        cursor_number,
        review: confirmed,
    })
}

struct RawOptRow {
    num: usize,
    cursor: bool,
    has_box: bool,
    checked: bool,
    label: String,
    desc: String,
}

struct StrictHeader {
    tabs: Vec<RawQuestionTab>,
    active_tab: Option<usize>,
    is_ask_tab_bar: bool,
    box_start: usize,
}

fn parse_strict_header(
    terminal_slice: &[TerminalLine],
    slice: &[String],
    has_tab_switch_footer: bool,
    has_arrow_tab_switch: bool,
) -> StrictHeader {
    let first_idx = slice
        .iter()
        .position(|l| !l.is_empty() && !is_border(l))
        .unwrap_or(slice.len());
    let first_line = slice.get(first_idx);
    let ask_tabs = first_line
        .filter(|_| has_tab_switch_footer)
        .filter(|line| parse_tabs(line).is_none())
        .and_then(|_| parse_ask_tabs_block(&slice[first_idx..], &terminal_slice[first_idx..], has_arrow_tab_switch));
    let is_ask_tab_bar = ask_tabs.is_some();
    let (tabs, active_tab, header_span) = match ask_tabs {
        Some((tabs, active, span)) => {
            let valid_active = active.filter(|&idx| idx < tabs.len());
            (tabs, valid_active, span)
        }
        None => (
            first_line.and_then(|line| parse_tabs(line)).unwrap_or_default(),
            None,
            1,
        ),
    };
    let has_single_header = tabs.is_empty()
        && slice
            .get(first_idx)
            .is_some_and(|line| parse_single_question_header(line).is_some());
    let box_start = if tabs.is_empty() && !has_single_header {
        first_idx
    } else {
        let after_header = first_idx + header_span;
        slice
            .get(after_header..)
            .and_then(|rest| rest.iter().position(|l| !l.is_empty()).map(|rel| after_header + rel))
            .unwrap_or(slice.len())
    };
    StrictHeader {
        tabs,
        active_tab,
        is_ask_tab_bar,
        box_start,
    }
}

fn parse_strict(
    terminal_slice: &[TerminalLine],
    slice: &[String],
    footer_idx: usize,
    has_tab_switch_footer: bool,
    has_arrow_tab_switch: bool,
) -> Option<RawQuestionForm> {
    let StrictHeader {
        tabs,
        active_tab,
        is_ask_tab_bar,
        box_start,
    } = parse_strict_header(terminal_slice, slice, has_tab_switch_footer, has_arrow_tab_switch);
    let (question_text, box_next) = parse_box(slice, box_start)?;
    if footer_idx <= box_next || footer_idx >= slice.len() {
        return None;
    }

    let mut raw: Vec<RawOptRow> = Vec::new();
    let mut submit: Option<(usize, bool)> = None;
    for line in &slice[box_next..footer_idx] {
        let trimmed = trim_spaces(line);
        if trimmed.is_empty() {
            continue;
        }
        if is_border(line) {
            break;
        }
        let bare = trimmed.trim_start_matches(['❯', ' ']);
        if (bare == "Submit" || bare == "Next") && submit.is_none() && !raw.is_empty() {
            submit = Some((raw.len() + 1, trimmed.starts_with('❯')));
        } else if let Some(opt) = parse_option(line) {
            if opt.num != raw.len() + 1
                || !(1..=9).contains(&opt.num)
                || raw.len() >= ReaderLimits::MAX_QUESTION_OPTIONS
                || opt.label.is_empty()
            {
                return None;
            }
            raw.push(RawOptRow {
                num: opt.num,
                cursor: opt.cursor,
                has_box: opt.has_box,
                checked: opt.checked,
                label: opt.label,
                desc: String::new(),
            });
        } else if let Some(last) = raw.last_mut()
            && line.starts_with("  ")
            && !trimmed.starts_with('❯')
            && !trimmed.chars().next().is_some_and(is_box_char)
        {
            push_bounded(&mut last.desc, trimmed, " ", ReaderLimits::MAX_TEXT_BYTES);
        } else {
            return None;
        }
    }

    let cursor_count = raw.iter().filter(|o| o.cursor).count() + usize::from(submit.is_some_and(|(_, c)| c));
    if raw.len() < 2 || cursor_count != 1 || (submit.is_some() && !raw.iter().any(|o| o.has_box)) {
        return None;
    }
    let cursor = raw
        .iter()
        .find(|o| o.cursor)
        .map(|o| o.num)
        .or_else(|| submit.map(|(n, _)| n));

    let other = raw.pop()?;
    if !is_other_option_label(&other.label) {
        return None;
    }
    let box_count = raw.iter().filter(|o| o.has_box).count();
    if raw.len() < 2 || (box_count != 0 && box_count != raw.len()) {
        return None;
    }
    let is_multi_select = box_count == raw.len();
    // In the `Ask <tabs> Submit` form, Enter toggles the option under the
    // cursor instead of moving to the next tab, so the Submit bytes of a
    // multi-select tab are not proved and it stays on the read-only card.
    if is_multi_select && is_ask_tab_bar {
        return None;
    }
    let options = raw
        .into_iter()
        .map(|o| RawQuestionOption {
            number: o.num,
            label: o.label,
            description: o.desc,
            is_checked: o.checked,
        })
        .collect();

    Some(RawQuestionForm {
        tabs,
        active_tab,
        question: question_text,
        options,
        other_option_number: Some(other.num),
        submit_option_number: submit.map(|(n, _)| n),
        is_multi_select,
        cursor_number: cursor,
        review: None,
    })
}

fn parse_box(slice: &[String], start: usize) -> Option<(String, usize)> {
    let first = trim_spaces(slice.get(start)?);
    let (body, next): (Vec<String>, usize) = if first.starts_with('┌') || first.starts_with('╭') {
        if !(first.ends_with('┐') || first.ends_with('╮')) {
            return None;
        }
        let close = ((start + 1)..slice.len()).find(|&i| {
            let t = trim_spaces(&slice[i]);
            t.starts_with('└') || t.starts_with('╰')
        })?;
        let close_trimmed = trim_spaces(&slice[close]);
        if !(close_trimmed.ends_with('┘') || close_trimmed.ends_with('╯')) || close <= start + 1 {
            return None;
        }
        let mut mid = Vec::new();
        for line in &slice[(start + 1)..close] {
            let t = trim_spaces(line);
            let inner = t.strip_prefix('│')?.strip_suffix('│')?;
            mid.push(trim_spaces(inner).to_owned());
        }
        (mid, close + 1)
    } else {
        let boxed = first.starts_with('│');
        let mut body = Vec::new();
        let mut count = 0usize;
        for line in &slice[start..] {
            let t = trim_spaces(line);
            let keep = if boxed {
                t.starts_with('│')
            } else {
                !t.is_empty() && parse_option(line).is_none()
            };
            if !keep {
                break;
            }
            let clean = if boxed {
                let after_left = t.strip_prefix('│').map_or(t, trim_spaces);
                after_left.strip_suffix('│').map_or(after_left, trim_spaces)
            } else {
                t
            };
            body.push(clean.to_owned());
            count += 1;
        }
        (body, start + count)
    };

    let mut text = String::new();
    for part in body {
        if part.is_empty() {
            continue;
        }
        if part.chars().any(is_box_char) {
            return None;
        }
        push_bounded(&mut text, &part, " ", ReaderLimits::MAX_TEXT_BYTES);
    }
    if text.is_empty() { None } else { Some((text, next)) }
}

fn parse_option(line: &str) -> Option<ParsedOption> {
    const CHECKS: &[(&str, bool)] = &[
        ("[ ] ", false),
        ("[x] ", true),
        ("[X] ", true),
        ("[✓] ", true),
        ("[✔] ", true),
        ("☐ ", false),
        ("☑ ", true),
    ];
    let stripped = line.trim_start_matches(' ');
    let (cursor, rest) = if let Some(after) = stripped.strip_prefix('❯') {
        (true, after.trim_start_matches(' '))
    } else {
        (false, stripped)
    };
    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 {
        return None;
    }
    let num: usize = rest[..digits_len].parse().ok()?;
    let after_dot = rest[digits_len..].strip_prefix(". ")?;
    let body = trim_spaces(after_dot);
    for &(prefix, checked) in CHECKS {
        if let Some(after) = body.strip_prefix(prefix) {
            return Some(ParsedOption {
                num,
                cursor,
                has_box: true,
                checked,
                label: clamp_utf8(trim_spaces(after), ReaderLimits::MAX_TEXT_BYTES).to_owned(),
            });
        }
    }
    Some(ParsedOption {
        num,
        cursor,
        has_box: false,
        checked: false,
        label: clamp_utf8(body, ReaderLimits::MAX_TEXT_BYTES).to_owned(),
    })
}

fn is_other_option_label(label: &str) -> bool {
    let lower = label.to_lowercase();
    matches!(
        lower.as_str(),
        "type something." | "type something" | "type something else." | "type something else"
    )
}

fn parse_single_question_header(line: &str) -> Option<&str> {
    let topic = trim_spaces(line).strip_prefix("Ask · ")?;
    let topic = trim_spaces(topic);
    if topic.is_empty() { None } else { Some(topic) }
}

/// Multi-question tab bar printed by Claude Code v2.1+ (`Ask  <tab1>  <tab2>  Submit`)
/// above a tabbed `AskUserQuestion` form whose footer carries `←/→ to switch`.
/// An answered tab ends with ` ✔` (`Ask  Tide time ✔   Weather   Submit`).
///
/// Requires at least two spaces after `Ask`, at least two spaces before `Submit`,
/// and at least two tab labels separated by runs of two or more spaces so
/// ordinary sentences like `Ask the user to click Submit` never match.
fn parse_ask_tabs(line: &str) -> Option<Vec<RawQuestionTab>> {
    parse_ask_tabs_with_active(line, None, false).map(|(tabs, _)| tabs)
}

fn parse_ask_tabs_block(
    lines: &[String],
    terminal_lines: &[TerminalLine],
    has_arrow_tab_switch: bool,
) -> Option<(Vec<RawQuestionTab>, Option<usize>, usize)> {
    let first = lines.first()?;
    if !trim_spaces(first).starts_with("Ask  ") {
        return None;
    }
    let first_runs = terminal_lines.first().map(|t| t.runs.as_slice());
    if let Some((tabs, active)) = parse_ask_tabs_with_active(first, first_runs, has_arrow_tab_switch) {
        return Some((tabs, active, 1));
    }
    let max_span = lines.len().min(3);
    for span in 2..=max_span {
        let cont = &lines[span - 1];
        if cont.is_empty() || is_border(cont) || parse_option(cont).is_some() || is_box_lead(cont) {
            break;
        }
        let (joined, runs) = join_wrapped_ask_header(&lines[..span], terminal_lines);
        if let Some((tabs, active)) = parse_ask_tabs_with_active(&joined, runs.as_deref(), has_arrow_tab_switch) {
            return Some((tabs, active, span));
        }
    }
    None
}

fn join_wrapped_ask_header(lines: &[String], terminal_lines: &[TerminalLine]) -> (String, Option<Vec<StyleRun>>) {
    let mut text = lines[0].trim_end_matches(' ').to_owned();
    let has_term = terminal_lines.len() >= lines.len();
    let mut runs = if has_term {
        let limit = text.len();
        terminal_lines[0]
            .runs
            .iter()
            .filter_map(|run| {
                let start = run.start.min(limit);
                let end = run.end.min(limit);
                (start < end).then(|| StyleRun {
                    start,
                    end,
                    fg: run.fg,
                    bg: run.bg,
                    attributes: run.attributes,
                    link_uri: run.link_uri.clone(),
                })
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };

    for (idx, line) in lines.iter().enumerate().skip(1) {
        let trimmed_start = line.trim_start_matches(' ');
        let lead = line.len() - trimmed_start.len();
        let pad_spaces = 2usize.saturating_sub(lead);
        for _ in 0..pad_spaces {
            text.push(' ');
        }
        let offset = text.len();
        text.push_str(line);
        if has_term {
            let limit = line.len();
            for run in &terminal_lines[idx].runs {
                let start = run.start.min(limit);
                let end = run.end.min(limit);
                if start < end {
                    runs.push(StyleRun {
                        start: offset + start,
                        end: offset + end,
                        fg: run.fg,
                        bg: run.bg,
                        attributes: run.attributes,
                        link_uri: run.link_uri.clone(),
                    });
                }
            }
        }
    }

    (text, has_term.then_some(runs))
}

fn parse_ask_tabs_with_active(
    line: &str,
    runs: Option<&[StyleRun]>,
    has_arrow_tab_switch: bool,
) -> Option<(Vec<RawQuestionTab>, Option<usize>)> {
    let trimmed_start = line.trim_start_matches(' ');
    let leading = line.len() - trimmed_start.len();
    let trimmed = trim_spaces(line);
    let after_ask = trimmed.strip_prefix("Ask  ")?;
    let middle = after_ask.strip_suffix("  Submit")?;
    let mid_offset = leading + "Ask  ".len();
    let submit_start = mid_offset + middle.len() + 2;
    let submit_end = submit_start + "Submit".len();

    let labels = split_multi_space_tabs_with_ranges(middle);
    if labels.len() < 2 {
        return None;
    }
    let mut tabs = Vec::with_capacity(labels.len().min(ReaderLimits::MAX_QUESTION_OPTIONS));
    let mut ranges = Vec::with_capacity(labels.len().min(ReaderLimits::MAX_QUESTION_OPTIONS));
    for (label, rel_start, rel_end) in labels.into_iter().take(ReaderLimits::MAX_QUESTION_OPTIONS) {
        let (title, is_answered) = label
            .strip_suffix(" ✔")
            .map_or((label, false), |title| (trim_spaces(title), true));
        let valid = !title.is_empty()
            && !title
                .chars()
                .any(|ch| matches!(ch, '❯' | '?' | '·' | '✔') || is_box_char(ch));
        if !valid {
            return None;
        }
        tabs.push(RawQuestionTab {
            title: clamp_utf8(title, ReaderLimits::MAX_TEXT_BYTES).to_owned(),
            is_answered,
        });
        ranges.push((mid_offset + rel_start, mid_offset + rel_end));
    }

    let active_tab = if has_arrow_tab_switch && let Some(line_runs) = runs {
        let mut active: Option<usize> = None;
        let mut active_count = 0usize;
        for (idx, &(start, end)) in ranges.iter().enumerate() {
            if span_has_inverse(line_runs, line.len(), start, end) {
                active = Some(idx);
                active_count += 1;
            }
        }
        if span_has_inverse(line_runs, line.len(), submit_start, submit_end) {
            active = Some(tabs.len());
            active_count += 1;
        }
        if active_count == 1 { active } else { None }
    } else {
        None
    };

    Some((tabs, active_tab))
}

fn span_has_inverse(runs: &[StyleRun], text_len: usize, start: usize, end: usize) -> bool {
    if start >= end || end > text_len {
        return false;
    }
    let mut saw_run = false;
    for run in runs {
        if run.end <= start || run.start >= end {
            continue;
        }
        saw_run = true;
        if !run.attributes.contains(CellAttributes::INVERSE) {
            return false;
        }
    }
    saw_run
}

fn split_multi_space_tabs_with_ranges(text: &str) -> Vec<(&str, usize, usize)> {
    let mut tabs = Vec::new();
    let mut start: Option<usize> = None;
    let mut space_run = 0usize;
    for (idx, ch) in text.char_indices() {
        if ch == ' ' {
            space_run += 1;
            if space_run == 2
                && let Some(seg_start) = start.take()
            {
                let raw_end = idx - 1;
                let trimmed = text[seg_start..raw_end].trim_end();
                if !trimmed.is_empty() {
                    tabs.push((trimmed, seg_start, seg_start + trimmed.len()));
                }
            }
        } else {
            if start.is_none() {
                start = Some(idx);
            }
            space_run = 0;
        }
    }
    if let Some(seg_start) = start {
        let trimmed = text[seg_start..].trim_end();
        if !trimmed.is_empty() {
            tabs.push((trimmed, seg_start, seg_start + trimmed.len()));
        }
    }
    tabs
}

fn is_question_header_line(line: &str, has_tab_switch_footer: bool) -> bool {
    parse_tabs(line).is_some()
        || parse_single_question_header(line).is_some()
        || (has_tab_switch_footer && parse_ask_tabs(line).is_some())
}

fn parse_tabs(line: &str) -> Option<Vec<RawQuestionTab>> {
    let t = trim_spaces(line);
    if !(t.contains('☐') || t.contains('☑') || t.contains('☒')) || parse_option(line).is_some() || is_box_lead(line)
    {
        return None;
    }
    let trimmed_arrows = t.trim_matches(['←', '→', ' ']);
    if !trimmed_arrows
        .chars()
        .next()
        .is_some_and(|ch| matches!(ch, '☐' | '☑' | '☒' | '✓' | '✔'))
    {
        return None;
    }
    let mut raw: Vec<(String, bool)> = Vec::new();
    for ch in trimmed_arrows.chars() {
        if matches!(ch, '☐' | '☑' | '☒' | '✓' | '✔') {
            if raw.len() > ReaderLimits::MAX_QUESTION_OPTIONS {
                break;
            }
            raw.push((String::new(), ch != '☐'));
        } else if let Some((title, _)) = raw.last_mut()
            && title.len() + ch.len_utf8() <= ReaderLimits::MAX_TEXT_BYTES
        {
            title.push(ch);
        }
    }
    let items: Vec<RawQuestionTab> = raw
        .into_iter()
        .map(|(title, is_answered)| RawQuestionTab {
            title: clamp_utf8(trim_spaces(&title), ReaderLimits::MAX_TEXT_BYTES).to_owned(),
            is_answered,
        })
        .filter(|tab| !tab.title.is_empty() && !tab.title.eq_ignore_ascii_case("submit"))
        .take(ReaderLimits::MAX_QUESTION_OPTIONS)
        .collect();
    if items.is_empty() { None } else { Some(items) }
}

fn is_box_lead(line: &str) -> bool {
    let t = trim_spaces(line);
    let lower = t.to_lowercase();
    t.chars().next().is_some_and(|ch| matches!(ch, '│' | '┌' | '╭'))
        && !lower.contains("welcome to claude")
        && !lower.contains("/help for help")
}

fn normalized(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn read_question_review(lines: &[String]) -> Option<RawQuestionReview> {
    let rows: Vec<&String> = lines
        .iter()
        .filter(|l| !normalized(l).is_empty() && !is_border(l))
        .collect();
    if rows.len() < 6 {
        return None;
    }
    let header = rows[0];
    if !trim_spaces(header).starts_with('←') || !normalized(header).ends_with("✔ Submit →") {
        return None;
    }
    let tabs = parse_tabs(header)?;
    if !tabs.iter().all(|t| t.is_answered) {
        return None;
    }
    let opt1 = parse_option(rows[rows.len() - 2]);
    let opt2 = parse_option(rows[rows.len() - 1]);
    if normalized(rows[1]) != "Review your answers"
        || !opt1.is_some_and(|o| o.num == 1 && o.label == "Submit answers")
        || !opt2.is_some_and(|o| o.num == 2 && o.label == "Cancel")
    {
        return None;
    }

    let mut answers: Vec<RawReviewAnswer> = Vec::new();
    for row in &rows[2..rows.len() - 2] {
        let text = normalized(row);
        if !row.starts_with(' ') {
            return None;
        }
        if let Some(q) = text.strip_prefix("● ") {
            if answers.last().is_some_and(|a| a.value.is_empty()) || answers.len() >= ReaderLimits::MAX_QUESTION_OPTIONS
            {
                return None;
            }
            answers.push(RawReviewAnswer {
                question: clamp_utf8(q, ReaderLimits::MAX_TEXT_BYTES).to_owned(),
                value: String::new(),
            });
        } else if let Some(val) = text.strip_prefix("→ ") {
            let last = answers.last_mut()?;
            if !last.value.is_empty() {
                return None;
            }
            clamp_utf8(val, ReaderLimits::MAX_TEXT_BYTES).clone_into(&mut last.value);
        } else {
            let last = answers.last_mut()?;
            if !row.starts_with("   ") {
                return None;
            }
            if last.value.is_empty() {
                push_bounded(&mut last.question, &text, " ", ReaderLimits::MAX_TEXT_BYTES);
            } else {
                push_bounded(&mut last.value, &text, " ", ReaderLimits::MAX_TEXT_BYTES);
            }
        }
    }

    if answers.len() == tabs.len() && answers.last().is_some_and(|a| !a.value.is_empty()) {
        Some(RawQuestionReview {
            tabs: tabs.into_iter().map(|t| t.title).collect(),
            answers,
        })
    } else {
        None
    }
}

/// Answer rows of the `Ask <tabs> Submit` review screen: one `<tab title>:  <answer>`
/// row for each tab, in tab order.
fn read_ask_question_review(lines: &[String], tabs: &[RawQuestionTab]) -> Option<RawQuestionReview> {
    let mut rows = lines.iter().map(|l| trim_spaces(l)).filter(|t| !t.is_empty());
    let mut answers = Vec::with_capacity(tabs.len());
    for tab in tabs {
        let value = normalized(rows.next()?.strip_prefix(tab.title.as_str())?.strip_prefix(':')?);
        if value.is_empty() {
            return None;
        }
        answers.push(RawReviewAnswer {
            question: tab.title.clone(),
            value: clamp_utf8(&value, ReaderLimits::MAX_TEXT_BYTES).to_owned(),
        });
    }
    if rows.next().is_some() {
        return None;
    }
    Some(RawQuestionReview {
        tabs: tabs.iter().map(|tab| tab.title.clone()).collect(),
        answers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_state_and_tabs_cut_at_max_question_options() {
        use std::fmt::Write as _;
        let mut header = String::from("← ");
        for idx in 0..(ReaderLimits::MAX_QUESTION_OPTIONS + 20) {
            let _ = write!(header, "☐ Tab{idx} ");
        }
        header.push('→');
        let tabs = parse_tabs(&header).expect("tabs must parse");
        assert_eq!(tabs.len(), ReaderLimits::MAX_QUESTION_OPTIONS);

        let opts: Vec<ParsedOption> = (1..=(ReaderLimits::MAX_QUESTION_OPTIONS + 20))
            .map(|num| ParsedOption {
                num,
                cursor: num == 1,
                has_box: false,
                checked: false,
                label: format!("Option {num}"),
            })
            .collect();
        let tail = vec![
            "Review your answers".to_owned(),
            "  ● Q1".to_owned(),
            "  ❯ 1. Option 1".to_owned(),
        ];
        let terminal_tail: Vec<TerminalLine> = tail.iter().map(|l| TerminalLine::from_raw(l)).collect();
        let state = build_review_state(&terminal_tail, &tail, 0, 0..1, 2, opts, false);
        let RawQuestionState::Parsed(form) = state else {
            panic!("expected parsed review state");
        };
        assert_eq!(form.options.len(), ReaderLimits::MAX_QUESTION_OPTIONS);
        assert_eq!(form.cursor_number, Some(1));
    }
}
