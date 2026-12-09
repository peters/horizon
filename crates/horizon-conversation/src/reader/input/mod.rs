//! Bounded terminal line input, SGR/OSC 8 parsing, and cell encoding.

use std::borrow::Cow;
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign};
use std::sync::Arc;

mod sgr;

use crate::DocumentLimits;

pub(crate) use sgr::{
    advance_escape, byte_end_for_cols, display_width, inspect_line_runs, is_zero_width, parse_sgr_runs,
};

/// Centralized bounds for untrusted terminal lines entering the reader.
pub struct ReaderLimits;

impl ReaderLimits {
    /// Maximum number of trailing terminal lines examined in one reader pass.
    pub const MAX_PARSED_LINES: usize = 2_000;
    /// Maximum byte length accepted for a single raw terminal line.
    pub const MAX_LINE_BYTES: usize = 16 * 1024;
    /// Maximum number of style runs kept for a single terminal line.
    pub const MAX_RUNS_PER_LINE: usize = 1_024;
    /// Maximum number of parsed cells for a single terminal line.
    pub const MAX_CELLS_PER_LINE: usize = 4_096;
    /// Maximum number of CSI parameter bytes parsed in one escape sequence.
    pub const MAX_CSI_PARAM_BYTES: usize = 48;
    /// Maximum byte length of an OSC 8 hyperlink target.
    pub const MAX_LINK_BYTES: usize = 2_048;
    /// Maximum combining scalars attached to a single base terminal cell.
    pub const MAX_COMBINING_SCALARS: usize = 4;
    /// Maximum blocks emitted by a single reader pass.
    pub const MAX_BLOCKS: usize = DocumentLimits::MAX_BLOCKS;
    /// Maximum paragraphs kept in a single raw person or agent block.
    pub const MAX_PARAGRAPHS_PER_BLOCK: usize = DocumentLimits::MAX_NODES_PER_CONTAINER;
    /// Maximum lines kept in a single raw tool result block.
    pub const MAX_RESULT_LINES: usize = DocumentLimits::MAX_TOOL_PREVIEW_LINES;
    /// Maximum columns kept in a single normalized or raw table row.
    pub const MAX_TABLE_COLUMNS: usize = DocumentLimits::MAX_TABLE_COLUMNS;
    /// Maximum data rows kept in a single table.
    pub const MAX_TABLE_ROWS: usize = DocumentLimits::MAX_TABLE_ROWS;
    /// Maximum quote nesting depth kept on a single prose line.
    pub const MAX_NESTING_DEPTH: usize = DocumentLimits::MAX_NESTING_DEPTH;
    /// Maximum selectable options or tabs kept in a question card.
    pub const MAX_QUESTION_OPTIONS: usize = DocumentLimits::MAX_QUESTION_OPTIONS;
    /// Maximum inline runs kept in a single paragraph row or span list.
    pub const MAX_INLINES_PER_SPAN: usize = DocumentLimits::MAX_INLINES_PER_SPAN;
    /// Maximum byte length of a single text payload in a raw block.
    pub const MAX_TEXT_BYTES: usize = DocumentLimits::MAX_TEXT_BYTES;
    /// Maximum byte length of a status line.
    pub const MAX_STATUS_BYTES: usize = DocumentLimits::MAX_STATUS_BYTES;
}

/// Terminal foreground or background color class.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TerminalColor {
    DefaultForeground,
    DefaultBackground,
    Ansi(u8),
    Rgb(u8, u8, u8),
}

/// Bit-flag attributes parsed from SGR escape sequences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CellAttributes(u8);

impl CellAttributes {
    pub const NONE: Self = Self(0);
    pub const BOLD: Self = Self(1 << 0);
    pub const DIM: Self = Self(1 << 1);
    pub const ITALIC: Self = Self(1 << 2);
    pub const UNDERLINE: Self = Self(1 << 3);
    pub const INVERSE: Self = Self(1 << 4);
    pub const STRIKETHROUGH: Self = Self(1 << 5);

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }

    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }
}

