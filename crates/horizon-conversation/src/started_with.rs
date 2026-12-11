//! Pure matching and sanitisation of a session's initial goal ("Started with")
//! against the asks in a [`WhySummary`].
//!
//! Performs no I/O and allocates nothing in [`started_with_place`], stopping at
//! the first differing character when comparing texts.

use std::fmt::Write as _;

use crate::model::is_deceptive_display_char;
use crate::why::{WHY_ASK_MAX_CHARS, WhySummary, sanitize_and_bound};

/// Minimum non-whitespace character count required for a prefix match when one
/// text was cut to a shorter bound than the other (the cut side ends in `…`).
const MIN_PREFIX_MATCH_CHARS: usize = 16;

/// Trailing horizontal ellipsis character appended by brief and ask bounds.
const ELLIPSIS: char = '\u{2026}';

/// Placement of the session's initial goal inside the expandable why sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartedWith {
    /// Hide the section because the goal is empty or already matches the newest
    /// ask shown in the `WHY` box.
    Hidden,
    /// Show the section as a jump link to `summary.asks[index]` (`index >= 1`)
    /// and omit row `index - 1` from the earlier list.
    Ask(usize),
    /// Show the section as plain text with no jump link because no ask in the
    /// summary matches the first message.
    Standalone,
}

/// Sanitise and bound an untrusted initial goal string for display in the why
/// sheet using the same deceptive-character escape rules and character bound as
/// [`crate::WhyAsk::text`].
#[must_use]
pub fn sanitize_started_with(goal: &str) -> String {
    sanitize_and_bound(goal, WHY_ASK_MAX_CHARS)
}

/// Decide where the session's initial `goal` belongs relative to `summary`.
///
/// Allocates nothing and stops at the first difference when comparing texts.
/// When more than one ask matches `goal`, the oldest matching ask wins.
#[must_use]
pub fn started_with_place(summary: &WhySummary, goal: &str) -> StartedWith {
    if !has_non_whitespace(goal) {
        return StartedWith::Hidden;
    }
    for (idx, ask) in summary.asks.iter().enumerate().rev() {
        if is_same_message(&ask.text, goal) {
            return if idx == 0 {
                StartedWith::Hidden
            } else {
                StartedWith::Ask(idx)
            };
        }
    }
    StartedWith::Standalone
}

fn has_non_whitespace(text: &str) -> bool {
    text.chars().any(|ch| !ch.is_whitespace())
}

/// Compare two messages after removing all whitespace and at most one trailing
/// `…` from each side, without allocating.
///
/// Two texts match when their normalised character streams are equal, or when
/// the shorter stream was cut (it ended in the dropped `…`), has at least
/// [`MIN_PREFIX_MATCH_CHARS`] characters and the longer stream starts with it.
/// A text that is only the start of a longer, different message does not match.
fn is_same_message(a: &str, b: &str) -> bool {
    if !has_non_whitespace(a) || !has_non_whitespace(b) {
        return false;
    }
    let mut iter_a = NormalizedChars::new(a);
    let mut iter_b = NormalizedChars::new(b);
    let mut matched = 0usize;

    loop {
        match (iter_a.next(), iter_b.next()) {
            (Some(ca), Some(cb)) => {
                if ca != cb {
                    return false;
                }
                matched += 1;
            }
            (None, None) => return true,
            (None, Some(_)) => return iter_a.dropped_ellipsis && matched >= MIN_PREFIX_MATCH_CHARS,
            (Some(_), None) => return iter_b.dropped_ellipsis && matched >= MIN_PREFIX_MATCH_CHARS,
        }
    }
}

/// Zero-allocation iterator over the normalised characters of a message:
/// - skips every character where [`char::is_whitespace`] is true,
/// - expands any remaining [`is_deceptive_display_char`] into its visible
///   `\xNN` or `\u{XXXX}` escape so raw bidi or control characters from a
///   brief match escaped ask text, and
/// - drops at most one trailing `…` at the end of the stream and records that
///   in `dropped_ellipsis` (the mark of a text that a bound cut short).
struct NormalizedChars<'a> {
    chars: std::str::Chars<'a>,
    escape_buf: [u8; 16],
    escape_pos: usize,
    escape_len: usize,
    pending: Option<char>,
    dropped_ellipsis: bool,
}

impl<'a> NormalizedChars<'a> {
    fn new(text: &'a str) -> Self {
        let mut iter = Self {
            chars: text.chars(),
            escape_buf: [0u8; 16],
            escape_pos: 0,
            escape_len: 0,
            pending: None,
            dropped_ellipsis: false,
        };
        iter.pending = iter.next_raw();
        iter
    }

    fn next_raw(&mut self) -> Option<char> {
        if self.escape_pos < self.escape_len {
            let ch = char::from(self.escape_buf[self.escape_pos]);
            self.escape_pos += 1;
            return Some(ch);
        }
        while let Some(ch) = self.chars.next() {
            if ch.is_whitespace() {
                continue;
            }
            if is_deceptive_display_char(ch) {
                self.fill_escape(ch);
                if self.escape_len > 0 {
                    self.escape_pos = 1;
                    return Some(char::from(self.escape_buf[0]));
                }
                continue;
            }
            return Some(ch);
        }
        None
    }

