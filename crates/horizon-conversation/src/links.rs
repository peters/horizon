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

/// A literal short host name with an explicit port. Never use this rule for
/// a document link target. Only the exact visible text may be opened.
#[must_use]
pub fn is_local_address(text: &str) -> bool {
    if text.len() > DocumentLimits::MAX_TEXT_BYTES
        || !text.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://"))
        || text.ends_with('.')
    {
        return false;
    }
    let Some((host, rest)) = text[7..].split_once(':') else {
        return false;
    };
    if host.len() > 63
        || !host.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        || host.ends_with('-')
        || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || host.eq_ignore_ascii_case("localhost")
        || host.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("xn--"))
    {
        return false;
    }
    let (port, tail) = rest.split_at(rest.find(['/', '#']).unwrap_or(rest.len()));
    if !valid_port(port) {
        return false;
    }
    let safe = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._~/-".contains(&b));
    match tail.split_once('#') {
        Some((path, fragment)) => safe(path) && !fragment.is_empty() && safe(fragment),
        None => safe(tail),
    }
}

/// Return the absolute path of a `file://` URL that names a file on this
/// computer, without its percent escapes.
#[must_use]
pub fn local_file_url_path(url: &str) -> Option<String> {
    let after_scheme = url.strip_prefix("file://")?;
    let (host, path) = after_scheme.split_at(after_scheme.find('/')?);
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    percent_decode_utf8(path).filter(|path| path.starts_with('/') && !path.chars().any(char::is_control))
}

fn valid_port(port: &str) -> bool {
    !port.starts_with('0') && port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
}

