//! A heading needs both a terminal style and a marker in agent prose.

use super::{DocumentLimits, InlineStyle, Node, RawParagraph, convert_runs, write};

fn parts(line: &str) -> Option<(u8, &str)> {
    if !line.starts_with('#') {
        return None;
    }
    let title = line.trim_start_matches('#');
    let level = u8::try_from(line.len() - title.len()).ok()?;
    if !(DocumentLimits::MIN_HEADING_LEVEL..=DocumentLimits::MAX_HEADING_LEVEL).contains(&level)
        || !title.starts_with(' ')
        || line.contains('\n')
    {
        return None;
    }
    let body = title.trim_start_matches(' ');
    if body.trim().is_empty() || body.bytes().all(|b| b == b'#' || b == b' ') {
        return None;
    }
    Some((level, body))
}

// Work on already parsed spans. Splitting before the normal limits and file
// checks could displace the last node or reinterpret the start of the body.
pub(super) fn separate_opening_row(para: &RawParagraph, nodes: &mut Vec<Node>) {
    let Some(end) = para.opening_row_end else {
        return;
    };
    if nodes.len() >= DocumentLimits::MAX_NODES_PER_CONTAINER || para.has_wrapped_parts() {
        return;
    }
    let Some(Node::Paragraph(runs)) = nodes.first_mut() else {
        return;
    };
    let [title, body, ..] = runs.as_mut_slice() else {
        return;
    };
    if title.style != InlineStyle::BOLD
        || title.link.is_some()
        || para.text.get(..end.get()) != Some(title.text.as_str())
        || !body.style.is_empty()
        || body.link.is_some()
        || !body
            .text
            .strip_prefix([' ', '\n'])
            .is_some_and(|text| text.starts_with(char::is_alphabetic))
    {
        return;
    }
    let Some((level, words)) = parts(&title.text) else {
        return;
    };
    title.text.drain(..title.text.len() - words.len());
    body.text.remove(0);
    let text = vec![runs.remove(0)];
    nodes.insert(0, Node::Heading { level, text });
}

/// A bold paragraph can also be a warning. Only a short one reads as a title.
const MAX_PAINTED_TITLE_CHARS: usize = 120;

/// Agy paints a heading without its marker (CONV-179). The reader gives the
/// level, and the complete paragraph must have the style of a title.
fn format_painted(para: &RawParagraph, level: u8) -> Option<String> {
    let title = para.text.trim();
    if title.is_empty() || title.contains('\n') || title.chars().count() > MAX_PAINTED_TITLE_CHARS {
        return None;
    }
    let start = para.text.len() - para.text.trim_start().len();
    let runs = para.runs_in(start, start + title.len(), false);
    let is_title = runs.iter().all(|run| {
        run.link_uri.is_none()
            && (run.text.trim().is_empty()
                || run.style.contains(InlineStyle::BOLD)
                || run.style.contains(InlineStyle::CODE))
    });
    (is_title && runs.iter().flat_map(|run| run.text.bytes()).eq(title.bytes()))
        .then(|| write::heading(level, &convert_runs(para, runs)))
}

pub(super) fn format(para: &RawParagraph) -> Option<String> {
    if let Some(level) = para.painted_heading {
        return format_painted(para, level);
    }
    let line = &para.text;
    let (level, body) = parts(line)?;
    let start = line.len() - body.len();
    let bold = InlineStyle::BOLD;
    let marker = para.runs_in(0, usize::from(level), false);
    if !marker
        .iter()
        .flat_map(|run| run.text.bytes())
        .eq(line[..usize::from(level)].bytes())
        || !marker
            .iter()
            .all(|r| r.style.contains(bold) && !r.style.contains(InlineStyle::CODE) && r.link_uri.is_none())
    {
        return None;
    }
    let runs = para.runs_in(start, line.len(), false);
    // Only a complete, styled title qualifies. A line of ordinary text
    // folded into the same paragraph must not turn into a heading. Codex
    // gives inline code in a title its own color without bold.
    let is_title = |style: InlineStyle| style.contains(bold) || style.contains(InlineStyle::CODE);
    if runs.is_empty()
        || !runs.iter().all(|r| r.text.trim().is_empty() || is_title(r.style))
        || !runs.iter().flat_map(|r| r.text.bytes()).eq(body.bytes())
    {
        return None;
    }
    let inlines = convert_runs(para, runs);
    Some(write::heading(level, &inlines))
}
