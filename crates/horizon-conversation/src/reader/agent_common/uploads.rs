//! Recover wrapped composer uploads in the first paragraph of a person
//! turn. Only separators added by the reader are candidates for removal.

use super::{ActiveBlock, RawBlockContent};
use crate::embeds::{is_supported_image_extension, is_valid_embed_path_syntax};
use crate::model::DocumentLimits;

// Allow two quotes, a separator and at most one join per path byte.
const MAX_PREFIX: usize = DocumentLimits::MAX_EMBEDS_PER_BLOCK * (DocumentLimits::MAX_ASSET_REF_BYTES + 3) * 2;

#[derive(Default)]
pub(crate) struct UploadRows {
    joins: Vec<usize>,
}

impl UploadRows {
    /// Return true when the next row can continue an upload path. Then only
    /// [`Self::finish`] decides whether the join has a separator.
    pub(crate) fn record(&mut self, active: &ActiveBlock) -> bool {
        if let ActiveBlock::Prose {
            is_person: true,
            new_para: false,
            paragraphs,
            ..
        } = active
            && let [first] = paragraphs.as_slice()
            && first.text.starts_with(['/', '\''])
            && first.text.len() < MAX_PREFIX
        {
            if self.joins.last().is_none_or(|&prev| prev < first.text.len()) {
                self.joins.push(first.text.len());
            }
            true
        } else {
            false
        }
    }

    pub(crate) fn finish(self, content: &mut RawBlockContent) {
        if !self.joins.is_empty()
            && let RawBlockContent::Person { paragraphs } = content
            && let Some(first) = paragraphs.first_mut()
            && !first.has_links()
        {
            first.rejoin_uploads(|prefix| rejoin(prefix, &self.joins));
        }
    }
}

fn rejoin(text: &str, joins: &[usize]) -> Option<String> {
    let mut cursor = 0;
    let mut copied = 0;
    let mut fixed = String::new();
    let mut known_root = None;
    for _ in 0..DocumentLimits::MAX_EMBEDS_PER_BLOCK {
        let quoted = text[cursor..].starts_with('\'');
        let start = cursor + usize::from(quoted);
        let Some((path, end)) = read_path(text, start, quoted, joins, known_root.as_deref()) else {
            break;
        };
        if known_root.is_none() {
            let (root, _) = path.split_once(UPLOADS)?;
            known_root = Some(root.to_owned());
        }
        if end - start != path.len() {
            fixed.push_str(&text[copied..start]);
            fixed.push_str(&path);
            copied = end;
        }
        let after = &text[end + usize::from(quoted)..];
        if !after.starts_with(char::is_whitespace) {
            break;
        }
        cursor = text.len() - after.trim_start().len();
    }
    if copied == 0 {
        return None;
    }
    fixed.push_str(&text[copied..]);
    Some(fixed)
}

fn read_path(
    text: &str,
    start: usize,
    quoted: bool,
    joins: &[usize],
    known_root: Option<&str>,
) -> Option<(String, usize)> {
    if !quoted && !text[start..].starts_with('/') {
        return None;
    }
    let mut path = String::new();
    let mut unbroken = usize::MAX;
    for (offset, ch) in text[start..].char_indices() {
        let pos = start + offset;
        if quoted && ch == '\'' {
            return upload_path(&path, unbroken, known_root).then_some((path, pos));
        }
        if ch.is_whitespace() {
            if !quoted && path.rsplit_once('.').is_some_and(|(_, ext)| supported(ext)) {
                // A complete bare file ends here, even when the next row
                // starts with the expected suffix of an upload.
                return upload_path(&path, unbroken, known_root).then_some((path, pos));
            }
            if matches!(ch, ' ' | '\n') && joins.binary_search(&pos).is_ok() {
                unbroken = unbroken.min(path.len());
                continue;
            }
            if !quoted {
                return None;
            }
        }
        path.push(ch);
        if path.len() > DocumentLimits::MAX_ASSET_REF_BYTES {
            return None;
        }
    }
    (!quoted && upload_path(&path, unbroken, known_root)).then_some((path, text.len()))
}

const UPLOADS: &str = "/horizon/panel-files/node-";

