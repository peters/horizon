//! Codex screens without an input field: a conversation that another app has
//! open, and the agent command center. They ignore a paste, and there Enter and
//! single letters are commands, so a message must not go to them.

use crate::model::{PermissionPrompt, PermissionPromptKind};
use crate::reader::common::trim_spaces;

const OPEN_ELSEWHERE: &str = "This conversation is open in another app";
const COMMAND_CENTER: &str = "Agent command center";
/// The lock row, its hint and the keys, with the wrapped rows of a narrow panel.
const LOCK_ROWS: usize = 12;

/// The caller proved that the screen has no live composer.
pub(super) fn open_screen(tail: &[String]) -> Option<(usize, PermissionPrompt)> {
    let last = tail.iter().rposition(|row| !row.trim().is_empty())?;
    let (start, title) = open_elsewhere(&tail[..=last]).or_else(|| command_center(&tail[..=last]))?;
    Some((
        start,
        PermissionPrompt {
            kind: PermissionPromptKind::AgentOverlay,
            title: title.to_owned(),
            target: None,
            environment: None,
            description: None,
            fields: Vec::new(),
            code: None,
            options: Vec::new(),
            default_option: None,
        },
    ))
}

fn open_elsewhere(tail: &[String]) -> Option<(usize, &'static str)> {
    let lock = tail.iter().rposition(|row| {
        row.starts_with("  ")
            && trim_spaces(row)
                .strip_prefix('🔒')
                .is_some_and(|text| trim_spaces(text).starts_with(OPEN_ELSEWHERE))
    })?;
    let below = &tail[lock + 1..];
    (below.len() <= LOCK_ROWS && below.iter().any(|row| row.starts_with("   r retry")))
        .then_some((lock, OPEN_ELSEWHERE))
}

fn command_center(tail: &[String]) -> Option<(usize, &'static str)> {
    let keys = tail.len().checked_sub(1)?;
    let mut hints = trim_spaces(&tail[keys]).split(" · ");
    if !tail[keys].starts_with("  ") || hints.next() != Some("? help") || !hints.any(|hint| hint == "enter open") {
        return None;
    }
    // A long list can push the heading out of the rows that the reader examines.
    let start = tail
        .iter()
        .rposition(|row| trim_spaces(row).starts_with(COMMAND_CENTER))
        .unwrap_or(keys);
    Some((start, COMMAND_CENTER))
}
