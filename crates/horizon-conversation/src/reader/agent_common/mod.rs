//! Shared builder, status, quote, and row-style helpers for line-format and
//! boxed-format terminal conversation readers.

pub(crate) mod codex;
pub(crate) mod tail;
mod uploads;

use std::collections::BTreeMap;

use crate::reader::OpenReply;
use crate::reader::common::{
    ActiveBlock, PrefixCut, PrefixKind, cut_line_prefix, ensure_code_mark, strip_left, trim_spaces, truncate_argument,
    update_fence,
};
use crate::reader::input::{
    CellAttributes, ReaderLimits, TerminalColor, TerminalLine, clamp_utf8, display_width, is_zero_width,
};
use crate::reader::layout::tables::clamp_pipe_table_columns;
use crate::reader::layout::{AnswerLine, LayoutColors, QUOTE_BAR, TABLE_RULE};
use crate::reader::raw::{RawBlock, RawBlockContent, RawDocument, RawParagraph, RawStatus};
use crate::reader::wrap::{WrapInfo, is_pipe_table_row};

pub(crate) use tail::{drop_agent_tail, is_agent_empty_prompt, is_agent_footer_hint, open_code_composer_bottom_edge};

/// Maximum leading spaces before a `┃` rail in boxed or Grok formats.
pub(crate) const MAX_RAIL_INDENT: usize = 2;

/// Maximum leading spaces before a `└` or `⎿` result hook line.
pub(crate) const MAX_RESULT_HOOK_INDENT: usize = 4;

/// Tool verb prefixes recognized in bullet and inline tool headers.
pub(crate) const AGENT_TOOL_VERBS: &[&str] = &[
    "added",
    "analyzed",
    "bash",
    "called",
    "calling",
    "checked",
    "created",
    "deleted",
    "edit",
    "edited",
    "explored",
    "fetch",
    "find",
    "found",
    "glob",
    "grep",
    "list",
    "listed",
    "ls",
    "patch",
    "patched",
    "ran",
    "read",
    "run",
    "running",
    "search",
    "searched",
    "shell",
    "updated",
    "viewed",
    "waited",
    "websearch",
    "write",
    "wrote",
];

/// Accumulates conversation blocks and trailing status while scanning a window.
pub(crate) struct TranscriptBuilder<'a, 'b> {
    window_base: u64,
    colors: &'a LayoutColors,
    on_answer: Option<&'b mut dyn FnMut(AnswerLine)>,
    pub blocks: Vec<RawBlock>,
    pub active: Option<ActiveBlock>,
    active_start: u64,
    upload_rows: uploads::UploadRows,
    pub latest_status: Option<RawStatus>,
    pub queued_previews: Vec<String>,
    pub saw_marker: bool,
}

impl<'a, 'b> TranscriptBuilder<'a, 'b> {
    #[must_use]
    pub fn new(window_base: u64, colors: &'a LayoutColors, on_answer: Option<&'b mut dyn FnMut(AnswerLine)>) -> Self {
        Self {
            window_base,
            colors,
            on_answer,
            blocks: Vec::new(),
            active: None,
            active_start: 0,
            upload_rows: uploads::UploadRows::default(),
            latest_status: None,
            queued_previews: Vec::new(),
            saw_marker: false,
        }
    }

    /// Continue the reply whose marker is above the parse window.
    pub fn continue_open_reply(&mut self, open: OpenReply) {
        self.active = Some(ActiveBlock::continued_reply(open.fence));
        self.active_start = open.marker_line;
        self.saw_marker = true;
    }

    #[must_use]
    pub const fn is_dry_run(&self) -> bool {
        self.on_answer.is_some()
    }

    #[must_use]
    pub const fn wrap(&self) -> &WrapInfo {
        &self.colors.wrap
    }

    #[must_use]
    pub fn active_prose_can_wrap(&self) -> bool {
        self.active.as_ref().is_some_and(ActiveBlock::can_wrap_prose)
    }

    #[must_use]
    pub const fn active_start_line(&self) -> Option<u64> {
        if self.active.is_some() {
            Some(self.active_start)
        } else {
            None
        }
    }

    pub fn flush(&mut self) {
        let uploads = std::mem::take(&mut self.upload_rows);
        if let Some(active) = self.active.take()
            && let Some(mut content) = active.finish()
            && self.blocks.len() < ReaderLimits::MAX_BLOCKS
        {
            uploads.finish(&mut content);
            self.blocks.push(RawBlock {
                id: self.active_start,
                content,
            });
        }
    }

