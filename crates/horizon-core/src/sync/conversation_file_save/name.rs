//! File name sanitization for away-side conversation sent-file saves.
//!
//! Converts untrusted embed asset text into a safe single file name component:
//! - takes only the last path component (divided by `/` or `\`),
//! - strips control characters (including NUL), bidirectional control characters
//!   (`U+202A..=U+202E`, `U+2066..=U+2069`), and `<>:"|?*`,
//! - trims leading dots and spaces and trailing dots and spaces,
//! - bounds the UTF-8 byte length to at most 120 bytes on a character boundary,
//!   preserving an extension of at most 16 ASCII letters or digits,
//! - falls back to `"file"` when nothing remains.
//!
//! Windows reserved device names are not filtered (Unix only).

/// Maximum UTF-8 byte length of a sanitized conversation sent-file name.
pub const MAX_SAFE_FILE_NAME_BYTES: usize = 120;

/// Maximum ASCII alphanumeric extension length preserved when present.
pub const MAX_SAFE_EXTENSION_LEN: usize = 16;

/// Fallback file name used when sanitization leaves an empty string.
pub const FALLBACK_FILE_NAME: &str = "file";

fn is_forbidden_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '/' | '\\'
                | '<'
                | '>'
                | ':'
                | '"'
                | '|'
                | '?'
                | '*'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

pub(crate) fn is_valid_extension(ext: &str) -> bool {
    !ext.is_empty() && ext.len() <= MAX_SAFE_EXTENSION_LEN && ext.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Split a sanitized file name into `(stem, Some(ext))` when it has a valid extension,
/// or `(name, None)` otherwise.
pub(crate) fn split_stem_and_extension(name: &str) -> (&str, Option<&str>) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && is_valid_extension(ext) => (stem, Some(ext)),
        _ => (name, None),
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Cut `name` to `max_bytes` on a character boundary. A cut that leaves nothing gives the fallback name.
fn cut_name(name: &str, max_bytes: usize) -> &str {
    let cut = truncate_utf8_bytes(name, max_bytes).trim_end_matches(['.', ' ']);
    if cut.is_empty() { FALLBACK_FILE_NAME } else { cut }
}

/// Sanitize untrusted embed asset text into a safe single file name.
#[must_use]
pub fn sanitize_conversation_file_name(asset_text: &str) -> String {
    let last_component = asset_text.rsplit(['/', '\\']).next().unwrap_or("");
    let filtered: String = last_component.chars().filter(|&ch| !is_forbidden_char(ch)).collect();
    let trimmed = filtered.trim_start_matches(['.', ' ']).trim_end_matches(['.', ' ']);

    // A short extension of ASCII letters or digits stays, and the cut shortens the stem. A longer
    // run of ASCII letters or digits after the last dot is not an extension to keep: it is dropped.
    if let Some((stem, extension)) = trimmed.rsplit_once('.') {
        if is_valid_extension(extension) {
            let max_stem_bytes = MAX_SAFE_FILE_NAME_BYTES.saturating_sub(1 + extension.len());
            return format!("{}.{extension}", cut_name(stem, max_stem_bytes));
        }
        if !extension.is_empty() && extension.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return cut_name(stem, MAX_SAFE_FILE_NAME_BYTES).to_owned();
        }
    }
    cut_name(trimmed, MAX_SAFE_FILE_NAME_BYTES).to_owned()
}