fn upload_path(path: &str, unbroken: usize, known_root: Option<&str>) -> bool {
    if !path.starts_with('/') || !is_valid_embed_path_syntax(path) {
        return false;
    }
    let Some((root, suffix)) = path.split_once(UPLOADS) else {
        return false;
    };
    let Some((node, rest)) = suffix.split_once("/panel-") else {
        return false;
    };
    let Some((panel, file)) = rest.split_once('/') else {
        return false;
    };
    let Some((id, extension)) = file.split_once('.') else {
        return false;
    };
    !root.is_empty()
        && recognizable_root(root, unbroken, known_root)
        && !root[1..].split('/').any(|p| matches!(p, "" | "." | ".."))
        && !root.contains("/horizon/panel-files/")
        && hex(node, 32)
        && hex(panel, 64)
        && id.split('-').map(str::len).eq([8, 4, 4, 4, 12])
        && id.split('-').all(lower_hex)
        && supported(extension)
}

fn supported(extension: &str) -> bool {
    is_supported_image_extension(extension) || extension.eq_ignore_ascii_case("pdf")
}

fn recognizable_root(root: &str, unbroken: usize, known_root: Option<&str>) -> bool {
    // Don't guess names in the user-controlled part of the path. On
    // the first upload a break can fall inside a fixed cache suffix.
    // The following uploads can also use a root seen earlier in full.
    root.len() <= unbroken
        || known_root == Some(root)
        || ["/.cache", "/Library/Caches"].iter().any(|suffix| {
            root.strip_suffix(suffix)
                .is_some_and(|home| !home.is_empty() && unbroken > home.len() + 1)
        })
}

fn hex(s: &str, size: usize) -> bool {
    s.len() == size && lower_hex(s)
}

fn lower_hex(s: &str) -> bool {
    s.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// Remove the row breaks inside the upload paths of a tool call or result.
///
/// An agent or the terminal can break a long path over rows, and the reader
/// then keeps a separator in the path. A separator is removed only when its
/// removal makes one complete upload path, because an upload path never
/// contains white space. A break in the user-controlled part of the root is
/// never removed: there a real space is possible.
pub(crate) fn rejoin_split_upload_paths(text: &str) -> Option<String> {
    const MAX_PARTS: usize = 16;
    let mut parts = Vec::new();
    let mut part_start = None;
    for (pos, ch) in text.char_indices() {
        if !ch.is_whitespace() {
            part_start.get_or_insert(pos);
        } else if let Some(start) = part_start.take() {
            parts.push((start, pos));
        }
    }
    if let Some(start) = part_start {
        parts.push((start, text.len()));
    }
    let mut fixed = String::new();
    let mut copied = 0;
    let mut idx = 0;
    while idx < parts.len() {
        let (start, end) = parts[idx];
        let first = path_part(&text[start..end]);
        if first.starts_with(['/', '~']) && !is_upload_reference(first, usize::MAX) {
            let mut joined = text[start..end].to_owned();
            for (next, &(next_start, next_end)) in parts.iter().enumerate().skip(idx + 1).take(MAX_PARTS) {
                joined.push_str(&text[next_start..next_end]);
                if joined.len() > DocumentLimits::MAX_ASSET_REF_BYTES + 4 {
                    break;
                }
                if is_upload_reference(path_part(&joined), first.len()) {
                    fixed.push_str(&text[copied..start]);
                    fixed.push_str(&joined);
                    copied = next_end;
                    idx = next;
                    break;
                }
            }
        }
        idx += 1;
    }
    if copied == 0 {
        return None;
    }
    fixed.push_str(&text[copied..]);
    Some(fixed)
}

/// The path in a shell or prose token, without quotes and punctuation.
fn path_part(token: &str) -> &str {
    token
        .trim_start_matches(['\'', '"', '`', '(', '[', '{', '<'])
        .trim_end_matches(['\'', '"', '`', ',', ';', ':', ')', ']', '}', '>', '.'])
}

/// A complete upload path, also with a `~/` home. `unbroken` is the length
/// of the first part of `path` before a removed separator.
fn is_upload_reference(path: &str, unbroken: usize) -> bool {
    let Some(rest) = path.strip_prefix('~') else {
        return upload_path(path, unbroken, None);
    };
    // `~/.cache` and `~/Library/Caches` have no user-controlled part.
    let fixed_root = ["/.cache", "/Library/Caches"].iter().any(|root| {
        rest.strip_prefix(root)
            .is_some_and(|suffix| suffix.starts_with(UPLOADS))
    });
    let unbroken = if fixed_root {
        usize::MAX
    } else {
        unbroken.saturating_sub(1)
    };
    rest.starts_with('/') && upload_path(rest, unbroken, None)
}
