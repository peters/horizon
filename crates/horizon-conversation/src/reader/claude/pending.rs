//! Recognize a live queue before the history pass can merge identical prompts.

use super::history::{ClaudeLinePosition, ClaudeLinePositions, all_visible_runs_match, run_at_byte};
use super::input_box::input_box_span;
use super::palette::{PALETTES, Palette, is_field_hint};
use crate::DocumentLimits;
use crate::reader::agent_common::full_row_band_bg;
use crate::reader::common::{pending_preview, trim_spaces};
use crate::reader::input::{CellAttributes, StyleRun, TerminalColor, TerminalLine, is_chromatic_color};
use crate::reader::input_field::AgentModeLabel;
use crate::reader::live_status::parse_claude_live_status;
use crate::reader::wrap::{str_display_width, update_fence};

use TerminalColor::{Ansi, DefaultBackground, DefaultForeground};

const EFFORT_CONTROLS: [&str; 5] = [
    "○ low · /effort",
    "◐ medium · /effort",
    "● high · /effort",
    "◉ xhigh · /effort",
    "◈ max · /effort",
];
const AUTO: &str = "  ⏵⏵ auto mode on";
const MANUAL: &str = "  ⏸ manual mode on";
const PLAN: &str = "  ⏸ plan mode on";
const CYCLE: &str = " (shift+tab to cycle)";
const INTERRUPT: &str = " · esc to interrupt";
const NAVIGATION: &str = " · esc to interrupt · ← for agents";
const SHORTCUTS: &str = " · ? for shortcuts";
const AGENTS: &str = " · ← for agents";
const FIELD: &str = "❯\u{a0}";

struct Queue<'a> {
    rows: &'a [TerminalLine],
    positions: &'a ClaudeLinePositions,
    colors: &'static Palette,
    width: usize,
    floor: usize,
    end: usize,
    spinner: Option<usize>,
}

pub(super) fn take(
    lines: &mut [String],
    rows: &[TerminalLine],
    positions: &ClaudeLinePositions,
    end: usize,
    interrupt: bool,
) -> Option<Vec<String>> {
    let control = |idx: usize| {
        matches!(
            lines[idx].as_str(),
            "  ⎿  Queued · ctrl+enter to send now" | "  ⎿  Queued · ctrl+x ctrl+s to send now"
        )
    };
    let floor = end.saturating_sub(super::REPARSED_TAIL_LINES);
    let (upper, lower) = input_box_span(lines, rows)?;
    if lower != upper + 2 {
        return None;
    }
    let end = if upper == end {
        // The effort shortcut can use the blank row above the field.
        let notice = end.checked_sub(1).filter(|&i| effort_notice(&rows[i], &lines[upper]))?;
        lines[floor..notice].iter().rposition(|line| !line.is_empty())? + floor + 1
    } else if upper == end + 1 && lines[end].is_empty() {
        end
    } else {
        return None;
    };
    let last = end.checked_sub(1)?;
    // The live status can have its own rows below it, such as a tip. In a
    // screen that is not full, blank rows push the status down to the field.
    let (hook, spinner) = if control(last) {
        (last, None)
    } else {
        let status = (floor..=last).rev().take_while(|&i| !lines[i].is_empty()).last()?;
        let above = lines[floor..status].iter().rposition(|line| !line.is_empty())? + floor;
        (Some(above).filter(|&i| control(i))?, Some(status))
    };
    let band = full_row_band_bg(&rows[hook.checked_sub(1)?])?;
    // Only the reparsed tail can supply previews. A cut through the group
    // must not publish just its last entries or turn the hook into a receipt.
    let (first, previews) = PALETTES.iter().filter(|p| p.band == band).find_map(|colors| {
        let queue = Queue {
            rows,
            positions,
            colors,
            spinner,
            width: str_display_width(&lines[upper]),
            floor,
            end,
        };
        if !queue.live_controls(lines, hook, upper, interrupt) {
            return None;
        }
        queue.entries(lines, hook)
    })?;
    for line in &mut lines[first..=hook] {
        line.clear();
    }
    Some(previews)
}

