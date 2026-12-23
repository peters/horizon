//! Raw reader document types produced before Markdown conversion.

use std::borrow::Cow;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::Arc;

use crate::{AgentKind, CodeToken, DocumentLimits, InlineStyle, PermissionPrompt, QuestionFocus, TokenClass};

use super::claude::history::is_muted_fg;
use super::input::{
    CellAttributes, ReaderLimits, StyleRun, TerminalColor, TerminalLine, clamp_utf8, find_line_runs, opt_arc_eq,
};
use super::layout::{CODE_MARK, QUOTE_BAR, preferred_prose_color, prose_word_starts_runs};
use super::wrap::{LONE_BULLET, is_pipe_table_row, list_marker_display_width, reply_marker_body};

/// Raw conversation document emitted by a terminal reader pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RawDocument {
    /// Whether the terminal lines contained recognizable conversation structure.
    pub has_conversation_form: bool,
    /// Ordered conversation blocks with absolute line-number identifiers.
    pub blocks: Vec<RawBlock>,
    /// Optional trailing transient status line.
    pub status: Option<RawStatus>,
    /// Pending lines from the current input area, in display order.
    pub queued_previews: Vec<String>,
    /// Optional trailing permission or approval prompt waiting for a decision.
    pub permission_prompt: Option<PermissionPrompt>,
}

impl RawDocument {
    /// Document returned when no conversation structure is detected.
    #[must_use]
    pub const fn no_conversation_form() -> Self {
        Self {
            has_conversation_form: false,
            blocks: Vec::new(),
            status: None,
            queued_previews: Vec::new(),
            permission_prompt: None,
        }
    }
}

/// Transient status line emitted outside conversation blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawStatus {
    /// Leading spinner or activity glyph.
    pub symbol: String,
    /// Status description text.
    pub text: String,
}

/// One top-level block emitted by a terminal reader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawBlock {
    /// Absolute terminal log line number where this block starts.
    pub id: u64,
    /// Structured block payload.
    pub content: RawBlockContent,
}

/// Structured content of a [`RawBlock`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RawBlockContent {
    /// Message written by the person.
    Person { paragraphs: Vec<RawParagraph> },
    /// Message written by the agent.
    Agent {
        paragraphs: Vec<RawParagraph>,
        is_monospace: bool,
    },
    /// Tool invocation header.
    Tool {
        name: String,
        argument: String,
        preview: String,
    },
    /// Output lines attached to a tool call.
    Result {
        plain_lines: Vec<String>,
        raw_lines: Vec<String>,
    },
    /// Interactive question card at the tail of the session.
    Question(RawQuestionState),
    /// Quiet session boundary divider (for example `"Conversation cleared"` or `"Conversation compacted"`).
    Divider(String),
    /// Codex shows only the count of its waiting questions (CONV-127).
    QuestionsWaiting(u8),
}

/// One styled inline span within a [`RawParagraphRow`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawInlineRun {
    pub text: String,
    pub style: InlineStyle,
    pub link_uri: Option<Arc<str>>,
}

/// One visual row inside a prose [`RawParagraph`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawParagraphRow {
    /// Optional list bullet or ordinal marker (`"•"`, `"1."`, ...).
    pub marker: Option<String>,
    /// Styled inline spans for the row body.
    pub runs: Vec<RawInlineRun>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParagraphSpan {
    range: Range<usize>,
    style: InlineStyle,
    link_uri: Option<Arc<str>>,
}

/// One paragraph of a person or agent block, carrying ANSI-derived inline spans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawParagraph {
    /// Visible text (with optional leading quote bar or code marker).
    pub text: String,
    /// End of a marked opening row. A wrapped continuation cancels this boundary.
    pub(crate) opening_row_end: Option<NonZeroUsize>,
    /// Level of a heading that the program painted without a marker.
    pub(crate) painted_heading: Option<u8>,
    /// The program paints `[✓]` and `[ ]` in the place of a bullet.
    pub(crate) painted_tasks: bool,
    prose_color: Option<TerminalColor>,
    spans: Vec<ParagraphSpan>,
    code_tokens: Vec<CodeToken>,
    // Byte offsets and columns fit in u32. One entry per input row stays
    // within the storage of a single list of machine-word pairs on 64-bit hosts.
    list_indents: Vec<(u32, u32)>,
    list_content_column: Option<usize>,
    /// A later part of a wrapped line may contribute text, never a file grant.
    display_only: Vec<Range<usize>>,
}

