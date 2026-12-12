//! The Codex prompt whose first row is above the reader input (CONV-121).
//!
//! Codex paints each row of a submitted prompt on one tinted band. When the
//! input starts inside that band, the `›` row is not in the input. The band
//! rows are then text of the person only when the first row below the band is
//! a marker of the agent. A plan and a draft use a band too, but no marker of
//! the agent follows them.

use super::codex_rows::codex_boundary_row;
use super::{LineFormatState, parse_line_bullet};
use crate::model::AgentKind;
use crate::reader::agent_common::codex::{is_chromatic_color, is_codex_model_change_notice, row_belongs_to_band_bg};
use crate::reader::agent_common::full_row_band_bg;
use crate::reader::common::trim_spaces;
use crate::reader::input::{TerminalColor, TerminalLine};

const CONTINUATION_INDENT: &str = "  ";

/// The rest of a prompt at the start of the reader input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CutPrompt {
    /// First row of the input that has text.
    first: usize,
    band: TerminalColor,
}

/// Find the rest of a prompt in the first rows of the input.
pub(super) fn find_cut_prompt(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    body_end: usize,
    tail_live_status: Option<usize>,
) -> Option<CutPrompt> {
    let band = full_row_band_bg(terminal_slice.first()?)?;
    if is_chromatic_color(band) {
        return None;
    }
    let mut first = None;
    let mut idx = 0;
    while idx < body_end && row_belongs_to_band_bg(&terminal_slice[idx], band) {
        let plain = &plain_slice[idx];
        if !plain.is_empty() {
            if !plain.starts_with(CONTINUATION_INDENT) {
                return None;
            }
            first.get_or_insert(idx);
        }
        idx += 1;
    }
    let first = first?;
    let below = (idx..body_end).find(|&row| !plain_slice[row].is_empty())?;
    let is_agent_marker = tail_live_status == Some(below)
        || (parse_line_bullet(
            &plain_slice[below],
            &terminal_slice[below],
            plain_slice,
            below,
            body_end,
            AgentKind::Codex,
        )
        .is_some()
            && !is_codex_model_change_notice(&plain_slice[below])
            && codex_boundary_row(plain_slice, below, body_end).is_none());
    is_agent_marker.then_some(CutPrompt { first, band })
}

impl LineFormatState<'_, '_> {
    /// Start the person block of a cut prompt. Return the next row to read.
    pub(super) fn start_cut_prompt(
        &mut self,
        cut: CutPrompt,
        terminal_slice: &[TerminalLine],
        plain_slice: &[String],
    ) -> usize {
        let line_no = self.window_base.saturating_add(cut.first as u64);
        self.person_band_bg = Some(cut.band);
        self.builder.start_prose(
            true,
            trim_spaces(&plain_slice[cut.first]),
            &terminal_slice[cut.first],
            false,
            line_no,
        );
        cut.first + 1
    }
}