const QUEUE_EDIT_HINT: &str = "Press up to edit queued messages";
const QUEUE_EDIT_HINT_START: &str = "Press up to edit ";

/// The full hint, or the hint that a narrow terminal cuts with an ellipsis.
pub(crate) fn is_queue_edit_hint_text(text: &str) -> bool {
    text == QUEUE_EDIT_HINT
        || text
            .strip_suffix('…')
            .is_some_and(|cut| cut.len() > QUEUE_EDIT_HINT_START.len() && QUEUE_EDIT_HINT.starts_with(cut))
}

// Older versions invert the first letter for the cursor, version 2.1.357 paints
// all letters alike. The first redraw can leave plain spaces between words.
// The dim or muted text proves the hint. The neutral color of the marker
// changes with the version, and a hint that is read as a draft would stop the
// next message.
pub(crate) fn is_queue_edit_hint(field: &TerminalLine) -> bool {
    let Some(marker) = field.runs.first() else {
        return false;
    };
    let hint = |run: &StyleRun| {
        run.fg == DefaultForeground
            && (run.attributes == CellAttributes::DIM
                || (run.attributes.is_empty() && field.text.get(run.start..run.end) == Some(" ")))
            || is_field_hint(run)
    };
    // A light theme can paint the marker and the hint as one run.
    let body = if marker.end > FIELD.len() {
        field.runs.as_slice()
    } else {
        &field.runs[1..]
    };
    let letters = match body {
        [cursor, rest @ ..]
            if cursor.fg == DefaultForeground
                && cursor.attributes == CellAttributes::INVERSE
                && cursor.end == FIELD.len() + 1 =>
        {
            rest
        }
        _ => body,
    };
    field.text.strip_prefix(FIELD).is_some_and(is_queue_edit_hint_text)
        && !field.has_links()
        && field.wrapped_message().is_none()
        && field.runs.iter().all(|run| run.bg == DefaultBackground)
        && marker.start == 0
        && marker.end >= FIELD.len()
        && !is_chromatic_color(marker.fg)
        && (marker.attributes.is_empty() || marker.attributes == CellAttributes::DIM)
        && letters.last().is_some_and(|run| run.end == field.text.len())
        && letters.iter().all(hint)
}