impl BitOr for CellAttributes {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for CellAttributes {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for CellAttributes {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for CellAttributes {
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

/// One parsed terminal grid cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalCell {
    pub text: String,
    pub fg: TerminalColor,
    pub bg: TerminalColor,
    pub attributes: CellAttributes,
    pub link_uri: Option<Arc<str>>,
}

/// One contiguous styled byte range within a [`TerminalLine::text`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyleRun {
    /// Start byte offset in [`TerminalLine::text`].
    pub start: usize,
    /// Exclusive end byte offset in [`TerminalLine::text`].
    pub end: usize,
    pub fg: TerminalColor,
    pub bg: TerminalColor,
    pub attributes: CellAttributes,
    pub link_uri: Option<Arc<str>>,
}

/// One terminal line with its plain text, bounded style runs, and raw SGR text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalLine {
    /// Plain visible text with escape sequences stripped.
    pub text: String,
    /// Styled spans over [`Self::text`], bounded by [`ReaderLimits::MAX_RUNS_PER_LINE`].
    pub runs: Vec<StyleRun>,
    /// Bounded raw escape-bearing line text used for tool result lines.
    raw: String,
    /// Whether the original input contained ANSI escape sequences or non-default styling.
    has_ansi: bool,
    /// Whether any style run on this line carries an OSC 8 link target.
    has_links: bool,
    /// Whether this terminal grid row soft-wraps onto the next row (`WRAPLINE`).
    wrapped: bool,
}

impl TerminalLine {
    /// Parse a raw terminal line containing SGR and OSC 8 escape sequences.
    #[must_use]
    pub fn from_raw(raw: &str) -> Self {
        let clamped = clamp_utf8(raw, ReaderLimits::MAX_LINE_BYTES);
        if !clamped.as_bytes().contains(&0x1B) {
            let runs = if clamped.is_empty() {
                Vec::new()
            } else {
                vec![StyleRun {
                    start: 0,
                    end: clamped.len(),
                    fg: TerminalColor::DefaultForeground,
                    bg: TerminalColor::DefaultBackground,
                    attributes: CellAttributes::NONE,
                    link_uri: None,
                }]
            };
            return Self {
                text: clamped.to_owned(),
                runs,
                raw: clamped.to_owned(),
                has_ansi: false,
                has_links: false,
                wrapped: false,
            };
        }
        let parsed = parse_sgr_runs(clamped, None);
        Self {
            text: parsed.text,
            runs: parsed.runs,
            raw: clamped.to_owned(),
            has_ansi: true,
            has_links: parsed.has_links,
            wrapped: false,
        }
    }

    /// Parse a raw line clipped to `max_cols` terminal columns, matching a
    /// cell-backed viewport snapshot.
    #[must_use]
    pub fn from_raw_cols(raw: &str, max_cols: usize) -> Self {
        let clamped = clamp_utf8(raw, ReaderLimits::MAX_LINE_BYTES);
        let parsed = parse_sgr_runs(clamped, Some(max_cols));
        let encoded = encode_runs(&parsed.text, &parsed.runs);
        let clamped_raw = clamp_utf8(&encoded, ReaderLimits::MAX_LINE_BYTES).to_owned();
        let has_ansi = clamped_raw.as_bytes().contains(&0x1B);
        Self {
            text: parsed.text,
            runs: parsed.runs,
            raw: clamped_raw,
            has_ansi,
            has_links: parsed.has_links,
            wrapped: false,
        }
    }

