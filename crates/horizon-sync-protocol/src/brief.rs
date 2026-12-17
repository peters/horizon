//! One-line agent brief bounds and sanitization shared by the wire protocol,
//! the home publisher, and the transcript extractor.

/// Maximum number of Unicode scalar values in a single agent brief field.
pub const MAX_BRIEF_CHARS: usize = 140;

/// Maximum UTF-8 byte length of a single agent brief field after sanitization.
pub const MAX_BRIEF_BYTES: usize = 160;

const ELLIPSIS: char = '\u{2026}';
const ELLIPSIS_BYTES: usize = ELLIPSIS.len_utf8();

/// Sanitizes an agent brief string to one plain-text line:
/// removes ANSI escape sequences and control characters, collapses all
/// whitespace runs to single ASCII spaces, trims ends, and caps the result at
/// [`MAX_BRIEF_CHARS`] characters and [`MAX_BRIEF_BYTES`] UTF-8 bytes
/// (cutting at a word boundary and appending `…` when truncated).
#[must_use]
pub fn sanitize_brief_field(raw: &str) -> String {
    sanitize_display_line(raw, MAX_BRIEF_CHARS, MAX_BRIEF_BYTES)
}

/// Sanitizes `raw` to one plain-text line as [`sanitize_brief_field`] does,
/// with the caps `max_chars` and `max_bytes`.
pub(crate) fn sanitize_display_line(raw: &str, max_chars: usize, max_bytes: usize) -> String {
    let collapsed = collapse_plain_text(raw);
    truncate_brief(&collapsed, max_chars, max_bytes)
}

fn collapse_plain_text(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(bytes.len().min(1024));
    let mut pending_space = false;
    let mut idx = 0usize;

    while idx < bytes.len() {
        if bytes[idx] == 0x1b {
            idx = skip_ansi_escape(bytes, idx);
            continue;
        }
        let Some(ch) = raw[idx..].chars().next() else {
            break;
        };
        idx += ch.len_utf8();

        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }

    out
}

pub(crate) fn skip_ansi_escape(bytes: &[u8], esc_idx: usize) -> usize {
    let Some(&next) = bytes.get(esc_idx + 1) else {
        return bytes.len();
    };
    match next {
        // CSI: ESC [ ... final byte 0x40..=0x7e
        b'[' => {
            let mut i = esc_idx + 2;
            while i < bytes.len() {
                let b = bytes[i];
                i += 1;
                if (0x40..=0x7e).contains(&b) {
                    break;
                }
            }
            i
        }
        // OSC / DCS / APC / PM / SOS: terminated by BEL (0x07) or ST (ESC \)
        b']' | b'P' | b'_' | b'^' | b'X' => {
            let mut i = esc_idx + 2;
            while i < bytes.len() {
                if bytes[i] == 0x07 {
                    return i + 1;
                }
                if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                    return i + 2;
                }
                i += 1;
            }
            bytes.len()
        }
        // Intermediate bytes 0x20..=0x2f followed by final byte 0x30..=0x7e
        0x20..=0x2f => {
            let mut i = esc_idx + 2;
            while i < bytes.len() && (0x20..=0x2f).contains(&bytes[i]) {
                i += 1;
            }
            if i < bytes.len() && (0x30..=0x7e).contains(&bytes[i]) {
                i += 1;
            }
            i
        }
        0x30..=0x7e => esc_idx + 2,
        _ => esc_idx + 1,
    }
}

fn truncate_brief(text: &str, max_chars: usize, max_bytes: usize) -> String {
    if text.len() <= max_bytes && text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let char_budget = max_chars.saturating_sub(1);
    let byte_budget = max_bytes.saturating_sub(ELLIPSIS_BYTES);
    let mut hard_end = 0usize;
    let mut last_space = None;

    for (chars_seen, (byte_idx, ch)) in text.char_indices().enumerate() {
        let next_end = byte_idx + ch.len_utf8();
        if chars_seen >= char_budget || next_end > byte_budget {
            break;
        }
        if ch == ' ' {
            last_space = Some(byte_idx);
        }
        hard_end = next_end;
    }

    // Cut at a word boundary when the next character is not already a space
    // and there is a space before the budget (avoiding cutting to an empty string).
    let cut = if text[hard_end..].starts_with(' ') {
        hard_end
    } else if let Some(space_idx) = last_space.filter(|&idx| idx > 0) {
        space_idx
    } else {
        hard_end
    };

    let prefix = text[..cut].trim_end();
    let mut out = String::with_capacity(prefix.len() + ELLIPSIS_BYTES);
    out.push_str(prefix);
    out.push(ELLIPSIS);
    out
}

#[cfg(test)]
mod tests {
    use super::{MAX_BRIEF_BYTES, MAX_BRIEF_CHARS, sanitize_brief_field};

    #[test]
    fn strips_ansi_control_chars_and_collapses_whitespace() {
        let raw = "  \x1b[31mFix\x1b[0m\t\tthe\n\n\x07\x1b]0;title\x07bug   now  ";
        assert_eq!(sanitize_brief_field(raw), "Fix the bug now");
    }

    #[test]
    fn truncates_at_word_boundary_with_ellipsis() {
        let words = "word ".repeat(40);
        let cleaned = sanitize_brief_field(&words);
        assert!(cleaned.ends_with('\u{2026}'));
        assert!(cleaned.chars().count() <= MAX_BRIEF_CHARS);
        assert!(cleaned.len() <= MAX_BRIEF_BYTES);
        assert!(!cleaned.ends_with(" \u{2026}"));
        assert!(cleaned.ends_with("word\u{2026}"));
    }

    #[test]
    fn enforces_utf8_byte_budget_for_multibyte_text() {
        let raw = "ø".repeat(120);
        let cleaned = sanitize_brief_field(&raw);
        assert!(cleaned.ends_with('\u{2026}'));
        assert!(cleaned.chars().count() <= MAX_BRIEF_CHARS);
        assert!(cleaned.len() <= MAX_BRIEF_BYTES);
    }
}
