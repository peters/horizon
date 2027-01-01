//! Stability compatibility checks and metadata merging across page seams.

use crate::model::DocumentLimits;
use crate::reader::stability::{LayoutStability, TurnDedupKey};
use crate::reader::{ReaderStability, TerminalColor};

use super::HistoryPage;

/// Reason why two adjacent pages cannot be joined directly without a bounded
/// cross-edge reparse to preserve exact one-shot equivalence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReparseReason {
    /// The join boundary falls inside the newer tail page's unstable look-back
    /// window (input box, status line, question card, or permission prompt).
    TailLookbackOverlap,
    /// The older page ended with an open code fence or the trailing boundary
    /// sentinel did not parse as a `BlockBody::Person` block at `join_before_line`.
    OpenFenceOrSentinelMismatch,
    /// A clear, `/compact`, redrawn banner, orphaned local command result,
    /// or early option look-back spans the boundary.
    SessionBoundaryOrChrome,
    /// Turn fingerprints indicate a possible Claude Code Ink redraw
    /// deduplication interaction across the boundary.
    RedrawDedupOverlap,
    /// Whole-window ANSI layout properties (`has_ansi`, inferred prose color,
    /// or `mark_code` max line width vs soft-wrap threshold) are incompatible
    /// across the boundary.
    LayoutCoupling,
    /// The whole-window band color of Pi (`pi_user_band_bg`) differs across
    /// the boundary.
    BandColor,
    /// A normalized table touches the start of the newer page.
    TableAtBoundary,
    /// Combined embed count exceeds [`DocumentLimits::MAX_EMBEDS_PER_DOCUMENT`].
    EmbedBudgetOverflow,
}

/// Verify whether joining `older` immediately before `newer` at
/// `join_before_line` is guaranteed by [`ReaderStability`] to equal a one-shot
/// parse of the combined lines.
///
/// # Errors
///
/// Returns the [`ReparseReason`] explaining why a bounded cross-edge reparse is
/// required instead of joining the two independently parsed pages directly.
pub fn check_page_join(older: &HistoryPage, newer: &HistoryPage, join_before_line: u64) -> Result<(), ReparseReason> {
    check_page_join_with_stability(
        older,
        &newer.stability,
        newer.is_tail(),
        newer.embed_count,
        newer.has_person_at(join_before_line),
        join_before_line,
    )
}

pub(super) fn check_page_join_with_stability(
    older: &HistoryPage,
    newer_stability: &ReaderStability,
    newer_is_tail: bool,
    newer_embeds: usize,
    newer_has_person_at_join: bool,
    join_before_line: u64,
) -> Result<(), ReparseReason> {
    if older.stability.has_open_fence || !older.sentinel_matched_person() || !newer_has_person_at_join {
        return Err(ReparseReason::OpenFenceOrSentinelMismatch);
    }

    if older.stability.pi_user_band_bg != newer_stability.pi_user_band_bg {
        return Err(ReparseReason::BandColor);
    }

    if newer_is_tail {
        let Some(stable_before) = newer_stability.stable_before_line() else {
            return Err(ReparseReason::TailLookbackOverlap);
        };
        if join_before_line >= stable_before {
            return Err(ReparseReason::TailLookbackOverlap);
        }
    }

    if older.stability.invalidates_prefix
        || newer_stability.invalidates_prefix
        || newer_stability
            .turn_keys
            .iter()
            .any(|key| key.start_line == join_before_line && key.had_redraw_seam_before)
    {
        return Err(ReparseReason::SessionBoundaryOrChrome);
    }

    if newer_stability.layout.has_table_at_start
        || older
            .stability
            .layout
            .unstable_from_line
            .is_some_and(|line| line < join_before_line)
    {
        return Err(ReparseReason::TableAtBoundary);
    }

    if !layout_compatible_for_paged(&older.stability.layout, &newer_stability.layout) {
        return Err(ReparseReason::LayoutCoupling);
    }

    if has_redraw_dedup_overlap(&older.stability, newer_stability, join_before_line) {
        return Err(ReparseReason::RedrawDedupOverlap);
    }

    if older.embed_count.saturating_add(newer_embeds) > DocumentLimits::MAX_EMBEDS_PER_DOCUMENT {
        return Err(ReparseReason::EmbedBudgetOverflow);
    }

    Ok(())
}

