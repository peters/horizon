//! Interactive trailing question card and answer-review parser for Claude Code.

use super::form_rows::{FormFooter, FormRows, read_form_rows, rule_above_form};
use super::{ends_earlier_form, is_result_hook};
use crate::QuestionFocus;
use crate::reader::common::{STATUS_GLYPHS, is_border, trim_spaces};
use crate::reader::input::{CellAttributes, ReaderLimits, TerminalLine, clamp_utf8, push_bounded};
use crate::reader::raw::{
    RawQuestionForm, RawQuestionOption, RawQuestionReview, RawQuestionState, RawQuestionTab, RawReviewAnswer,
    is_review_options,
};

pub(super) fn is_box_char(ch: char) -> bool {
    matches!(ch, '│' | '┌' | '┐' | '└' | '┘' | '╭' | '╮' | '╰' | '╯')
}

/// A question has at least two choices and the row for the person's own answer.
const LEAST_ROWS_WITH_OWN_ANSWER: usize = 3;

pub(super) struct ParsedOption {
    pub(super) num: usize,
    pub(super) cursor: bool,
    pub(super) has_box: bool,
    pub(super) checked: bool,
    pub(super) label: String,
}

/// Extract a trailing interactive question card from `lines`, returning its
/// starting line index and parsed (or fallback) state.
#[must_use]
pub(crate) fn extract_trailing_question(
    terminal_slice: &[TerminalLine],
    lines: &[String],
) -> Option<(usize, RawQuestionState)> {
    let last_idx = lines.iter().rposition(|l| !l.is_empty() && !is_border(l))?;
    let footer = FormFooter::read(lines, last_idx);
    let keys = footer.text.as_str();
    if keys.contains("? for shortcuts") {
        return None;
    }

    let mut tail_start = question_tail_start(lines, last_idx);
    if tail_start > last_idx {
        return None;
    }
    let cursor = lines[tail_start..=last_idx]
        .iter()
        .rposition(|line| has_form_cursor(line));
    if let Some(rule) = cursor.and_then(|cursor| {
        rule_above_form(&lines[tail_start..], cursor, |line| {
            parse_option(line).is_some() || is_submit_row_with_cursor(line)
        })
    }) {
        tail_start += rule;
    }
    let tail = &lines[tail_start..=last_idx];
    let terminal_tail = &terminal_slice[tail_start..=last_idx];

    let first_box = tail.iter().position(|l| is_box_lead(l));
    let first_opt = tail.iter().position(|l| parse_option(l).is_some());
    let opts: Vec<ParsedOption> = tail.iter().filter_map(|l| parse_option(l)).collect();
    let has_footer = keys.contains("esc to cancel")
        || (keys.contains("to select") && (keys.contains("to navigate") || keys.contains("to confirm")));
    // On the own-answer row and on the Submit row the footer names Enter in
    // another way and does not name the keys that switch between questions.
    let has_typed_row_footer = keys.contains("to navigate")
        && keys.contains("esc to cancel")
        && (keys.contains("enter to confirm") || keys.contains("enter to submit"));
    let has_arrow_tab_switch = has_typed_row_footer || keys.contains("←/→ to switch");
    let has_tab_switch_footer = has_arrow_tab_switch || keys.contains("tab to switch");
    let unclosed_box = first_box.is_some_and(|i| {
        let lead = trim_spaces(&tail[i]).chars().next().unwrap_or(' ');
        matches!(lead, '┌' | '╭')
            && !tail[i].contains('┬')
            && !tail[i + 1..]
                .iter()
                .any(|l| matches!(trim_spaces(l).chars().next().unwrap_or(' '), '└' | '╰'))
    });
    let has_other = opts.iter().any(|o| is_other_option_label(&o.label));
    let review = if opts.len() == 2 && is_review_options(&opts[0].label, &opts[1].label) {
        tail.iter()
            .rposition(|l| {
                trim_spaces(l) == "Review your answers" || (has_tab_switch_footer && is_answered_ask_header(l))
            })
            .or_else(|| unanswered_review_header(&tail[..first_opt?], has_tab_switch_footer))
    } else {
        None
    };

    let has_cursor = opts.iter().any(|o| o.cursor);
    // A numbered list and a table in a reply have the same characters as a form in a box. Only a form has a cursor
    // or a footer with its keys.
    let looks_like_question = review.is_some()
        || (first_box.is_some() && !opts.is_empty() && (has_cursor || has_footer))
        || (unclosed_box && (has_cursor || has_footer))
        || (has_cursor && (has_other || has_footer))
        || (has_footer && !opts.is_empty() && tail.iter().any(|line| is_submit_row_with_cursor(line)));
    if !looks_like_question {
        return None;
    }

    let start = question_start_in_tail(tail, first_box, first_opt, review, has_tab_switch_footer);
    if let (Some(rev_idx), Some(first_o)) = (review, first_opt)
        && rev_idx < first_o
    {
        return Some((
            tail_start + start,
            build_review_state(terminal_tail, tail, start, rev_idx, first_o, opts, has_arrow_tab_switch),
        ));
    }

    let footer_row = footer.start.checked_sub(tail_start + start);
    if has_footer
        && let Some(footer_row) = footer_row
        && let Some(form) = parse_strict(
            &terminal_tail[start..],
            &tail[start..],
            (footer_row, &footer),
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

fn has_form_cursor(line: &str) -> bool {
    parse_option(line).is_some_and(|option| option.cursor) || is_submit_row_with_cursor(line)
}

/// The `Submit` or `Next` row of a multi-select form with the cursor on it.
fn is_submit_row_with_cursor(line: &str) -> bool {
    trim_spaces(line)
        .strip_prefix('❯')
        .is_some_and(|label| matches!(trim_spaces(label), "Submit" | "Next"))
}

fn follows_checkbox_row(above: &[String]) -> bool {
    above
        .iter()
        .rfind(|line| !line.is_empty())
        .and_then(|line| parse_option(line))
        .is_some_and(|option| option.has_box)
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
                || ends_earlier_form(&lines[..=last_idx], i)
                || ((t == "❯" || s.starts_with("❯ "))
                    && parse_option(s).is_none()
                    && !(is_submit_row_with_cursor(s) && follows_checkbox_row(&lines[..i])))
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
    let question_idx = first_opt.map(|o| {
        let last_non_empty = (0..o).rev().find(|&i| !tail[i].is_empty());
        last_non_empty.map_or(o, |e| {
            let mut cur = e;
            while cur > 0 {
                let prev = cur - 1;
                if !tail[prev].is_empty()
                    && !is_question_header_line(&tail[prev], has_tab_switch_footer)
                    && !is_border(&tail[prev])
                {
                    cur = prev;
                } else {
                    break;
                }
            }
            if !tail[e].is_empty() && !is_question_header_line(&tail[e], has_tab_switch_footer) && !is_border(&tail[e])
            {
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
            } else if !tail[i].is_empty() && !is_question_header_line(&tail[i], has_tab_switch_footer) {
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
    rev_idx: usize,
    first_o: usize,
    opts: Vec<ParsedOption>,
    has_arrow_tab_switch: bool,
) -> RawQuestionState {
    let mut summary = String::new();
    for line in &tail[(rev_idx + 1)..first_o] {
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
    let (ask_tabs, active_tab) =
        parse_ask_tabs_with_active(&tail[rev_idx], terminal_tail.get(rev_idx), has_arrow_tab_switch).map_or_else(
            || (Vec::new(), None),
            |(tabs, active)| {
                let review_active = active.filter(|&idx| idx == tabs.len());
                (tabs, review_active)
            },
        );
    let confirmed = if let Some(topic) = parse_single_question_header(&tail[rev_idx]) {
        read_single_question_review(&tail[(rev_idx + 1)..first_o], topic)
    } else if ask_tabs.is_empty() {
        read_question_review(&tail[start..])
    } else {
        read_ask_question_review(&tail[(rev_idx + 1)..first_o], &ask_tabs)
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
        focus: QuestionFocus::Choice,
        has_hidden_options: false,
        review: confirmed,
    })
}

struct StrictHeader {
    tabs: Vec<RawQuestionTab>,
    active_tab: Option<usize>,
    /// The form starts with the `Ask` row of Claude Code 2.1.
    has_ask_row: bool,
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
        .and_then(|line| parse_ask_tabs_with_active(line, terminal_slice.get(first_idx), has_arrow_tab_switch));
    let has_ask_tabs = ask_tabs.is_some();
    let (tabs, active_tab) = match ask_tabs {
        Some((tabs, active)) => {
            let valid_active = active.filter(|&idx| idx < tabs.len());
            (tabs, valid_active)
        }
        None => (first_line.and_then(|line| parse_tabs(line)).unwrap_or_default(), None),
    };
    let has_single_header = tabs.is_empty()
        && slice
            .get(first_idx)
            .is_some_and(|line| parse_single_question_header(line).is_some());
    let box_start = if tabs.is_empty() && !has_single_header {
        first_idx
    } else {
        slice
            .get(first_idx + 1..)
            .and_then(|rest| rest.iter().position(|l| !l.is_empty()).map(|rel| first_idx + 1 + rel))
            .unwrap_or(slice.len())
    };
    StrictHeader {
        tabs,
        active_tab,
        has_ask_row: has_ask_tabs || has_single_header,
        box_start,
    }
}

fn parse_strict(
    terminal_slice: &[TerminalLine],
    slice: &[String],
    (footer_idx, footer): (usize, &FormFooter),
    has_tab_switch_footer: bool,
    has_arrow_tab_switch: bool,
) -> Option<RawQuestionForm> {
    let StrictHeader {
        tabs,
        active_tab,
        has_ask_row,
        box_start,
    } = parse_strict_header(terminal_slice, slice, has_tab_switch_footer, has_arrow_tab_switch);
    let (question_text, box_next) = parse_box(slice, box_start)?;
    if footer_idx <= box_next {
        return None;
    }

    let FormRows {
        options: mut raw,
        submit,
        is_shortened,
    } = read_form_rows(&slice[box_next..footer_idx])?;
    let submit_has_cursor = submit.is_some_and(|(_, has_cursor)| has_cursor);
    let is_multi_select = raw.first().is_some_and(|row| row.has_box);
    let is_scrolled = raw.first().is_some_and(|row| row.num > 1);
    let cursor_count = raw.iter().filter(|o| o.cursor).count() + usize::from(submit_has_cursor);
    let least_rows = if is_shortened { 1 } else { 2 };
    if raw.len() < least_rows
        || cursor_count != 1
        || (submit.is_some() && !raw.iter().any(|o| o.has_box))
        || (is_scrolled && !is_shortened)
    {
        return None;
    }
    // These rows have no `Type something` row that proves the form. The first and the last row of the program do.
    let is_open_ask_form = has_ask_row && (footer.has_question_keys() || submit_has_cursor);
    if is_shortened && !is_open_ask_form {
        return None;
    }
    // The key of a choice is its place in the list, so a list must start with the first choice. The Submit key of a
    // shortened multi-select scrolls the list, so its choices cannot be sent from a card.
    if is_shortened && (is_scrolled || is_multi_select) {
        return Some(form_without_choices(question_text, tabs));
    }
    let cursor = raw
        .iter()
        .find(|o| o.cursor)
        .map(|o| o.num)
        .or_else(|| submit.map(|(n, _)| n));

    let last_has_cursor = raw.last().is_some_and(|row| row.cursor);
    // A typed own answer replaces the `Type something` label. It is then one
    // more option. Its digit gives that answer again, and in a multi-select it
    // switches the tick on and off. In a single select with the cursor on it,
    // each key is text of the answer, so a card has nothing to offer.
    let other_number = match raw.last() {
        Some(last) if is_other_option_label(&last.label) => raw.pop().map(|other| other.num),
        Some(last) if is_multi_select && last.has_box && submit.is_some() => None,
        Some(_) if is_shortened => None,
        Some(last) if is_open_ask_form && raw.len() >= LEAST_ROWS_WITH_OWN_ANSWER && !last.cursor => None,
        _ => return None,
    };
    let own_answer_has_cursor = last_has_cursor && (other_number.is_some() || !is_shortened);
    let box_count = raw.iter().filter(|o| o.has_box).count();
    if raw.len() < least_rows || (box_count != 0 && box_count != raw.len()) {
        return None;
    }
    let focus = if submit_has_cursor {
        QuestionFocus::Submit
    } else if own_answer_has_cursor {
        QuestionFocus::OwnAnswer
    } else {
        QuestionFocus::Choice
    };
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
        other_option_number: other_number,
        submit_option_number: submit.map(|(n, _)| n),
        is_multi_select,
        cursor_number: cursor,
        focus,
        has_hidden_options: is_shortened,
        review: None,
    })
}

/// A form with a question that can be read and choices that a card cannot offer.
fn form_without_choices(question: String, tabs: Vec<RawQuestionTab>) -> RawQuestionForm {
    RawQuestionForm {
        tabs,
        active_tab: None,
        question,
        options: Vec::new(),
        other_option_number: None,
        submit_option_number: None,
        is_multi_select: false,
        cursor_number: None,
        focus: QuestionFocus::Choice,
        has_hidden_options: true,
        review: None,
    }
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

/// Read one numbered row. In a shortened form an arrow has the place of the cursor when more choices follow there.
pub(super) fn parse_option(line: &str) -> Option<ParsedOption> {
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
        (
            false,
            stripped
                .strip_prefix(['↑', '↓'])
                .map_or(stripped, |after| after.trim_start_matches(' ')),
        )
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

fn parse_ask_tabs_with_active(
    line: &str,
    terminal_line: Option<&TerminalLine>,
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

    let active_tab = if has_arrow_tab_switch && let Some(term_line) = terminal_line {
        let mut active: Option<usize> = None;
        let mut active_count = 0usize;
        for (idx, &(start, end)) in ranges.iter().enumerate() {
            if span_has_inverse(term_line, start, end) {
                active = Some(idx);
                active_count += 1;
            }
        }
        if span_has_inverse(term_line, submit_start, submit_end) {
            active = Some(tabs.len());
            active_count += 1;
        }
        if active_count == 1 { active } else { None }
    } else {
        None
    };

    Some((tabs, active_tab))
}

fn span_has_inverse(term_line: &TerminalLine, start: usize, end: usize) -> bool {
    if start >= end || end > term_line.text.len() {
        return false;
    }
    let mut saw_run = false;
    for run in &term_line.runs {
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

fn is_answered_ask_header(line: &str) -> bool {
    parse_ask_tabs(line).is_some_and(|tabs| tabs.iter().all(|tab| tab.is_answered))
}

/// The header of a review page with a question that has no answer. The header
/// alone is the same as that of an open question, so each question must also
/// have its answer row below the header.
fn unanswered_review_header(above_options: &[String], has_tab_switch_footer: bool) -> Option<usize> {
    (0..above_options.len()).rev().find(|&header| {
        let rows = &above_options[header + 1..];
        match parse_single_question_header(&above_options[header]) {
            Some(topic) => read_single_question_review(rows, topic).is_some(),
            None => {
                has_tab_switch_footer
                    && parse_ask_tabs(&above_options[header])
                        .is_some_and(|tabs| read_ask_question_review(rows, &tabs).is_some())
            }
        }
    })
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

/// The review page of one question: its only row is `<topic>:  <answer>`.
fn read_single_question_review(lines: &[String], topic: &str) -> Option<RawQuestionReview> {
    let tab = RawQuestionTab {
        title: topic.to_owned(),
        is_answered: false,
    };
    let review = read_ask_question_review(lines, &[tab])?;
    Some(RawQuestionReview {
        tabs: Vec::new(),
        ..review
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
        let state = build_review_state(&terminal_tail, &tail, 0, 0, 2, opts, false);
        let RawQuestionState::Parsed(form) = state else {
            panic!("expected parsed review state");
        };
        assert_eq!(form.options.len(), ReaderLimits::MAX_QUESTION_OPTIONS);
        assert_eq!(form.cursor_number, Some(1));
    }
}