    pub fn start_prose(
        &mut self,
        is_person: bool,
        text: &str,
        terminal_line: &TerminalLine,
        quoted: bool,
        line_no: u64,
    ) {
        self.flush();
        self.latest_status = None;
        self.saw_marker = true;
        self.active_start = line_no;
        let index = usize::try_from(line_no.saturating_sub(self.window_base)).unwrap_or(0);
        let is_table = !is_person && !quoted && is_pipe_table_row(text);
        let bounded = if is_table {
            clamp_pipe_table_columns(text)
        } else {
            std::borrow::Cow::Borrowed(text)
        };
        if !is_person
            && let Some(sink) = self.on_answer.as_deref_mut()
            && !bounded.is_empty()
            && !is_table
        {
            sink(AnswerLine {
                index,
                text: bounded.clone().into_owned(),
                quoted,
            });
        }
        let reference = if is_person {
            None
        } else {
            self.colors.reference(index, quoted)
        };
        let line_for_para = if self.on_answer.is_none() {
            Some(terminal_line)
        } else {
            None
        };
        let mut in_fence = None;
        if !quoted {
            let fence_line = if is_person {
                bounded.as_ref()
            } else {
                bounded.as_ref().trim_start_matches('\u{2063}').trim_start_matches(' ')
            };
            update_fence(&mut in_fence, fence_line);
        }
        let para_text = if !is_person && in_fence.is_some() {
            ensure_code_mark(bounded.as_ref())
        } else {
            std::borrow::Cow::Borrowed(bounded.as_ref())
        };
        let paragraph = self
            .colors
            .linked_tables
            .get(&index)
            .cloned()
            .unwrap_or_else(|| RawParagraph::new_with_kind(&para_text, line_for_para, quoted, is_table, reference));
        let last_table = is_table;
        let table_rows = usize::from(last_table && bounded.as_ref() != TABLE_RULE);
        self.active = Some(ActiveBlock::Prose {
            is_person,
            paragraphs: vec![paragraph],
            new_para: false,
            last_table,
            table_rows,
            last_len: para_text.chars().count(),
            in_fence,
        });
    }

    /// Append a recognized title without interpreting its accent as inline code.
    pub fn append_plain_title(&mut self, title: &str, line_no: u64) {
        if self.active.is_none() {
            self.latest_status = None;
            self.active_start = line_no;
            self.active = Some(ActiveBlock::continued_reply(None));
        }
        if let Some(active) = self.active.as_mut() {
            active.append_prose(title, None, false, false, None, None);
        }
    }

    pub fn start_tool(&mut self, name: String, arg: String, closed: bool, line_no: u64) {
        self.flush();
        self.latest_status = None;
        self.saw_marker = true;
        self.active_start = line_no;
        self.active = Some(ActiveBlock::Tool { name, arg, closed });
    }

    pub fn append_result(&mut self, plain: &str, raw: &str, line_no: u64) {
        if let Some(active) = self.active.as_mut()
            && active.is_result()
        {
            active.append_result(plain, raw);
        } else {
            self.flush();
            self.active_start = line_no;
            self.active = Some(ActiveBlock::Result {
                plain: vec![clamp_utf8(plain, ReaderLimits::MAX_TEXT_BYTES).to_owned()],
                raw: vec![clamp_utf8(raw, ReaderLimits::MAX_TEXT_BYTES).to_owned()],
            });
        }
    }

    pub fn append_agent(
        &mut self,
        plain: &str,
        terminal_line: &TerminalLine,
        line_no: u64,
        allow_ascii_quote: bool,
        require_styled_thin_bar: bool,
    ) {
        let index = usize::try_from(line_no.saturating_sub(self.window_base)).unwrap_or(0);
        let in_fence = self.active.as_ref().is_some_and(ActiveBlock::is_in_fence);
        let is_wrapped = self.active_prose_can_wrap() && self.colors.wrap.is_wrapped(index);
        let last_quoted = self.active.as_ref().is_some_and(ActiveBlock::last_is_quoted);
        let quoted = if in_fence || (is_wrapped && !last_quoted) {
            None
        } else {
            quote_line_text(plain, terminal_line, allow_ascii_quote, require_styled_thin_bar)
        };
        let is_person_active = matches!(self.active, Some(ActiveBlock::Prose { is_person: true, .. }));
        let text = if !is_person_active && in_fence {
            strip_left(plain, 2)
        } else {
            quoted.as_deref().unwrap_or_else(|| trim_spaces(plain))
        };
        let is_quoted = quoted.is_some();
        if let Some(ActiveBlock::Prose { is_person, .. }) = self.active {
            let is_table = !is_person && !is_wrapped && !is_quoted && is_pipe_table_row(text);
            if !is_person
                && let Some(sink) = self.on_answer.as_deref_mut()
                && !text.is_empty()
                && !is_table
            {
                sink(AnswerLine {
                    index,
                    text: text.to_owned(),
                    quoted: is_quoted,
                });
            }
            let line_for_para = if self.on_answer.is_none() {
                Some(terminal_line)
            } else {
                None
            };
            let reference = self.colors.reference(index, is_quoted);
            let table = self.colors.linked_tables.get(&index);
            if let Some(active) = self.active.as_mut() {
                active.append_prose(text, line_for_para, is_quoted, is_wrapped, reference, table);
            }
        } else {
            self.start_prose(false, text, terminal_line, is_quoted, line_no);
        }
    }

