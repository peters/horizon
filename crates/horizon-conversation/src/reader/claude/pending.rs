//! Recognize a live queue before the history pass can merge identical prompts.

use super::history::{ClaudeLinePosition, ClaudeLinePositions, all_visible_runs_match, run_at_byte};
use super::input_box::input_box_span;
use crate::DocumentLimits;
use crate::reader::agent_common::full_row_band_bg;
use crate::reader::common::pending_preview;
use crate::reader::input::{CellAttributes, StyleRun, TerminalColor, TerminalLine, is_chromatic_color};
use crate::reader::live_status::parse_claude_live_status;
use crate::reader::wrap::str_display_width;

use TerminalColor::{Ansi, DefaultBackground, DefaultForeground, Rgb};

const EFFORT_CONTROLS: [&str; 5] = [
    "○ low · /effort",
    "◐ medium · /effort",
    "● high · /effort",
    "◉ xhigh · /effort",
    "◈ max · /effort",
];
const SHORT_NAVIGATION: &str = "  ⏵⏵ auto mode on · esc to interrupt · ← for agents";
const FULL_NAVIGATION: &str = "  ⏵⏵ auto mode on (shift+tab to cycle) · esc to interrupt · ← for agents";
const MODE_LABEL: &str = "  ⏵⏵ auto mode on";
const MODE: &str = "  ⏵⏵ auto mode on (shift+tab to cycle)";
const FIELD: &str = "❯\u{a0}";

// Color roles change together. In particular only the dark indexed palette
// dims the hook, field marker and hints, never the prompts on the band.
struct Palette {
    band: TerminalColor,
    muted: TerminalColor,
    mode: &'static [TerminalColor],
    sent: TerminalColor,
    rule: TerminalColor,
    hint: CellAttributes,
}

const DARK: Palette = Palette {
    band: Rgb(55, 55, 55),
    muted: Rgb(153, 153, 153),
    mode: &[Rgb(255, 193, 7), Rgb(255, 204, 0)],
    sent: Rgb(255, 255, 255),
    rule: Rgb(136, 136, 136),
    hint: CellAttributes::NONE,
};
const LIGHT: Palette = Palette {
    band: Rgb(240, 240, 240),
    muted: Rgb(102, 102, 102),
    mode: &[Rgb(150, 108, 30)],
    sent: Rgb(0, 0, 0),
    rule: Rgb(138, 138, 138),
    hint: CellAttributes::NONE,
};
const PALETTES: [Palette; 5] = [
    DARK,
    LIGHT,
    Palette {
        band: Rgb(220, 220, 220),
        mode: &[Rgb(255, 153, 0)],
        ..LIGHT
    },
    Palette {
        band: Ansi(8),
        muted: Ansi(7),
        mode: &[Ansi(11)],
        sent: Ansi(15),
        rule: Ansi(7),
        hint: CellAttributes::DIM,
    },
    Palette {
        band: Ansi(7),
        muted: Ansi(8),
        mode: &[Ansi(3)],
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
        if !field.text.starts_with(FIELD)
            || prompt.end != FIELD.len()
            || prompt.fg != self.colors.muted
            || prompt.attributes != self.colors.hint
            || body.fg != DefaultForeground
            || rest.iter().any(|run| run.fg != DefaultForeground)
        {
            return false;
        }
        if body.attributes == CellAttributes::INVERSE {
            // The first redraw can paint each word separately, leaving the
            // spaces plain. Every letter after the cursor must still be dim.
            return body.end == FIELD.len() + 1
                && field.text == "❯\u{a0}Press up to edit queued messages"
                && rest.last().is_some_and(|r| r.end == field.text.len())
                && rest.iter().all(|r| {
                    r.attributes == CellAttributes::DIM
                        || (r.attributes.is_empty() && field.text.get(r.start..r.end) == Some(" "))
                })
                && self.footer_matches(lines, at + 2, interrupt, false);
        }
        let [cursor] = rest else {
            return false;
        };
        body.attributes.is_empty()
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
        if remaining.iter().any(|s| !s.is_empty()) {
            return remaining[1..].iter().all(String::is_empty)
                && self.navigation_matches(footer, interrupt)
                && self.wrapped_footer(at, &remaining[0]);
        }
        if interrupt && footer.starts_with("  ⏵⏵ ") && footer.ends_with(" · esc to interrupt") {
            return true;
        }
        if interrupt && self.inline_effort(at, footer) {
            return true;
        }
        if draft {
            // At one column short of the full control and its two-column
            // margin, the program drops the shortcut while typing.
            let compact = footer == MODE_LABEL && self.width == str_display_width(MODE) + 1;
            return (self.has_spinner && footer.starts_with("  ⏵⏵ ") && footer.ends_with(" (shift+tab to cycle)"))
                || ((footer == MODE || compact) && self.mode_colors(at));
        }
        self.has_spinner
            && (interrupt || (footer.strip_suffix(" · esc to interrupt…") == Some(MODE) && self.mode_colors(at)))
    }

    fn inline_effort(&self, at: usize, footer: &str) -> bool {
        let Some(after) = footer.strip_prefix(FULL_NAVIGATION) else {
            return false;
        };
        after.starts_with(' ')
            && EFFORT_CONTROLS.contains(&after.trim_start_matches(' '))
            && str_display_width(footer) + 2 == self.width
            && self.mode_colors(at)
    }

    fn navigation_matches(&self, footer: &str, interrupt: bool) -> bool {
        let hints = [SHORT_NAVIGATION, FULL_NAVIGATION];
        let width = str_display_width(footer) + 2;
        let Some(prefix) = footer.strip_suffix('…') else {
            return interrupt && width <= self.width && hints.contains(&footer);
        };
        // The ellipsis can touch the final letter of the interrupt label.
        // Match only the queue here. Without a spinner, sent_before requires
        // reply text. This hint does not set the working state.
        width == self.width
            && prefix.contains(" · esc to interrupt")
            && hints
                .iter()
                .any(|hint| hint.starts_with(prefix) && str_display_width(hint) + 2 > self.width)
    }

    fn wrapped_footer(&self, at: usize, second: &str) -> bool {
        let extra = &self.rows[at + 1];
        self.mode_colors(at)
            && EFFORT_CONTROLS.contains(&second.trim_start_matches(' '))
            && str_display_width(second) + 2 == self.width
            && self.hint_colors(extra, 0)
    }

    fn mode_colors(&self, at: usize) -> bool {
        let row = &self.rows[at];
        let Some(label) = run_at_byte(row, 2) else {
            return false;
        };
        // Two themes share a band. The entire label still has one color.
        self.colors.mode.contains(&label.fg)
            && all_visible_runs_match(row, 0, MODE_LABEL.len(), |r| {
                r.fg == label.fg && r.attributes.is_empty()
            })
            && self.hint_colors(row, MODE_LABEL.len())
    }

    fn hint_colors(&self, row: &TerminalLine, start: usize) -> bool {
        let hint = |r: &StyleRun| r.fg == self.colors.muted && r.attributes == self.colors.hint;
        row.runs.last().is_some_and(|r| r.end == row.text.len())
            && row
                .runs
                .iter()
                .all(|r| r.bg == DefaultBackground && (r.attributes.is_empty() || (r.start >= start && hint(r))))
            && (start == row.text.len() || all_visible_runs_match(row, start, row.text.len(), hint))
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

fn paint(row: &TerminalLine, start: usize, end: usize, fg: TerminalColor) -> bool {
    run_at_byte(row, start)
        .is_some_and(|run| run.start == start && run.end >= end && run.fg == fg && run.attributes.is_empty())
}
