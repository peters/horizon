//! In-progress block assembly shared across conversation readers.

use crate::AgentKind;

use super::common::{
    PrefixKind, cut_line_prefix, strip_left, trim_right, trim_spaces, truncate_argument, update_fence,
};
use super::input::{ReaderLimits, TerminalColor, TerminalLine, clamp_utf8};
use super::layout::tables::clamp_pipe_table_columns;
use super::layout::{AnswerLine, CODE_MARK, LayoutColors, QUOTE_BAR, TABLE_RULE};
use super::program_notices::{strip_program_key_hint_plain_and_raw, strip_program_key_hint_suffix};
use super::raw::{RawBlockContent, RawParagraph};
use super::wrap::{ItemMarker, RowFlow, is_pipe_table_row, is_standalone, item_marker};

/// Prepend [`CODE_MARK`] to `text` when it is not already marked.
#[must_use]
fn ensure_code_mark(text: &str) -> std::borrow::Cow<'_, str> {
    if text.starts_with(CODE_MARK) {
        std::borrow::Cow::Borrowed(text)
    } else {
        let mut out = String::with_capacity(CODE_MARK.len_utf8() + text.len());
        out.push(CODE_MARK);
        out.push_str(text);
        std::borrow::Cow::Owned(out)
    }
}

/// Only text that entered a paragraph can supply a list marker column.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ProsePosition {
    paragraphs: usize,
    bytes: usize,
}

/// Callback receiving cleaned non-person prose lines during dry-run layout passes.
pub(crate) type ContinuationSink<'a> = &'a mut dyn FnMut(&str, bool);

/// In-progress block being assembled while scanning terminal lines.
pub(crate) enum ActiveBlock {
    Prose {
        is_person: bool,
        paragraphs: Vec<RawParagraph>,
        new_para: bool,
        last_table: bool,
        table_rows: usize,
        last_len: usize,
        in_fence: Option<(char, usize)>,
    },
    PreMarker(Vec<RawParagraph>),
    Tool {
        name: String,
        arg: String,
        closed: bool,
    },
    Result {
        plain: Vec<String>,
        raw: Vec<String>,
    },
}

impl ActiveBlock {
    #[must_use]
    pub const fn is_result(&self) -> bool {
        matches!(self, Self::Result { .. })
    }

    /// Start a marked prompt or reply. The layout pass collects reply text
    /// before the opening fence is marked. Only the final pass reads styles.
    #[must_use]
    pub(super) fn start_prose(
        is_person: bool,
        text: &str,
        terminal_line: &TerminalLine,
        quoted: bool,
        index: usize,
        colors: &LayoutColors,
        on_answer: &mut Option<&mut dyn FnMut(AnswerLine)>,
    ) -> Self {
        let is_table = !is_person && !quoted && is_pipe_table_row(text);
        if !is_person
            && !is_table
            && !text.is_empty()
            && let Some(sink) = on_answer.as_deref_mut()
        {
            sink(AnswerLine {
                index,
                text: text.to_owned(),
                quoted,
            });
        }
        let mut in_fence = None;
        if !quoted {
            let fence_line = if is_person {
                text
            } else {
                text.trim_start_matches(CODE_MARK).trim_start_matches(' ')
            };
            update_fence(&mut in_fence, fence_line);
        }
        let role = FenceRole::from_transition(!is_person && in_fence.is_some(), false);
        let bounded = normalize_prose_line(text, is_table, role);
        let reference = if is_person {
            None
        } else {
            colors.reference(index, quoted)
        };
        let source = on_answer.is_none().then_some(terminal_line);
        let paragraph = colors
            .linked_tables
            .get(&index)
            .cloned()
            .unwrap_or_else(|| RawParagraph::new_with_kind(&bounded, source, quoted, is_table, reference));
        Self::Prose {
            is_person,
            paragraphs: vec![paragraph],
            new_para: false,
            last_table: is_table,
            table_rows: usize::from(is_table && bounded.as_ref() != TABLE_RULE),
            last_len: bounded.chars().count(),
            in_fence,
        }
    }