impl Queue<'_> {
    fn entries(&self, lines: &[String], hook: usize) -> Option<(usize, Vec<String>)> {
        let mut previews = Vec::new();
        let mut at = hook.checked_sub(1)?;
        let mut wrapped = false;
        while at >= self.floor && self.band(at) {
            let line = &lines[at];
            let row = &self.rows[at];
            if let Some(text) = line.strip_prefix("❯ ") {
                if !paint(row, 0, line.len(), self.colors.muted) {
                    break;
                }
                if text.trim().is_empty()
                    || text.starts_with('/')
                    || previews.len() == DocumentLimits::MAX_QUEUED_PREVIEWS
                {
                    return None;
                }
                // The same padding occurs after a whole word and inside a word.
                previews.push(pending_preview(text, wrapped));
                wrapped = false;
                at = self.previous(at)?;
            } else if line.starts_with("  ")
                && paint(row, 0, 2, DefaultForeground)
                && paint(row, 2, line.len(), self.colors.muted)
            {
                wrapped = true;
                at = at.checked_sub(1)?;
            } else {
                return None;
            }
        }
        if wrapped || previews.is_empty() || at < self.floor {
            return None;
        }
        let first = at + 2;
        let sent = self.sent_before(lines, at)?;
        if self.positions.open_fence_start_before(sent).is_some()
            || self.positions.open_fence_start_before(first).is_some()
            || self.positions.overridden_fence_start_before(sent).is_some()
            || self.rows[first..=hook]
                .iter()
                .any(|row| row.has_links() || row.wrapped_message().is_some())
        {
            return None;
        }
        previews.reverse();
        Some((first, previews))
    }

    fn previous(&self, at: usize) -> Option<usize> {
        let prev = at.checked_sub(2)?;
        self.rows[prev + 1].text.is_empty().then_some(prev)
    }

    fn band(&self, at: usize) -> bool {
        let row = &self.rows[at];
        // Indexed white (7) is a normal foreground outside this exact palette.
        // Match it here only on the complete band, outside code and controls. A
        // running tool can be directly above the queue.
        let prompt = match self.positions.at(at) {
            ClaudeLinePosition::PersonMessage => true,
            ClaudeLinePosition::LeadingPreamble
            | ClaudeLinePosition::TurnBoundary
            | ClaudeLinePosition::AgentProse
            | ClaudeLinePosition::ToolCallOrResult => self.colors.band == Ansi(8),
            _ => false,
        };
        prompt
            && str_display_width(&row.text) == self.width
            && row
                .runs
                .iter()
                .all(|run| run.bg == self.colors.band && run.attributes.is_empty())
    }

    // Something of the turn must end above the queue: the submitted prompt, or
    // what the agent did since then. A long turn moves the prompt out of the
    // tail, so the nearest marker of the agent is sufficient. Return the first
    // line of the turn in the tail, because a quotation can start there.
    fn sent_before(&self, lines: &[String], mut at: usize) -> Option<usize> {
        if full_row_band_bg(&self.rows[at]).is_none() {
            let mut proved = false;
            loop {
                if !proved && lines[at].starts_with('❯') {
                    return None;
                }
                if !proved && lines[at].starts_with(['●', '⏺']) {
                    if !self.agent_marker(at) || !(self.spinner.is_some() || lines[at].contains(' ')) {
                        return None;
                    }
                    proved = true;
                }
                if at == self.floor {
                    // One reply can fill the tail. A shorter input has no marker.
                    return (proved || self.end >= super::REPARSED_TAIL_LINES).then_some(at);
                }
                at -= 1;
                if full_row_band_bg(&self.rows[at]).is_some() {
                    break;
                }
            }
            if proved {
                return Some(at);
            }
        }
        // During a streamed reply the spinner can disappear. The full field
        // and footer then need a reply with visible text.
        self.spinner?;
        // Several echoes can arrive together before the next reply.
        loop {
            let row = &self.rows[at];
            if at < self.floor
                || lines[at].starts_with("❯ /")
                || !lines[at].starts_with("❯ ")
                || !self.band(at)
                || !paint(row, 0, "❯ ".len(), self.colors.muted)
                || !paint(row, "❯ ".len(), lines[at].len(), self.colors.sent)
            {
                return None;
            }
            if at > 0 && full_row_band_bg(&self.rows[at - 1]).is_some() {
                return None;
            }
            let Some(prior) = self.previous(at).filter(|&i| full_row_band_bg(&self.rows[i]).is_some()) else {
                return Some(at);
            };
            at = prior;
        }
    }

    // White or black marks a reply. A tool call is muted while it runs, then
    // it gets a color. Text without the paint of the program is a quotation.
    fn agent_marker(&self, at: usize) -> bool {
        self.rows[at].runs.first().is_some_and(|run| {
            run.bg == DefaultBackground
                && (run.fg == self.colors.sent && run.attributes.is_empty()
                    || run.fg == self.colors.muted && run.attributes == self.colors.hint
                    || is_chromatic_color(run.fg))
        })
    }

    fn live_controls(&self, lines: &[String], hook: usize, upper: usize, interrupt: bool) -> bool {
        let colors = self.colors;
        let [label] = self.rows[hook].runs.as_slice() else {
            return false;
        };
        if !lines[hook + 1].is_empty()
            || label.fg != colors.muted
            || label.attributes != colors.hint
            || self
                .spinner
                .is_some_and(|at| parse_claude_live_status(&lines[at]).is_none() || !self.spinner_matches(at))
            || lines[upper] != lines[upper + 2]
            || !lines[upper].chars().all(|ch| ch == '─')
            || ![upper, upper + 2]
                .into_iter()
                .all(|i| paint(&self.rows[i], 0, lines[i].len(), colors.rule))
            || self.rows[hook..=upper + 2]
                .iter()
                .flat_map(|r| &r.runs)
                .any(|run| run.bg != DefaultBackground)
        {
            return false;
        }
        self.field_matches(lines, upper + 1, interrupt)
    }

    fn field_matches(&self, lines: &[String], at: usize, interrupt: bool) -> bool {
        let field = &self.rows[at];
        let Some((prompt, tail)) = field.runs.split_first() else {
            return false;
        };
        if prompt.fg != self.colors.muted || prompt.attributes != self.colors.hint {
            return false;
        }
        if is_queue_edit_hint(field) {
            return self.footer_matches(lines, at + 2, interrupt, false);
        }
        let [body, rest @ ..] = tail else {
            return false;
        };
        let [cursor] = rest else {
            return false;
        };
        field.text.starts_with(FIELD)
            && prompt.end == FIELD.len()
            && body.fg == DefaultForeground
            && body.attributes.is_empty()
            && cursor.fg == DefaultForeground
            && cursor.attributes == CellAttributes::INVERSE
            && field.text.get(cursor.start..) == Some(" ")
            && field
                .text
                .get(body.start..body.end)
                .is_some_and(|text| !text.trim().is_empty())
            && self.footer_matches(lines, at + 2, interrupt, true)
    }

    fn footer_matches(&self, lines: &[String], at: usize, interrupt: bool, draft: bool) -> bool {
        let Some(footer) = lines.get(at) else {
            return false;
        };
        let remaining = &lines[at + 1..];
        let wrapped = remaining.iter().any(|s| !s.is_empty());
        // The pause symbol is shared by two controls. Check the whole
        // control even when a spinner also supplies an activity signal.
        if !wrapped && !footer.contains('⏸') {
            let arrows = footer.starts_with("  ⏵⏵ ");
            let hints = without_effort(footer, str_display_width(footer) + 2 == self.width);
            if arrows && interrupt && hints.ends_with(INTERRUPT)
                || self.spinner.is_some() && ((!draft && interrupt) || (draft && arrows && hints.ends_with(CYCLE)))
            {
                return true;
            }
        }
        let Some((label, hints)) = self.colors.mode_hints(&self.rows[at], footer) else {
            return false;
        };
        let shortcut = hints.strip_prefix(CYCLE);
        let tail = shortcut.unwrap_or(hints);
        let full = str_display_width(label) + CYCLE.len() + 2;
        if label == MANUAL && shortcut.is_some() {
            return false;
        }
        if draft && !wrapped && without_effort(tail, str_display_width(footer) + 2 == self.width).is_empty() {
            return match label {
                MANUAL => true,
                _ if shortcut.is_none() => self.width == full - 1,
                _ => label == AUTO || self.width >= full,
            };
        }
        // While the interrupt hint is present the program reserves room
        // for its last letter and an ellipsis before it adds the shortcut.
        if label == PLAN && shortcut.is_some() != (self.width > full + str_display_width(INTERRUPT)) {
            return false;
        }
        let width = str_display_width(footer) + 2;
        if wrapped {
            return remaining[1..].iter().all(String::is_empty)
                && self.navigation_matches(tail, width, interrupt)
                && str_display_width(&remaining[0]) + 2 == self.width
                && EFFORT_CONTROLS.contains(&remaining[0].trim_start_matches(' '))
                && self.colors.hint_colors(&self.rows[at + 1], 0);
        }
        if !interrupt {
            return self.spinner.is_some()
                && !draft
                && label == AUTO
                && shortcut.is_some()
                && tail.strip_suffix('…') == Some(INTERRUPT);
        }
        if tail == INTERRUPT {
            return width <= self.width;
        }
        (label == MANUAL || shortcut.is_some())
            && width == self.width
            && tail
                .strip_prefix(NAVIGATION)
                .is_some_and(|extra| extra.starts_with(' ') && EFFORT_CONTROLS.contains(&extra.trim_start_matches(' ')))
    }

    fn navigation_matches(&self, tail: &str, width: usize, interrupt: bool) -> bool {
        let Some(prefix) = tail.strip_suffix('…') else {
            return interrupt && width <= self.width && tail == NAVIGATION;
        };
        // An ellipsis after the complete interrupt hint can confirm a queue
        // during a reply. This does not set the working state.
        width == self.width
            && prefix.starts_with(INTERRUPT)
            && NAVIGATION.starts_with(prefix)
            && str_display_width(NAVIGATION) > str_display_width(tail)
    }

    fn spinner_matches(&self, at: usize) -> bool {
        let row = &self.rows[at];
        let Some((_, name)) = row.text.split_once(' ') else {
            return false;
        };
        let name = name.trim_start();
        let end = row.text.len() - name.len() + name.find(char::is_whitespace).unwrap_or(name.len());
        all_visible_runs_match(row, 0, end, |r| is_chromatic_color(r.fg) && r.attributes.is_empty())
    }
}

