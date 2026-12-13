//! A heading needs both a terminal style and a marker in agent prose.

use super::{DocumentLimits, InlineStyle, RawParagraph, convert_runs, write};

pub(super) fn format(para: &RawParagraph) -> Option<String> {
    let line = &para.text;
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
    let start = line.len() - body.len();
    if body.trim().is_empty() || body.bytes().all(|b| b == b'#' || b == b' ') {
        return None;
    }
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
    // folded into the same paragraph must not turn into a heading.
    if runs.is_empty()
        || !runs.iter().all(|r| r.text.trim().is_empty() || r.style.contains(bold))
        || !runs.iter().flat_map(|r| r.text.bytes()).eq(body.bytes())
    {
        return None;
    }
    let inlines = convert_runs(runs);
    Some(write::heading(level, &inlines))
}