    /// Agent prose that continues a reply from above the parse window.
    ///
    /// An open `fence` puts the lines back into a code block: the line that
    /// opened the fence is above the window.
    #[must_use]
    pub fn continued_reply(fence: Option<(char, usize)>) -> Self {
        let paragraphs: Vec<RawParagraph> = fence
            .map(|(ch, len)| {
                let opener: String = std::iter::repeat_n(ch, len).collect();
                RawParagraph::plain(ensure_code_mark(&opener).as_ref())
            })
            .into_iter()
            .collect();
        Self::Prose {
            is_person: false,
            new_para: paragraphs.is_empty(),
            last_len: fence.map_or(0, |(_, len)| len),
            paragraphs,
            last_table: false,
            table_rows: 0,
            in_fence: fence,
        }
    }

    #[must_use]
    pub const fn is_in_fence(&self) -> bool {
        matches!(self, Self::Prose { in_fence: Some(_), .. })
    }

    #[must_use]
    pub const fn is_tool_or_result(&self) -> bool {
        matches!(self, Self::Tool { .. } | Self::Result { .. })
    }

    #[must_use]
    pub fn can_wrap_prose(&self) -> bool {
        matches!(
            self,
            Self::Prose {
                new_para: false,
                last_table: false,
                in_fence: None,
                paragraphs,
                ..
            } if !paragraphs.last().is_some_and(|p| p.text.starts_with(CODE_MARK))
        )
    }

    #[must_use]
    pub fn last_is_quoted(&self) -> bool {
        matches!(
            self,
            Self::Prose { paragraphs, .. } if paragraphs.last().is_some_and(|p| p.text.starts_with(QUOTE_BAR))
        )
    }

    /// Open a closed call again for one more row of its argument (CONV-232).
    /// The `)` at the end of the row before it is then part of the argument.
    pub(super) fn reopen_call(&mut self) {
        if let Self::Tool { arg, closed, .. } = self
            && *closed
        {
            if arg.len() < ReaderLimits::MAX_TEXT_BYTES {
                arg.push(')');
            }
            *closed = false;
        }
    }

    pub fn append_blank(&mut self) {
        match self {
            Self::Prose {
                is_person,
                paragraphs,
                new_para,
                in_fence,
                ..
            } => {
                if !*is_person && in_fence.is_some() {
                    if let Some(last) = paragraphs.last_mut() {
                        last.append(RawParagraph::plain(""), "\n");
                    }
                } else {
                    *new_para = true;
                }
            }
            Self::PreMarker(lines) => {
                if lines.len() < ReaderLimits::MAX_PARAGRAPHS_PER_BLOCK {
                    lines.push(RawParagraph::plain(""));
                }
            }
            Self::Result { plain, raw } => {
                if plain.len() < ReaderLimits::MAX_RESULT_LINES {
                    plain.push(String::new());
                    raw.push(String::new());
                }
            }
            Self::Tool { .. } => {}
        }
    }

    pub fn append_result(&mut self, plain_line: &str, raw_line: &str) {
        if let Self::Result { plain, raw } = self
            && plain.len() < ReaderLimits::MAX_RESULT_LINES
        {
            plain.push(clamp_utf8(plain_line, ReaderLimits::MAX_TEXT_BYTES).to_owned());
            raw.push(clamp_utf8(raw_line, ReaderLimits::MAX_TEXT_BYTES).to_owned());
        }
    }

