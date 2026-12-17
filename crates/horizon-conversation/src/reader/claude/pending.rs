//! Recognize a live queue before the history pass can merge identical prompts.

use super::history::{ClaudeLinePosition, ClaudeLinePositions, all_visible_runs_match, run_at_byte};
use super::input_box::input_box_span;
use crate::DocumentLimits;
use crate::reader::agent_common::full_row_band_bg;
use crate::reader::common::{pending_preview, trim_spaces};
use crate::reader::input::{CellAttributes, StyleRun, TerminalColor, TerminalLine, is_chromatic_color};
use crate::reader::input_field::AgentModeLabel;
use crate::reader::live_status::parse_claude_live_status;
use crate::reader::wrap::{str_display_width, update_fence};

use TerminalColor::{Ansi, DefaultBackground, DefaultForeground, Rgb};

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
const FIELD: &str = "❯\u{a0}";

// Color roles change together. In particular only the dark indexed palette
// dims the hook, field marker and hints, never the prompts on the band.
struct Palette {
    band: TerminalColor,
    muted: TerminalColor,
    automatic: &'static [TerminalColor],
    plan: &'static [TerminalColor],
    sent: TerminalColor,
    rule: TerminalColor,
    hint: CellAttributes,
}

const DARK: Palette = Palette {
    band: Rgb(55, 55, 55),
    muted: Rgb(153, 153, 153),
    automatic: &[Rgb(255, 193, 7), Rgb(255, 204, 0)],
    plan: &[Rgb(72, 150, 140), Rgb(102, 153, 153)],
    sent: Rgb(255, 255, 255),
    rule: Rgb(136, 136, 136),
    hint: CellAttributes::NONE,
};
const LIGHT: Palette = Palette {
    band: Rgb(240, 240, 240),
    muted: Rgb(102, 102, 102),
    automatic: &[Rgb(150, 108, 30)],
    plan: &[Rgb(0, 102, 102)],
    sent: Rgb(0, 0, 0),
    rule: Rgb(138, 138, 138),
    hint: CellAttributes::NONE,
};
const PALETTES: [Palette; 5] = [
    DARK,
    LIGHT,
    Palette {
        band: Rgb(220, 220, 220),
        automatic: &[Rgb(255, 153, 0)],
        plan: &[Rgb(51, 102, 102)],
        ..LIGHT
    },
    Palette {
        band: Ansi(8),
        muted: Ansi(7),
        automatic: &[Ansi(11)],
        plan: &[Ansi(14)],
        sent: Ansi(15),
        rule: Ansi(7),
        hint: CellAttributes::DIM,
    },
    Palette {
        band: Ansi(7),
        muted: Ansi(8),
        automatic: &[Ansi(3)],
        plan: &[Ansi(6)],
        sent: Ansi(0),
        rule: Ansi(7),
        hint: CellAttributes::NONE,
    },
];

struct Queue<'a> {
    rows: &'a [TerminalLine],
    positions: &'a ClaudeLinePositions,
    colors: &'static Palette,
    width: usize,
    floor: usize,
    has_spinner: bool,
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
    let last = end.checked_sub(1)?;
    let hook = if control(last) {
        last
    } else {
        last.checked_sub(2).filter(|&i| control(i))?
    };
    let band = full_row_band_bg(&rows[hook.checked_sub(1)?])?;
    let colors = PALETTES.iter().find(|p| p.band == band)?;
    let (upper, lower) = input_box_span(lines, rows)?;
    // Only the reparsed tail can supply previews. A cut through the group
    // must not publish just its last entries or turn the hook into a receipt.
    let queue = Queue {
        rows,
        positions,
        colors,
        has_spinner: hook != last,
        width: str_display_width(&lines[upper]),
        floor: end.saturating_sub(super::REPARSED_TAIL_LINES),
    };
    if upper != end + 1 || lower != upper + 2 || !queue.live_controls(lines, hook, upper, interrupt) {
        return None;
    }
    let (first, previews) = queue.entries(lines, hook)?;
    for line in &mut lines[first..=hook] {
        line.clear();
    }
    Some(previews)
}

