//! Row marks that only Agy draws.

use crate::model::AgentKind;
use crate::reader::common::trim_spaces;

/// Agy draws a running tool with a dot that blinks between `●` and `○`.
const BLINK_FRAME: &str = "○ ";

/// Strip the dot of an Agy tool or reply row, also in its blink frame.
pub(super) fn strip_agy_dot(lead: &str) -> Option<&str> {
    ["● ", "⏺ ", BLINK_FRAME].iter().find_map(|dot| lead.strip_prefix(dot))
}

/// Only a tool row takes the blink frame: `○ Thought for …` and other
/// rows with that mark are not replies (CONV-143).
pub(super) fn is_agy_blink_frame(kind: AgentKind, lead: &str) -> bool {
    kind == AgentKind::Agy && lead.starts_with(BLINK_FRAME)
}

pub(super) fn is_agy_person_start(plain: &str) -> bool {
    plain
        .strip_prefix("> ")
        .or_else(|| plain.strip_prefix(">\u{00A0}"))
        .is_some_and(|rest| !trim_spaces(rest).is_empty())
}
