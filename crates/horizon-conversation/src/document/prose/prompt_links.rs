//! Links in literal person text: exact OSC 8 links and complete HTTPS addresses.

use std::ops::Range;

use crate::links::visible_https_addresses;
use crate::reader::RawParagraph;
use crate::{DocumentLimits, Inline, InlineStyle, Node, is_allowed_link_target};

/// Attach links after the Markdown step so it cannot interpret or rewrite a target.
pub(super) fn apply(para: &RawParagraph, range: Range<usize>, nodes: &mut [Node]) {
    let [Node::Paragraph(inlines)] = nodes else {
        return;
    };
    let [plain] = inlines.as_slice() else {
        return;
    };
    // Never transfer byte offsets if normalization or a limit changed the text.
    if para.text.get(range.clone()) != Some(plain.text.as_str()) {
        return;
    }

    let mut runs = Vec::new();
    let mut cursor = range.start;
    for span in link_spans(para, &range) {
        if span.start < cursor || span.end > range.end {
            continue;
        }
        // Keep space for all remaining text even if the inline budget runs out.
        let needed = usize::from(cursor < span.start) + 1 + usize::from(span.end < range.end);
        if runs.len() + needed > DocumentLimits::MAX_INLINES_PER_SPAN {
            break;
        }
        if cursor < span.start {
            runs.push(literal(&para.text[cursor..span.start], None));
        }
        let target = &para.text[span.clone()];
        runs.push(literal(target, Some(target)));
        cursor = span.end;
    }
    if !runs.is_empty() {
        if cursor < range.end {
            runs.push(literal(&para.text[cursor..range.end], None));
        }
        *inlines = runs;
    }
}

/// The parts of the text that are links, in order. The text of a link always
/// equals its target. An OSC 8 link owns its label, also when the label is not
/// the target, so an address in such a label is not a link.
fn link_spans(para: &RawParagraph, range: &Range<usize>) -> Vec<Range<usize>> {
    let labels: Vec<_> = para.link_ranges().collect();
    let is_free = |word: &Range<usize>| {
        let next = labels.partition_point(|(label, _)| label.end <= word.start);
        labels.get(next).is_none_or(|(label, _)| label.start >= word.end)
    };
    let addresses = visible_https_addresses(&para.text[range.clone()])
        .map(|word| range.start + word.start..range.start + word.end)
        .filter(|word| is_free(word) && !para.is_cut_address(&para.text[word.clone()]));
    let mut spans: Vec<_> = labels
        .iter()
        .filter(|(label, target)| para.text.get(label.clone()) == Some(*target) && is_allowed_link_target(target))
        .map(|(label, _)| label.clone())
        .chain(addresses)
        .collect();
    spans.sort_unstable_by_key(|span| span.start);
    spans
}

fn literal(text: &str, link: Option<&str>) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: link.map(str::to_owned),
    }
}

#[cfg(test)]
mod tests;