    pub fn append_prose(
        &mut self,
        line: &str,
        terminal_line: Option<&TerminalLine>,
        quoted: bool,
        flow: RowFlow,
        reference: Option<TerminalColor>,
        table: Option<&RawParagraph>,
    ) {
        let Self::Prose {
            is_person,
            paragraphs,
            new_para,
            last_table,
            table_rows,
            last_len,
            in_fence,
        } = self
        else {
            return;
        };

        let (indent, raw_text) = if *is_person {
            split_person_indent(line)
        } else {
            (0, line)
        };
        let is_wrapped = flow.is_wrapped();
        let fence = FenceStep::advance(in_fence, raw_text, *is_person, quoted, is_wrapped);
        if quoted && raw_text.is_empty() {
            *new_para = true;
            *last_table = false;
            *table_rows = 0;
            *last_len = 0;
            return;
        }
        if raw_text.is_empty() {
            if fence.in_explicit
                && let Some(last) = paragraphs.last_mut()
            {
                last.append(RawParagraph::plain(""), "\n");
            }
            return;
        }

        let is_table = !*is_person && !fence.in_explicit && !is_wrapped && !quoted && is_pipe_table_row(raw_text);
        let bounded = normalize_prose_line(raw_text, is_table && table.is_none(), fence.role());
        let text = bounded.as_ref();

        let last_quoted = paragraphs.last().is_some_and(|p| p.text.starts_with(QUOTE_BAR));
        let last_code = paragraphs.last().is_some_and(|p| p.text.starts_with(CODE_MARK));
        let cur_code = !is_wrapped && text.starts_with(CODE_MARK);
        let start_new = !fence.was_in_agent
            && (fence.opened
                || *new_para
                || (quoted != last_quoted)
                || (cur_code != last_code)
                || (is_table != *last_table));

        if paragraphs.is_empty() || start_new {
            *table_rows = usize::from(is_table && text != TABLE_RULE);
            if paragraphs.len() < ReaderLimits::MAX_PARAGRAPHS_PER_BLOCK {
                let para = table.cloned().unwrap_or_else(|| {
                    RawParagraph::new_with_kind(
                        text,
                        terminal_line,
                        quoted,
                        is_table,
                        if *is_person { None } else { reference },
                    )
                });
                if indent == 0 {
                    paragraphs.push(para);
                } else {
                    let mut indented = RawParagraph::plain(" ".repeat(indent));
                    indented.append(para, "");
                    paragraphs.push(indented);
                }
            }
        } else if let Some(last) = paragraphs.last_mut() {
            if is_table {
                if *table_rows >= ReaderLimits::MAX_TABLE_ROWS {
                    return;
                }
                if text != TABLE_RULE {
                    *table_rows += 1;
                }
            }
            if is_wrapped && last.opening_row_end.is_some_and(|end| end.get() == last.text.len()) {
                last.opening_row_end = None;
            }
            let continuation = table.cloned().unwrap_or_else(|| {
                RawParagraph::new_with_kind(text, terminal_line, false, is_table, last.prose_color())
            });
            // A wrapped row has the column of the row above it, but one space of
            // the text can come first. Two spaces show a row of its own.
            let is_indented = !is_wrapped && indent >= 2;
            let force_newline =
                fence.force_newline || *last_table || is_indented || (!is_wrapped && continuation.has_painted_task(0));
            let use_newline = should_join_with_newline(last, text, *last_len, quoted, flow, force_newline);
            let new_row = format!("\n{}", " ".repeat(indent));
            let separator = if use_newline {
                new_row.as_str()
            } else if !last_code
                && (flow == RowFlow::SplitWord || (is_wrapped && !*is_person && last.completes_address(&continuation)))
            {
                ""
            } else {
                " "
            };
            append_row(last, continuation, separator, *is_person);
        }

        *new_para = fence.closed;
        *last_table = is_table;
        *last_len = text.chars().count();
    }

    /// Keep what the paint tells about `plain`: a task, or the level of a
    /// heading if it is the first row of its paragraph.
    pub(super) fn mark_painted_row(&mut self, plain: &str, level: Option<u8>) {
        if let Self::Prose {
            is_person: false,
            paragraphs,
            ..
        } = self
            && let Some(last) = paragraphs.last_mut()
        {
            last.painted_tasks |= item_marker(plain.trim_start()) == Some(ItemMarker::Task);
            if last.text.trim() == plain.trim() {
                last.painted_heading = level;
            }
        }
    }

