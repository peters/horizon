//! Picks the one sentence that says what a pull request does from its description.
//!
//! The description is untrusted Markdown. Only its prose is read: code, tables, quotes, HTML and pictures are left out.

use horizon_sync_protocol::MAX_PULL_REQUEST_SUMMARY_CHARS;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// A first sentence with fewer plain words, such as `None.`, `Part of #12.` or a file name, does not describe a change.
const MIN_WORDS: usize = 3;

/// Parts of a description, from the best source of a summary to the worst.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Section {
    PeopleSee,
    Purpose,
    Other,
}

impl Section {
    fn of_heading(heading: &str) -> Self {
        let heading = heading.trim().to_lowercase();
        if heading.contains("people see") {
            Self::PeopleSee
        } else if ["purpose", "summary"].iter().any(|name| heading.starts_with(name)) {
            Self::Purpose
        } else {
            Self::Other
        }
    }
}

/// Returns the first usable sentence of the best section, or an empty text when the description has none.
pub(super) fn summary_of(description: &str) -> String {
    let mut best: Option<(Section, String)> = None;
    let mut section = Section::Other;
    let mut text = String::new();
    let mut skipped_depth = 0_usize;

    for event in Parser::new_ext(description, Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS) {
        match event {
            Event::Start(tag) if is_skipped(&tag) => skipped_depth += 1,
            Event::End(tag) if is_skipped_end(tag) => skipped_depth = skipped_depth.saturating_sub(1),
            _ if skipped_depth > 0 => {}
            Event::Text(part) | Event::Code(part) => text.push_str(&part),
            Event::SoftBreak | Event::HardBreak => text.push(' '),
            Event::End(TagEnd::Heading(_)) => {
                section = Section::of_heading(&text);
                text.clear();
            }
            Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::List(_) | Tag::Item)
            | Event::End(TagEnd::Paragraph | TagEnd::Item) => {
                let is_better = best.as_ref().is_none_or(|(found, _)| section < *found);
                if is_better && let Some(sentence) = usable_sentence(&text) {
                    if section == Section::PeopleSee {
                        return sentence;
                    }
                    best = Some((section, sentence));
                }
                text.clear();
            }
            _ => {}
        }
    }
    best.map(|(_, sentence)| sentence).unwrap_or_default()
}

const fn is_skipped(tag: &Tag<'_>) -> bool {
    matches!(
        tag,
        Tag::CodeBlock(_) | Tag::Table(_) | Tag::BlockQuote(_) | Tag::HtmlBlock | Tag::Image { .. }
    )
}

const fn is_skipped_end(tag: TagEnd) -> bool {
    matches!(
        tag,
        TagEnd::CodeBlock | TagEnd::Table | TagEnd::BlockQuote(_) | TagEnd::HtmlBlock | TagEnd::Image
    )
}

/// The first sentence of `text`. A text that only introduces a list or is too short gives nothing.
fn usable_sentence(text: &str) -> Option<String> {
    let words: Vec<_> = text.split_whitespace().collect();
    let end = words
        .iter()
        .zip(words.iter().skip(1))
        .position(|(word, next)| ends_sentence(word) && !next.starts_with(char::is_lowercase))
        .map_or(words.len(), |last| last + 1);
    let sentence = &words[..end];
    let plain_words = sentence.iter().filter(|word| is_plain_word(word)).count();
    // A list of file names can have three plain words too, but most of it is names and signs.
    let is_prose = plain_words >= MIN_WORDS && plain_words * 2 >= sentence.len();
    if !is_prose || sentence.last().is_some_and(|word| word.ends_with(':')) {
        return None;
    }
    Some(shorten(sentence))
}

fn is_plain_word(word: &str) -> bool {
    let word = word.trim_matches(|letter: char| !letter.is_alphanumeric() && letter != '#');
    !word.is_empty() && word.chars().all(char::is_alphabetic)
}

fn ends_sentence(word: &str) -> bool {
    word.trim_end_matches([')', '"', '\'', '”', '»'])
        .ends_with(['.', '!', '?'])
}

/// Joins the words, and ends the text with `…` at a word when it is longer than the limit.
fn shorten(words: &[&str]) -> String {
    let sentence = words.join(" ");
    if sentence.chars().count() <= MAX_PULL_REQUEST_SUMMARY_CHARS {
        return sentence;
    }
    let mut short: String = sentence.chars().take(MAX_PULL_REQUEST_SUMMARY_CHARS - 1).collect();
    if let Some(space) = short.rfind(' ') {
        short.truncate(space);
    }
    short.push('…');
    short
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_pull_requests_node_summary_prefers_what_people_see() {
        let description = "Intro text of the change.\n\n## Purpose\n\nThe list was too long. More.\n\n\
            ## Changes that people see\n\n- **Needs you** is first, with [the number](https://example.com).\n- Next.\n";
        assert_eq!(summary_of(description), "Needs you is first, with the number.");

        let nothing_seen = description.replace(
            "- **Needs you** is first, with [the number](https://example.com).\n- Next.",
            "None.",
        );
        assert_eq!(summary_of(&nothing_seen), "The list was too long.");
        assert_eq!(
            summary_of("Bumps [libc](https://example.com) from 0.2.1 to 0.2.2.\n\n## Notes\n\nOther text is here."),
            "Bumps libc from 0.2.1 to 0.2.2."
        );
    }

    #[test]
    fn sync_pull_requests_node_summary_reads_prose_only() {
        let description = "<!-- a hidden note for a tool -->\n\n![a wide picture here](https://example.com/a.gif)\n\n\
            <details>hidden text of the page</details>\n\n> A quoted line of text.\n\n```\nrun this command now\n```\n\n\
            | a table | with some | text |\n|---|---|---|\n| one | two | three |\n\n\
            - [x] Checks:\n- The files are these:\n- Reads `$S/a.gif`\n  from version 2.1, e.g. in a loop. Then stops.\n";
        assert_eq!(
            summary_of(description),
            "Reads $S/a.gif from version 2.1, e.g. in a loop."
        );
        for empty in [
            "",
            "None.",
            "## Purpose\n\n![a wide picture here](https://example.com/a.gif)",
            "<!-- no end of it",
        ] {
            assert_eq!(summary_of(empty), "", "{empty}");
        }
    }

    #[test]
    fn sync_pull_requests_node_summary_skips_a_text_without_plain_words() {
        assert_eq!(
            summary_of(
                "Part of #2611.\n\n- `old_name.rs` -> `new_name.rs` (`#[cfg(unix)]` on `mod old_name;` in main.rs)\n- The list opens (at once)."
            ),
            "The list opens (at once)."
        );
    }

    #[test]
    fn sync_pull_requests_node_summary_shortens_a_long_sentence_at_a_word() {
        let summary = summary_of(&"grønn bil ".repeat(100));
        assert!(summary.ends_with("bil…") || summary.ends_with("grønn…"), "{summary}");
        assert!(summary.chars().count() <= MAX_PULL_REQUEST_SUMMARY_CHARS);
        assert_eq!(
            summary_of(&format!("one two {}", "x".repeat(MAX_PULL_REQUEST_SUMMARY_CHARS))),
            "one two…"
        );
    }
}
