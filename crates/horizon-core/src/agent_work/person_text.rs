//! Separates the words of a person from harness wrapper text in one user
//! message of a session transcript.

use std::borrow::Cow;

const PASTE_OPEN: &str = "<pasted_content id=\"";
const PASTE_CLOSE: &str = "</pasted_content id=\"";
const TAG_END: &str = "\">";

/// Maximum length of the id in a paste tag.
const MAX_PASTE_ID_BYTES: usize = 32;

/// Maximum number of paste open tags examined in one message. Each tag costs
/// at most one pass over the message, so the work stays linear in its length.
const MAX_PASTE_OPEN_TAGS: usize = 8;

struct PasteBlock<'a> {
    before: &'a str,
    inner: &'a str,
    after: &'a str,
}

/// Returns the words of the person in `raw`, or `None` when `raw` is empty or
/// is harness wrapper text (it starts with a tag or with an `AGENTS.md`
/// heading).
///
/// Claude Code puts pasted text between `<pasted_content id="…">` and a
/// closing tag with the same id. The pasted text is the person's own text, so
/// the tag pair is removed and the text stays, also when it starts with `<`.
pub(super) fn person_text(raw: &str) -> Option<Cow<'_, str>> {
    let text = raw.trim_start();
    if text.starts_with("# AGENTS.md") {
        return None;
    }
    let mut budget = MAX_PASTE_OPEN_TAGS;
    let Some(first) = next_paste_block(text, &mut budget) else {
        return (!text.is_empty() && !text.starts_with('<')).then_some(Cow::Borrowed(text));
    };
    if first.before.starts_with('<') {
        return None;
    }

    let mut out = String::with_capacity(text.len());
    let mut block = Some(first);
    let mut rest = text;
    while let Some(PasteBlock { before, inner, after }) = block {
        out.push_str(before);
        out.push('\n');
        out.push_str(inner);
        out.push('\n');
        rest = after;
        block = next_paste_block(rest, &mut budget);
    }
    out.push_str(rest);
    (!out.trim().is_empty()).then_some(Cow::Owned(out))
}

fn next_paste_block<'a>(text: &'a str, budget: &mut usize) -> Option<PasteBlock<'a>> {
    let mut from = 0usize;
    while *budget > 0 {
        let start = from + text[from..].find(PASTE_OPEN)?;
        *budget -= 1;
        let id_start = start + PASTE_OPEN.len();
        if let Some((inner, after)) = paste_body(&text[id_start..]) {
            return Some(PasteBlock {
                before: &text[..start],
                inner,
                after,
            });
        }
        from = id_start;
    }
    None
}

