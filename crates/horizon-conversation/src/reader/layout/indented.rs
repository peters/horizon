//! When the foreground of an example also wins the prose color vote,
//! the extra indentation can still distinguish the example from prose.

use std::collections::HashSet;

use super::{CODE_MARK, TerminalColor, TerminalLine, prose_row};

pub(super) fn mark_examples(
    rows: &mut [String],
    lines: &[TerminalLine],
    answers: &HashSet<usize>,
    color: TerminalColor,
    in_code: &mut HashSet<usize>,
) {
    if color == TerminalColor::DefaultForeground {
        return;
    }
    let mut at = 1;
    while at < rows.len() {
        let line = &rows[at];
        if !line.ends_with(':')
            || !rows[at - 1].trim().is_empty()
            || !line
                .strip_prefix("  ")
                .is_some_and(|body| body.starts_with(char::is_alphabetic))
            || !answers.contains(&at)
            || !plain_color(&lines[at], color)
        {
            at += 1;
            continue;
        }
        let mut end = at + 1;
        while end < rows.len()
            && rows[end].starts_with("    ")
            && rows[end].trim_start().starts_with(char::is_alphabetic)
            && answers.contains(&end)
            && plain_color(&lines[end], color)
        {
            end += 1;
        }
        if end - at >= 3 {
            for row in &mut rows[at..end] {
                row.insert(2, CODE_MARK);
            }
            in_code.extend(at..end);
        }
        at = end;
    }
}

fn plain_color(line: &TerminalLine, color: TerminalColor) -> bool {
    if line.has_links() || line.text.contains("://") {
        return false;
    }
    let start = line.text.len() - line.text.trim_start().len();
    let end = line.text.trim_end().len();
    line.runs.iter().any(|run| {
        run.start <= start
            && run.end >= end
            && run.fg == color
            && run.bg == TerminalColor::DefaultBackground
            && run.attributes.is_empty()
    }) && !prose_row::has_action_links(line, start)
}
