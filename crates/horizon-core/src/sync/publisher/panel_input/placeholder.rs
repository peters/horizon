//! A message that the agent shows as a placeholder (SYNC-183).
//!
//! An agent folds a long paste into one placeholder, such as `[Pasted Content 1100 chars]` or
//! `[Pasted text #1 +7 lines]`, and it can show the path of a picture as `[Image #1]`. The input field then does not
//! show the text, so a comparison with the text proves nothing. A placeholder stands for the text of an input only when
//! all of this is true:
//!
//! - the input field was empty directly before the paste, and every earlier input was on the screen already;
//! - nobody else wrote to the terminal since the paste;
//! - the field shows nothing else, and the count agrees: the one count of a long text, or one placeholder for each
//!   picture.
//!
//! [`stands_for`] decides about the last point. The caller knows the first two.
//!
//! Codex takes a paste as a picture only when the whole paste is one path. So a message with nothing but two or more
//! pictures goes to it as one paste for each path: [`one_paste_each`].

use horizon_conversation::AgentKind;
use horizon_conversation::composer::{BRACKETED_PASTE_END, BRACKETED_PASTE_START};

/// The ends of the names of the files that an agent can read as a picture.
pub(super) const PICTURE_ENDINGS: [&str; 5] = [".png", ".jpg", ".jpeg", ".gif", ".webp"];