/// Splits the text after `<pasted_content id="` into the pasted text and the
/// text after the closing tag that carries the same id.
fn paste_body(tail: &str) -> Option<(&str, &str)> {
    let id_len = tail
        .bytes()
        .take(MAX_PASTE_ID_BYTES + 1)
        .position(|byte| byte == b'"')?;
    let id = &tail[..id_len];
    if id.is_empty()
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return None;
    }
    let body = tail[id_len..].strip_prefix(TAG_END)?;

    let mut from = 0usize;
    while let Some(found) = body[from..].find(PASTE_CLOSE) {
        let close = from + found;
        let close_id = &body[close + PASTE_CLOSE.len()..];
        if let Some(after) = close_id.strip_prefix(id).and_then(|rest| rest.strip_prefix(TAG_END)) {
            return Some((&body[..close], after));
        }
        from = close + PASTE_CLOSE.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(raw: &str) -> Option<String> {
        person_text(raw).map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    #[test]
    fn typed_text_stays_and_wrapper_text_is_rejected() {
        assert_eq!(
            words("  Fix the tide table parser"),
            Some("Fix the tide table parser".into())
        );
        assert_eq!(
            words("Compare a < b in the buoy filter"),
            Some("Compare a < b in the buoy filter".into())
        );
        assert!(matches!(person_text("Fix the parser"), Some(Cow::Borrowed(_))));

        assert_eq!(person_text(""), None);
        assert_eq!(person_text(" \n\t"), None);
        assert_eq!(person_text("<command-name>/clear</command-name>"), None);
        assert_eq!(person_text("\n<system-reminder>note</system-reminder>"), None);
        assert_eq!(person_text("# AGENTS.md instructions for the harbour"), None);
    }

    #[test]
    fn pasted_text_is_the_person_text_without_the_tag_pair() {
        let only_paste = "<pasted_content id=\"e73b\">\nTide tables for North Cove:\nhigh water at 05:15\n</pasted_content id=\"e73b\">\n";
        assert_eq!(
            words(only_paste),
            Some("Tide tables for North Cove: high water at 05:15".into())
        );

        let typed_around =
            "Summarize this:<pasted_content id=\"a1\">\nlow water at 11:40\n</pasted_content id=\"a1\">Then stop.";
        assert_eq!(
            words(typed_around),
            Some("Summarize this: low water at 11:40 Then stop.".into())
        );

        let two_pastes = "<pasted_content id=\"a1\">\nfirst buoy\n</pasted_content id=\"a1\">\nand\n<pasted_content id=\"b2\">\nsecond buoy\n</pasted_content id=\"b2\">";
        assert_eq!(words(two_pastes), Some("first buoy and second buoy".into()));
    }

    #[test]
    fn pasted_markup_stays_and_inner_tags_with_another_id_stay() {
        let markup = "<pasted_content id=\"e73b\">\n<svg><path d=\"M0 0\"/></svg>\n</pasted_content id=\"e73b\">";
        assert_eq!(words(markup), Some("<svg><path d=\"M0 0\"/></svg>".into()));

        let nested = "<pasted_content id=\"aa\">\nkeep </pasted_content id=\"zz\"> this\n</pasted_content id=\"aa\">";
        assert_eq!(words(nested), Some("keep </pasted_content id=\"zz\"> this".into()));
    }

    #[test]
    fn wrapper_text_before_a_paste_and_empty_pastes_are_rejected() {
        let wrapped =
            "<system-reminder>note</system-reminder>\n<pasted_content id=\"a1\">\ntext\n</pasted_content id=\"a1\">";
        assert_eq!(person_text(wrapped), None);

        assert_eq!(
            person_text("<pasted_content id=\"a1\">\n \n</pasted_content id=\"a1\">"),
            None
        );
    }

    #[test]
    fn malformed_paste_tags_keep_the_old_rule() {
        // No closing tag with the same id, no id, an id that is too long, or a
        // tag without an id: the text is not a paste block.
        for raw in [
            "<pasted_content id=\"a1\">\ntext without an end",
            "<pasted_content id=\"a1\">\ntext\n</pasted_content id=\"b2\">",
            "<pasted_content id=\"\">\ntext\n</pasted_content id=\"\">",
            "<pasted_content id=\"a b\">\ntext\n</pasted_content id=\"a b\">",
            "<pasted_content>\ntext\n</pasted_content>",
        ] {
            assert_eq!(person_text(raw), None, "{raw}");
        }
        let long_id = "x".repeat(MAX_PASTE_ID_BYTES + 1);
        let raw = format!("<pasted_content id=\"{long_id}\">\ntext\n</pasted_content id=\"{long_id}\">");
        assert_eq!(person_text(&raw), None);

        let typed_first = "Look at <pasted_content id=\"a1\"> that never ends";
        assert_eq!(
            words(typed_first),
            Some("Look at <pasted_content id=\"a1\"> that never ends".into())
        );
    }

    #[test]
    fn open_tags_past_the_budget_stay_as_text() {
        let unmatched = "<pasted_content id=\"zz\">".repeat(MAX_PASTE_OPEN_TAGS);
        let raw = format!("Check {unmatched}<pasted_content id=\"a1\">\ntext\n</pasted_content id=\"a1\">");
        let text = person_text(&raw).expect("typed text");
        assert!(matches!(text, Cow::Borrowed(_)));
        assert!(text.contains("<pasted_content id=\"a1\">"));
    }
}
