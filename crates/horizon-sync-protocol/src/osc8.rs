//! The OSC 8 form used by Device Sync. Only the URI crosses the wire.

use std::borrow::Cow;

pub const PREFIX: &str = "\x1b]8;;";
pub const ST: &str = "\x1b\\";
pub const CLOSE: &str = "\x1b]8;;\x1b\\";
pub const MAX_URI_BYTES: usize = 2_048;

/// Keep an absolute URI that can be emitted inside an OSC string and passed as one opener argument.
/// The platform handler decides which URI schemes it supports.
#[must_use]
pub fn sanitize_uri(raw: &str) -> Option<Cow<'_, str>> {
    if raw.len() > MAX_URI_BYTES {
        return None;
    }
    let uri = if raw.chars().any(char::is_control) {
        Cow::Owned(raw.chars().filter(|ch| !ch.is_control()).collect::<String>())
    } else {
        Cow::Borrowed(raw)
    };
    let (scheme, _) = uri.split_once(':')?;
    let valid_scheme = scheme.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
    valid_scheme.then_some(uri)
}