/// Addresses inferred from displayed text must be complete ASCII words.
/// Keep the document link policy for explicit HTTPS links separate.
#[must_use]
pub fn is_visible_address(text: &str) -> bool {
    if is_local_address(text) {
        return true;
    }
    if !is_allowed_link_target(text)
        || !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":/._~-?#&=+".contains(&b))
    {
        return false;
    }
    let rest = &text[HTTPS_SCHEME_PREFIX.len()..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = match authority.split_once(':') {
        Some((host, port)) if valid_port(port) => host,
        Some(_) => return false,
        None => authority,
    };
    host.split('.').all(|label| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// The address alone in one literal `[label](address)` paragraph.
/// No trimming, unescaping, joining or rewriting of the destination.
#[must_use]
pub fn visible_markdown_address(text: &str) -> Option<std::ops::Range<usize>> {
    let (label, target) = text.strip_prefix('[')?.strip_suffix(')')?.split_once("](")?;
    if !label
        .split(' ')
        .all(|word| !word.is_empty() && word.chars().all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_')))
        || !is_visible_address(target)
    {
        return None;
    }
    let end = text.len() - 1;
    Some(end - target.len()..end)
}

/// Byte ranges in the entire displayed paragraph. A change of style inside
/// a word must not turn a rejected address into a shorter clickable one.
pub fn visible_local_addresses(text: &str) -> impl Iterator<Item = std::ops::Range<usize>> {
    visible_addresses(text).filter(|range| is_local_address(&text[range.clone()]))
}

/// The same for complete HTTPS addresses, which can travel in a document.
pub(crate) fn visible_https_addresses(text: &str) -> impl Iterator<Item = std::ops::Range<usize>> {
    visible_addresses(text).filter(|range| is_allowed_link_target(&text[range.clone()]))
}

/// An address that a program cut with an ellipsis is not complete.
fn visible_addresses(text: &str) -> impl Iterator<Item = std::ops::Range<usize>> {
    let spaces = [' ', '\t', '\r', '\n'];
    let mut end = 0;
    text.split_inclusive(spaces).filter_map(move |word| {
        end += word.len();
        if !word.contains(':') {
            return None;
        }
        let start = word.trim_start_matches(['(', '[', '{', '"', '\'', '<', '`', '«', '“', '‘']);
        let offset = end - start.len();
        let value = start.trim_end_matches(spaces).trim_end_matches([
            ')', ']', '}', '"', '\'', '>', '`', '»', '”', '’', '.', ',', ';', ':', '!', '?', '…',
        ]);
        let is_cut = start[value.len()..].starts_with('…') || start[value.len()..].starts_with("...");
        (!is_cut && is_visible_address(value)).then_some(offset..offset + value.len())
    })
}

fn is_forbidden_link_char(ch: char) -> bool {
    ch.is_control()
        || ch.is_whitespace()
        || matches!(
            ch,
            '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'
        )
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[index + 1])?;
            let lo = hex_nibble(bytes[index + 2])?;
            decoded.push((hi << 4) | lo);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_addresses_use_whole_tokens_and_preserve_case() {
        let plan = "http://demo-hub:8846/#plan";
        let report = "HTTP://Desk2:65535/folder/report.pdf#part_2";
        let mixed = format!("📄 ({plan}). See https://example.org/help, then <{report}>!");
        let values = visible_addresses(&mixed).map(|range| &mixed[range]).collect::<Vec<_>>();
        assert_eq!(values, [plan, "https://example.org/help", report]);
        let longest = "a".repeat(63);
        for address in [
            "http://a:1",
            &format!("http://{longest}:80"),
            "http://hub:80#part",
            "http://desk-2:8080/a/~b-c_1/",
        ] {
            assert!(is_local_address(address), "{address}");
            assert!(!is_allowed_link_target(address));
        }
        for word in [
            "http://example.invalid:8846",
            "http://localhost:80",
            "http://XN--demo:80",
            &format!("http://{longest}b:80"),
            "http://127.0.0.1:80",
            "http://2130706433:80",
            "http://0x7f000001:80",
            "http://[::1]:80",
            "http://2desk:80",
            "http://-desk:80",
            "http://desk-:80",
            "http://a_b:80",
            "http://dësk:80",
            "http://desk",
            "http://desk:0",
            "http://desk:080",
            "http://desk:65536",
            "http://desk:80.1",
            "http://user@desk:80",
            "http://desk:80@example.invalid",
            "http://desk:80\\other",
            "http://d%65sk:80",
            "http://desk:80/%2f",
            "http://desk:80/path?next=x",
            "http://desk:80/#p#q",
            "http://desk:80\u{200B}x",
            "http://desk:80/\u{202E}abc",
            "http://desk:80\u{00A0}@other",
            "http://desk:80\"@other",
            &format!("x{plan}"),
            &format!("file:///{plan}"),
            "https://example.org@other/",
            "https://example.org/a,b",
            "https://example.org/very/long…",
            "https://example.org/very/long...",
            "x=https://example.org/help",
            "https://example.org/\u{202e}help",
            &format!("http://bad:80/{plan}"),
        ] {
            assert!(visible_addresses(word).next().is_none(), "{word}");
        }
    }

    #[test]
    fn visible_markdown_address_requires_one_literal_target() {
        let local = "http://demo-hub:8846/#plan";
        for url in [
            local,
            "https://example.invalid/kart",
            "HTTPS://example.invalid:8443/path?q=one&n=2#plan",
        ] {
            let text = format!("[Se blått kart]({url})");
            assert_eq!(visible_markdown_address(&text).map(|range| &text[range]), Some(url));
            assert!(visible_addresses(&text).next().is_none());
        }
        for item in [
            format!("Example [Map]({local})"),
            format!("[Map]({local})."),
            format!("![Map]({local})"),
            format!("\\[Map]({local})"),
            format!("[]({local})"),
            format!("[Two  words]({local})"),
            format!("[A\nB]({local})"),
            format!("[A\u{202e}B]({local})"),
            format!("[Map]({local} )"),
            format!("[Map]({local}) [Map]({local})"),
        ] {
            assert_eq!(visible_markdown_address(&item), None, "{item}");
        }
        for target in [
            "http://demo-hub:70000/#plan",
            "http://demo-hub:8846/#p lan",
            "http://demo-hub:8846/#plan\u{200b}",
            "http://demo-hub:8846@other/",
            "https://example.invalid/ka rt",
            "https://example.invalid/\u{202e}x",
            "https://example.invalid:70000/",
            "https://example.invalid@other/",
            "https://example.invalid/../(demo)",
            "https://example.invalid/<map>",
            "https://example.invalid\\other",
            "file:///example",
            "javascript:alert(1)",
        ] {
            assert_eq!(visible_markdown_address(&format!("[Map]({target})")), None, "{target}");
        }
    }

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

    #[test]
    fn a_file_url_gives_a_path_only_for_this_computer() {
        for (url, path) in [
            ("file:///srv/a.png", Some("/srv/a.png")),
            ("file://localhost/srv/caf%C3%A9%20a.png", Some("/srv/café a.png")),
            ("file://pier/srv/a.png", None),
            ("https://example.org/a.png", None),
            ("file:///srv/a%0A.png", None),
            ("file:///srv/a%2", None),
        ] {
            assert_eq!(super::local_file_url_path(url).as_deref(), path, "{url}");
        }
    }
}