/// Whether `shown`, all that the input field shows, is what `kind` writes in place of `text`.
pub(super) fn stands_for(kind: AgentKind, shown: &str, text: &str) -> bool {
    // A narrow field wraps the placeholder.
    let shown = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    let is_number = |number: &str| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
    if let Some(pictures) = pictures(kind, text) {
        if kind == AgentKind::Codex {
            // Codex counts the pictures of each message from 1. Another number means that another picture is in it.
            let own: Vec<_> = (1..=pictures).map(|number| format!("[Image #{number}]")).collect();
            return shown == own.join(" ");
        }
        return shown
            .strip_prefix("[Image #")
            .and_then(|behind| behind.strip_suffix(']'))
            .map(|numbers| numbers.split("] [Image #").collect::<Vec<_>>())
            .is_some_and(|numbers| numbers.len() == pictures && numbers.into_iter().all(is_number));
    }
    match (kind, count(kind, text)) {
        // A number behind the count means that a second paste of the same length stands in the field.
        (AgentKind::Codex, Some(characters)) => shown == format!("[Pasted Content {characters} chars]"),
        (AgentKind::Claude, Some(line_breaks)) => {
            let unit = if line_breaks == 1 { "line" } else { "lines" };
            shown
                .strip_prefix("[Pasted text #")
                .and_then(|behind| behind.strip_suffix(&format!(" +{line_breaks} {unit}]")))
                .is_some_and(is_number)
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

/// The number of pictures in `text`, a message with nothing but their quoted paths. `None`: something else stands in it,
/// or the form of this agent is not known.
pub(super) fn pictures(kind: AgentKind, text: &str) -> Option<usize> {
    if !matches!(kind, AgentKind::Codex | AgentKind::Claude) {
        return None;
    }
    let paths: Vec<&str> = text.strip_prefix("'/")?.strip_suffix('\'')?.split("' '/").collect();
    let is_picture = |path: &&str| {
        let name = path.to_ascii_lowercase();
        !path.contains(|c: char| c == '\'' || c.is_whitespace())
            && PICTURE_ENDINGS.iter().any(|ending| name.ends_with(ending))
    };
    paths.iter().all(is_picture).then_some(paths.len())
}

/// The bytes that type the pictures of `text` one by one, for an agent that takes a paste as a picture only when the
/// whole paste is one path. `None`: the agent gets the text as one paste.
pub(super) fn one_paste_each(kind: AgentKind, text: &str) -> Option<Vec<u8>> {
    if kind != AgentKind::Codex || pictures(kind, text)? < 2 {
        return None;
    }
    let pastes: Vec<_> = text
        .split_inclusive(' ')
        .flat_map(|path| [BRACKETED_PASTE_START, path.as_bytes(), BRACKETED_PASTE_END])
        .collect();
    Some(pastes.concat())
}

#[cfg(test)]
mod tests {
    use horizon_conversation::AgentKind;

    use super::{count, one_paste_each, pictures, stands_for};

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

    #[test]
    fn sync_pictures_stand_only_for_a_message_with_the_same_number_of_paths() {
        let one = "'/home/sample/inbox/first.png'";
        let two = "'/home/sample/inbox/first.png' '/home/sample/inbox/second.JPG'";
        for (kind, shown, text, expected) in [
            (AgentKind::Claude, "[Image #1]", one, true),
            (AgentKind::Claude, "[Image #12]", one, true),
            (AgentKind::Claude, "[Image #1] [Image #2]", two, true),
            (AgentKind::Claude, "[Image #1]\n[Image #2] ", two, true),
            (AgentKind::Codex, "[Image #1]", one, true),
            (AgentKind::Codex, "[Image #1] [Image #2]", two, true),
            (AgentKind::Codex, "[Image #1]\n[Image #2] ", two, true),
            (AgentKind::Claude, "[Image #1] [Image #2]", one, false),
            (AgentKind::Claude, "[Image #1]", two, false),
            (AgentKind::Claude, "[Image #1] [Image #2] [Image #3]", two, false),
            (AgentKind::Claude, "[Image #1] and a word", one, false),
            (AgentKind::Claude, "a word [Image #1]", one, false),
            (AgentKind::Claude, "[Image #1] and [Image #2]", two, false),
            (AgentKind::Claude, "[Image #]", one, false),
            (AgentKind::Claude, "[Image #x]", one, false),
            (AgentKind::Claude, "[Image #1", one, false),
            (AgentKind::Claude, "", one, false),
            (AgentKind::Codex, "[Pasted Content 30 chars]", one, false),
            // Codex counts the pictures of one message, so another number means another picture in it.
            (AgentKind::Codex, "[Image #2]", one, false),
            (AgentKind::Codex, "[Image #1]", two, false),
            (AgentKind::Codex, "[Image #1] [Image #2] [Image #3]", two, false),
            (AgentKind::Codex, "[Image #2] [Image #3]", two, false),
            (AgentKind::Codex, "[Image #2] [Image #1]", two, false),
            (AgentKind::Codex, "[Image #1] [Image #1]", two, false),
            (AgentKind::Codex, "[Image #1] and [Image #2]", two, false),
            (AgentKind::Agy, "[Image #1]", one, false),
        ] {
            assert_eq!(stands_for(kind, shown, text), expected, "{kind:?} {shown:?} {text:?}");
        }
    }

    #[test]
    fn sync_message_has_only_pictures_when_every_word_is_the_path_of_one() {
        let one = "'/home/sample/inbox/first.png'";
        for kind in [AgentKind::Claude, AgentKind::Codex] {
            assert_eq!(pictures(kind, one), Some(1));
            assert_eq!(
                pictures(kind, &format!("{one} '/home/sample/b.jpeg' '/home/sample/c.WebP'")),
                Some(3)
            );
            for text in [
                "Check the parcel".to_owned(),
                "/home/sample/inbox/first.png".to_owned(),
                "'inbox/first.png'".to_owned(),
                format!("{one} Check the picture"),
                format!("{one} '/home/sample/inbox/list.pdf'"),
                format!("{one}  {one}"),
                format!("{one}\n{one}"),
                format!("{one} "),
                "'/home/sample/my inbox/first.png'".to_owned(),
                "'/home/sample/it'\\''s.png'".to_owned(),
                "'/home/sample/first.png.txt'".to_owned(),
                "'".to_owned(),
                String::new(),
            ] {
                assert_eq!(pictures(kind, &text), None, "{kind:?} {text:?}");
            }
        }
        assert_eq!(pictures(AgentKind::Agy, one), None);
    }

    #[test]
    fn sync_codex_gets_one_paste_for_each_picture_of_a_message_without_words() {
        let one = "'/home/sample/inbox/first.png'";
        let two = "'/home/sample/inbox/second.JPG'";
        let three = "'/home/sample/inbox/third.webp'";
        for (text, pastes) in [
            (
                format!("{one} {two}"),
                format!("\x1b[200~{one} \x1b[201~\x1b[200~{two}\x1b[201~"),
            ),
            (
                format!("{one} {two} {three}"),
                format!("\x1b[200~{one} \x1b[201~\x1b[200~{two} \x1b[201~\x1b[200~{three}\x1b[201~"),
            ),
        ] {
            let typed = one_paste_each(AgentKind::Codex, &text).map(|bytes| String::from_utf8(bytes).expect("a text"));
            assert_eq!(typed, Some(pastes));
            for kind in [AgentKind::Claude, AgentKind::Agy] {
                assert_eq!(one_paste_each(kind, &text), None, "{kind:?} {text:?}");
            }
        }
        for text in [
            one.to_owned(),
            format!("{one} {two} Compare the pictures"),
            format!("{one} '/home/sample/inbox/list.pdf'"),
            format!("{one}\n{two}"),
            "Check the parcel".to_owned(),
        ] {
            assert_eq!(one_paste_each(AgentKind::Codex, &text), None, "{text:?}");
        }
    }
}