impl RawParagraph {
    /// Create a plain paragraph with no ANSI metadata.
    #[must_use]
    pub fn plain(text: impl Into<String>) -> Self {
        Self::with_color(text.into(), None)
    }

    fn with_color(mut text: String, prose_color: Option<TerminalColor>) -> Self {
        if text.len() > ReaderLimits::MAX_TEXT_BYTES {
            text.truncate(text.floor_char_boundary(ReaderLimits::MAX_TEXT_BYTES));
            text.shrink_to_fit();
        }
        Self {
            list_content_column: list_marker_display_width(&text),
            text,
            opening_row_end: None,
            painted_heading: None,
            painted_tasks: false,
            prose_color,
            spans: Vec::new(),
            code_tokens: Vec::new(),
            list_indents: Vec::new(),
            display_only: Vec::new(),
        }
    }

    /// Create a paragraph from cleaned text and its optional pre-parsed terminal line.
    #[must_use]
    pub(crate) fn new(
        text: &str,
        terminal_line: Option<&TerminalLine>,
        quoted: bool,
        reference: Option<TerminalColor>,
    ) -> Self {
        Self::new_with_kind(
            text,
            terminal_line,
            quoted,
            !quoted && is_pipe_table_row(text),
            reference,
        )
    }

    /// Create a paragraph with explicit `is_table` classification so wrapped
    /// prose continuations starting with `|` keep prose inline styling.
    #[must_use]
    pub(crate) fn new_with_kind(
        text: &str,
        terminal_line: Option<&TerminalLine>,
        quoted: bool,
        is_table: bool,
        reference: Option<TerminalColor>,
    ) -> Self {
        // A part is text only after the reader proved the message and
        // kept its suffix intact. Never bypass table column normalization.
        let content = text.strip_prefix(CODE_MARK).unwrap_or(text);
        if !is_table
            && !content.is_empty()
            && let Some(head) = terminal_line
            && let Some((line, clipped)) = head.wrapped_message()
            && head.text.trim_end().ends_with(content)
            && let Some(tail) = line.text.strip_prefix(head.text.trim_end())
        {
            // Spaces trimmed at the old end are now inside the line.
            let mut complete = text.to_owned();
            let limit = ReaderLimits::MAX_TEXT_BYTES - if quoted { QUOTE_BAR.len_utf8() } else { 0 };
            let tail = tail.trim_end();
            let kept = clamp_utf8(tail, limit.saturating_sub(text.len()));
            complete.push_str(kept);
            let mut para = Self::from_visible_text(&complete, Some(line), quoted, false, reference);
            let end = para.text.len();
            para.display_only.push(end.saturating_sub(kept.len())..end);
            if clipped || kept.len() < tail.len() {
                para.mark_cut();
            }
            return para;
        }
        Self::from_visible_text(text, terminal_line, quoted, is_table, reference)
    }