    fn fill_escape(&mut self, ch: char) {
        struct BufWriter<'b> {
            buf: &'b mut [u8; 16],
            len: usize,
        }
        impl std::fmt::Write for BufWriter<'_> {
            fn write_str(&mut self, s: &str) -> std::fmt::Result {
                let bytes = s.as_bytes();
                let end = self.len.saturating_add(bytes.len()).min(self.buf.len());
                let take = end - self.len;
                self.buf[self.len..end].copy_from_slice(&bytes[..take]);
                self.len = end;
                Ok(())
            }
        }
        let code = ch as u32;
        let mut writer = BufWriter {
            buf: &mut self.escape_buf,
            len: 0,
        };
        if code <= 0xFF {
            let _ = write!(writer, "\\x{code:02x}");
        } else {
            let _ = write!(writer, "\\u{{{code:04X}}}");
        }
        self.escape_pos = 0;
        self.escape_len = writer.len;
    }
}

impl Iterator for NormalizedChars<'_> {
    type Item = char;

    fn next(&mut self) -> Option<Self::Item> {
        let current = self.pending?;
        let lookahead = self.next_raw();
        self.pending = lookahead;
        if lookahead.is_none() && current == ELLIPSIS {
            self.dropped_ellipsis = true;
            return None;
        }
        Some(current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BlockId;
    use crate::why::WhyAsk;

    fn summary_with_asks(texts: &[&str]) -> WhySummary {
        let asks = texts
            .iter()
            .enumerate()
            .map(|(idx, text)| WhyAsk {
                block: BlockId::new(((idx + 1) * 10) as u64),
                text: (*text).to_owned(),
                answers: None,
            })
            .collect();
        WhySummary {
            asks,
            asked: None,
            lane: None,
        }
    }

    #[test]
    fn empty_or_whitespace_goal_is_hidden() {
        let summary = summary_with_asks(&["Check the export headers", "Inspect the tide-pool parser"]);
        assert_eq!(started_with_place(&summary, ""), StartedWith::Hidden);
        assert_eq!(started_with_place(&summary, "   \n\t\r  "), StartedWith::Hidden);
        assert_eq!(started_with_place(&WhySummary::default(), ""), StartedWith::Hidden);
    }

    #[test]
    fn matching_newest_ask_is_hidden() {
        let summary = summary_with_asks(&["Inspect the tide-pool buoy parser offsets"]);
        assert_eq!(
            started_with_place(&summary, "Inspect the tide-pool buoy parser offsets"),
            StartedWith::Hidden
        );

        let multi = summary_with_asks(&["Run the harbour verification suite", "Add an autumn daylight fixture"]);
        assert_eq!(
            started_with_place(&multi, "Run the harbour verification suite"),
            StartedWith::Hidden
        );
    }

    #[test]
    fn matches_each_earlier_ask_index() {
        let texts = [
            "Ask 9 newest message in the session",
            "Ask 8 second newest message",
            "Ask 7 third newest message",
            "Ask 6 fourth newest message",
            "Ask 5 fifth newest message",
            "Ask 4 sixth newest message",
            "Ask 3 seventh newest message",
            "Ask 2 eighth newest message",
            "Ask 1 earliest message in the summary",
        ];
        let summary = summary_with_asks(&texts);
        for (idx, text) in texts.iter().enumerate().skip(1) {
            assert_eq!(
                started_with_place(&summary, text),
                StartedWith::Ask(idx),
                "index {idx} must match"
            );
        }
    }

    #[test]
    fn unmatched_goal_returns_standalone() {
        let summary = summary_with_asks(&["Run the final checks", "Patch the parser offset"]);
        assert_eq!(
            started_with_place(&summary, "Inspect the harbour sensor calibration"),
            StartedWith::Standalone
        );
        assert_eq!(
            started_with_place(&WhySummary::default(), "Inspect the harbour sensor calibration"),
            StartedWith::Standalone
        );
    }

    #[test]
    fn whitespace_and_line_break_differences_match() {
        let summary = summary_with_asks(&[
            "Run the final checks",
            "Inspect the tide-pool buoy parser in src/parser.rs",
        ]);
        assert_eq!(
            started_with_place(
                &summary,
                "  Inspect\tthe\ntide-pool\r\nbuoy   parser\nin src/parser.rs  "
            ),
            StartedWith::Ask(1)
        );
    }

    #[test]
    fn trailing_ellipsis_and_long_truncation_prefix_match() {
        let full = "Inspect the tide-pool buoy calibration table across every harbour station ".repeat(10);
        let ask_bounded = sanitize_and_bound(&full, WHY_ASK_MAX_CHARS);
        let goal_truncated = format!("{}…", full[..128].trim_end());
        let summary = summary_with_asks(&["Latest follow-up ask", &ask_bounded]);

        assert_eq!(started_with_place(&summary, &goal_truncated), StartedWith::Ask(1));

        // Exact match when only one side carries one trailing ellipsis.
        let short_summary = summary_with_asks(&["Latest", "Fix tide bug"]);
        assert_eq!(started_with_place(&short_summary, "Fix tide bug…"), StartedWith::Ask(1));

        // Removing only ONE trailing ellipsis means two ellipses stay distinct from zero.
        assert_eq!(
            started_with_place(&short_summary, "Fix tide bug……"),
            StartedWith::Standalone
        );
    }

    #[test]
    fn short_text_below_sixteen_chars_requires_exact_match() {
        let summary = summary_with_asks(&["Latest follow-up ask", "0123456789abcdef plus extra details"]);
        // 15 non-whitespace chars: below the 16-char prefix threshold.
        assert_eq!(
            started_with_place(&summary, "0123456789abcde…"),
            StartedWith::Standalone
        );
        assert_eq!(started_with_place(&summary, "0123456789abcde"), StartedWith::Standalone);
        // 16 non-whitespace chars with the cut mark: meets the prefix threshold.
        assert_eq!(started_with_place(&summary, "0123456789abcdef…"), StartedWith::Ask(1));
        // The same 16 chars without the cut mark is a different, shorter message.
        assert_eq!(
            started_with_place(&summary, "0123456789abcdef"),
            StartedWith::Standalone
        );
        // Short exact match still succeeds below 16 chars.
        let exact_short = summary_with_asks(&["Latest", "Fix offset"]);
        assert_eq!(started_with_place(&exact_short, "Fix offset"), StartedWith::Ask(1));
        assert_eq!(started_with_place(&exact_short, "Fix"), StartedWith::Standalone);
    }

    #[test]
    fn uncut_text_that_starts_a_longer_message_does_not_match() {
        let goal = "Fix the failing tests in CI";
        let longer = "Fix the failing tests in CI again, they broke";

        // A later ask that only starts like the goal must not hide the section.
        let newest = summary_with_asks(&[longer, "Patch the parser offset"]);
        assert_eq!(started_with_place(&newest, goal), StartedWith::Standalone);

        // The same later ask in the earlier list must not become the jump target.
        let earlier = summary_with_asks(&["Run the final checks", longer, "Patch the parser offset"]);
        assert_eq!(started_with_place(&earlier, goal), StartedWith::Standalone);

        // The rule holds in both directions: an uncut ask that starts a longer goal.
        let short_ask = summary_with_asks(&["Run the final checks", goal]);
        assert_eq!(started_with_place(&short_ask, longer), StartedWith::Standalone);

        // A cut ask still matches the longer goal that it was cut from.
        let cut_ask = summary_with_asks(&["Run the final checks", "Fix the failing tests in CI…"]);
        assert_eq!(started_with_place(&cut_ask, longer), StartedWith::Ask(1));
    }

    #[test]
    fn two_matching_asks_pick_the_oldest_one() {
        let summary = summary_with_asks(&[
            "Run the harbour check suite",
            "Patch the daylight transition",
            "Run the harbour check suite",
            "Inspect the tide-pool parser",
            "Run the harbour check suite",
        ]);
        assert_eq!(
            started_with_place(&summary, "Run the harbour check suite"),
            StartedWith::Ask(4)
        );

        let two_earlier = summary_with_asks(&[
            "Newest unrelated ask",
            "Inspect the tide-pool buoy parser",
            "Check the CSV export schema",
            "Inspect the tide-pool buoy parser",
        ]);
        assert_eq!(
            started_with_place(&two_earlier, "Inspect the tide-pool buoy parser"),
            StartedWith::Ask(3)
        );
    }

    #[test]
    fn hostile_text_control_and_bidi_characters_are_bounded_and_matched_safely() {
        let raw_bidi = "Inspect \u{202E}tide-pool\u{200B} buoy parser";
        let ask_sanitized = sanitize_and_bound(raw_bidi, WHY_ASK_MAX_CHARS);
        assert!(!ask_sanitized.chars().any(is_deceptive_display_char));
        let summary = summary_with_asks(&["Latest follow-up ask", &ask_sanitized]);

        // Both raw bidi text (as kept by brief sanitization) and sanitized text match cleanly.
        assert_eq!(started_with_place(&summary, raw_bidi), StartedWith::Ask(1));
        assert_eq!(
            started_with_place(&summary, &sanitize_started_with(raw_bidi)),
            StartedWith::Ask(1)
        );

        // Hostile oversized input with control, bidi, and invisible characters never panics and stays bounded.
        let hostile = format!("\x00\x07\x1b[31m\u{202E}\u{200B}\u{FEFF}{}", "a".repeat(20_000));
        let cleaned = sanitize_started_with(&hostile);
        assert!(cleaned.chars().count() <= WHY_ASK_MAX_CHARS);
        assert!(!cleaned.chars().any(is_deceptive_display_char));
        assert_eq!(started_with_place(&summary, &hostile), StartedWith::Standalone);
        assert_eq!(started_with_place(&summary, "…"), StartedWith::Standalone);
    }
}