impl Palette {
    fn mode_hints<'a>(&self, row: &TerminalLine, footer: &'a str) -> Option<(&'static str, &'a str)> {
        let (label, colors) = [
            (AUTO, self.automatic),
            (PLAN, self.plan),
            (MANUAL, std::slice::from_ref(&self.muted)),
        ]
        .into_iter()
        .find(|(name, _)| footer.starts_with(*name))?;
        let fg = run_at_byte(row, 2)?.fg;
        // Two themes share a band. The entire label still has one color.
        if !colors.contains(&fg)
            || !all_visible_runs_match(row, 0, label.len(), |r| r.fg == fg && r.attributes.is_empty())
            || !self.hint_colors(row, label.len())
        {
            return None;
        }
        Some((label, footer.strip_prefix(label)?))
    }

    fn hint_colors(&self, row: &TerminalLine, start: usize) -> bool {
        let hint = |r: &StyleRun| r.fg == self.muted && r.attributes == self.hint;
        row.runs.last().is_some_and(|r| r.end == row.text.len())
            && row
                .runs
                .iter()
                .all(|r| r.bg == DefaultBackground && (r.attributes.is_empty() || (r.start >= start && hint(r))))
            && (start == row.text.len() || all_visible_runs_match(row, start, row.text.len(), hint))
    }

    // The marker is muted while the program works and has no color at rest.
    fn field_cursor(&self, field: &TerminalLine) -> bool {
        let [prompt, tail @ ..] = field.runs.as_slice() else {
            return false;
        };
        // At rest the marker and the draft are one run.
        let rest = prompt.fg == DefaultForeground && prompt.attributes.is_empty();
        if is_queue_edit_hint(field) {
            return rest || prompt.fg == self.muted && prompt.attributes == self.hint;
        }
        if !field.text.starts_with(FIELD)
            || prompt.start != 0
            || prompt.end < FIELD.len()
            || prompt.end > FIELD.len() && !(rest && tail.len() == 1)
            || !(rest || prompt.fg == self.muted && prompt.attributes == self.hint)
        {
            return false;
        }
        let cursor = match tail {
            [cursor] => cursor,
            [body, cursor] if body.attributes.is_empty() && body.fg == DefaultForeground => cursor,
            _ => return false,
        };
        cursor.attributes == CellAttributes::INVERSE
            && cursor.fg == DefaultForeground
            && field.text.get(cursor.start..) == Some(" ")
    }

    fn mode_label(
        &self,
        top: &TerminalLine,
        field: &TerminalLine,
        bottom: &TerminalLine,
        footer: &TerminalLine,
    ) -> Option<AgentModeLabel> {
        if !paint(top, 0, top.text.len(), self.rule)
            || !paint(bottom, 0, bottom.text.len(), self.rule)
            || !self.field_cursor(field)
        {
            return None;
        }
        let (label, hints) = self.mode_hints(footer, &footer.text)?;
        let shortcut = hints.strip_prefix(CYCLE);
        if label == MANUAL && shortcut.is_some() {
            return None;
        }
        let tail = shortcut.unwrap_or(hints);
        let known = without_effort(
            tail,
            str_display_width(&footer.text) + 2 == str_display_width(&top.text),
        );
        match known.strip_suffix(AGENTS).unwrap_or(known) {
            "" if shortcut.is_some() || known != tail => {}
            INTERRUPT => {}
            SHORTCUTS if label == MANUAL || shortcut.is_some() => {}
            _ => return None,
        }
        match label {
            AUTO => Some(AgentModeLabel::Auto),
            MANUAL => Some(AgentModeLabel::Manual),
            PLAN => Some(AgentModeLabel::Plan),
            _ => None,
        }
    }
}

