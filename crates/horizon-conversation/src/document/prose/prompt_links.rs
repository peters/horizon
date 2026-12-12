//! Exact OSC 8 links in literal person text.

use std::ops::Range;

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
    for (span, target) in para.link_ranges() {
        if span.start < cursor
            || span.end > range.end
            || para.text.get(span.clone()) != Some(target)
            || !is_allowed_link_target(target)
        {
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
        runs.push(literal(&para.text[span.clone()], Some(target)));
        cursor = span.end;
    }
    if !runs.is_empty() {
        if cursor < range.end {
            runs.push(literal(&para.text[cursor..range.end], None));
        }
        *inlines = runs;
    }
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