    /// Construct a line directly from terminal cells.
    #[must_use]
    pub fn from_cells(cells: &[TerminalCell]) -> Self {
        let bounded = if cells.len() > ReaderLimits::MAX_CELLS_PER_LINE {
            &cells[..ReaderLimits::MAX_CELLS_PER_LINE]
        } else {
            cells
        };
        let (text, runs, has_links) = cells_to_text_and_runs(bounded);
        let encoded = encode_runs(&text, &runs);
        let clamped_raw = clamp_utf8(&encoded, ReaderLimits::MAX_LINE_BYTES).to_owned();
        let has_ansi = clamped_raw.as_bytes().contains(&0x1B);
        Self {
            text,
            runs,
            raw: clamped_raw,
            has_ansi,
            has_links,
            wrapped: false,
        }
    }

    /// Return `true` when this terminal grid row soft-wraps onto the next row (`WRAPLINE`).
    #[must_use]
    pub const fn is_wrapped(&self) -> bool {
        self.wrapped
    }

    /// Mark whether this terminal grid row soft-wraps onto the next row (`WRAPLINE`).
    #[must_use]
    pub const fn with_wrapped(mut self, wrapped: bool) -> Self {
        self.wrapped = wrapped;
        self
    }

    /// Borrow the raw escape-bearing representation of this line.
    #[must_use]
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// Return `true` when this line carried ANSI escapes or non-default styling.
    #[must_use]
    pub(crate) const fn has_ansi(&self) -> bool {
        self.has_ansi
    }

    /// Return `true` when any style run on this line carries an OSC 8 link target.
    #[must_use]
    pub(crate) const fn has_links(&self) -> bool {
        self.has_links
    }

    /// Return a copy of this line clipped to at most `max_cols` display columns
    /// without re-parsing SGR sequences.
    #[must_use]
    pub(crate) fn crop_to_cols(&self, max_cols: usize) -> Self {
        if max_cols == 0 {
            return Self {
                text: String::new(),
                runs: Vec::new(),
                raw: String::new(),
                has_ansi: false,
                has_links: false,
                wrapped: false,
            };
        }
        let byte_end = byte_end_for_cols(&self.text, max_cols);
        if byte_end == self.text.len() {
            return self.clone();
        }
        let text = self.text[..byte_end].to_owned();
        let mut runs = Vec::new();
        let mut has_links = false;
        for run in &self.runs {
            if run.start >= byte_end {
                break;
            }
            let end = run.end.min(byte_end);
            if run.start < end {
                if run.link_uri.is_some() {
                    has_links = true;
                }
                runs.push(StyleRun {
                    start: run.start,
                    end,
                    fg: run.fg,
                    bg: run.bg,
                    attributes: run.attributes,
                    link_uri: run.link_uri.clone(),
                });
            }
        }
        let raw = if self.has_ansi {
            crop_ansi_raw(&self.raw, max_cols)
        } else {
            text.clone()
        };
        let has_ansi = raw.as_bytes().contains(&0x1B);
        Self {
            text,
            runs,
            raw,
            has_ansi,
            has_links,
            wrapped: false,
        }
    }
}

fn crop_ansi_raw(raw: &str, max_cols: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_cols.saturating_mul(4)));
    let bytes = raw.as_bytes();
    let mut idx = 0usize;
    let mut col = 0usize;
    let mut saw_esc = false;
    while idx < bytes.len() {
        if bytes[idx] == 0x1B {
            let next = advance_escape(raw, idx);
            if out.len() + (next - idx) > ReaderLimits::MAX_LINE_BYTES {
                break;
            }
            out.push_str(&raw[idx..next]);
            saw_esc = true;
            idx = next;
            continue;
        }
        let Some(ch) = raw[idx..].chars().next() else {
            break;
        };
        let v = ch as u32;
        if v == 0x09 {
            let tab_width = 8 - (col % 8);
            if col + tab_width > max_cols {
                let remaining = max_cols.saturating_sub(col);
                for _ in 0..remaining {
                    if out.len() + 1 > ReaderLimits::MAX_LINE_BYTES {
                        break;
                    }
                    out.push(' ');
                }
                break;
            }
            if out.len() + 1 > ReaderLimits::MAX_LINE_BYTES {
                break;
            }
            out.push('\t');
            col += tab_width;
            idx += 1;
            continue;
        }
        let w = display_width(ch);
        if col + w > max_cols {
            break;
        }
        if out.len() + ch.len_utf8() > ReaderLimits::MAX_LINE_BYTES {
            break;
        }
        out.push(ch);
        col += w;
        idx += ch.len_utf8();
    }
    if saw_esc && idx < bytes.len() && out.len() + 4 <= ReaderLimits::MAX_LINE_BYTES {
        out.push_str("\x1b[0m");
    }
    out
}

