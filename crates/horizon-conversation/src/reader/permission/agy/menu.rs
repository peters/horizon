//! The menus that Agy opens below its empty composer, for example `/model`, and
//! the trust prompt that it opens before its first composer.

use super::super::body::{build_bounded_code, trim_outer_blank_lines};
use super::{AgyForm, AgyFormContent, is_full_rule};
use crate::model::{PermissionPrompt, PermissionPromptKind};
use crate::reader::permission::clamp_text;

const MENU_SCAN_ROWS: usize = 200;
const TRUST_FIRST_ROW: &str = "Accessing workspace:";
const TRUST_TITLE: &str = "Do you trust the contents of this project?";

/// A menu ends in a row `Keyboard: …` above the row with the model. The
/// composer above it stays on the screen, but the menu has the keyboard.
pub(super) fn open_menu(plain: &[String], last: usize) -> Option<AgyForm> {
    let keys_end = plain[..last].iter().rposition(|row| !row.is_empty())?;
    let keys = plain[..=keys_end]
        .iter()
        .rposition(String::is_empty)
        .map_or(0, |blank| blank + 1);
    // One blank row and the right-aligned model name follow the keys.
    if !plain[keys].starts_with("Keyboard: ") || !plain[last].starts_with(' ') || keys_end + 1 == last {
        return None;
    }
    let lower = (keys.saturating_sub(MENU_SCAN_ROWS)..keys)
        .rev()
        .find(|&row| is_full_rule(&plain[row]))?;
    let upper = plain[..lower]
        .iter()
        .rposition(|row| is_full_rule(row))
        .filter(|&upper| plain[upper + 1..lower].first().is_some_and(|row| row.starts_with('>')))?;
    let title = plain[lower + 1..keys]
        .iter()
        .find(|row| !row.is_empty() && !row.starts_with([' ', '>']))
        .and_then(|row| row.split("  ").next())
        .unwrap_or("Menu");
    Some(AgyForm {
        start: upper,
        content: AgyFormContent::Prompt(PermissionPrompt {
            kind: PermissionPromptKind::AgentOverlay,
            title: clamp_text(title.trim()),
            target: None,
            environment: None,
            description: None,
            fields: Vec::new(),
            code: None,
            options: Vec::new(),
            default_option: None,
        }),
    })
}

/// The trust prompt takes arrows and Enter, and no digits, so the terminal
/// answers it. Its rows are the whole screen: it stands before the first
/// message, and a reply cannot have it above every other row.
pub(super) fn open_trust_prompt(plain: &[String], last: usize) -> Option<AgyForm> {
    let start = plain.iter().position(|row| !row.is_empty())?;
    let hint = last.checked_sub(1)?;
    if plain[start] != TRUST_FIRST_ROW
        || plain[hint].trim_start() != "↑/↓ Navigate · enter Confirm"
        || !plain[start..hint].iter().any(|row| row == TRUST_TITLE)
    {
        return None;
    }
    let rows: Vec<&str> = plain[start..hint].iter().map(String::as_str).collect();
    Some(AgyForm {
        start,
        content: AgyFormContent::Prompt(PermissionPrompt {
            kind: PermissionPromptKind::Unknown,
            title: TRUST_TITLE.to_owned(),
            target: None,
            environment: None,
            description: None,
            fields: Vec::new(),
            code: build_bounded_code(None, &trim_outer_blank_lines(&rows)),
            options: Vec::new(),
            default_option: None,
        }),
    })
}