fn layout_compatible_for_paged(older: &LayoutStability, newer: &LayoutStability) -> bool {
    let wrap_width_ok = older
        .min_soft_wrap_threshold
        .is_none_or(|threshold| newer.max_line_width <= threshold)
        && newer
            .min_soft_wrap_threshold
            .is_none_or(|threshold| older.max_line_width <= threshold);
    if !wrap_width_ok {
        return false;
    }
    if !older.has_ansi && !newer.has_ansi {
        return true;
    }
    if older.has_ansi != newer.has_ansi {
        let ansi_side = if older.has_ansi { older } else { newer };
        return ansi_side.all_provisional_default_fg
            && ansi_side.all_prose_default_fg
            && ansi_side.provisional_prose_color == Some(TerminalColor::DefaultForeground)
            && (ansi_side.prose_color == Some(TerminalColor::DefaultForeground) || ansi_side.prose_color.is_none());
    }

    let provisional_ok = older.provisional_prose_color == newer.provisional_prose_color
        && (older.provisional_locked
            || (older.all_provisional_default_fg
                && newer.all_provisional_default_fg
                && older.provisional_prose_color == Some(TerminalColor::DefaultForeground)));
    if !provisional_ok {
        return false;
    }

    match (older.has_styled_answer_lines, newer.has_styled_answer_lines) {
        (true, true) => {
            older.prose_color == newer.prose_color
                && ((older.all_prose_default_fg && newer.all_prose_default_fg)
                    || (older.prose_color_locked && newer.prose_color_locked))
        }
        (false, true) => {
            newer.all_provisional_default_fg
                && newer.all_prose_default_fg
                && newer.provisional_prose_color == Some(TerminalColor::DefaultForeground)
        }
        (true, false) => {
            older.all_provisional_default_fg
                && older.all_prose_default_fg
                && older.provisional_prose_color == Some(TerminalColor::DefaultForeground)
        }
        (false, false) => true,
    }
}

fn has_redraw_dedup_overlap(older: &ReaderStability, newer: &ReaderStability, join_before_line: u64) -> bool {
    if older.pre_dedup_turn_keys.is_empty() && older.turn_keys.is_empty() {
        return false;
    }
    if newer.turn_keys.is_empty() && newer.pre_dedup_turn_keys.is_empty() {
        return false;
    }

    let newer_turns: Vec<&TurnDedupKey> = newer
        .turn_keys
        .iter()
        .filter(|key| key.start_line >= join_before_line)
        .collect();
    let newer_pre: Vec<&TurnDedupKey> = newer
        .pre_dedup_turn_keys
        .iter()
        .filter(|key| key.start_line >= join_before_line)
        .collect();
    let older_pre: Vec<&TurnDedupKey> = older
        .pre_dedup_turn_keys
        .iter()
        .filter(|key| key.start_line < join_before_line)
        .collect();

    for ot in &older_pre {
        if let Some(ph) = ot.person_hash
            && (newer_turns.iter().any(|nt| nt.person_hash == Some(ph))
                || newer_pre.iter().any(|nt| nt.person_hash == Some(ph)))
        {
            return true;
        }
        if let Some(sh) = ot.status_hash
            && (newer_turns.iter().take(6).any(|nt| nt.status_hash == Some(sh))
                || newer_pre.iter().take(6).any(|nt| nt.status_hash == Some(sh)))
        {
            return true;
        }
    }

    older_pre.last().is_some_and(|last| last.person_hash.is_none())
}

