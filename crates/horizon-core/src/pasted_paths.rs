//! Pure parser for pasted text that may name local files on this machine.
//!
//! No filesystem I/O happens here: the caller checks whether every returned
//! candidate names a regular file on a worker thread.

use std::path::{Path, PathBuf};

/// Maximum number of files accepted in a single drop or pasted-path list.
pub const MAX_FILES_PER_DROP: usize = 8;

/// Maximum UTF-8 byte length of pasted text considered as a candidate path list.
pub const MAX_PASTED_PATH_TEXT_BYTES: usize = 64 * 1024;

/// Maximum byte length of a single candidate path.
pub const MAX_PASTED_PATH_BYTES: usize = 4096;

/// One parsed candidate path from pasted text, before home expansion or `stat`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PastedPathCandidate {
    Absolute(PathBuf),
    HomeRelative(PathBuf),
}

impl PastedPathCandidate {
    /// Resolves this candidate into an absolute path using `home_dir` for `~/`
    /// paths. Returns `None` if `~/` cannot be expanded or the resolved path
    /// exceeds [`MAX_PASTED_PATH_BYTES`].
    #[must_use]
    pub fn resolve(&self, home_dir: Option<&Path>) -> Option<PathBuf> {
        let resolved = match self {
            Self::Absolute(path) => path.clone(),
            Self::HomeRelative(relative) => home_dir?.join(relative),
        };
        (resolved.as_os_str().len() <= MAX_PASTED_PATH_BYTES).then_some(resolved)
    }
}

/// Parses pasted text into an all-or-nothing list of candidate local file paths.
///
/// Returns `None` if the text is empty, exceeds [`MAX_PASTED_PATH_TEXT_BYTES`],
/// contains control characters (other than line breaks), has more than
/// [`MAX_FILES_PER_DROP`] non-empty lines, or has any line that is not a valid
/// absolute path, `~/` path, or local `file://` URI.
#[must_use]
pub fn parse_pasted_paths(text: &str) -> Option<Vec<PastedPathCandidate>> {
    if text.is_empty() || text.len() > MAX_PASTED_PATH_TEXT_BYTES {
        return None;
    }
    if text.chars().any(|ch| ch.is_control() && ch != '\n' && ch != '\r') {
        return None;
    }

    let mut candidates = Vec::new();
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.contains('\r') {
            return None;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if candidates.len() >= MAX_FILES_PER_DROP {
            return None;
        }
        candidates.push(parse_line(trimmed)?);
    }

    if candidates.is_empty() {
        return None;
    }
    Some(candidates)
}

fn parse_line(line: &str) -> Option<PastedPathCandidate> {
    let (inner, was_quoted) = strip_outer_quotes(line);
    if inner.is_empty() {
        return None;
    }

    if let Some(rest) = inner.strip_prefix("file://") {
        return parse_file_uri(rest);
    }

    if let Some(relative) = inner.strip_prefix("~/") {
        let unescaped = unescape_spaces(relative, was_quoted)?;
        if unescaped.is_empty()
            || unescaped.starts_with('/')
            || unescaped.len() + 2 > MAX_PASTED_PATH_BYTES
            || unescaped.chars().any(char::is_control)
        {
            return None;
        }
        return Some(PastedPathCandidate::HomeRelative(PathBuf::from(unescaped)));
    }

    if inner.starts_with('/') {
        let unescaped = unescape_spaces(inner, was_quoted)?;
        if unescaped.is_empty() || unescaped.len() > MAX_PASTED_PATH_BYTES || unescaped.chars().any(char::is_control) {
            return None;
        }
        return Some(PastedPathCandidate::Absolute(PathBuf::from(unescaped)));
    }

    None
}

fn strip_outer_quotes(line: &str) -> (&str, bool) {
    if line.len() >= 2
        && ((line.starts_with('\'') && line.ends_with('\'')) || (line.starts_with('"') && line.ends_with('"')))
    {
        (&line[1..line.len() - 1], true)
    } else {
        (line, false)
    }
}