    fn from_visible_text(
        text: &str,
        terminal_line: Option<&TerminalLine>,
        quoted: bool,
        is_table: bool,
        reference: Option<TerminalColor>,
    ) -> Self {
        let is_prose = !text.starts_with(CODE_MARK) && !is_table;
        let bounded_depth = if is_prose {
            clamp_nesting_depth(text, quoted)
        } else {
            Cow::Borrowed(text)
        };
        let text = bounded_depth.as_ref();
        let mut full_text = String::with_capacity(text.len() + if quoted { QUOTE_BAR.len_utf8() } else { 0 });
        if quoted {
            full_text.push(QUOTE_BAR);
        }
        full_text.push_str(text);

        let styled = terminal_line.is_some_and(TerminalLine::has_ansi);
        let initial_prose = reference.or({
            if terminal_line.is_none() || styled {
                None
            } else {
                Some(TerminalColor::DefaultForeground)
            }
        });
        let mut para = Self::with_color(full_text, initial_prose);
        let Some(line) = terminal_line else {
            return para;
        };
        let is_code = text.starts_with(CODE_MARK);
        if text.is_empty() || !styled || (!is_prose && !is_code && !line.has_links()) {
            return para;
        }
        let content = text.strip_prefix(CODE_MARK).unwrap_or(text);
        let Some((match_start, runs)) = find_line_runs(content, line, None) else {
            return para;
        };
        if text.starts_with('#')
            && !line.has_links()
            && reply_marker_body(&line.text).is_some_and(|body| body.trim_end() == text)
        {
            para.opening_row_end = NonZeroUsize::new(text.len());
        }
        let match_end = match_start + content.len();
        let prefix = para.text.len().saturating_sub(content.len());
        if is_code {
            for run in runs {
                let s = run.start.max(match_start) - match_start + prefix;
                let e = run.end.min(match_end) - match_start + prefix;
                if s < e
                    && e <= para.text.len()
                    && let Some(class) = sgr_to_token_class(run.fg, run.attributes)
                {
                    para.add_code_token(s, e, class);
                }
            }
            if !line.has_links() {
                return para;
            }
        }
        let (_, item_body) = list_item(text);
        let content_start = text.len().saturating_sub(item_body.len());
        let base = reference.or_else(|| {
            preferred_prose_color(&prose_word_starts_runs(
                &line.text,
                runs,
                match_start + content_start,
                match_end,
                false,
            ))
        });
        para.prose_color = base;
        for run in runs {
            let mut style = InlineStyle::NONE;
            if run.attributes.contains(CellAttributes::BOLD) {
                style |= InlineStyle::BOLD;
            }
            if run.attributes.contains(CellAttributes::ITALIC) {
                style |= InlineStyle::ITALIC;
            }
            if let Some(base_color) = base
                && style.is_empty()
                && run.link_uri.is_none()
                && run.fg != base_color
                && run.fg != TerminalColor::DefaultForeground
                && !is_muted_fg(run.fg, CellAttributes::NONE)
            {
                style |= InlineStyle::CODE;
            }
            if !is_prose {
                style = InlineStyle::NONE;
            }
            if !style.is_empty() || run.link_uri.is_some() {
                let s = run.start.max(match_start) - match_start + prefix;
                let e = run.end.min(match_end) - match_start + prefix;
                if s < e && e <= para.text.len() {
                    para.add_span(s..e, style, run.link_uri.clone());
                }
            }
        }
        para
    }

    /// Create a table cell paragraph, preserving any OSC 8 links from pre-parsed `runs`.
    #[must_use]
    pub(crate) fn from_table_cell(
        cell_slice: &str,
        cell_start_in_line: usize,
        match_start: usize,
        runs: &mut &[StyleRun],
    ) -> Self {
        let leading_trimmed = cell_slice.trim_start_matches(char::is_whitespace);
        let lead_ws = cell_slice.len() - leading_trimmed.len();
        let value = leading_trimmed.trim_end_matches(char::is_whitespace);
        let mut para = Self::plain(value);
        if runs.is_empty() || value.is_empty() {
            return para;
        }
        let start = match_start + cell_start_in_line + lead_ws;
        while let Some(run) = runs.first() {
            if run.end <= start {
                *runs = &runs[1..];
            } else {
                break;
            }
        }
        let end = start + value.len();
        while let Some(run) = runs.first() {
            if run.start >= end {
                break;
            }
            if let Some(uri) = &run.link_uri {
                let s = run.start.max(start) - start;
                let e = run.end.min(end) - start;
                if s < e && e <= para.text.len() {
                    para.add_span(s..e, InlineStyle::NONE, Some(Arc::clone(uri)));
                }
            }
            if run.end <= end {
                *runs = &runs[1..];
            } else {
                break;
            }
        }
        para
    }

    /// Return `true` when any inline span in this paragraph carries a link URI.
    #[must_use]
    pub fn has_links(&self) -> bool {
        self.spans.iter().any(|span| span.link_uri.is_some())
    }

    /// A change of terminal style can split a single OSC 8 label into several spans.
    pub(crate) fn link_ranges(&self) -> impl DoubleEndedIterator<Item = (Range<usize>, &str)> {
        self.spans
            .chunk_by(|a, b| a.range.end == b.range.start && opt_arc_eq(a.link_uri.as_ref(), b.link_uri.as_ref()))
            .filter_map(|group| {
                let first = group.first()?;
                Some((first.range.start..group.last()?.range.end, first.link_uri.as_deref()?))
            })
    }