// The cursor inverts the first letter, so a first-cell dim check misses
// this placeholder. The first redraw can leave plain spaces between words.
pub(crate) fn is_queue_edit_hint(field: &TerminalLine) -> bool {
    let [prompt, cursor, rest @ ..] = field.runs.as_slice() else {
        return false;
    };
    field.text == "❯\u{a0}Press up to edit queued messages"
        && !field.has_links()
        && field.wrapped_message().is_none()
        && field.runs.iter().all(|run| run.bg == DefaultBackground)
        && prompt.end == FIELD.len()
        && PALETTES
            .iter()
            .any(|p| prompt.fg == p.muted && prompt.attributes == p.hint)
        && cursor.fg == DefaultForeground
        && cursor.attributes == CellAttributes::INVERSE
        && cursor.end == FIELD.len() + 1
        && rest.last().is_some_and(|r| r.end == field.text.len())
        && rest.iter().all(|r| {
            r.fg == DefaultForeground
                && (r.attributes == CellAttributes::DIM
                    || (r.attributes.is_empty() && field.text.get(r.start..r.end) == Some(" ")))
        })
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
            || self.rows[sent..]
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
        // Match it here only on the complete band, outside code, tools and controls.
        let prompt = match self.positions.at(at) {
            ClaudeLinePosition::PersonMessage => true,
            ClaudeLinePosition::LeadingPreamble | ClaudeLinePosition::TurnBoundary | ClaudeLinePosition::AgentProse => {
                self.colors.band == Ansi(8)
            }
            _ => false,
        };
        prompt
            && str_display_width(&row.text) == self.width
            && row
                .runs
                .iter()
                .all(|run| run.bg == self.colors.band && run.attributes.is_empty())
    }

    // A reply can start to stream between the submitted prompt and the queue.
    // Keep the reply, including the frame that has just its marker.
    fn sent_before(&self, lines: &[String], mut at: usize) -> Option<usize> {
        if !self.band(at) && (self.positions.at(at) == ClaudeLinePosition::AgentProse || lines[at] == "⏺") {
            while at > self.floor
                && self.positions.at(at) == ClaudeLinePosition::AgentProse
                && (lines[at].is_empty() || lines[at].starts_with("  "))
            {
                at -= 1;
            }
            if !((self.has_spinner && lines[at] == "⏺")
                || (lines[at].starts_with("⏺ ") && self.positions.at(at) == ClaudeLinePosition::AgentProse))
                || !paint(&self.rows[at], 0, "⏺".len(), self.colors.sent)
                || self.rows[at].runs.first()?.bg != DefaultBackground
            {
                return None;
            }
            at = self.previous(at)?;
        } else if !self.has_spinner {
            // During a streamed reply the spinner can disappear. The full
            // field and footer then need a reply with visible text.
            return None;
        }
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

    fn live_controls(&self, lines: &[String], hook: usize, upper: usize, interrupt: bool) -> bool {
        let spinner = hook + 2;
        let colors = self.colors;
        let [label] = self.rows[hook].runs.as_slice() else {
            return false;
        };
        if !lines[hook + 1].is_empty()
            || !lines[upper - 1].is_empty()
            || label.fg != colors.muted
            || label.attributes != colors.hint
            || self.has_spinner
                && (parse_claude_live_status(&lines[spinner]).is_none() || !self.spinner_matches(spinner))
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
        let [prompt, body, rest @ ..] = field.runs.as_slice() else {
            return false;
        };
        if prompt.fg != self.colors.muted || prompt.attributes != self.colors.hint {
            return false;
        }
        if body.attributes == CellAttributes::INVERSE {
            return is_queue_edit_hint(field) && self.footer_matches(lines, at + 2, interrupt, false);
        }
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
            if arrows && interrupt && footer.ends_with(INTERRUPT)
                || self.has_spinner && ((!draft && interrupt) || (draft && arrows && footer.ends_with(CYCLE)))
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
        if draft && !wrapped && tail.is_empty() {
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
            return self.has_spinner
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

    fn field_cursor(&self, field: &TerminalLine) -> bool {
        let [prompt, tail @ ..] = field.runs.as_slice() else {
            return false;
        };
        if !field.text.starts_with(FIELD)
            || prompt.start != 0
            || prompt.end != FIELD.len()
            || prompt.fg != self.muted
            || prompt.attributes != self.hint
        {
            return false;
        }
        let cursor = match tail {
            [cursor] => cursor,
            [body, cursor] if body.attributes.is_empty() && body.fg == DefaultForeground => cursor,
            _ => return is_queue_edit_hint(field),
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
        match shortcut.unwrap_or(hints) {
            "" if shortcut.is_some() => {}
            INTERRUPT => {}
            " · ? for shortcuts" if label == MANUAL || shortcut.is_some() => {}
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

fn paint(row: &TerminalLine, start: usize, end: usize, fg: TerminalColor) -> bool {
    run_at_byte(row, start)
        .is_some_and(|run| run.start == start && run.end >= end && run.fg == fg && run.attributes.is_empty())
}
