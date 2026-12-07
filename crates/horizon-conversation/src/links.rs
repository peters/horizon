//! Single link target safety rule shared by the Markdown parser, document
//! validator, and desktop renderer.

use crate::model::DocumentLimits;

const HTTPS_SCHEME_PREFIX: &str = "https://";

/// Return `true` only when `target` is an allowed `https` link target.
///
/// The rule requires:
/// - scheme `https://` (ASCII case-insensitive)
/// - a non-empty host
/// - byte length within [`DocumentLimits::MAX_TEXT_BYTES`]
/// - no control characters ([`char::is_control`], covering C0 and C1)
/// - no whitespace of any kind ([`char::is_whitespace`])
/// - no bidi control or invisible formatting characters (`U+200B..=U+200F`,
///   `U+202A..=U+202E`, `U+2060..=U+2069`, `U+FEFF`)
#[must_use]
pub fn is_allowed_link_target(target: &str) -> bool {
    if target.len() <= HTTPS_SCHEME_PREFIX.len() || target.len() > DocumentLimits::MAX_TEXT_BYTES {
        return false;
    }
    let Some(prefix) = target.get(..HTTPS_SCHEME_PREFIX.len()) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case(HTTPS_SCHEME_PREFIX) {
        return false;
    }
    if target.chars().any(is_forbidden_link_char) {
        return false;
    }

    let rest = &target[HTTPS_SCHEME_PREFIX.len()..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let host = if let Some(after_open) = host_port.strip_prefix('[') {
        after_open.split_once(']').map_or("", |(inside, _)| inside)
    } else {
        host_port.split_once(':').map_or(host_port, |(h, _)| h)
    };
    !host.is_empty() && !host.starts_with('.')
}

fn is_forbidden_link_char(ch: char) -> bool {
    ch.is_control()
        || ch.is_whitespace()
        || matches!(
            ch,
            '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_link_target_table() {
        let cases: &[(&str, &str, bool)] = &[
            ("standard https", "https://example.com/pull/412", true),
            (
                "https with query and fragment",
                "https://api.example.com/v1/tides?harbour=oslo#top",
                true,
            ),
            ("uppercase scheme", "HTTPS://example.com/docs", true),
            ("mixed-case scheme", "HtTpS://Example.COM:8443/path", true),
            ("ipv6 literal host", "https://[::1]:8443/status", true),
            ("userinfo with host", "https://demo@example.com/path", true),
            ("empty string", "", false),
            ("http scheme", "http://example.com", false),
            ("file scheme", "file:///etc/passwd", false),
            ("javascript scheme", "javascript:alert(1)", false),
            ("data scheme", "data:text/html,hi", false),
            ("bare scheme", "https://", false),
            ("empty host before path", "https:///etc/passwd", false),
            ("empty host before query", "https://?a=1", false),
            ("empty host before fragment", "https://#frag", false),
            ("leading dot host", "https://.example.com/path", false),
            ("empty host with port", "https://:443/path", false),
            ("empty host after userinfo", "https://user@/path", false),
            ("empty ipv6 brackets", "https://[]/path", false),
            ("leading ascii space", " https://example.com", false),
            ("trailing ascii space", "https://example.com ", false),
            ("embedded ascii space", "https://example.com/a b", false),
            ("unicode nbsp", "https://example.com/\u{00A0}x", false),
            ("unicode ideographic space", "https://example.com/\u{3000}x", false),
            ("c0 nul", "https://example.com/\u{0000}x", false),
            ("c0 newline", "https://example.com/\nfoo", false),
            ("c0 tab", "https://example.com/\tfoo", false),
            ("c0 escape", "https://example.com/\x1b[31m", false),
            ("ascii del", "https://example.com/\x7f", false),
            ("c1 nel", "https://example.com/\u{0085}x", false),
            ("c1 control u+0080", "https://example.com/\u{0080}x", false),
            ("c1 control u+009f", "https://example.com/\u{009F}x", false),
            ("zero-width space u+200b", "https://example.com/\u{200B}x", false),
            ("rlm u+200f", "https://example.com/\u{200F}x", false),
            ("lre u+202a", "https://example.com/\u{202A}x", false),
            ("rlo u+202e", "https://example.com/\u{202E}x", false),
            ("word joiner u+2060", "https://example.com/\u{2060}x", false),
            ("bidi isolate u+2066", "https://example.com/\u{2066}x", false),
            ("pdi u+2069", "https://example.com/\u{2069}x", false),
            ("bom u+feff", "https://example.com/\u{FEFF}x", false),
        ];

        for &(label, target, expected) in cases {
            assert_eq!(
                is_allowed_link_target(target),
                expected,
                "case {label:?} ({target:?}) expected {expected}"
            );
        }
    }

    #[test]
    fn allowed_link_target_enforces_model_length_limit() {
        let prefix = "https://example.com/";
        let at_limit = format!("{prefix}{}", "a".repeat(DocumentLimits::MAX_TEXT_BYTES - prefix.len()));
        assert_eq!(at_limit.len(), DocumentLimits::MAX_TEXT_BYTES);
        assert!(is_allowed_link_target(&at_limit));

        let over_limit = format!("{at_limit}a");
        assert_eq!(over_limit.len(), DocumentLimits::MAX_TEXT_BYTES + 1);
        assert!(!is_allowed_link_target(&over_limit));
    }
}
