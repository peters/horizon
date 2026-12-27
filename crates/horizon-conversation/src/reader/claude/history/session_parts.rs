//! `/clear` lines and the parts of the parse window between them.
//!
//! A clear starts a new session in the same terminal. The rows above it stay in
//! the conversation, but no rule may pair a row above the clear with a row
//! below it. The prepass thus runs its pairing rules on each part alone.

use std::ops::Range;

use crate::reader::common::{LocalCommandEcho, classify_local_command_echo, trim_spaces};
use crate::reader::input::{TerminalColor, TerminalLine};

use super::banners::{find_compacted_dividers_after_banner, immediately_follows_banner};
use super::local_actions::prepare_local_actions;
use super::local_commands::{
    hide_proved_claude_local_command_echoes, is_proved_claude_local_command_echo, strip_orphaned_local_command_results,
};
use super::notices::strip_compact_echoes;
use super::position::{ClaudeLinePosition, ClaudeLinePositions};
use super::run_at_byte;

/// The rows that every rule of one part reads.
pub(super) struct PartRows<'a> {
    pub plain: &'a mut [String],
    pub terminal: &'a [TerminalLine],
    pub positions: &'a ClaudeLinePositions,
    pub banner_notice_end: &'a [bool],
}

/// What the pairing rules found, over all parts. Every list is in row order.
/// The `pending_*` rows come from the last part only: the clear below another
/// part already settled its rows.
#[derive(Default)]
pub(super) struct PartFindings {
    pub shell_rows: Vec<usize>,
    pub compacted_divider_indices: Vec<usize>,
    pub fallback_compact_divider_indices: Vec<usize>,
    pub orphaned_local_command_results: Vec<usize>,
    pub orphan_bare_local_command_echoes: Vec<usize>,
    pub starts_with_local_command_echo: bool,
    pub pending_compact_echo_start: Option<usize>,
    pub pending_local_command_start: Option<usize>,
    pub pending_orphan_result_start: Option<usize>,
}

/// The rows that prove a clear, in row order.
///
/// This is the only place that decides that a row is a clear: a standalone
/// `❯ /clear` at column 0 with only blank rows between it and a stripped
/// Claude Code startup banner. A banner alone is no proof, because Claude Code
/// also draws it again after a compact, a resize or a dialog.
pub(super) fn find_clears(rows: &PartRows<'_>, body_end: usize) -> Vec<usize> {
    (0..body_end)
        .filter(|&idx| {
            rows.positions.is_boundary_or_preamble(idx)
                && is_proved_standalone_clear_command(&rows.plain[idx], &rows.terminal[idx])
                && immediately_follows_banner(rows.plain, idx, rows.banner_notice_end)
        })
        .collect()
}

/// Run the pairing rules on each part between two clears.
pub(super) fn prepare_parts(rows: &mut PartRows<'_>, clears: &[usize], body_end: usize) -> PartFindings {
    let mut found = PartFindings::default();
    let mut start = 0;
    for &clear in clears {
        prepare_part(rows, start..clear, &mut found);
        start = clear + 1;
    }
    prepare_part(rows, start..body_end, &mut found);
    found
}

fn prepare_part(rows: &mut PartRows<'_>, part: Range<usize>, found: &mut PartFindings) {
    let PartRows {
        plain,
        terminal,
        positions,
        banner_notice_end,
    } = rows;
    let (start, end) = (part.start, part.end);

    // Proved `∷ Conversation compacted` notices (column 0, muted/italic cells,
    // immediately after a stripped redrawn banner).
    let compacted = find_compacted_dividers_after_banner(plain, terminal, positions, start, end, banner_notice_end);
    let (fallback_compact, pending_compact) =
        strip_compact_echoes(plain, terminal, positions, start, end, !compacted.is_empty());
    found.compacted_divider_indices.extend(compacted);
    found.fallback_compact_divider_indices.extend(fallback_compact);
    found.pending_compact_echo_start = pending_compact;

    // Record the first non-empty row before paired echo hiding so that an
    // ANSI-proved result row cut at the very top of the part is not
    // misclassified as a mid-body Ink redraw orphan.
    let first_row = part.clone().find(|&j| !trim_spaces(&plain[j]).is_empty());
    if start == 0 {
        found.starts_with_local_command_echo = first_row.is_some_and(|j| {
            classify_local_command_echo(&plain[j]).is_some()
                || matches!(
                    positions.at(j),
                    ClaudeLinePosition::LocalControl | ClaudeLinePosition::ShellCommand
                )
        });
    }
    found
        .shell_rows
        .extend(prepare_local_actions(plain, positions, start, end));

    // The remaining overlay commands require the recorded ANSI style.
    // A paired echo does not mark a redraw seam.
    found.pending_local_command_start = hide_proved_claude_local_command_echoes(plain, terminal, positions, start, end);

    let (orphans, pending_orphan) =
        strip_orphaned_local_command_results(plain, terminal, positions, start, end, first_row);
    found.orphaned_local_command_results.extend(orphans);
    found.pending_orphan_result_start = pending_orphan;

    found.orphan_bare_local_command_echoes.extend(part.filter(|&idx| {
        positions.is_turn_boundary(idx)
            && !plain[idx].is_empty()
            && matches!(
                is_proved_claude_local_command_echo(&plain[idx], &terminal[idx]),
                Some(LocalCommandEcho::BareOverlay)
            )
    }));
}

pub(super) fn is_proved_standalone_clear_command(line: &str, terminal_line: &TerminalLine) -> bool {
    let Some(rest) = line.strip_prefix("❯ ").or_else(|| line.strip_prefix("❯\u{00A0}")) else {
        return false;
    };
    if trim_spaces(rest) != "/clear" {
        return false;
    }
    !terminal_line.has_ansi()
        || run_at_byte(terminal_line, 0)
            .is_some_and(|run| run.fg != TerminalColor::DefaultForeground || run.bg != TerminalColor::DefaultBackground)
}
