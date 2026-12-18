//! CONV-127 and CONV-128. A waiting group owns a question card. An open
//! group whose form the program drew completely owns a card with choices.
//! Any other open group keeps its read-only fallback and only ends the reply.

use super::codex_status::{MAX_DETAIL_ROWS, detail_rows, live_status_rows, status_text};
use super::codex_tool_rows::is_program_bold;
use crate::model::{AgentKind, DocumentLimits, PermissionPrompt, PermissionPromptKind};
use crate::reader::agent_common::TranscriptBuilder;
use crate::reader::agent_common::codex::{is_chromatic_color, locate_codex_composer_span};
use crate::reader::common::ActiveBlock;
use crate::reader::input::{CellAttributes, ReaderLimits, TerminalLine};
use crate::reader::raw::{RawBlock, RawBlockContent, RawQuestionForm, RawQuestionOption, RawQuestionState, RawStatus};
use crate::reader::timing::is_duration_token;
use crate::reader::wrap::str_display_width;

/// The whole group must fit in the mutable part of the Codex tail.
const TAIL_ROWS: usize = 80;

/// An incomplete preview can still become a long, valid queue. Keep it
/// mutable without replaying twice as many rows for ordinary replies.
pub(super) fn tail_margin(body: &[String]) -> usize {
    if body[body.len().saturating_sub(TAIL_ROWS)..]
        .iter()
        .any(|row| row.starts_with("? "))
    {
        TAIL_ROWS
    } else {
        40
    }
}

struct Previews {
    start: usize,
    questions: Vec<String>,
    program_colored: bool,
}

/// What a group does to the trailing prompt of an unknown kind.
#[derive(Clone, Copy, Default)]
pub(super) enum PromptEffect {
    #[default]
    Keep,
    /// A complete form outside a fence names the read-only prompt.
    Title(&'static str),
    /// A card with the choices of the form replaces the prompt.
    Replaced,
}

pub(super) struct QuestionTail {
    start: usize,
    after_activity: bool,
    waiting: Option<RawBlockContent>,
    status: Option<RawStatus>,
}

impl QuestionTail {
    pub fn waiting(terminal: &[TerminalLine], lines: &[String], end: usize) -> Option<Self> {
        let [.., header, count, hint] = lines.get(..end)? else {
            return None;
        };
        let box_start = locate_codex_composer_span(terminal, lines)?.box_start;
        if hint != "    shift+← to answer"
            || header != "• Queued follow-up inputs"
            || !box_follows(terminal, lines, end, box_start)
        {
            return None;
        }
        let (count, seconds_left) = parse_count(count)?;
        let Some(Previews {
            start,
            questions,
            program_colored,
        }) = Self::previews(terminal, lines, end - 3, end, count, lines.get(box_start)?)
        else {
            return Self::terminal_only(terminal, lines, end, count);
        };
        Some(Self {
            start,
            // Tool output is indented, so previews in the program's question
            // color at the row start can follow a closed tool result.
            after_activity: program_colored,
            waiting: Some(RawBlockContent::Question(RawQuestionState::Queued {
                questions,
                seconds_left,
            })),
            status: None,
        })
    }

    // An activity update can displace the preview. Require the program's
    // styled keys as well as a colored counter. The notice must not
    // take over the input field or change how Stop handles Escape.
    fn terminal_only(terminal: &[TerminalLine], lines: &[String], end: usize, count: usize) -> Option<Self> {
        let queue = end.checked_sub(3)?;
        let [header, counter, hint] = terminal.get(queue..end)? else {
            return None;
        };
        let start = standalone_activity(terminal, lines, queue, end)?;
        let label = lines[end - 2].strip_prefix("  ? ")?.split(" · ").next()?;
        let offset = "  ? ".len();
        if [header, counter, hint].iter().any(|line| line.has_links())
            || !is_program_bold(hint, 4, "    shift+←".len())
            || !counter
                .runs
                .iter()
                .any(|run| run.start <= offset && run.end >= offset + label.len() && is_chromatic_color(run.fg))
        {
            return None;
        }
        Some(Self {
            start,
            after_activity: true,
            waiting: Some(RawBlockContent::QuestionsWaiting(u8::try_from(count).ok()?)),
            status: status_text(lines, start),
        })
    }