    pub fn append_person_continuation(&mut self, text: &str, terminal_line: &TerminalLine, index: usize) {
        let is_wrapped = self.active_prose_can_wrap() && self.colors.wrap.is_wrapped(index);
        let line_for_para = if self.on_answer.is_none() {
            Some(terminal_line)
        } else {
            None
        };
        let table = self.colors.linked_tables.get(&index);
        if let Some(active) = self.active.as_mut() {
            if line_for_para.is_some() {
                self.upload_rows.record(active);
            }
            active.append_prose(text, line_for_para, false, is_wrapped, None, table);
        }
    }

    pub fn append_pre_marker(&mut self, plain: &str, terminal_line: &TerminalLine, line_no: u64) {
        self.latest_status = None;
        let line_for_para = if self.on_answer.is_none() {
            Some(terminal_line)
        } else {
            None
        };
        if let Some(ActiveBlock::PreMarker(lines)) = self.active.as_mut() {
            if lines.len() < ReaderLimits::MAX_PARAGRAPHS_PER_BLOCK {
                lines.push(RawParagraph::new(plain, line_for_para, false, None));
            }
        } else {
            self.active_start = line_no;
            self.active = Some(ActiveBlock::PreMarker(vec![RawParagraph::new(
                plain,
                line_for_para,
                false,
                None,
            )]));
        }
    }

    pub fn emit_box(
        &mut self,
        rows: &[(usize, String, String)],
        terminal_slice: &[TerminalLine],
        tool: Option<(String, String)>,
    ) {
        let Some(first) = rows.first() else {
            return;
        };
        self.flush();
        self.latest_status = None;
        self.saw_marker = true;
        let first_id = self.window_base.saturating_add(first.0 as u64);
        if let Some((name, argument)) = tool {
            if self.blocks.len() < ReaderLimits::MAX_BLOCKS {
                let bounded_name = clamp_utf8(&name, ReaderLimits::MAX_TEXT_BYTES).to_owned();
                let bounded_arg = clamp_utf8(&argument, ReaderLimits::MAX_TEXT_BYTES).to_owned();
                let preview = truncate_argument(&bounded_arg);
                self.blocks.push(RawBlock {
                    id: first_id,
                    content: RawBlockContent::Tool {
                        name: bounded_name,
                        argument: bounded_arg,
                        preview,
                    },
                });
            }
            let body = trim_empty_rows(&rows[1..]);
            if let Some(res_first) = body.first()
                && self.blocks.len() < ReaderLimits::MAX_BLOCKS
            {
                let limit = body.len().min(ReaderLimits::MAX_RESULT_LINES);
                let plain_lines: Vec<String> = body[..limit]
                    .iter()
                    .map(|r| clamp_utf8(&r.1, ReaderLimits::MAX_TEXT_BYTES).to_owned())
                    .collect();
                let raw_lines: Vec<String> = body[..limit]
                    .iter()
                    .map(|r| clamp_utf8(&r.2, ReaderLimits::MAX_TEXT_BYTES).to_owned())
                    .collect();
                self.blocks.push(RawBlock {
                    id: self.window_base.saturating_add(res_first.0 as u64),
                    content: RawBlockContent::Result { plain_lines, raw_lines },
                });
            }
            return;
        }
        self.start_prose(true, trim_spaces(&first.1), &terminal_slice[first.0], false, first_id);
        for row in &rows[1..] {
            let trimmed = trim_spaces(&row.1);
            if trimmed.is_empty() {
                if let Some(active) = self.active.as_mut() {
                    active.append_blank();
                }
            } else {
                let line_for_para = if self.on_answer.is_none() {
                    Some(&terminal_slice[row.0])
                } else {
                    None
                };
                if let Some(active) = self.active.as_mut() {
                    active.append_prose(trimmed, line_for_para, false, false, None, None);
                }
            }
        }
        self.flush();
    }