// A queue can have weaker evidence for its own purpose. Report a label only
// when the complete control itself and its live field match one palette.
pub(crate) fn mode_label(
    rows: &[TerminalLine],
    lines: &[String],
    upper: usize,
    lower: usize,
) -> Option<AgentModeLabel> {
    let [top, field, bottom, footer, rest @ ..] = rows.get(upper..)? else {
        return None;
    };
    let width = str_display_width(&top.text);
    if lower != upper + 2
        || top.text != bottom.text
        || !top.text.chars().all(|ch| ch == '─')
        || str_display_width(&footer.text) + 2 > width
        || str_display_width(&field.text) > width
        || rest.iter().any(|row| !row.text.is_empty())
        || rows[upper..].iter().any(|row| {
            row.has_links() || row.wrapped_message().is_some() || row.runs.iter().any(|r| r.bg != DefaultBackground)
        })
    {
        return None;
    }
    let mode = PALETTES
        .iter()
        .find_map(|palette| palette.mode_label(top, field, bottom, footer))?;
    // A person can paste an example too. Check both speakers without
    // running the full history classifier a second time for each redraw.
    let mut fence = None;
    for line in &lines[..upper] {
        let mut text = trim_spaces(line);
        if fence.is_none()
            && let Some(message) = text.strip_prefix(['●', '⏺', '❯'])
        {
            text = trim_spaces(message);
        }
        update_fence(&mut fence, text);
    }
    fence.is_none().then_some(mode)
}

