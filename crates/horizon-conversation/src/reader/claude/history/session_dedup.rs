//! Redraw deduplication inside each session of the window, and the redraw of
//! a clear.
//!
//! No collapse rule looks across a clear: the same prompt on both sides of a
//! clear is two prompts in two sessions. One case is different. After a resize
//! Claude Code prints its banner, the `❯ /clear` row and the whole new session
//! again. The window then has two clear rows for one clear, and the rows
//! between them are an older copy of the rows below the last one.

use super::CONVERSATION_CLEARED_LABEL;
use super::dedup::{
    ClaudeTurn, dedup_claude_redraw_turns, is_completion_status, is_strict_subset, is_subset_or_equal,
    statuses_compatible,
};
use crate::reader::raw::RawBlockContent;

fn is_clear_turn(turn: &ClaudeTurn) -> bool {
    turn.blocks.first().is_some_and(
        |block| matches!(&block.content, RawBlockContent::Divider(label) if label == CONVERSATION_CLEARED_LABEL),
    )
}

/// Remove superseded redraw frames inside each session part, and each clear
/// that the next one prints again. Every clear turn starts a part.
pub(crate) fn dedup_sessions(turns: Vec<ClaudeTurn>) -> Vec<ClaudeTurn> {
    let mut parts: Vec<Vec<ClaudeTurn>> = vec![Vec::new()];
    for turn in turns {
        if is_clear_turn(&turn) {
            parts.push(vec![turn]);
        } else if let Some(part) = parts.last_mut() {
            part.push(turn);
        }
    }
    let mut kept: Vec<Vec<ClaudeTurn>> = Vec::with_capacity(parts.len());
    for part in parts {
        let part = dedup_claude_redraw_turns(part);
        while kept.last().is_some_and(|earlier| is_printed_again(earlier, &part)) {
            kept.pop();
        }
        kept.push(part);
    }
    kept.into_iter().flatten().collect()
}

/// Whether the part below a clear holds the complete part above it from its
/// first turn on. Both parts must start with their clear.
///
/// The proof is a completion footer with the same duration and clock in both
/// copies, or an unfinished last turn that the later copy continues. Two clears
/// with no turn between them also count as one.
fn is_printed_again(earlier: &[ClaudeTurn], later: &[ClaudeTurn]) -> bool {
    let ([earlier_clear, earlier @ ..], [later_clear, later @ ..]) = (earlier, later) else {
        return false;
    };
    if !is_clear_turn(earlier_clear) || !is_clear_turn(later_clear) {
        return false;
    }
    let Some(last) = earlier.len().checked_sub(1) else {
        return true;
    };
    if later.len() < earlier.len() {
        return false;
    }
    let mut is_proved = false;
    for (idx, (old, new)) in earlier.iter().zip(later).enumerate() {
        if old.is_boundary || new.is_boundary || old.person_text() != new.person_text() {
            return false;
        }
        let (old_rows, new_rows) = (old.normalized_signatures(), new.normalized_signatures());
        let is_cut_off = idx == last && old.status.is_none();
        if !statuses_compatible(old, new) || !is_subset_or_equal(&old_rows, &new_rows, is_cut_off) {
            return false;
        }
        is_proved |= old.status.as_deref().is_some_and(is_completion_status) && old.status == new.status;
        is_proved |= is_cut_off && is_strict_subset(&old_rows, &new_rows, true);
    }
    is_proved
}