    #[must_use]
    pub fn finish(mut self) -> RawDocument {
        self.flush();
        if self.blocks.is_empty() && self.latest_status.is_none() && self.queued_previews.is_empty() {
            RawDocument::no_conversation_form()
        } else {
            RawDocument {
                has_conversation_form: true,
                blocks: self.blocks,
                status: self.latest_status,
                queued_previews: self.queued_previews,
                permission_prompt: None,
            }
        }
    }
}

/// Extract quoted text from a line prefixed with `▎`, `│`, or indented `>`.
#[must_use]
pub(crate) fn quote_line_text(
    plain: &str,
    line: &TerminalLine,
    allow_ascii: bool,
    require_styled_thin_bar: bool,
) -> Option<String> {
    let t = trim_spaces(plain);
    if let Some(rest) = t.strip_prefix(QUOTE_BAR) {
        return Some(trim_spaces(rest).to_owned());
    }
    if t == "│" || t.starts_with("│ ") {
        let mut rest = t.strip_prefix("│ ").unwrap_or("");
        while let Some(next) = rest.strip_prefix("│ ") {
            rest = next;
        }
        if rest == "│" {
            rest = "";
        }
        if rest.contains('│')
            || rest.chars().any(|ch| {
                matches!(
                    ch,
                    '┌' | '┐' | '└' | '┘' | '╭' | '╮' | '╰' | '╯' | '├' | '┤' | '┬' | '┴' | '┼'
                )
            })
        {
            return None;
        }
        if require_styled_thin_bar && line.has_ansi() && !thin_bar_is_styled(line) {
            return None;
        }
        return Some(trim_spaces(rest).to_owned());
    }
    if allow_ascii && plain.starts_with(' ') && (t == ">" || t.starts_with("> ")) {
        let rest = t.strip_prefix('>').unwrap_or("");
        return Some(trim_spaces(rest).to_owned());
    }
    None
}

fn thin_bar_is_styled(line: &TerminalLine) -> bool {
    let mut col = 0usize;
    for run in &line.runs {
        let Some(slice) = line.text.get(run.start..run.end) else {
            continue;
        };
        for ch in slice.chars() {
            if is_zero_width(ch) {
                continue;
            }
            let w = display_width(ch);
            if col + w > 60 {
                return true;
            }
            if ch == '│' {
                return run.attributes.contains(CellAttributes::DIM) || run.fg != TerminalColor::DefaultForeground;
            }
            col += w;
        }
    }
    true
}

const HEAVY_RAIL_PREFIX: PrefixKind<'static> = PrefixKind::Marker {
    max_indent: MAX_RAIL_INDENT,
    glyphs: &['┃'],
    require_space_after_glyph: false,
    max_padding: 2,
};

const AGENT_RESULT_HOOK_PREFIX: PrefixKind<'static> = PrefixKind::Marker {
    max_indent: MAX_RESULT_HOOK_INDENT,
    glyphs: &['└', '⎿'],
    require_space_after_glyph: true,
    max_padding: 2,
};

/// Return `true` when `plain` starts with a `┃` rail within [`MAX_RAIL_INDENT`] leading spaces.
#[must_use]
pub(crate) fn is_heavy_rail(plain: &str) -> bool {
    cut_line_prefix(plain, HEAVY_RAIL_PREFIX).is_some()
}

/// Cut a leading `┃` rail (within [`MAX_RAIL_INDENT`] spaces) and up to two
/// fixed padding spaces, returning the single [`PrefixCut`] used for both plain
/// and raw forms while preserving any extra indentation beyond the padding.
#[must_use]
pub(crate) fn strip_heavy_border(plain: &str) -> PrefixCut<'_> {
    cut_line_prefix(plain, HEAVY_RAIL_PREFIX).unwrap_or(PrefixCut { cut: 0, body: plain })
}

/// Cut a leading `└` or `⎿` result hook line within [`MAX_RESULT_HOOK_INDENT`]
/// spaces and up to two fixed padding spaces, returning the single [`PrefixCut`]
/// used for both plain and raw forms.
#[must_use]
pub(crate) fn parse_result_hook(plain: &str) -> Option<PrefixCut<'_>> {
    cut_line_prefix(plain, AGENT_RESULT_HOOK_PREFIX)
}