fn parse_file_uri(after_scheme: &str) -> Option<PastedPathCandidate> {
    let slash = after_scheme.find('/')?;
    let host = &after_scheme[..slash];
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let decoded = percent_decode_utf8(&after_scheme[slash..])?;
    if !decoded.starts_with('/') || decoded.len() > MAX_PASTED_PATH_BYTES || decoded.chars().any(char::is_control) {
        return None;
    }
    Some(PastedPathCandidate::Absolute(PathBuf::from(decoded)))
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

/// Unescapes `\ ` sequences in an unquoted path when every space in the line is
/// backslash-escaped. A raw unquoted path with spaces and no `\ ` is kept as-is.
/// Mixing `\ ` with an unescaped space returns `None`.
fn unescape_spaces(input: &str, was_quoted: bool) -> Option<String> {
    if was_quoted || !input.contains("\\ ") {
        return Some(input.to_owned());
    }
    let mut out = String::with_capacity(input.len());
    let mut backslashes = 0usize;
    for ch in input.chars() {
        if ch == '\\' {
            backslashes += 1;
            out.push(ch);
        } else if ch == ' ' {
            if backslashes.is_multiple_of(2) {
                return None;
            }
            // Drop the single escaping backslash immediately before this space.
            out.pop();
            out.push(' ');
            backslashes = 0;
        } else {
            backslashes = 0;
            out.push(ch);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        MAX_FILES_PER_DROP, MAX_PASTED_PATH_BYTES, MAX_PASTED_PATH_TEXT_BYTES, PastedPathCandidate, parse_pasted_paths,
    };

    fn abs(path: &str) -> PastedPathCandidate {
        PastedPathCandidate::Absolute(PathBuf::from(path))
    }

    fn home_rel(path: &str) -> PastedPathCandidate {
        PastedPathCandidate::HomeRelative(PathBuf::from(path))
    }

    #[test]
    fn parses_raw_path_with_spaces_quotes_escaped_spaces_file_uri_and_home() {
        let cases: &[(&str, Vec<PastedPathCandidate>)] = &[
            (
                "/home/ada/Pictures/Screenshots/Screenshot From 2026-12-09 05-45-04.png",
                vec![abs(
                    "/home/ada/Pictures/Screenshots/Screenshot From 2026-12-09 05-45-04.png",
                )],
            ),
            ("'/tmp/shot one.png'", vec![abs("/tmp/shot one.png")]),
            ("\"/tmp/shot two.png\"", vec![abs("/tmp/shot two.png")]),
            ("/tmp/my\\ file\\ name.png", vec![abs("/tmp/my file name.png")]),
            ("file:///tmp/my%20file.png", vec![abs("/tmp/my file.png")]),
            (
                "file://localhost/tmp/caf%C3%A9%20shot.png",
                vec![abs("/tmp/café shot.png")],
            ),
            ("~/Pictures/shot.png", vec![home_rel("Pictures/shot.png")]),
            ("~/my\\ shots/a\\ b.png", vec![home_rel("my shots/a b.png")]),
            ("/tmp/a.png\n/tmp/b.png", vec![abs("/tmp/a.png"), abs("/tmp/b.png")]),
            (
                "/tmp/a.png\r\n/tmp/b.png\r\n",
                vec![abs("/tmp/a.png"), abs("/tmp/b.png")],
            ),
            ("/tmp/trailing.png\n", vec![abs("/tmp/trailing.png")]),
            ("  /tmp/padded.png  \n\n", vec![abs("/tmp/padded.png")]),
        ];

        for (input, expected) in cases {
            assert_eq!(parse_pasted_paths(input), Some(expected.clone()), "input: {input:?}");
        }
    }

    #[test]
    fn accepts_max_files_and_rejects_one_more() {
        let eight = (0..MAX_FILES_PER_DROP)
            .map(|idx| format!("/tmp/file-{idx}.png"))
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = parse_pasted_paths(&eight).expect("8 lines should parse");
        assert_eq!(parsed.len(), MAX_FILES_PER_DROP);

        let nine = (0..=MAX_FILES_PER_DROP)
            .map(|idx| format!("/tmp/file-{idx}.png"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(parse_pasted_paths(&nine), None);
    }

    #[test]
    fn rejects_invalid_lines_control_chars_urls_mixed_text_and_limits() {
        let cases = [
            "",
            "   \n  \r\n",
            "\"\"",
            "''",
            "~/",
            "~//etc/passwd",
            "Pictures/shot.png",
            "./shot.png",
            "../shot.png",
            "/tmp/a.png\nhello world",
            "/tmp/a.png\nrelative.png",
            "/tmp/a\\ b.png /tmp/c.png",
            "/tmp/a\\\\ b.png",
            "\"'/tmp/nested.png'\"",
            "/tmp/a\x1b[31mb.png",
            "/tmp/a\0b.png",
            "/tmp/a\tb.png",
            "/tmp/a\rb.png",
            "https://example.com/a.png",
            "http://example.com/a.png",
            "file://remote-host/tmp/a.png",
            "file:///tmp/bad%ZZ.png",
            "file:///tmp/truncated%2",
            "file:///tmp/bad%FFutf8.png",
            "file:///tmp/nul%00.png",
            "file:///tmp/lf%0A.png",
        ];

        for input in cases {
            assert_eq!(parse_pasted_paths(input), None, "expected None for {input:?}");
        }

        let too_long_path = format!("/{}", "a".repeat(MAX_PASTED_PATH_BYTES));
        assert_eq!(parse_pasted_paths(&too_long_path), None);

        let too_long_text = format!("/tmp/a.png\n{}", " ".repeat(MAX_PASTED_PATH_TEXT_BYTES));
        assert_eq!(parse_pasted_paths(&too_long_text), None);
    }

    #[test]
    fn resolves_home_relative_and_absolute_candidates() {
        let home = Path::new("/home/ada");
        assert_eq!(
            home_rel("Pictures/shot.png").resolve(Some(home)),
            Some(PathBuf::from("/home/ada/Pictures/shot.png"))
        );
        assert_eq!(home_rel("Pictures/shot.png").resolve(None), None);
        assert_eq!(abs("/tmp/shot.png").resolve(None), Some(PathBuf::from("/tmp/shot.png")));
    }
}