pub(super) fn merge_stability_prepend(
    older: &ReaderStability,
    join_before_line: u64,
    newer: &ReaderStability,
) -> ReaderStability {
    let mut turn_keys = Vec::with_capacity(older.turn_keys.len() + newer.turn_keys.len());
    turn_keys.extend(
        older
            .turn_keys
            .iter()
            .copied()
            .filter(|key| key.start_line < join_before_line),
    );
    turn_keys.extend(
        newer
            .turn_keys
            .iter()
            .copied()
            .filter(|key| key.start_line >= join_before_line),
    );

    let mut pre_dedup_turn_keys = Vec::with_capacity(older.pre_dedup_turn_keys.len() + newer.pre_dedup_turn_keys.len());
    pre_dedup_turn_keys.extend(
        older
            .pre_dedup_turn_keys
            .iter()
            .copied()
            .filter(|key| key.start_line < join_before_line),
    );
    pre_dedup_turn_keys.extend(
        newer
            .pre_dedup_turn_keys
            .iter()
            .copied()
            .filter(|key| key.start_line >= join_before_line),
    );

    let (max_line_width, earliest_max_line_width_line, max_line_width_line) =
        match older.layout.max_line_width.cmp(&newer.layout.max_line_width) {
            std::cmp::Ordering::Greater => (
                older.layout.max_line_width,
                older.layout.earliest_max_line_width_line,
                older.layout.max_line_width_line,
            ),
            std::cmp::Ordering::Less => (
                newer.layout.max_line_width,
                newer.layout.earliest_max_line_width_line,
                newer.layout.max_line_width_line,
            ),
            std::cmp::Ordering::Equal => (
                newer.layout.max_line_width,
                older
                    .layout
                    .earliest_max_line_width_line
                    .or(newer.layout.earliest_max_line_width_line),
                newer.layout.max_line_width_line.or(older.layout.max_line_width_line),
            ),
        };
    let min_soft_wrap_threshold = match (
        older.layout.min_soft_wrap_threshold,
        newer.layout.min_soft_wrap_threshold,
    ) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    };

    let layout = LayoutStability {
        has_ansi: older.layout.has_ansi || newer.layout.has_ansi,
        has_styled_answer_lines: older.layout.has_styled_answer_lines || newer.layout.has_styled_answer_lines,
        provisional_prose_color: older
            .layout
            .provisional_prose_color
            .or(newer.layout.provisional_prose_color),
        provisional_locked: older.layout.provisional_locked || newer.layout.provisional_locked,
        all_provisional_default_fg: (!older.layout.has_ansi || older.layout.all_provisional_default_fg)
            && (!newer.layout.has_ansi || newer.layout.all_provisional_default_fg),
        prose_color: older.layout.prose_color.or(newer.layout.prose_color),
        prose_color_locked: older.layout.prose_color_locked || newer.layout.prose_color_locked,
        all_prose_default_fg: (!older.layout.has_ansi || older.layout.all_prose_default_fg)
            && (!newer.layout.has_ansi || newer.layout.all_prose_default_fg),
        max_line_width,
        earliest_max_line_width_line,
        max_line_width_line,
        min_soft_wrap_threshold,
        unstable_from_line: newer.layout.unstable_from_line,
        has_table_at_start: older.layout.has_table_at_start,
    };

    ReaderStability {
        stable_before_line: newer.stable_before_line,
        layout,
        invalidates_prefix: older.invalidates_prefix || newer.invalidates_prefix,
        has_open_fence: newer.has_open_fence,
        pi_user_band_bg: older.pi_user_band_bg.or(newer.pi_user_band_bg),
        turn_keys,
        pre_dedup_turn_keys,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::paged::{parse_older_history_page, parse_tail_history_page};
    use crate::model::AgentKind;
    use crate::reader::TerminalLines;

    #[test]
    fn pages_of_pi_with_different_band_colors_do_not_join_directly() {
        const TURN_ROWS: usize = 6;
        let band = |text: &str| format!("\x1b[48;5;236m {text:30}\x1b[0m");
        let rows: Vec<String> = (0..40)
            .flat_map(|turn| {
                [
                    band(""),
                    band(&format!("Question {turn}")),
                    band(""),
                    String::new(),
                    format!(" Reply {turn}."),
                    String::new(),
                ]
            })
            .collect();
        // The message starts below the empty first row of its band.
        let tail_start = 10 * TURN_ROWS;
        let join = tail_start + 1;
        let tail_input = TerminalLines::from_raw_lines(tail_start as u64, &rows[tail_start..]);
        let older = parse_older_history_page(
            AgentKind::Pi,
            &TerminalLines::from_raw_lines(0, &rows[..join]),
            tail_input.lines.get(1),
            join as u64,
        );
        let mut tail = parse_tail_history_page(AgentKind::Pi, &tail_input);
        assert_eq!(check_page_join(&older, &tail, join as u64), Ok(()));

        tail.stability.pi_user_band_bg = Some(TerminalColor::DefaultBackground);
        assert_eq!(
            check_page_join(&older, &tail, join as u64),
            Err(ReparseReason::BandColor)
        );
    }
}
