//! Links in replies: OSC 8 links, plain HTTPS addresses and named local pages.

use std::ops::Range;

use crate::file_links::{file_path, shows_path};
use crate::links::{is_local_address, visible_https_addresses};
use crate::markdown::parse::{allowed_https_link, truncate_utf8};
use crate::model::{DocumentLimits, Inline, InlineStyle};
use crate::reader::{RawInlineRun, RawParagraph};

/// Keep HTTPS links, and put a named local address into the text, because the
/// wire does not carry it. A label that is the path of its file is inline code.
pub(in crate::document) fn convert_runs(para: &RawParagraph, source: Vec<RawInlineRun>) -> Vec<Inline> {
    link_addresses(para, convert_links(source))
}

fn convert_links(mut source: Vec<RawInlineRun>) -> Vec<Inline> {
    source.truncate(DocumentLimits::MAX_INLINES_PER_SPAN);
    let mut output = Vec::with_capacity(source.len());
    let mut room = DocumentLimits::MAX_TEXT_BYTES.saturating_sub(source.iter().map(|run| run.text.len()).sum());
    let mut extra = DocumentLimits::MAX_INLINES_PER_SPAN - source.len();
    for group in source.chunk_by(|a, b| a.link_uri == b.link_uri) {
        let target = group[0].link_uri.as_deref();
        let link = target.and_then(allowed_https_link);
        let label = || group.iter().map(|run| run.text.as_str()).collect::<String>();
        let is_path = target
            .and_then(file_path)
            .is_some_and(|path| shows_path(&label(), &path));
        output.extend(group.iter().map(|run| Inline {
            text: truncate_utf8(&run.text, DocumentLimits::MAX_TEXT_BYTES).to_owned(),
            style: if is_path && run.style.is_empty() {
                InlineStyle::CODE
            } else {
                run.style
            },
            link: link.map(str::to_owned),
        }));
        // A named local destination must be readable before it can be opened.
        // Leave the wire link unset and keep a literal label only once.
        if extra > 0
            && let Some(address) = target.filter(|target| is_local_address(target))
            && address.len() + 3 <= room
            && !group.iter().any(|run| run.style.is_code())
            && label() != address
        {
            room -= address.len() + 3;
            extra -= 1;
            output.push(Inline {
                text: format!(" ({address})"),
                style: InlineStyle::NONE,
                link: None,
            });
        }
    }
    output
}

/// Make each complete HTTPS address a link, also when the program wrote none,
/// so it opens the same way for each agent (CONV-21). The word must stand in
/// one run. Inline code stays code.
fn link_addresses(para: &RawParagraph, source: Vec<Inline>) -> Vec<Inline> {
    if !source
        .iter()
        .any(|run| run.link.is_none() && run.text.contains("https://"))
    {
        return source;
    }
    let mut room = DocumentLimits::MAX_INLINES_PER_SPAN.saturating_sub(source.len());
    let mut output = Vec::with_capacity(source.len() + 2);
    for (idx, run) in source.iter().enumerate() {
        if run.link.is_some() || run.style.is_code() {
            output.push(run.clone());
            continue;
        }
        let piece = |range: Range<usize>, link: Option<&str>| Inline {
            text: run.text[range].to_owned(),
            style: run.style,
            link: link.map(str::to_owned),
        };
        let before = idx.checked_sub(1).and_then(|idx| source.get(idx));
        let starts_word = before.is_none_or(|run| run.text.ends_with(char::is_whitespace));
        let ends_word = source
            .get(idx + 1)
            .is_none_or(|run| run.text.starts_with(char::is_whitespace));
        let mut cursor = 0;
        for range in visible_https_addresses(&run.text) {
            let is_whole = (starts_word || run.text[..range.start].contains(char::is_whitespace))
                && (ends_word || run.text[range.end..].contains(char::is_whitespace));
            if room < 2 || !is_whole || para.is_cut_address(&run.text[range.clone()]) {
                continue;
            }
            room -= 2;
            if cursor < range.start {
                output.push(piece(cursor..range.start, None));
            }
            output.push(piece(range.clone(), Some(&run.text[range.clone()])));
            cursor = range.end;
        }
        if cursor < run.text.len() || run.text.is_empty() {
            output.push(piece(cursor..run.text.len(), None));
        }
    }
    output
}