    /// Omit a separator only when both OSC 8 labels together already
    /// spell their common HTTPS destination, byte for byte.
    pub(super) fn completes_address(&self, next: &Self) -> bool {
        if self.spans.last().is_none_or(|span| span.link_uri.is_none())
            || next.spans.first().is_none_or(|span| span.link_uri.is_none())
        {
            return false;
        }
        let Some((left, target)) = self.link_ranges().next_back() else {
            return false;
        };
        let Some((right, other)) = next.link_ranges().next() else {
            return false;
        };
        left.end == self.text.len()
            && right.start == 0
            && target == other
            && target.strip_prefix(&self.text[left]) == Some(&next.text[right])
            && crate::is_allowed_link_target(target)
    }

    /// Return the inferred prose foreground color for this paragraph, if known.
    #[must_use]
    pub(crate) const fn prose_color(&self) -> Option<TerminalColor> {
        self.prose_color
    }

    /// Return SGR-derived syntax tokens recorded for a code-marked paragraph.
    #[must_use]
    pub(crate) fn code_tokens(&self) -> &[CodeToken] {
        &self.code_tokens
    }

    /// A program can draw a task as a box without a bullet. The box and its
    /// space then have a color of their own. A box in plain text is text.
    pub(crate) fn has_painted_task(&self, line_start: usize) -> bool {
        matches!(self.painted_head(line_start), Some("☑" | "☐"))
    }

    /// The first part of a line, when this part alone has a color.
    pub(crate) fn painted_head(&self, line_start: usize) -> Option<&str> {
        let span = self.spans.iter().find(|span| span.range.start == line_start)?;
        (span.style == InlineStyle::CODE).then(|| self.text[span.range.clone()].trim_end())
    }

    /// Only override the paragraph boundary for an indented marker after
    /// another item. A heading or an outdented row ends the active parent.
    pub(super) fn list_boundary(&self, plain: &str, kind: AgentKind) -> Option<bool> {
        let text = plain.strip_prefix("   ")?.trim_start_matches(' ').trim_end();
        if item_marker_width(text, kind).is_none()
            || self.text.starts_with([CODE_MARK, QUOTE_BAR])
            || self.text.len() + 1 + text.len() > ReaderLimits::MAX_TEXT_BYTES
            || self
                .text
                .rsplit('\n')
                .next()
                .is_none_or(|row| item_marker_width(row, kind).is_none())
        {
            return None;
        }
        Some(self.list_content_column.is_none())
    }

    /// Keep terminal columns separate from the trimmed text used for styled
    /// spans and wrapping. Only a complete, separate list row has a column.
    /// Agy puts a wrapped row left of the item text, which does not end the item.
    pub(crate) fn record_list_indent(&mut self, plain: &str, kind: AgentKind) {
        let body = plain.trim_start_matches(' ');
        let indent = (plain.len() - body.len()).saturating_sub(2);
        let Some(width) = item_marker_width(body, kind) else {
            if self
                .list_content_column
                .is_some_and(|column| indent < column || is_heading(body))
                && !(kind == AgentKind::Agy && self.is_joined(body.trim_end()))
            {
                self.list_content_column = None;
            }
            return;
        };
        let text = body.trim_end();
        let Some(prefix) = self.text.strip_suffix(text) else {
            return;
        };
        let start = prefix.len();
        let (Ok(offset), Ok(column)) = (u32::try_from(start), u32::try_from(indent)) else {
            return;
        };
        if self.list_indents.len() >= ReaderLimits::MAX_PARSED_LINES
            || self.list_indents.last().is_some_and(|&(last, _)| last >= offset)
        {
            return;
        }
        let painted = text.starts_with(['☑', '☐']);
        if painted && (indent == 0 || !prefix.trim_end().rsplit('\n').next().is_some_and(is_list_marker)) {
            return;
        }
        if !prefix.is_empty() && !prefix.ends_with('\n') {
            // A painted checkbox can reach prose with a single joining space.
            // Replace just that separator, leaving all span offsets intact.
            if !painted || !prefix.ends_with(' ') {
                return;
            }
            self.text.replace_range(start - 1..start, "\n");
        }
        self.list_content_column = Some(indent + width);
        if indent > 0 {
            self.list_indents.push((offset, column));
        }
    }

    /// Whether the last row of the text is a wrapped part of the row above it.
    fn is_joined(&self, row: &str) -> bool {
        self.text
            .strip_suffix(row)
            .is_some_and(|above| !above.is_empty() && !above.ends_with('\n'))
    }