    pub fn opened(
        kind: AgentKind,
        terminal: &[TerminalLine],
        lines: &[String],
        end: usize,
        trailing: Option<&(usize, PermissionPrompt)>,
    ) -> Option<Self> {
        let &(header, ref prompt) = trailing?;
        let code = prompt.code.as_ref()?;
        if kind != AgentKind::Codex || prompt.kind != PermissionPromptKind::Unknown || code.truncated {
            return None;
        }
        // A group of several questions shows `N of M` above the question.
        // A single question leaves that row empty and has no next hint.
        let counted = lines
            .get(header)?
            .strip_prefix("  ")?
            .split_once(" of ")
            .and_then(|(position, count)| Some((usize::from(decimal(position)?), usize::from(decimal(count)?))));
        let (position, count, question_row, footer) = match counted {
            Some((position, count)) => (position.checked_sub(1)?, count, header + 1, SUBMIT_FOOTER),
            None => (0, 1, header, SINGLE_SUBMIT_FOOTER),
        };
        let queue = question_row.checked_sub(3)?;
        if queue >= end
            || lines[queue] != "• Queued follow-up inputs"
            || !lines[queue + 1..header].iter().all(String::is_empty)
            || count > DocumentLimits::MAX_QUESTION_TABS
            || position >= count
        {
            return None;
        }

        // Suppress only the form already preserved by the fallback card.
        // Truncated or edited card text cannot account for the original rows.
        let last = lines.iter().rposition(|line| !line.is_empty())?;
        if !lines
            .get(header..=last)?
            .iter()
            .map(String::as_str)
            .eq(code.text.lines())
        {
            return None;
        }
        let menu = lines.get(question_row..last)?;
        let (question, options) = menu.split_at(menu.iter().position(String::is_empty)?);
        if question.is_empty()
            || question
                .iter()
                .any(|row| !row.starts_with("  ") || row.trim().is_empty())
            || lines[last] != footer
            || !has_choices(options)
        {
            return None;
        }

        // An older, unrelated preview can sit above a genuine form. Only
        // hide the preview when its active question matches the form.
        let (start, after_activity) = match Self::previews(terminal, lines, queue, last + 1, count, "") {
            Some(Previews { start, questions, .. }) if same_question(question, &questions[position]) => (start, false),
            Some(_) => (queue, false),
            None => standalone_activity(terminal, lines, queue, last + 1).map_or((queue, false), |idx| (idx, true)),
        };
        let form = choice_form(
            terminal,
            question_row,
            question,
            &options[1..options.len() - 1],
            last,
            (position + 1, count),
        );
        Some(Self {
            start,
            after_activity,
            waiting: form.map(|form| RawBlockContent::Question(RawQuestionState::Parsed(form))),
            status: None,
        })
    }

    fn previews(
        terminal: &[TerminalLine],
        lines: &[String],
        queue: usize,
        tail_end: usize,
        count: usize,
        input_rule: &str,
    ) -> Option<Previews> {
        let base = tail_end.saturating_sub(TAIL_ROWS);
        let mut rows = lines.get(base..queue)?;
        let mut preview = take_paragraph(&mut rows)?;
        let preview_start = base + rows.len();
        if activity_rows(terminal, lines, preview_start, input_rule) == Some(preview.len()) {
            preview = take_paragraph(&mut rows)?;
        }

        let mut questions = Vec::with_capacity(count);
        let mut program_colored = true;
        for index in 0..count {
            if index > 0 {
                preview = take_paragraph(&mut rows)?;
            }
            if preview.first()?.starts_with("  • ") {
                if !is_choice_list(preview) {
                    return None;
                }
                preview = take_paragraph(&mut rows)?;
            }
            questions.push(question_text(preview)?);
            program_colored &= terminal.get(base + rows.len()).is_some_and(is_program_question_row);
        }
        let start = base + rows.len();
        // A further preview or its choices contradict the count. At a cut
        // boundary the start of the group cannot be proved.
        let before = take_paragraph(&mut rows)?;
        if before
            .first()
            .is_some_and(|row| row.starts_with("? ") || row.starts_with("  • "))
        {
            return None;
        }
        questions.reverse();
        Some(Previews {
            start,
            questions,
            program_colored,
        })
    }

