//! Redraw deduplication inside each session of the window.
//!
//! No collapse rule looks across a clear: the same prompt on both sides of a
//! clear is two prompts in two sessions. Claude Code prints a session again
//! after a resize, but it never prints the marked row of a clear again. Each
//! clear line is thus its own clear. Two clears with no turn between them
//! give one line, the one of the later clear.

use super::CONVERSATION_CLEARED_LABEL;
use super::dedup::{ClaudeTurn, dedup_claude_redraw_turns};
use crate::reader::raw::RawBlockContent;

fn is_clear_turn(turn: &ClaudeTurn) -> bool {
    turn.blocks.first().is_some_and(
        |block| matches!(&block.content, RawBlockContent::Divider(label) if label == CONVERSATION_CLEARED_LABEL),
    )
}

/// Remove superseded redraw frames inside each session part, and each clear
/// with no turn below it that another clear follows. Every clear turn starts a
/// part.
pub(crate) fn dedup_sessions(turns: Vec<ClaudeTurn>) -> Vec<ClaudeTurn> {
    let mut parts: Vec<Vec<ClaudeTurn>> = vec![Vec::new()];
    for turn in turns {
        if is_clear_turn(&turn) {
            if parts
                .last()
                .is_some_and(|part| matches!(part.as_slice(), [only] if is_clear_turn(only)))
            {
                parts.pop();
            }
            parts.push(vec![turn]);
        } else if let Some(part) = parts.last_mut() {
            part.push(turn);
        }
    }
    parts.into_iter().flat_map(dedup_claude_redraw_turns).collect()
}