    pub(crate) fn list_indent(&self, line_start: usize) -> usize {
        self.list_indents
            .binary_search_by_key(&line_start, |&(offset, _)| offset as usize)
            .map_or(0, |index| self.list_indents[index].1 as usize)
    }

    pub(crate) fn has_wrapped_parts(&self) -> bool {
        !self.display_only.is_empty()
    }

    /// Rejoin only known upload paths before the first display-only part.
    /// The repair can remove separators but cannot introduce new text.
    pub(super) fn rejoin_uploads(&mut self, repair: impl FnOnce(&str) -> Option<String>) {
        let end = self.display_only.first().map_or(self.text.len(), |span| span.start);
        let Some(mut text) = self.text.get(..end).and_then(repair) else {
            return;
        };
        let removed = end - text.len();
        text.push_str(&self.text[end..]);
        let mut fixed = Self::plain(text);
        fixed.display_only = self
            .display_only
            .drain(..)
            .map(|span| span.start - removed..span.end - removed)
            .collect();
        *self = fixed;
    }

    /// Keep byte offsets for marker spans. A control character cannot be a
    /// path component or complete a partial marker. Never render this copy.
    pub(crate) fn marker_text(&self, range: Range<usize>) -> Cow<'_, str> {
        let text = &self.text[range.clone()];
        if !self.has_wrapped_parts() {
            return Cow::Borrowed(text);
        }
        let mut bytes = text.as_bytes().to_vec();
        for span in &self.display_only {
            let start = span.start.max(range.start);
            let end = span.end.min(range.end);
            if start < end {
                bytes[start - range.start..end - range.start].fill(0);
            }
        }
        Cow::Owned(String::from_utf8(bytes).unwrap_or_else(|_| "\0".repeat(text.len())))
    }

    fn mark_cut(&mut self) {
        const NOTICE: &str = "… [Text shortened. See Terminal.]";
        let end = clamp_utf8(&self.text, ReaderLimits::MAX_TEXT_BYTES - NOTICE.len()).len();
        self.text.truncate(end);
        self.text.push_str(NOTICE);
        for range in &mut self.display_only {
            range.start = range.start.min(end);
            range.end = range.end.min(end);
        }
        self.spans.retain(|span| span.range.end <= end);
        self.code_tokens.retain(|token| token.range.end as usize <= end);
    }

    /// Append another paragraph onto this one with `separator` between them.
    pub(crate) fn append(&mut self, other: Self, separator: &str) {
        let wrapped = self.has_wrapped_parts() || other.has_wrapped_parts();
        let cut = wrapped && self.text.len() + separator.len() + other.text.len() > ReaderLimits::MAX_TEXT_BYTES;
        if self.text.len() + separator.len() >= ReaderLimits::MAX_TEXT_BYTES {
            if cut {
                self.mark_cut();
            }
            return;
        }
        self.text.push_str(separator);
        let start = self.text.len();
        let remaining = ReaderLimits::MAX_TEXT_BYTES.saturating_sub(start);
        let appended = clamp_utf8(&other.text, remaining);
        self.text.push_str(appended);
        let max_end = self.text.len();
        self.display_only.extend(
            other
                .display_only
                .into_iter()
                .map(|range| (start + range.start).min(max_end)..(start + range.end).min(max_end)),
        );
        for span in other.spans {
            let s = start + span.range.start;
            let e = start + span.range.end;
            if e <= max_end {
                self.add_span(s..e, span.style, span.link_uri);
            }
        }
        for tok in other.code_tokens {
            let s = start + tok.range.start as usize;
            let e = start + tok.range.end as usize;
            if e <= max_end {
                self.add_code_token(s, e, tok.class);
            }
        }
        if cut {
            self.mark_cut();
        }
    }

    fn add_code_token(&mut self, start: usize, end: usize, class: TokenClass) {
        if start >= end
            || end > self.text.len()
            || !self.text.is_char_boundary(start)
            || !self.text.is_char_boundary(end)
        {
            return;
        }
        let (Ok(s), Ok(e)) = (u32::try_from(start), u32::try_from(end)) else {
            return;
        };
        if let Some(last) = self.code_tokens.last_mut()
            && last.class == class
            && last.range.end == s
        {
            last.range.end = e;
        } else if self.code_tokens.len() < DocumentLimits::MAX_CODE_TOKENS
            && self.code_tokens.last().is_none_or(|last| last.range.end <= s)
        {
            self.code_tokens.push(CodeToken { range: s..e, class });
        }
    }

    fn add_span(&mut self, range: Range<usize>, style: InlineStyle, link_uri: Option<Arc<str>>) {
        if let Some(last) = self.spans.last_mut()
            && last.style == style
            && opt_arc_eq(last.link_uri.as_ref(), link_uri.as_ref())
            && last.range.end == range.start
        {
            last.range.end = range.end;
        } else if self.spans.len() < ReaderLimits::MAX_INLINES_PER_SPAN {
            self.spans.push(ParagraphSpan { range, style, link_uri });
        }
    }

    /// Split a prose paragraph into visual rows with list markers and inline runs.
    #[must_use]
    pub fn rows(&self) -> Vec<RawParagraphRow> {
        let body_start = if self.text.starts_with(QUOTE_BAR) {
            QUOTE_BAR.len_utf8()
        } else {
            0
        };
        let body = &self.text[body_start..];
        let mut out = Vec::new();
        let mut line_start = body_start;
        for line in body.split('\n').take(ReaderLimits::MAX_PARAGRAPHS_PER_BLOCK) {
            let (marker, item_body) = list_item(line);
            let item_offset = line.len() - item_body.len();
            let run_start = line_start + item_offset;
            let run_end = run_start + item_body.len();
            out.push(RawParagraphRow {
                marker,
                runs: self.runs_in(run_start, run_end, false),
            });
            line_start += line.len() + 1;
        }
        out
    }

    /// Resolve inline runs over a UTF-8 byte subslice of [`Self::text`].
    #[must_use]
    pub fn runs_in(&self, slice_start: usize, slice_end: usize, verbatim: bool) -> Vec<RawInlineRun> {
        let runs = self.collect_runs(slice_start, slice_end, verbatim);
        if self.has_wrapped_parts() && runs.len() == ReaderLimits::MAX_INLINES_PER_SPAN {
            // When style changes fill the budget, keep the whole line literal.
            return vec![RawInlineRun {
                text: self.text[slice_start..slice_end].to_owned(),
                style: InlineStyle::NONE,
                link_uri: None,
            }];
        }
        runs
    }

    fn collect_runs(&self, slice_start: usize, slice_end: usize, verbatim: bool) -> Vec<RawInlineRun> {
        let plain_runs = |s: &str| -> Vec<RawInlineRun> {
            if verbatim {
                vec![RawInlineRun {
                    text: s.to_owned(),
                    style: InlineStyle::NONE,
                    link_uri: None,
                }]
            } else {
                parse_inline_markdown(s)
            }
        };
        if self.spans.is_empty() {
            return plain_runs(&self.text[slice_start..slice_end]);
        }
        let mut cursor = slice_start;
        let end = slice_end;
        let mut result = Vec::new();
        let first = self.spans.partition_point(|span| span.range.end <= cursor);
        for span in &self.spans[first..] {
            if result.len() >= ReaderLimits::MAX_INLINES_PER_SPAN || span.range.start >= end {
                break;
            }
            if span.range.end <= cursor {
                continue;
            }
            let start = cursor.max(span.range.start);
            if cursor < start {
                let remaining = ReaderLimits::MAX_INLINES_PER_SPAN.saturating_sub(result.len());
                result.extend(plain_runs(&self.text[cursor..start]).into_iter().take(remaining));
            }
            if result.len() >= ReaderLimits::MAX_INLINES_PER_SPAN {
                break;
            }
            cursor = end.min(span.range.end);
            result.push(RawInlineRun {
                text: self.text[start..cursor].to_owned(),
                style: if verbatim { InlineStyle::NONE } else { span.style },
                link_uri: span.link_uri.clone(),
            });
        }
        if cursor < end && result.len() < ReaderLimits::MAX_INLINES_PER_SPAN {
            let remaining = ReaderLimits::MAX_INLINES_PER_SPAN.saturating_sub(result.len());
            result.extend(plain_runs(&self.text[cursor..end]).into_iter().take(remaining));
        }
        result
    }
}

