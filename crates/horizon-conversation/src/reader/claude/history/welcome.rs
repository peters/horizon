//! The divider between the first-run greeting and the regular three-row logo.

use crate::reader::input::{CellAttributes, StyleRun, TerminalColor, TerminalLine};

use super::banners::{PartialBannerMatch, check_proved_partial_claude_banner};
use super::notices::MAX_GENERIC_BANNER_NOTICE_LINES;
use super::{
    all_visible_runs_match, is_claude_accent_fg, is_muted_fg, is_proved_claude_person_prompt_line, run_at_byte,
};

const GREETING: &str = "Welcome to Claude Code ";
const LOGO: &str = " ▐▛███▛█   ";
const MIDDLE: &str = "▝▜██████▀ ";
const FEET: &str = " ▝▝   ▝▝";
const NAME: &str = "Claude Code ";
const AFTER_LOGO: usize = 6;
const DIVIDER_LEN: usize = 58;

/// Inspect the original rows before the normal banner pass clears both version labels.
pub(crate) fn strip_divider(lines: &mut [String], rows: &[TerminalLine]) {
    let [title, dots, gap, logo, _, _, ..] = &*lines else {
        return;
    };
    let Some(version) = title.strip_prefix(GREETING) else {
        return;
    };
    if !gap.is_empty()
        || !is_divider(dots, &rows[1])
        || !is_version(version)
        || logo.strip_prefix(LOGO).and_then(|label| label.strip_prefix(NAME)) != Some(version)
    {
        return;
    }
    let Some(accent) = run_at_byte(&rows[0], 0).map(|run| run.fg) else {
        return;
    };
    if !is_claude_accent_fg(accent)
        || !matching_labels(rows, title, logo, accent)
        || !matches_lower_logo(lines, rows, accent)
        || !first_prompt(lines, rows, accent)
    {
        return;
    }
    lines[1].clear();
}

fn is_divider(text: &str, row: &TerminalLine) -> bool {
    text.len() == DIVIDER_LEN
        && text.bytes().all(|byte| byte == b'.')
        && all_visible_runs_match(row, 0, text.len(), |run| {
            run.fg == TerminalColor::DefaultForeground
                && run.bg == TerminalColor::DefaultBackground
                && run.attributes.is_empty()
                && run.link_uri.is_none()
        })
}

fn is_version(label: &str) -> bool {
    let Some(numbers) = label.strip_prefix('v') else {
        return false;
    };
    let mut parts = numbers.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    }) && parts.next().is_none()
}

fn matching_labels(rows: &[TerminalLine], title: &str, logo: &str, accent: TerminalColor) -> bool {
    let greeting = &rows[0];
    let header = &rows[3];
    let Some(version) = run_at_byte(greeting, GREETING.len()) else {
        return false;
    };
    let muted_version = |run: &StyleRun| {
        run.fg == version.fg && run.bg == TerminalColor::DefaultBackground && run.attributes.is_empty()
    };
    let name_end = LOGO.len() + NAME.len();
    is_muted_fg(version.fg, version.attributes)
        && !greeting.has_links()
        && !header.has_links()
        && all_visible_runs_match(greeting, 0, GREETING.len(), |run| {
            run.fg == accent && run.bg == TerminalColor::DefaultBackground
        })
        && all_visible_runs_match(greeting, GREETING.len(), title.len(), muted_version)
        && all_visible_runs_match(header, 0, LOGO.len(), |run| run.fg == accent)
        && all_visible_runs_match(header, LOGO.len(), name_end, |run| {
            run.attributes.contains(CellAttributes::BOLD)
        })
        && all_visible_runs_match(header, name_end, logo.len(), muted_version)
}

fn matches_lower_logo(lines: &[String], rows: &[TerminalLine], accent: TerminalColor) -> bool {
    lines[4].starts_with(MIDDLE)
        && all_visible_runs_match(&rows[4], 0, MIDDLE.len(), |run| run.fg == accent)
        && all_visible_runs_match(&rows[5], 0, FEET.len(), |run| run.fg == accent)
        && matches!(
            check_proved_partial_claude_banner(lines, rows, 4, AFTER_LOGO, true),
            PartialBannerMatch::Proved { banner_end: AFTER_LOGO }
        )
}

fn first_prompt(lines: &[String], rows: &[TerminalLine], accent: TerminalColor) -> bool {
    // Leave room for a blank on each side of the optional startup callout.
    let end = lines.len().min(AFTER_LOGO + MAX_GENERIC_BANNER_NOTICE_LINES + 3);
    let mut callouts = 0;
    for idx in AFTER_LOGO..end {
        let line = &lines[idx];
        if line.is_empty() {
            continue;
        }
        if callouts < MAX_GENERIC_BANNER_NOTICE_LINES
            && line.starts_with("▎ ")
            && run_at_byte(&rows[idx], 0).is_some_and(|run| run.fg == accent)
        {
            callouts += 1;
            continue;
        }
        return is_proved_claude_person_prompt_line(line, &rows[idx]);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{TerminalLine, is_divider};

    #[test]
    fn welcome_divider_must_start_in_column_zero() {
        let dots = ".".repeat(58);
        for prefix in [" ", "  "] {
            let row = TerminalLine::from_raw(&format!("{prefix}{dots}"));
            assert!(!is_divider(&row.text, &row));
        }
    }
}
