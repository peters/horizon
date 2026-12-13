//! Recover wrapped composer uploads in the first paragraph of a person
//! turn. Only separators added by the reader are candidates for removal.

use super::{ActiveBlock, RawBlockContent, RawParagraph};
use crate::embeds::{is_supported_image_extension, is_valid_embed_path_syntax};
use crate::model::DocumentLimits;

// Allow two quotes, a separator and at most one join per path byte.
const MAX_PREFIX: usize = DocumentLimits::MAX_EMBEDS_PER_BLOCK * (DocumentLimits::MAX_ASSET_REF_BYTES + 3) * 2;

#[derive(Default)]
pub(super) struct UploadRows {
    joins: Vec<usize>,
}

impl UploadRows {
    pub(super) fn record(&mut self, active: &ActiveBlock) {
        if let ActiveBlock::Prose {
            is_person: true,
            new_para: false,
            paragraphs,
            ..
        } = active
            && let [first] = paragraphs.as_slice()
            && first.text.starts_with(['/', '\''])
            && first.text.len() < MAX_PREFIX
            && self.joins.last().is_none_or(|&prev| prev < first.text.len())
        {
            self.joins.push(first.text.len());
        }
    }

    pub(super) fn finish(self, content: &mut RawBlockContent) {
        if !self.joins.is_empty()
            && let RawBlockContent::Person { paragraphs } = content
            && let Some(first) = paragraphs.first_mut()
            && !first.has_links()
            && let Some(text) = rejoin(&first.text, &self.joins)
        {
            // Person text is literal. Do not retain obsolete style offsets.
            *first = RawParagraph::plain(text);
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