    /// The forward pass knows whether the preceding marker is a turn,
    /// including a submitted person band, or part of a tool or code fence.
    pub fn matches(&self, idx: usize, builder: &TranscriptBuilder<'_, '_>, base: u64) -> bool {
        idx == self.start
            && builder.saw_marker
            && builder.blocks.len() + usize::from(builder.active.is_some()) < ReaderLimits::MAX_BLOCKS
            && match &builder.active {
                Some(ActiveBlock::Prose { in_fence: None, .. }) => {
                    builder.active_start_line().is_some_and(|line| line >= base)
                }
                Some(ActiveBlock::Tool { closed: true, .. } | ActiveBlock::Result { .. }) => self.after_activity,
                None => match builder.blocks.last().map(|b| &b.content) {
                    Some(RawBlockContent::Person { .. }) => true,
                    Some(
                        RawBlockContent::Tool { .. }
                        | RawBlockContent::Divider(_)
                        | RawBlockContent::QuestionsWaiting(_),
                    ) => self.after_activity,
                    _ => false,
                },
                _ => false,
            }
    }

    /// Only a complete form outside a fence can name or replace the read-only prompt.
    pub fn append(&self, builder: &mut TranscriptBuilder<'_, '_>, base: u64) -> PromptEffect {
        builder.flush();
        // A count notice keeps the proved status row, so Stop and Escape keep
        // their usual path. A card owns the input field instead.
        builder.latest_status.clone_from(&self.status);
        if let Some(waiting) = &self.waiting {
            builder.blocks.push(RawBlock {
                id: base.saturating_add(self.start as u64),
                content: waiting.clone(),
            });
            if matches!(waiting, RawBlockContent::Question(RawQuestionState::Parsed(_))) {
                PromptEffect::Replaced
            } else {
                PromptEffect::Keep
            }
        } else {
            PromptEffect::Title(PermissionPrompt::TERMINAL_QUESTION_TITLE)
        }
    }
}

// No preview to match. Keep the entire earlier paragraph, including
// tool summaries, and remove only a single proved status and its gap.
fn standalone_activity(terminal: &[TerminalLine], lines: &[String], queue: usize, end: usize) -> Option<usize> {
    let gap = terminal.get(queue.checked_sub(1)?)?;
    let start = (2..=2 + MAX_DETAIL_ROWS)
        .filter_map(|rows| queue.checked_sub(rows))
        .find(|&start| live_status_rows(terminal, lines, start, queue - 1) == Some(queue - 1 - start))?;
    let base = end.saturating_sub(TAIL_ROWS);
    let mut earlier = lines.get(base..start)?;
    let before = take_paragraph(&mut earlier)?;
    if (base > 0 && earlier.is_empty())
        || !gap.text.trim_end().is_empty()
        || gap.has_links()
        || before
            .iter()
            .any(|line| line.starts_with("? ") || line.starts_with("  • "))
    {
        return None;
    }
    Some(start)
}

/// The live activity is one status row with its dim detail rows, for
/// example `• Compacting context (…)` with `  └ Making room to continue.`.
/// Return the number of rows from `start`.
fn activity_rows(terminal: &[TerminalLine], lines: &[String], start: usize, input_rule: &str) -> Option<usize> {
    if !is_working(terminal, lines, start, start + 1, input_rule) {
        return None;
    }
    Some(1 + detail_rows(terminal, lines, start + 1, lines.len()))
}

/// Codex draws the first row of a question preview in one chromatic color
/// from the first column. The runs must cover the whole text, so a row cut
/// at the run limit gives no proof.
fn is_program_question_row(line: &TerminalLine) -> bool {
    let text_end = line.text.trim_end().len();
    let mut covered = 0;
    for run in line.runs.iter().take_while(|run| run.start < text_end) {
        if run.start != covered || run.link_uri.is_some() || !is_chromatic_color(run.fg) {
            return false;
        }
        covered = run.end;
    }
    text_end > 0 && covered >= text_end
}

fn same_question(rows: &[String], preview: &str) -> bool {
    rows.iter().all(|row| row.starts_with("  "))
        && rows
            .iter()
            .flat_map(|row| row.split_whitespace())
            .eq(preview.split_whitespace())
}

const SUBMIT_FOOTER: &str = "  enter submit   ^] skip   shift+→ main prompt   shift+← next question";
const SINGLE_SUBMIT_FOOTER: &str = "  enter submit   ^] skip   shift+→ main prompt";

fn has_choices(rows: &[String]) -> bool {
    let [gap, choices @ .., blank] = rows else { return false };
    if !gap.is_empty() || !blank.is_empty() || choices.len() < 2 {
        return false;
    }
    let mut selected = 0;
    for (index, line) in choices.iter().enumerate() {
        let option = if let Some(option) = line.strip_prefix("  › ") {
            selected += 1;
            option
        } else if let Some(option) = line.strip_prefix("    ") {
            option
        } else {
            return false;
        };
        let Some((number, label)) = option.split_once(". ") else {
            return false;
        };
        if decimal(number).map(usize::from) != Some(index + 1) || label.trim().is_empty() {
            return false;
        }
    }
    selected == 1
}

/// The label of the last row. Codex adds it to each form for a typed answer.
const OTHER_LABEL: &str = "Other";

/// Read the choices of an open form for a card (CONV-128). A digit selects
/// and submits a listed choice only while the selection is on a listed
/// choice: on the `Other` row Codex takes a digit as typed text. The card
/// therefore needs the selection that the program draws in bold reverse
/// video, the bold `enter` key of the footer and an unedited `Other` row.
/// Any other form stays in the read-only prompt.
fn choice_form(
    terminal: &[TerminalLine],
    question_row: usize,
    question: &[String],
    choices: &[String],
    footer_row: usize,
    position: (usize, usize),
) -> Option<RawQuestionForm> {
    let first_choice = question_row + question.len() + 1;
    let rows = terminal.get(question_row..=footer_row)?;
    if rows.iter().any(TerminalLine::has_links)
        || !is_program_bold(terminal.get(footer_row)?, 2, 2 + "enter".len())
        || choices.len() > 9
    {
        return None;
    }
    let (other, listed) = choices.split_last()?;
    let mut cursor_number = None;
    let mut options = Vec::with_capacity(listed.len());
    for (index, row) in listed.iter().enumerate() {
        let number = index + 1;
        let text = match row.strip_prefix("  › ") {
            Some(text) if is_program_selection(terminal.get(first_choice + index)?) => {
                cursor_number = Some(number);
                text
            }
            Some(_) => return None,
            None => row.strip_prefix("    ")?,
        };
        let label = text.split_once(". ")?.1.trim_end();
        if label.len() > ReaderLimits::MAX_TEXT_BYTES {
            return None;
        }
        options.push(RawQuestionOption {
            number,
            label: label.to_owned(),
            description: String::new(),
            is_checked: false,
        });
    }
    let other_label = other.strip_prefix("    ")?.split_once(". ")?.1;
    let question = question.iter().map(|row| row.trim()).collect::<Vec<_>>().join(" ");
    if cursor_number.is_none() || other_label != OTHER_LABEL || question.len() > ReaderLimits::MAX_TEXT_BYTES {
        return None;
    }
    Some(RawQuestionForm {
        tabs: Vec::new(),
        active_tab: None,
        question,
        options,
        // A typed answer needs several keys that have no proof at program
        // speed, so the card offers the listed choices only.
        other_option_number: None,
        submit_option_number: None,
        is_multi_select: false,
        cursor_number,
        review: None,
        position: Some(position),
    })
}

/// Codex draws the selected row of a form in bold reverse video.
fn is_program_selection(line: &TerminalLine) -> bool {
    let marker = "  ".len();
    line.has_ansi()
        && line.runs.iter().any(|run| {
            run.start <= marker
                && run.end > marker
                && run.link_uri.is_none()
                && run.attributes.contains(CellAttributes::BOLD | CellAttributes::INVERSE)
        })
}

fn parse_count(row: &str) -> Option<(usize, Option<u16>)> {
    let row = row.strip_prefix("  ? ")?;
    let (label, seconds_left) = if let Some((label, timer)) = row.split_once(" · ") {
        (label, Some(decimal(timer.strip_suffix('s')?)?))
    } else {
        (row, None)
    };
    let (digits, unit) = label.split_once(' ')?;
    let count = usize::from(decimal(digits)?);
    let expected = if count == 1 { "question" } else { "questions" };
    (count > 0 && count <= DocumentLimits::MAX_QUESTION_TABS && unit == expected).then_some((count, seconds_left))
}

fn decimal(value: &str) -> Option<u16> {
    if !value.bytes().all(|b| b.is_ascii_digit()) || (value.len() > 1 && value.starts_with('0')) {
        return None;
    }
    value.parse().ok()
}

pub(super) fn is_working(
    terminal: &[TerminalLine],
    lines: &[String],
    index: usize,
    end: usize,
    input_rule: &str,
) -> bool {
    const HINT: &str = "esc to interrupt)";
    let row = without_terminal_note(&lines[index]);
    let Some(text) = row.strip_prefix(['•', '◦']).and_then(|s| s.strip_prefix(' ')) else {
        return false;
    };
    // A redraw can change or pad the activity label. Match the final clock,
    // even when the label itself contains parentheses.
    let Some((label, clock)) = text.rsplit_once(" (") else {
        return false;
    };
    let Some((duration, hint)) = clock.split_once(" • ") else {
        return false;
    };
    if !is_duration_token(duration)
        || !label.starts_with(char::is_alphabetic)
        || label.contains(char::is_control)
        || terminal[index].has_links()
        || super::codex_tool_header(text, &terminal[index], lines, index, end).is_some()
    {
        return false;
    }
    // Narrow terminals shorten the status to the width of the box.
    hint == HINT
        || hint.strip_suffix('…').is_some_and(|visible| {
            visible.starts_with("esc to ")
                && visible.len() < HINT.len()
                && HINT.starts_with(visible)
                && input_rule.chars().all(|ch| ch == '─')
                && str_display_width(row) == input_rule.chars().count()
        })
}

/// Codex 0.178 leaves one empty row between the queue and the input box.
/// The tail of the body ends above that row.
fn box_follows(terminal: &[TerminalLine], lines: &[String], end: usize, box_start: usize) -> bool {
    box_start == end
        || (box_start == end + 1
            && lines.get(end).is_some_and(|row| row.trim().is_empty())
            && terminal
                .get(end)
                .is_some_and(|row| row.text.trim().is_empty() && !row.has_links()))
}

/// Codex 0.178 can add its background terminals after the interrupt hint:
/// `(9s • esc to interrupt) · 1 background terminal running · /ps to view ·
/// /stop to close`. A narrow box cuts the note and ends it in `…`. Return
/// the status without a complete or cut note. Any other text stays.
pub(super) fn without_terminal_note(row: &str) -> &str {
    const END: &str = "esc to interrupt)";
    const ONE: &str = "background terminal running · /ps to view · /stop to close";
    const MANY: &str = "background terminals running · /ps to view · /stop to close";
    let Some(at) = row.rfind("esc to interrupt) · ") else {
        return row;
    };
    let (status, note) = row.split_at(at + END.len());
    let Some((count, text)) = note.strip_prefix(" · ").and_then(|note| note.split_once(' ')) else {
        return row;
    };
    let full = match decimal(count) {
        Some(1) => ONE,
        Some(2..) => MANY,
        _ => return row,
    };
    if text == full || text.strip_suffix('…').is_some_and(|cut| full.starts_with(cut)) {
        status
    } else {
        row
    }
}

/// Each preview, choice list and status line ends in a blank separator.
fn take_paragraph<'a>(rows: &mut &'a [String]) -> Option<&'a [String]> {
    let (gap, body) = rows.split_last()?;
    if !gap.is_empty() {
        return None;
    }
    let start = body.iter().rposition(String::is_empty).map_or(0, |i| i + 1);
    let (before, paragraph) = body.split_at(start);
    *rows = before;
    (!paragraph.is_empty()).then_some(paragraph)
}

fn is_choice_list(rows: &[String]) -> bool {
    rows.iter().all(|row| {
        row.strip_prefix("  • ")
            .or_else(|| row.strip_prefix("    "))
            .is_some_and(|text| !text.trim().is_empty())
    })
}

fn question_text(rows: &[String]) -> Option<String> {
    let (first, rest) = rows.split_first()?;
    let text = first.strip_prefix("? ")?;
    if text.trim().is_empty() || text.len() > ReaderLimits::MAX_TEXT_BYTES {
        return None;
    }
    let mut question = text.to_owned();
    for row in rest {
        let part = row.strip_prefix("  ")?;
        if part.is_empty()
            || part.starts_with([' ', '•', '└', '↳'])
            || question.len() + 1 + part.len() > ReaderLimits::MAX_TEXT_BYTES
        {
            return None;
        }
        question.push(' ');
        question.push_str(part);
    }
    Some(question)
}
