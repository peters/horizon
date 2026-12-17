//! Removes attached file paths from the text of a person message before it
//! becomes an ask of the why summary.
//!
//! A composer puts uploads and dropped files before the message as bare or
//! single-quoted paths, and the reader shows them as picture cards. A person
//! can also paste a quoted path in the message. A path tells which file the
//! message is about, not why the session runs, and a long cache path hides the
//! words of the person in a one-line summary.

use crate::embeds::{looks_like_composer_attachment, take_leading_attachment_token};

/// Returns `text` without its leading attachment paths and without each path
/// in single or double quotes that names a file. The caller collapses the
/// whitespace that the removal leaves.
///
/// A bare path after the first word stays, because the person wrote it as part
/// of a sentence. A quoted value that is not a file path (no `/`, `~/` or `./`
/// prefix, or no file extension) also stays.
pub(super) fn strip_attached_paths(text: &str) -> String {
    let mut rest = text.trim_start();
    while let Some((_, after)) = take_leading_attachment_token(rest) {
        rest = after.trim_start();
    }

    let mut out = String::with_capacity(rest.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some(found) = rest[search..].find(['\'', '"']) {
        let open = search + found;
        match quoted_path_end(rest, open) {
            Some(end) => {
                out.push_str(&rest[copied..open]);
                copied = end;
                search = end;
            }
            None => search = open + 1,
        }
    }
    out.push_str(&rest[copied..]);
    out
}

/// Returns the byte index after the closing quote when the quote at `open`
/// starts a word, closes before the end of a word and holds a file path.
fn quoted_path_end(text: &str, open: usize) -> Option<usize> {
    let quote = text[open..].chars().next()?;
    let starts_word = text[..open]
        .chars()
        .next_back()
        .is_none_or(|ch| ch.is_whitespace() || matches!(ch, '(' | '[' | '{'));
    if !starts_word {
        return None;
    }
    let inner_start = open + quote.len_utf8();
    let close = inner_start + text[inner_start..].find(quote)?;
    let end = close + quote.len_utf8();
    let ends_word = text[end..]
        .chars()
        .next()
        .is_none_or(|ch| ch.is_whitespace() || matches!(ch, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}'));
    (ends_word && looks_like_composer_attachment(&text[inner_start..close])).then_some(end)
}

#[cfg(test)]
mod tests {
    use super::strip_attached_paths;

    const UPLOAD: &str = "/home/demo/.cache/horizon/panel-files/node-0123/panel-4567/89ab-cdef.png";

    fn stripped(text: &str) -> String {
        strip_attached_paths(text)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn leading_quoted_and_bare_uploads_go_and_the_question_stays() {
        assert_eq!(
            stripped(&format!("'{UPLOAD}' can you fix the pictures? tapping does nothing")),
            "can you fix the pictures? tapping does nothing"
        );
        assert_eq!(
            stripped(&format!(
                "'{UPLOAD}' '/home/demo/shot two.jpg' {UPLOAD} why is this red?"
            )),
            "why is this red?"
        );
        assert_eq!(stripped(&format!("'{UPLOAD}'")), "");
    }

    #[test]
    fn quoted_file_paths_in_the_message_go() {
        assert_eq!(
            stripped("compare '/tmp/demo/a.png' with \"~/demo/b.pdf\", then fix it"),
            "compare with , then fix it"
        );
        assert_eq!(stripped("see ('./notes/plan.md') first"), "see () first");
    }

    #[test]
    fn prose_quotes_and_bare_paths_in_a_sentence_stay() {
        for text in [
            "Check /home/demo/tide-pool/config.toml",
            "/home/demo/tide-pool",
            "rename 'draft' to \"final\"",
            "don't touch the '/model' command",
            "it's in it's'/tmp/a.png' form",
            "an open '/tmp/a.png quote",
            "glued'/tmp/a.png' quote",
            "open 'https://example.com/a.png' later",
        ] {
            assert_eq!(stripped(text), text, "{text}");
        }
    }
}