/// Parse simple inline `**bold**` and `` `code` `` spans in unstyled text.
#[must_use]
pub fn parse_inline_markdown(text: &str) -> Vec<RawInlineRun> {
    if !text.contains('*') && !text.contains('`') {
        return if text.is_empty() {
            Vec::new()
        } else {
            vec![RawInlineRun {
                text: text.to_owned(),
                style: InlineStyle::NONE,
                link_uri: None,
            }]
        };
    }
    let chars: Vec<char> = text.chars().collect();
    let mut runs = Vec::new();
    let mut buffer = String::new();
    let mut i = 0;

    let flush = |buf: &mut String, out: &mut Vec<RawInlineRun>| {
        if !buf.is_empty() {
            if out.len() < ReaderLimits::MAX_INLINES_PER_SPAN {
                out.push(RawInlineRun {
                    text: std::mem::take(buf),
                    style: InlineStyle::NONE,
                    link_uri: None,
                });
            } else {
                buf.clear();
            }
        }
    };

    while i < chars.len() && runs.len() < ReaderLimits::MAX_INLINES_PER_SPAN {
        if chars[i] == '`'
            && let Some(rel) = chars[i + 1..].iter().position(|&c| c == '`')
            && rel > 0
        {
            flush(&mut buffer, &mut runs);
            if runs.len() >= ReaderLimits::MAX_INLINES_PER_SPAN {
                break;
            }
            let close = i + 1 + rel;
            let code_text: String = chars[i + 1..close].iter().collect();
            runs.push(RawInlineRun {
                text: code_text,
                style: InlineStyle::CODE,
                link_uri: None,
            });
            i = close + 1;
        } else if i + 1 < chars.len()
            && chars[i] == '*'
            && chars[i + 1] == '*'
            && let Some(close) = find_double_star(&chars, i + 2)
            && close > i + 2
        {
            flush(&mut buffer, &mut runs);
            if runs.len() >= ReaderLimits::MAX_INLINES_PER_SPAN {
                break;
            }
            let bold_text: String = chars[i + 2..close].iter().collect();
            runs.push(RawInlineRun {
                text: bold_text,
                style: InlineStyle::BOLD,
                link_uri: None,
            });
            i = close + 2;
        } else {
            buffer.push(chars[i]);
            i += 1;
        }
    }
    flush(&mut buffer, &mut runs);
    runs
}