/// Bounded terminal input passed to a conversation reader.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalLines {
    /// Absolute terminal log line number of `lines[0]`.
    pub base_line: u64,
    /// Ordered terminal lines (scrollback followed by screen).
    pub lines: Vec<TerminalLine>,
}

impl TerminalLines {
    /// Build a [`TerminalLines`] input from raw escape-bearing lines.
    #[must_use]
    pub fn from_raw_lines<I, S>(base_line: u64, lines: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let parsed = lines
            .into_iter()
            .map(|line| TerminalLine::from_raw(line.as_ref()))
            .collect();
        Self {
            base_line,
            lines: parsed,
        }
    }

    /// Build a [`TerminalLines`] input from raw lines parsed into a fixed-width
    /// cell viewport.
    #[must_use]
    pub fn from_raw_lines_cols<I, S>(base_line: u64, max_cols: usize, lines: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let parsed = lines
            .into_iter()
            .map(|line| TerminalLine::from_raw_cols(line.as_ref(), max_cols))
            .collect();
        Self {
            base_line,
            lines: parsed,
        }
    }

    /// Join consecutive rows whose terminal grid soft-wrap flag (`WRAPLINE`) is
    /// set into single logical lines, preserving exact style runs and OSC 8 links.
    ///
    /// Returns [`Cow::Borrowed`] with zero allocations when no row is wrapped.
    #[must_use]
    pub fn join_soft_wrapped(&self) -> Cow<'_, Self> {
        if !self.lines.iter().any(TerminalLine::is_wrapped) {
            return Cow::Borrowed(self);
        }

        let mut joined = Vec::with_capacity(self.lines.len());
        let mut idx = 0;
        while idx < self.lines.len() {
            if !self.lines[idx].is_wrapped() || idx + 1 == self.lines.len() {
                let mut single = self.lines[idx].clone();
                single.wrapped = false;
                joined.push(single);
                idx += 1;
                continue;
            }
            let mut end = idx + 1;
            while end < self.lines.len() && self.lines[end - 1].is_wrapped() {
                end += 1;
            }
            joined.push(join_wrapped_group(&self.lines[idx..end]));
            idx = end;
        }
        Cow::Owned(Self {
            base_line: self.base_line,
            lines: joined,
        })
    }
}

fn join_wrapped_group(group: &[TerminalLine]) -> TerminalLine {
    let total_len: usize = group
        .iter()
        .map(|row| row.text.len())
        .sum::<usize>()
        .min(ReaderLimits::MAX_LINE_BYTES);
    let mut text = String::with_capacity(total_len);
    let mut runs: Vec<StyleRun> = Vec::new();
    let mut has_ansi = false;
    let mut has_links = false;

    for row in group {
        has_ansi |= row.has_ansi;
        let remaining = ReaderLimits::MAX_LINE_BYTES.saturating_sub(text.len());
        if remaining == 0 {
            break;
        }
        let piece = clamp_utf8(&row.text, remaining);
        let offset = text.len();
        text.push_str(piece);
        for run in &row.runs {
            let start = run.start.min(piece.len());
            let end = run.end.min(piece.len());
            if start >= end {
                continue;
            }
            let abs_start = offset + start;
            let abs_end = offset + end;
            if run.link_uri.is_some() {
                has_links = true;
            }
            if let Some(last) = runs.last_mut()
                && last.end == abs_start
                && last.fg == run.fg
                && last.bg == run.bg
                && last.attributes == run.attributes
                && last.link_uri == run.link_uri
            {
                last.end = abs_end;
            } else if runs.len() < ReaderLimits::MAX_RUNS_PER_LINE {
                runs.push(StyleRun {
                    start: abs_start,
                    end: abs_end,
                    fg: run.fg,
                    bg: run.bg,
                    attributes: run.attributes,
                    link_uri: run.link_uri.clone(),
                });
            }
        }
    }

    let raw = if has_ansi {
        let encoded = encode_runs(&text, &runs);
        clamp_utf8(&encoded, ReaderLimits::MAX_LINE_BYTES).to_owned()
    } else {
        text.clone()
    };
    has_ansi |= raw.as_bytes().contains(&0x1B);
    TerminalLine {
        text,
        runs,
        raw,
        has_ansi,
        has_links,
        wrapped: false,
    }
}

