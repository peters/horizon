//! Terminal styles of prose and of the cells of a table.

use std::sync::Arc;

use super::{RawParagraph, is_muted_fg};
use crate::InlineStyle;
use crate::reader::input::{CellAttributes, StyleRun, TerminalColor};

/// The style of a run in text whose own color is `base`. A visible color of
/// its own shows inline code. Without `base` the color proves nothing.
pub(super) fn inline_style(run: &StyleRun, base: Option<TerminalColor>) -> InlineStyle {
    let mut style = InlineStyle::NONE;
    if run.attributes.contains(CellAttributes::BOLD) {
        style |= InlineStyle::BOLD;
    }
    if run.attributes.contains(CellAttributes::ITALIC) {
        style |= InlineStyle::ITALIC;
    }
    if let Some(base) = base
        && style.is_empty()
        && run.link_uri.is_none()
        && run.fg != base
        && run.fg != TerminalColor::DefaultForeground
        && !is_muted_fg(run.fg, CellAttributes::NONE)
    {
        style |= InlineStyle::CODE;
    }
    style
}

impl RawParagraph {
    /// Create a table cell paragraph with the links and the styles of `runs`.
    /// `base` is the text color of the table.
    #[must_use]
    pub(crate) fn from_table_cell(
        cell_slice: &str,
        cell_start_in_line: usize,
        match_start: usize,
        runs: &mut &[StyleRun],
        base: Option<TerminalColor>,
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
            let style = inline_style(run, base);
            if !style.is_empty() || run.link_uri.is_some() {
                let s = run.start.max(start) - start;
                let e = run.end.min(end) - start;
                if s < e && e <= para.text.len() {
                    para.add_span(s..e, style, run.link_uri.as_ref().map(Arc::clone));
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

    /// Return `true` when a part of this paragraph has a link or a style.
    pub(crate) fn has_spans(&self) -> bool {
        !self.spans.is_empty()
    }

    /// Remove the styles, but keep the links.
    pub(crate) fn clear_styles(&mut self) {
        self.spans.retain(|span| span.link_uri.is_some());
        for span in &mut self.spans {
            span.style = InlineStyle::NONE;
        }
    }
}