/// Cut excess leading quote markers (`▎` or `>`) so total quote nesting depth
/// never exceeds [`ReaderLimits::MAX_NESTING_DEPTH`].
fn clamp_nesting_depth(text: &str, quoted: bool) -> Cow<'_, str> {
    let mut depth = usize::from(quoted);
    let mut keep_end = 0usize;
    let mut rest_start = 0usize;
    let mut exceeded = false;
    let mut idx = 0usize;

    while idx < text.len() {
        let slice = &text[idx..];
        let trimmed = slice.trim_start_matches(' ');
        let ws = slice.len() - trimmed.len();
        let Some(ch) = trimmed.chars().next() else {
            break;
        };
        if ch == QUOTE_BAR || ch == '>' {
            let after_marker = idx + ws + ch.len_utf8();
            let trailing_space = usize::from(text.as_bytes().get(after_marker) == Some(&b' '));
            let next = after_marker + trailing_space;
            depth += 1;
            if depth <= ReaderLimits::MAX_NESTING_DEPTH {
                keep_end = next;
            } else {
                exceeded = true;
            }
            rest_start = next;
            idx = next;
        } else {
            break;
        }
    }

    if !exceeded {
        return Cow::Borrowed(text);
    }
    let mut clamped = String::with_capacity(keep_end + text.len().saturating_sub(rest_start));
    clamped.push_str(&text[..keep_end]);
    clamped.push_str(&text[rest_start..]);
    Cow::Owned(clamped)
}

fn find_double_star(chars: &[char], from: usize) -> Option<usize> {
    if chars.len() < 2 || from >= chars.len() - 1 {
        return None;
    }
    (from..chars.len() - 1).find(|&idx| chars[idx] == '*' && chars[idx + 1] == '*')
}

fn is_heading(text: &str) -> bool {
    let title = text.trim_start_matches('#');
    (1..=6).contains(&(text.len() - title.len())) && (title.is_empty() || title.starts_with([' ', '\t']))
}

/// The width of the marker of a list row. Only Agy leaves a bullet alone.
fn item_marker_width(body: &str, kind: AgentKind) -> Option<usize> {
    let lone = kind == AgentKind::Agy && body.trim_end() == LONE_BULLET;
    if lone { Some(2) } else { list_marker_display_width(body) }
}

fn is_list_marker(text: &str) -> bool {
    list_marker_display_width(text).is_some()
}