    pub(super) fn prepare_list_row(&mut self, plain: &str, kind: AgentKind) -> Option<ProsePosition> {
        let Self::Prose {
            is_person: false,
            paragraphs,
            new_para,
            in_fence: None,
            ..
        } = self
        else {
            return None;
        };
        // A blank row can separate two items. A hard interruption must
        // also win when prose folding joined it to the preceding item.
        if let Some(last) = paragraphs.last()
            && let Some(start_new) = last.list_boundary(plain, kind)
        {
            *new_para = start_new;
        }
        self.prose_position()
    }

    fn prose_position(&self) -> Option<ProsePosition> {
        let Self::Prose { paragraphs, .. } = self else {
            return None;
        };
        Some(ProsePosition {
            paragraphs: paragraphs.len(),
            bytes: paragraphs.last()?.text.len(),
        })
    }

    pub(super) fn record_list_indent(&mut self, plain: &str, before: Option<ProsePosition>, kind: AgentKind) {
        if self.prose_position() == before {
            return;
        }
        if let Self::Prose {
            is_person: false,
            paragraphs,
            in_fence: None,
            ..
        } = self
            && let Some(last) = paragraphs.last_mut()
        {
            last.record_list_indent(plain, kind);
        }
    }

    pub fn append_continuation(
        &mut self,
        plain: &str,
        terminal_line: &TerminalLine,
        colors: &LayoutColors,
        index: usize,
        mut on_answer: Option<ContinuationSink<'_>>,
    ) {
        match self {
            Self::Prose { is_person, .. } => {
                let is_person = *is_person;
                let in_fence = !is_person && self.is_in_fence();
                let flow = if self.can_wrap_prose() {
                    colors.wrap.flow(index)
                } else {
                    RowFlow::default()
                };
                let is_wrapped = flow.is_wrapped();
                let allow_quote = !in_fence && (!is_wrapped || self.last_is_quoted());
                let mut trimmed = if in_fence {
                    strip_left(plain, 2)
                } else {
                    trim_spaces(strip_left(plain, 2))
                };
                if is_person && !trimmed.starts_with(QUOTE_BAR) {
                    trimmed = strip_left(plain, 2);
                }
                let quoted = allow_quote && trimmed.starts_with(QUOTE_BAR);
                if quoted {
                    trimmed = trim_spaces(&trimmed[QUOTE_BAR.len_utf8()..]);
                }
                let is_table = !is_person && !in_fence && !is_wrapped && !quoted && is_pipe_table_row(trimmed);
                if !is_person
                    && let Some(sink) = on_answer.as_deref_mut()
                    && !trimmed.is_empty()
                    && !is_table
                {
                    sink(trimmed, quoted);
                }
                let line_for_para = if on_answer.is_none() { Some(terminal_line) } else { None };
                // Only the Claude reader appends the rows of a reply here.
                let record = !in_fence && !quoted && !is_wrapped && line_for_para.is_some();
                let before = if record {
                    self.prepare_list_row(plain, AgentKind::Claude)
                } else {
                    None
                };
                self.append_prose(
                    trimmed,
                    line_for_para,
                    quoted,
                    flow,
                    colors.reference(index, quoted),
                    colors.linked_tables.get(&index),
                );
                if record {
                    self.record_list_indent(plain, before, AgentKind::Claude);
                }
            }
            Self::PreMarker(lines) => {
                if lines.len() < ReaderLimits::MAX_PARAGRAPHS_PER_BLOCK {
                    let line_for_para = if on_answer.is_none() { Some(terminal_line) } else { None };
                    lines.push(RawParagraph::new(plain, line_for_para, false, None));
                }
            }
            Self::Tool { arg, closed, .. } => {
                if *closed {
                    return;
                }
                let mut part = trim_spaces(plain);
                if let Some(stripped) = part.strip_suffix(')') {
                    part = stripped;
                    *closed = true;
                }
                if !part.is_empty() && arg.len() < ReaderLimits::MAX_TEXT_BYTES {
                    if !arg.is_empty() {
                        arg.push(' ');
                    }
                    let remaining = ReaderLimits::MAX_TEXT_BYTES.saturating_sub(arg.len());
                    arg.push_str(clamp_utf8(part, remaining));
                }
            }
            Self::Result {
                plain: p_lines,
                raw: r_lines,
            } => {
                if p_lines.len() < ReaderLimits::MAX_RESULT_LINES
                    && let Some(cut) = cut_line_prefix(plain, PrefixKind::Padding { max_spaces: 5 })
                {
                    let plain_no_mark = plain.replace(CODE_MARK, "");
                    let (plain_part, raw_line) = if trim_right(&terminal_line.text) == plain_no_mark {
                        cut.split_plain_and_raw(plain, terminal_line, on_answer.is_some())
                    } else {
                        (cut.body, cut.body.replace(CODE_MARK, ""))
                    };
                    let (cleaned_plain, cleaned_raw) =
                        strip_program_key_hint_plain_and_raw(plain_part, &raw_line, Some(terminal_line));
                    p_lines.push(clamp_utf8(cleaned_plain, ReaderLimits::MAX_TEXT_BYTES).to_owned());
                    r_lines.push(clamp_utf8(&cleaned_raw, ReaderLimits::MAX_TEXT_BYTES).to_owned());
                }
            }
        }
    }