/// Clamp `s` to at most `max_bytes` bytes on a UTF-8 character boundary.
#[must_use]
pub(crate) fn clamp_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Append `part` to `out` (preceded by `sep` when `out` is non-empty) without
/// exceeding `max_bytes` UTF-8 bytes.
pub(crate) fn push_bounded(out: &mut String, part: &str, sep: &str, max_bytes: usize) {
    if part.is_empty() || out.len() >= max_bytes {
        return;
    }
    if !out.is_empty() && !sep.is_empty() {
        if out.len() + sep.len() >= max_bytes {
            return;
        }
        out.push_str(sep);
    }
    let remaining = max_bytes.saturating_sub(out.len());
    out.push_str(clamp_utf8(part, remaining));
}

/// Fast equality check for optional shared link targets, using pointer
/// identity before falling back to string comparison.
#[must_use]
pub(crate) fn opt_arc_eq(a: Option<&Arc<str>>, b: Option<&Arc<str>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => Arc::ptr_eq(x, y) || x == y,
        _ => false,
    }
}

/// Locate the last occurrence of `needle` in `line.text` (optionally clipped
/// to `max_cols` display columns), returning `(match_start, overlapping_runs)`.
#[must_use]
pub(crate) fn find_line_runs<'a>(
    needle: &str,
    line: &'a TerminalLine,
    max_cols: Option<usize>,
) -> Option<(usize, &'a [StyleRun])> {
    if needle.is_empty() {
        return None;
    }
    let search_text = match max_cols {
        Some(cols) => &line.text[..byte_end_for_cols(&line.text, cols)],
        None => line.text.as_str(),
    };
    let start = if search_text.ends_with(needle) {
        search_text.len() - needle.len()
    } else {
        search_text.rfind(needle)?
    };
    let end = start + needle.len();
    let first = line.runs.partition_point(|r| r.end <= start);
    let rest = &line.runs[first..];
    let count = rest.partition_point(|r| r.start < end);
    Some((start, &rest[..count]))
}

fn cells_to_text_and_runs(cells: &[TerminalCell]) -> (String, Vec<StyleRun>, bool) {
    let mut text = String::new();
    let mut runs: Vec<StyleRun> = Vec::new();
    let mut has_links = false;
    for cell in cells {
        if cell.text.is_empty() {
            continue;
        }
        let remaining = ReaderLimits::MAX_LINE_BYTES.saturating_sub(text.len());
        if remaining == 0 {
            break;
        }
        let piece = clamp_utf8(&cell.text, remaining);
        if piece.is_empty() {
            break;
        }
        let link_uri = cell
            .link_uri
            .as_ref()
            .filter(|uri| uri.len() <= ReaderLimits::MAX_LINK_BYTES)
            .cloned();
        let start = text.len();
        text.push_str(piece);
        let end = text.len();
        if let Some(last) = runs.last_mut()
            && last.end == start
            && last.fg == cell.fg
            && last.bg == cell.bg
            && last.attributes == cell.attributes
            && opt_arc_eq(last.link_uri.as_ref(), link_uri.as_ref())
        {
            last.end = end;
            continue;
        }
        if runs.len() < ReaderLimits::MAX_RUNS_PER_LINE {
            if link_uri.is_some() {
                has_links = true;
            }
            runs.push(StyleRun {
                start,
                end,
                fg: cell.fg,
                bg: cell.bg,
                attributes: cell.attributes,
                link_uri,
            });
        }
    }
    (text, runs, has_links)
}