/// Return the uniform non-default background color when a pre-parsed line is a
/// full-row band (`>= 20` columns within the first 260 columns).
#[must_use]
pub(crate) fn full_row_band_bg(line: &TerminalLine) -> Option<TerminalColor> {
    if !line.has_ansi() {
        return None;
    }
    let mut col = 0usize;
    let mut first_bg: Option<TerminalColor> = None;
    'runs: for run in &line.runs {
        let Some(slice) = line.text.get(run.start..run.end) else {
            continue;
        };
        let mut run_cols = 0usize;
        for ch in slice.chars() {
            if is_zero_width(ch) {
                continue;
            }
            let w = display_width(ch);
            if col + run_cols + w > 260 {
                break;
            }
            run_cols += w;
        }
        if run_cols == 0 {
            if col >= 260 {
                break 'runs;
            }
            continue;
        }
        if first_bg.is_none() {
            if run.bg == TerminalColor::DefaultBackground {
                return None;
            }
            first_bg = Some(run.bg);
        } else if first_bg != Some(run.bg) {
            return None;
        }
        col += run_cols;
        if col >= 260 {
            break 'runs;
        }
    }
    (col >= 20).then_some(first_bg?)
}

/// Return `true` when the first non-space cell of `line` (within 120 columns) is bold.
#[must_use]
pub(crate) fn has_bold_text(line: &TerminalLine) -> bool {
    if !line.has_ansi() {
        return false;
    }
    let mut col = 0usize;
    for run in &line.runs {
        let Some(slice) = line.text.get(run.start..run.end) else {
            continue;
        };
        for ch in slice.chars() {
            if is_zero_width(ch) {
                continue;
            }
            let w = display_width(ch);
            if col + w > 120 {
                return false;
            }
            if ch != ' ' {
                return run.attributes.contains(CellAttributes::BOLD);
            }
            col += w;
        }
    }
    false
}

/// Return `true` when the first prompt body cell of `line` (within 80 columns) is
/// dimmed or dark-gray placeholder text.
#[must_use]
pub(crate) fn is_dim_placeholder(line: &TerminalLine) -> bool {
    if !line.has_ansi() {
        return false;
    }
    let mut col = 0usize;
    for run in &line.runs {
        let Some(slice) = line.text.get(run.start..run.end) else {
            continue;
        };
        for ch in slice.chars() {
            if is_zero_width(ch) {
                continue;
            }
            let w = display_width(ch);
            if col + w > 80 {
                return false;
            }
            if !matches!(ch, ' ' | '\u{00A0}' | '›' | '>' | '❯') {
                return run.attributes.contains(CellAttributes::DIM) || run.fg == TerminalColor::Ansi(8);
            }
            col += w;
        }
    }
    false
}

/// Split a `Verb argument` header against an allowlist of lowercase ASCII tool verbs.
#[must_use]
pub(crate) fn split_verb_arg(text: &str, verbs: &[&str], require_arg: bool) -> Option<(String, String)> {
    let trimmed = text.trim_start();
    let probe = clamp_utf8(trimmed, 17);
    let head_end = probe
        .find(char::is_whitespace)
        .unwrap_or(if trimmed.len() <= 16 { trimmed.len() } else { 17 });
    if head_end == 0 || head_end > 16 {
        return None;
    }
    let head = &trimmed[..head_end];
    if !verbs.iter().any(|verb| head.eq_ignore_ascii_case(verb)) {
        return None;
    }
    let arg = trim_spaces(&trimmed[head_end..]);
    if !require_arg || !arg.is_empty() {
        Some((head.to_owned(), arg.to_owned()))
    } else {
        None
    }
}

/// Trim leading and trailing empty rows from a collected box span.
#[must_use]
pub(crate) fn trim_empty_rows(rows: &[(usize, String, String)]) -> &[(usize, String, String)] {
    let Some(lo) = rows.iter().position(|r| !trim_spaces(&r.1).is_empty()) else {
        return &[];
    };
    let Some(hi) = rows.iter().rposition(|r| !trim_spaces(&r.1).is_empty()) else {
        return &[];
    };
    &rows[lo..=hi]
}

/// Deterministic map of sidebar column candidates.
pub(crate) type SidebarCounts = BTreeMap<usize, (usize, TerminalColor)>;