    #[must_use]
    pub fn finish(self) -> Option<RawBlockContent> {
        match self {
            Self::Prose {
                is_person, paragraphs, ..
            } => {
                // A lone marker without its first word is not a reply yet.
                if paragraphs.is_empty() || (!is_person && paragraphs.iter().all(|part| part.text.trim().is_empty())) {
                    return None;
                }
                if is_person {
                    Some(RawBlockContent::Person { paragraphs })
                } else {
                    Some(RawBlockContent::Agent {
                        paragraphs,
                        is_monospace: false,
                    })
                }
            }
            Self::PreMarker(mut lines) => {
                while lines.last().is_some_and(|p| p.text.is_empty()) {
                    lines.pop();
                }
                let mut iter = lines.into_iter();
                let mut paragraph = iter.next()?;
                for line in iter {
                    paragraph.append(line, "\n");
                }
                Some(RawBlockContent::Agent {
                    paragraphs: vec![paragraph],
                    is_monospace: true,
                })
            }
            Self::Tool { name, arg, .. } => {
                let bounded_name = clamp_utf8(&name, ReaderLimits::MAX_TEXT_BYTES).to_owned();
                let cleaned = strip_program_key_hint_suffix(&arg, None);
                let clean = clamp_utf8(trim_spaces(cleaned), ReaderLimits::MAX_TEXT_BYTES).to_owned();
                let preview = truncate_argument(&clean);
                Some(RawBlockContent::Tool {
                    name: bounded_name,
                    argument: clean,
                    preview,
                })
            }
            Self::Result { mut plain, mut raw } => {
                while plain.last().is_some_and(String::is_empty) {
                    plain.pop();
                    raw.pop();
                }
                if plain.is_empty() {
                    None
                } else {
                    Some(RawBlockContent::Result {
                        plain_lines: plain,
                        raw_lines: raw,
                    })
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct FenceStep {
    was_in_agent: bool,
    opened: bool,
    closed: bool,
    in_explicit: bool,
    force_newline: bool,
}

impl FenceStep {
    fn advance(
        in_fence: &mut Option<(char, usize)>,
        raw_text: &str,
        is_person: bool,
        quoted: bool,
        is_wrapped: bool,
    ) -> Self {
        let was_in_fence = in_fence.is_some();
        if !quoted && !is_wrapped {
            let fence_line = if is_person {
                raw_text
            } else {
                raw_text
                    .strip_prefix(CODE_MARK)
                    .unwrap_or(raw_text)
                    .trim_start_matches(' ')
            };
            update_fence(in_fence, fence_line);
        }
        let now_in_fence = in_fence.is_some();
        Self {
            was_in_agent: !is_person && was_in_fence,
            opened: !is_person && !was_in_fence && now_in_fence,
            closed: !is_person && was_in_fence && !now_in_fence,
            in_explicit: !is_person && (was_in_fence || now_in_fence),
            force_newline: was_in_fence || now_in_fence,
        }
    }

    const fn role(self) -> FenceRole {
        FenceRole::from_transition(self.opened, self.was_in_agent)
    }
}

#[derive(Clone, Copy)]
enum FenceRole {
    Opened,
    Inside,
    Outside,
}

impl FenceRole {
    const fn from_transition(opened: bool, was_inside: bool) -> Self {
        if opened {
            Self::Opened
        } else if was_inside {
            Self::Inside
        } else {
            Self::Outside
        }
    }
}

fn normalize_prose_line(raw_text: &str, clamp_table: bool, fence_role: FenceRole) -> std::borrow::Cow<'_, str> {
    if clamp_table {
        clamp_pipe_table_columns(raw_text)
    } else {
        match fence_role {
            FenceRole::Opened => ensure_code_mark(raw_text),
            FenceRole::Inside => std::borrow::Cow::Borrowed(raw_text.strip_prefix(CODE_MARK).unwrap_or(raw_text)),
            FenceRole::Outside => std::borrow::Cow::Borrowed(raw_text),
        }
    }
}

/// The number of spaces before the text of a row of a sent message, and the
/// text. The layout pass can put its code mark between these spaces.
fn split_person_indent(row: &str) -> (usize, &str) {
    let row = row.trim_end_matches(' ');
    let text = row.trim_start_matches([' ', CODE_MARK]);
    let lead = &row[..row.len() - text.len()];
    (lead.bytes().filter(|&byte| byte == b' ').count(), text)
}

fn should_join_with_newline(
    last: &RawParagraph,
    text: &str,
    last_len: usize,
    quoted: bool,
    flow: RowFlow,
    force_newline: bool,
) -> bool {
    let ends_sent = last.text.chars().last().is_some_and(|ch| matches!(ch, '.' | '!' | '?'));
    let prev_is_dash = last_len == 1 && last.text.ends_with('-');
    let hard_break = quoted && last_len < 50;
    !prev_is_dash
        && (force_newline
            || match flow {
                RowFlow::Wrapped | RowFlow::SplitWord => false,
                RowFlow::Authored => true,
                RowFlow::Unproved => is_standalone(text) || hard_break || (ends_sent && last_len < 72),
            })
}

fn append_row(above: &mut RawParagraph, row: RawParagraph, separator: &str, is_person: bool) {
    if separator == " " {
        if !is_person {
            above.append_wrapped(row);
            return;
        }
        above.note_wrap();
    } else if separator.is_empty() {
        above.append_split(row);
        return;
    }
    above.append(row, separator);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fenced_prose_preserves_line_breaks_instead_of_joining_with_spaces() {
        let mut block = ActiveBlock::Prose {
            is_person: false,
            paragraphs: vec![RawParagraph::new("```rust", None, false, None)],
            new_para: false,
            last_table: false,
            table_rows: 0,
            last_len: 7,
            in_fence: Some(('`', 3)),
        };
        block.append_prose(
            "pub fn offset_minutes() -> i32 { 60 }",
            None,
            false,
            RowFlow::Unproved,
            None,
            None,
        );
        block.append_prose("```", None, false, RowFlow::Unproved, None, None);
        let ActiveBlock::Prose { paragraphs, .. } = block else {
            panic!("expected prose block");
        };
        assert_eq!(paragraphs.len(), 1);
        assert_eq!(
            paragraphs[0].text,
            "```rust\npub fn offset_minutes() -> i32 { 60 }\n```"
        );
    }
}