/// Re-encode a parsed line's text and style runs into an ANSI escape string.
#[must_use]
fn encode_runs(text: &str, runs: &[StyleRun]) -> String {
    let has_style = runs.iter().any(|r| {
        r.fg != TerminalColor::DefaultForeground
            || r.bg != TerminalColor::DefaultBackground
            || !r.attributes.is_empty()
            || r.link_uri.is_some()
    });
    if !has_style {
        return clamp_utf8(text, ReaderLimits::MAX_LINE_BYTES).to_owned();
    }

    let mut out = String::new();
    let mut link_uri: Option<&str> = None;
    let mut foreground = TerminalColor::DefaultForeground;
    let mut background = TerminalColor::DefaultBackground;
    let mut attributes = CellAttributes::NONE;
    let mut covered_end = 0usize;

    for run in runs {
        let Some(piece) = text.get(run.start..run.end) else {
            continue;
        };
        if piece.is_empty() {
            continue;
        }
        if out.len() >= ReaderLimits::MAX_LINE_BYTES {
            break;
        }
        let run_link = run
            .link_uri
            .as_deref()
            .filter(|uri| uri.len() <= ReaderLimits::MAX_LINK_BYTES);
        if link_uri != run_link {
            link_uri = run_link;
            out.push_str("\x1b]8;;");
            if let Some(uri) = link_uri {
                out.push_str(uri);
            }
            out.push_str("\x1b\\");
        }
        if run.fg != foreground || run.bg != background || run.attributes != attributes {
            out.push_str("\x1b[0");
            for (flag, code) in [
                (CellAttributes::BOLD, ";1"),
                (CellAttributes::DIM, ";2"),
                (CellAttributes::ITALIC, ";3"),
                (CellAttributes::UNDERLINE, ";4"),
                (CellAttributes::INVERSE, ";7"),
                (CellAttributes::STRIKETHROUGH, ";9"),
            ] {
                if run.attributes.contains(flag) {
                    out.push_str(code);
                }
            }
            push_color_sgr(&mut out, run.fg, 38);
            push_color_sgr(&mut out, run.bg, 48);
            out.push('m');
            foreground = run.fg;
            background = run.bg;
            attributes = run.attributes;
        }
        push_bounded(&mut out, piece, "", ReaderLimits::MAX_LINE_BYTES);
        covered_end = run.end;
    }
    if link_uri.is_some() && out.len() + 7 <= ReaderLimits::MAX_LINE_BYTES {
        out.push_str("\x1b]8;;\x1b\\");
    }
    if (foreground != TerminalColor::DefaultForeground
        || background != TerminalColor::DefaultBackground
        || !attributes.is_empty())
        && out.len() + 4 <= ReaderLimits::MAX_LINE_BYTES
    {
        out.push_str("\x1b[0m");
    }
    if covered_end < text.len() && out.len() < ReaderLimits::MAX_LINE_BYTES {
        push_bounded(&mut out, &text[covered_end..], "", ReaderLimits::MAX_LINE_BYTES);
    }
    out
}

fn push_color_sgr(out: &mut String, color: TerminalColor, base: u8) {
    use std::fmt::Write as _;
    match color {
        TerminalColor::Ansi(n) => {
            let _ = write!(out, ";{base};5;{n}");
        }
        TerminalColor::Rgb(r, g, b) => {
            let _ = write!(out, ";{base};2;{r};{g};{b}");
        }
        TerminalColor::DefaultForeground | TerminalColor::DefaultBackground => {}
    }
}
