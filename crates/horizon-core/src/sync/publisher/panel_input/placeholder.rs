//! A long message that the agent shows as a placeholder (SYNC-183).
//!
//! An agent folds a long paste into one placeholder, such as `[Pasted Content 1100 chars]` or
//! `[Pasted text #1 +7 lines]`. The input field then does not show the text, so a comparison with the text proves
//! nothing. A placeholder stands for the text of an input only when all of this is true:
//!
//! - the input field was empty directly before the paste, and every earlier input was on the screen already;
//! - nobody else wrote to the terminal since the paste;
//! - the placeholder is all that the field shows, and its count is the count of the text.
//!
//! [`stands_for`] decides about the last point. The caller knows the first two.

use horizon_conversation::AgentKind;

/// Whether `shown`, all that the input field shows, is the one placeholder that `kind` writes for `text`.
pub(super) fn stands_for(kind: AgentKind, shown: &str, text: &str) -> bool {
    // A narrow field wraps the placeholder.
    let shown = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    match (kind, count(kind, text)) {
        // A number behind the count means that a second paste of the same length stands in the field.
        (AgentKind::Codex, Some(characters)) => shown == format!("[Pasted Content {characters} chars]"),
        (AgentKind::Claude, Some(line_breaks)) => {
            let unit = if line_breaks == 1 { "line" } else { "lines" };
            shown
                .strip_prefix("[Pasted text #")
                .and_then(|behind| behind.strip_suffix(&format!(" +{line_breaks} {unit}]")))
                .is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
        }
        _ => false,
    }
}

/// The count of `text` that `kind` writes into its placeholder. `None`: the placeholder proves nothing about the text,
/// because it has no count, or because its form is not known.
pub(super) fn count(kind: AgentKind, text: &str) -> Option<usize> {
    match kind {
        AgentKind::Codex => Some(text.chars().count()),
        AgentKind::Claude => Some(text.matches('\n').count()).filter(|line_breaks| *line_breaks > 0),
        AgentKind::Agy | AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Pi | AgentKind::Grok => None,
    }
}

#[cfg(test)]
mod tests {
    use horizon_conversation::AgentKind;

    use super::{count, stands_for};

    #[test]
    fn sync_placeholder_stands_only_for_a_text_with_its_count() {
        let eight_lines = ["parcel"; 8].join("\n");
        let eight_lines = eight_lines.as_str();
        let two_lines = "one\ntwo";
        let long_line = "parcel ".repeat(200) + "s";
        let long_line = long_line.as_str();
        for (kind, shown, text, expected) in [
            (AgentKind::Claude, "[Pasted text #1 +7 lines]", eight_lines, true),
            (AgentKind::Claude, " [Pasted text #12 +7 lines] ", eight_lines, true),
            (AgentKind::Claude, "[Pasted text #1\n+7 lines]", eight_lines, true),
            (AgentKind::Claude, "[Pasted text #1 +1 line]", two_lines, true),
            (AgentKind::Codex, "[Pasted Content 1401 chars]", long_line, true),
            (AgentKind::Codex, "[Pasted Content\n1401 chars]", long_line, true),
            // Another count.
            (AgentKind::Claude, "[Pasted text #1 +6 lines]", eight_lines, false),
            (AgentKind::Claude, "[Pasted text #1 +17 lines]", eight_lines, false),
            (AgentKind::Codex, "[Pasted Content 1400 chars]", long_line, false),
            // No count.
            (AgentKind::Claude, "[Pasted text #1]", long_line, false),
            (AgentKind::Claude, "[Pasted text #1]", eight_lines, false),
            (AgentKind::Claude, "[Pasted text # +7 lines]", eight_lines, false),
            // More than one placeholder, or a placeholder with words.
            (AgentKind::Codex, "[Pasted Content 1401 chars] #2", long_line, false),
            (
                AgentKind::Claude,
                "[Pasted text #1 +7 lines][Pasted text #2 +7 lines]",
                eight_lines,
                false,
            ),
            (
                AgentKind::Codex,
                "[Pasted Content 1401 chars][Pasted Content 1401 chars] #2",
                long_line,
                false,
            ),
            (AgentKind::Claude, "Note [Pasted text #1 +7 lines]", eight_lines, false),
            (AgentKind::Claude, "[Pasted text #1 +7 lines] note", eight_lines, false),
            // The form of another agent, or an agent with a form that is not known.
            (AgentKind::Codex, "[Pasted text #1 +7 lines]", eight_lines, false),
            (AgentKind::Agy, "[Pasted text #1 +7 lines]", eight_lines, false),
            (AgentKind::Claude, "", eight_lines, false),
        ] {
            assert_eq!(stands_for(kind, shown, text), expected, "{kind:?} {shown}");
        }
    }

    #[test]
    fn sync_placeholder_counts_what_its_agent_counts() {
        let text = "Blåbær\n\nmilk\n";
        assert_eq!(count(AgentKind::Codex, text), Some(13), "characters, not bytes");
        assert_eq!(
            count(AgentKind::Claude, text),
            Some(3),
            "line breaks, also of blank lines"
        );
        assert_eq!(count(AgentKind::Claude, "Blåbær"), None);
        assert_eq!(count(AgentKind::Agy, text), None);
    }
}