// The effort control ends at the right edge of the row of the mode label.
fn without_effort(hints: &str, at_edge: bool) -> &str {
    EFFORT_CONTROLS
        .iter()
        .find_map(|effort| hints.strip_suffix(effort))
        .filter(|rest| at_edge && rest.ends_with(' '))
        .map_or(hints, |rest| rest.trim_end_matches(' '))
}

/// `◐ medium · /effort` in the muted color, against the right end of the rule.
fn effort_notice(row: &TerminalLine, rule: &str) -> bool {
    let text = row.text.trim_end_matches(' ');
    let name = text.trim_start_matches(' ');
    let start = text.len() - name.len();
    EFFORT_CONTROLS.contains(&name)
        && start > 0
        && str_display_width(text).abs_diff(str_display_width(rule)) <= 2
        && !row.has_links()
        && row.runs.iter().all(|run| run.bg == DefaultBackground)
        && run_at_byte(row, start).is_some_and(|run| {
            run.start == start
                && run.end >= text.len()
                && PALETTES
                    .iter()
                    .any(|colors| run.fg == colors.muted && run.attributes == colors.hint)
        })
}

fn paint(row: &TerminalLine, start: usize, end: usize, fg: TerminalColor) -> bool {
    run_at_byte(row, start)
        .is_some_and(|run| run.start == start && run.end >= end && run.fg == fg && run.attributes.is_empty())
}
