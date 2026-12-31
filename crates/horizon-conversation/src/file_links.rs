//! The path that a `file://` link of a program names.
//!
//! Only HTTPS targets travel in a document (CONV-21), so such a link shows only
//! its label. A label that is the path has the look of a path (CONV-345).

use crate::embeds::is_valid_embed_path_syntax;
use crate::links::{is_local_address, local_file_url_path};

/// The absolute path of a link to a file on the computer of the program. The
/// place in the file (`#L12`) is not a part of it.
pub(crate) fn file_path(target: &str) -> Option<String> {
    let url = target.split(['#', '?']).next()?;
    local_file_url_path(url).filter(|path| is_valid_embed_path_syntax(path))
}

/// Return `true` when the label of the link is one text over a wrap: the reply
/// shows its destination, or the label can be the path itself.
pub(crate) fn has_one_label(target: &str) -> bool {
    is_local_address(target) || file_path(target).is_some()
}

/// Return `true` when `label` is `path`, in full or from the home folder. A
/// line number can stand after it.
pub(crate) fn shows_path(label: &str, path: &str) -> bool {
    let label = label.trim();
    let is_path = |label: &str| {
        label == path
            || label
                .strip_prefix("~/")
                .is_some_and(|rest| below_home(path) == Some(rest))
    };
    is_path(label) || is_path(without_line_number(label))
}

/// `beds.md` for `beds.md:92`, `beds.md:92:4` and `beds.md:92-95`.
fn without_line_number(label: &str) -> &str {
    let is_number = |text: &str| {
        text.starts_with(|ch: char| ch.is_ascii_digit())
            && text
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b':' | b'-'))
    };
    let mut colons = label.match_indices(':').map(|(colon, _)| colon);
    colons
        .find(|&colon| is_number(&label[colon + 1..]))
        .map_or(label, |colon| &label[..colon])
}

fn below_home(path: &str) -> Option<&str> {
    if let Some(rest) = path.strip_prefix("/root/") {
        return Some(rest);
    }
    let users = path.strip_prefix("/home/").or_else(|| path.strip_prefix("/Users/"))?;
    users.split_once('/').map(|(_, rest)| rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_to_a_local_file_gives_its_decoded_path() {
        for (target, path) in [
            ("file:///tmp/beds/plan.png", "/tmp/beds/plan.png"),
            ("file://localhost/tmp/plan.png", "/tmp/plan.png"),
            ("file:///tmp/Garden%20plan%20%C3%A5.png", "/tmp/Garden plan å.png"),
            ("file:///srv/beds.md#L92", "/srv/beds.md"),
        ] {
            assert_eq!(file_path(target).as_deref(), Some(path), "{target}");
        }
        for target in [
            "https://example.org/plan.png",
            "file://other-desk/tmp/plan.png",
            "file:plan.png",
            "file://",
            "file:////share/plan.png",
            "file:///tmp/a%0Ab.png",
            "file:///tmp/a%2",
            "file:///tmp/a%FF.png",
        ] {
            assert_eq!(file_path(target), None, "{target}");
        }
    }

    #[test]
    fn a_label_shows_the_path_only_when_it_is_the_path() {
        let path = "/home/demo/garden/beds.md";
        for label in [
            path,
            "~/garden/beds.md",
            "~/garden/beds.md:92",
            "~/garden/beds.md:92-95",
        ] {
            assert!(shows_path(label, path), "{label}");
        }
        for label in [
            "beds.md",
            "garden/beds.md",
            "~/beds.md",
            "The beds",
            "~/garden/beds.md:x",
        ] {
            assert!(!shows_path(label, path), "{label}");
        }
        assert!(!shows_path("~/beds.md", "/tmp/beds.md"));
        assert!(shows_path("~/log-2026:4", "/root/log-2026"));
    }
}
