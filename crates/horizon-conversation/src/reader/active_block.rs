//! In-progress block accumulator used while scanning terminal lines across
//! conversation readers.

use super::common::{
    PrefixKind, cut_line_prefix, strip_left, trim_right, trim_spaces, truncate_argument, update_fence,
};
use super::input::{ReaderLimits, TerminalColor, TerminalLine, clamp_utf8};
use super::layout::tables::clamp_pipe_table_columns;
use super::layout::{CODE_MARK, LayoutColors, QUOTE_BAR, TABLE_RULE};
use super::program_notices::{strip_program_key_hint_plain_and_raw, strip_program_key_hint_suffix};
use super::raw::{RawBlockContent, RawParagraph};
use super::wrap::{is_pipe_table_row, is_standalone};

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

    pub fn append_blank(&mut self) {
        match self {
            Self::Prose { new_para, .. } => {
                *new_para = true;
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
        is_wrapped: bool,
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

        let raw_text = if *is_person {
            line.strip_prefix(CODE_MARK).unwrap_or(line)
        } else {
            line
        };
        let was_in_fence = in_fence.is_some();
        if !quoted && !is_wrapped {
            update_fence(in_fence, raw_text.strip_prefix(CODE_MARK).unwrap_or(raw_text));
        }
        if quoted && raw_text.is_empty() {
            *new_para = true;
            *last_table = false;
            *table_rows = 0;
            *last_len = 0;
            return;
        }
        if raw_text.is_empty() {
            return;
        }

        let is_table = !*is_person && !is_wrapped && !quoted && is_pipe_table_row(raw_text);
        let bounded_table = if is_table && table.is_none() {
            clamp_pipe_table_columns(raw_text)
        } else {
            std::borrow::Cow::Borrowed(raw_text)
        };
        let text = bounded_table.as_ref();

        let last_quoted = paragraphs.last().is_some_and(|p| p.text.starts_with(QUOTE_BAR));
        let last_code = paragraphs.last().is_some_and(|p| p.text.starts_with(CODE_MARK));
        let cur_code = !is_wrapped && text.starts_with(CODE_MARK);
        let start_new = *new_para || (quoted != last_quoted) || (cur_code != last_code) || (is_table != *last_table);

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
                paragraphs.push(para);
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
            let ends_sent = last.text.chars().last().is_some_and(|ch| matches!(ch, '.' | '!' | '?'));
            let prev_is_dash = *last_len == 1 && last.text.ends_with('-');
            let hard_break = quoted && *last_len < 50;
            let use_newline = !prev_is_dash
                && (was_in_fence
                    || in_fence.is_some()
                    || *last_table
                    || (!is_wrapped && (is_standalone(text) || hard_break || (ends_sent && *last_len < 72))));
            let continuation = table.cloned().unwrap_or_else(|| {
                RawParagraph::new_with_kind(text, terminal_line, false, is_table, last.prose_color())
            });
            last.append(continuation, if use_newline { "\n" } else { " " });
        }

        *new_para = false;
        *last_table = is_table;
        *last_len = text.chars().count();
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
                let is_wrapped = self.can_wrap_prose() && colors.wrap.is_wrapped(index);
                let allow_quote = !is_wrapped || self.last_is_quoted();
                let mut trimmed = trim_spaces(strip_left(plain, 2));
                let quoted = allow_quote && trimmed.starts_with(QUOTE_BAR);
                if quoted {
                    trimmed = trim_spaces(&trimmed[QUOTE_BAR.len_utf8()..]);
                }
                let is_table = !is_person && !is_wrapped && !quoted && is_pipe_table_row(trimmed);
                if !is_person
                    && let Some(sink) = on_answer.as_deref_mut()
                    && !trimmed.is_empty()
                    && !is_table
                {
                    sink(trimmed, quoted);
                }
                let line_for_para = if on_answer.is_none() { Some(terminal_line) } else { None };
                self.append_prose(
                    trimmed,
                    line_for_para,
                    quoted,
                    is_wrapped,
                    colors.reference(index, quoted),
                    colors.linked_tables.get(&index),
                );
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
                if paragraphs.is_empty() {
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