/// Extract a leading bullet or numbered list marker from a line.
#[must_use]
pub(crate) fn list_item(line: &str) -> (Option<String>, &str) {
    for prefix in ["- ", "• ", "◦ "] {
        if let Some(rest) = line.strip_prefix(prefix) {
            return (Some("•".to_owned()), rest);
        }
    }
    let digits_len = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len > 0
        && let Some(rest) = line[digits_len..].strip_prefix(". ")
    {
        return (Some(format!("{}.", &line[..digits_len])), rest);
    }
    (None, line)
}

/// Interactive question state extracted from the terminal tail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RawQuestionState {
    /// The main input box stays open until the person opens these questions.
    Queued {
        questions: Vec<String>,
        seconds_left: Option<u16>,
    },
    Parsed(RawQuestionForm),
    Fallback {
        raw_lines: Vec<String>,
    },
}

/// One tab in a multi-question form header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawQuestionTab {
    pub title: String,
    pub is_answered: bool,
}

/// One selectable option in a question card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawQuestionOption {
    pub number: usize,
    pub label: String,
    pub description: String,
    pub is_checked: bool,
}

/// One confirmed question/answer pair on a review card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawReviewAnswer {
    pub question: String,
    pub value: String,
}

/// Summary of confirmed answers on a review card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawQuestionReview {
    pub tabs: Vec<String>,
    pub answers: Vec<RawReviewAnswer>,
}

/// Parsed interactive question form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawQuestionForm {
    pub tabs: Vec<RawQuestionTab>,
    /// Zero-based active tab index when proved by terminal SGR (`0..tabs.len()`
    /// for a question tab, or `tabs.len()` for the `Submit` review tab).
    pub active_tab: Option<usize>,
    pub question: String,
    pub options: Vec<RawQuestionOption>,
    pub other_option_number: Option<usize>,
    pub submit_option_number: Option<usize>,
    pub is_multi_select: bool,
    /// One-based option number currently marked by the terminal cursor (`❯`),
    /// or `None` when the cursor row cannot be determined with certainty.
    pub cursor_number: Option<usize>,
    /// Kind of row under the terminal cursor.
    pub focus: QuestionFocus,
    pub review: Option<RawQuestionReview>,
}

impl RawQuestionForm {
    /// The form that asks to submit the given answers. `review` is absent when
    /// the reader cannot prove its answer rows.
    pub(crate) fn is_review(&self) -> bool {
        self.review.is_some()
            || matches!(self.options.as_slice(), [submit, cancel] if is_review_options(&submit.label, &cancel.label))
    }
}

pub(crate) fn is_review_options(first: &str, second: &str) -> bool {
    first == "Submit answers" && second == "Cancel"
}

fn sgr_to_token_class(fg: TerminalColor, attributes: CellAttributes) -> Option<TokenClass> {
    if attributes.contains(CellAttributes::DIM) {
        return Some(TokenClass::Comment);
    }
    let by_color = match fg {
        TerminalColor::Ansi(1 | 2 | 9 | 10) => Some(TokenClass::String),
        TerminalColor::Ansi(3 | 11) => Some(TokenClass::Number),
        TerminalColor::Ansi(4 | 5 | 12 | 13) => Some(TokenClass::Keyword),
        TerminalColor::Ansi(6 | 14) => Some(TokenClass::Function),
        TerminalColor::Ansi(8 | 240..=250) => Some(TokenClass::Comment),
        TerminalColor::DefaultForeground | TerminalColor::DefaultBackground | TerminalColor::Ansi(_) => None,
        TerminalColor::Rgb(r, g, b) => {
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            if max.saturating_sub(min) < 28 {
                (max < 175).then_some(TokenClass::Comment)
            } else if r >= g && r >= b {
                if g > 150 && b < 120 {
                    Some(TokenClass::Number)
                } else {
                    Some(TokenClass::String)
                }
            } else if g >= r && g >= b {
                if b > 140 && r < 140 {
                    Some(TokenClass::Function)
                } else {
                    Some(TokenClass::String)
                }
            } else if g > 150 && r < 140 {
                Some(TokenClass::Function)
            } else {
                Some(TokenClass::Keyword)
            }
        }
    };
    by_color.or_else(|| {
        attributes
            .contains(CellAttributes::ITALIC)
            .then_some(TokenClass::Comment)
    })
}
