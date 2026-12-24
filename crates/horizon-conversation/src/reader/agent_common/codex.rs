//! Structural submitted-turn proof, live composer detection, and chrome-tail
//! stripping for Codex terminal snapshots.
//!
//! Every rule here is derived from real `codex-cli` recordings across dark and
//! light themes and 24-bit, 256-color, and 16-color terminals:
//! - Submitted person turns render `"› "` (both chevron and space) with
//!   `BOLD | DIM` (`\x1b[1;2m`) and default foreground on a neutral or default
//!   background. In a neutral RGB band the marker and text can share an
//!   explicit neutral foreground, with both attributes reset after the space.
//!   There, a picture at the start of the text is `[Image #n]` in the accent
//!   color of the theme.
//! - Live input boxes render `"›"` alone with `BOLD` only (never `DIM`),
//!   either inside a neutral shaded band (v0.176+), between paired horizontal
//!   rules (v0.174), or directly above a Codex footer.
//! - Completion popups (`/status`, `/model`, `@` Mentions) render directly
//!   above the input box with `BOLD`-only chromatic selection highlight.
//! - Queued follow-up inputs (`• Queued follow-up inputs` / `  ↳ ...` /
//!   `edit last queued message`) and bottom-band overlays (`Session status`)
//!   are chrome and never become transcript blocks.

use crate::AgentKind;
use crate::reader::common::{is_border, match_local_command_model_result_prefix, trim_spaces, update_fence};
pub(crate) use crate::reader::input::is_chromatic_color;
use crate::reader::input::{CellAttributes, StyleRun, TerminalColor, TerminalLine};
use crate::reader::live_status::is_live_status_line;
use crate::reader::permission::is_prompt_option_line_in_list;
use crate::reader::wrap::compute_wrap_info;

use super::codex_sent_text::has_submitted_text;
use super::codex_status_rows::{rows_below_ruled_box, wrapped_status_start};
use super::tail::{is_agent_empty_prompt, is_agent_footer_hint};
use super::{full_row_band_bg, is_dim_placeholder};

/// Maximum number of lines walked upward when locating a Codex composer box or
/// popup above the footer.
const MAX_CODEX_COMPOSER_SCAN_LINES: usize = 64;
pub(super) const MAX_CODEX_FOOTER_ROWS: usize = 6;
const MAX_CODEX_POPUP_SCAN_LINES: usize = 28;
const MAX_CODEX_QUEUED_SCAN_LINES: usize = 16;

/// Located live Codex input box at the tail of a terminal slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CodexComposerSpan {
    /// First row of the composer box (including top padding band or top rule).
    pub box_start: usize,
    /// Row index of the `›` prompt line inside the composer box.
    pub prompt_idx: usize,
    /// Exclusive end row of the content inside the composer box (before bottom
    /// padding band or bottom rule, preserving blank lines between paragraphs).
    pub content_end: usize,
    /// Exclusive end row of the entire composer box (including bottom padding
    /// band or bottom rule). Footer lines sit at `box_end..`.
    pub box_end: usize,
}

/// Result of trimming trailing Codex chrome (composer box, popups, queued
/// inputs, bottom-band overlays, and footers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CodexTailTrim {
    /// Exclusive end index of the transcript body above trailing Codex chrome.
    pub body_end: usize,
    /// `true` when a live Codex composer box or Codex footer was stripped below `body_end`.
    pub stripped_composer_or_footer: bool,
}

/// Return `true` when `plain` + `terminal_line` match a proved submitted Codex
/// person turn rather than a live input box, popup selection row, or
/// ambiguous half-drawn frame.
#[must_use]
pub(crate) fn is_proved_codex_person_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    is_proved_codex_person_start(plain, terminal_line, None)
}

/// The same proof with `next`, the row below. A row that ends inside
/// `[Image #n]` needs it. A rule that looks at the marker does not, because
/// the marker of such a row is `BOLD | DIM` in any case.
#[must_use]
pub(crate) fn is_proved_codex_person_start(
    plain: &str,
    terminal_line: &TerminalLine,
    next: Option<&TerminalLine>,
) -> bool {
    let Some(prefix_len) = codex_prompt_prefix_len(plain) else {
        return false;
    };
    if trim_spaces(&plain[prefix_len..]).is_empty() {
        return false;
    }
    if !terminal_line.has_ansi() {
        return true;
    }
    let Some(chevron_run) = run_at_byte(terminal_line, 0) else {
        return false;
    };
    let Some(space_run) = run_at_byte(terminal_line, '›'.len_utf8()) else {
        return false;
    };
    let required = CellAttributes::BOLD | CellAttributes::DIM;
    chevron_run.attributes.contains(required)
        && space_run.attributes.contains(required)
        && !is_chromatic_color(chevron_run.bg)
        && !is_chromatic_color(space_run.bg)
        && (chevron_run.fg == TerminalColor::DefaultForeground
            || is_submitted_rgb_band(terminal_line, next, chevron_run, prefix_len))
}

fn is_submitted_rgb_band(
    line: &TerminalLine,
    next: Option<&TerminalLine>,
    marker: &StyleRun,
    prefix_len: usize,
) -> bool {
    marker.end == prefix_len
        && matches!(marker.fg, TerminalColor::Rgb(..))
        && matches!(marker.bg, TerminalColor::Rgb(..))
        && !is_chromatic_color(marker.fg)
        && full_row_band_bg(line) == Some(marker.bg)
        && has_submitted_text(line, next, marker)
}

/// Return `true` when `plain` + `terminal_line` match Codex's live composer
/// prompt row (`›` with `BOLD` only, never `BOLD | DIM`, or empty/dim
/// placeholder, never a chromatic popup/picker selection row).
#[must_use]
pub(crate) fn is_codex_live_composer_prompt(plain: &str, terminal_line: &TerminalLine) -> bool {
    is_codex_live_composer_prompt_row(plain, terminal_line, false)
}

fn is_codex_live_composer_prompt_row(plain: &str, terminal_line: &TerminalLine, allow_numbered: bool) -> bool {
    if is_proved_codex_person_line(plain, terminal_line) {
        return false;
    }
    let is_empty = is_agent_empty_prompt(plain) && trim_spaces(plain) == "›";
    let has_prompt_prefix = codex_prompt_prefix_len(plain).is_some();
    if !is_empty && !has_prompt_prefix {
        return false;
    }
    if !allow_numbered && has_prompt_prefix && is_numbered_picker_row(plain) {
        return false;
    }
    if !terminal_line.has_ansi() {
        return is_empty;
    }
    if is_empty || is_dim_placeholder(terminal_line) {
        return run_at_byte(terminal_line, 0)
            .is_none_or(|run| run.fg == TerminalColor::DefaultForeground && !is_chromatic_color(run.bg));
    }
    let Some(chevron_run) = run_at_byte(terminal_line, 0) else {
        return false;
    };
    chevron_run.attributes.contains(CellAttributes::BOLD)
        && !chevron_run.attributes.contains(CellAttributes::DIM)
        && chevron_run.fg == TerminalColor::DefaultForeground
        && !is_chromatic_color(chevron_run.bg)
}

/// Return `true` when `plain` is a Codex footer hint, status, or warning row
/// sitting below the live composer box.
#[must_use]
pub(crate) fn is_codex_footer_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    if full_row_band_bg(terminal_line).is_some() || is_live_status_line(AgentKind::Codex, plain) {
        return false;
    }
    let trimmed = trim_spaces(plain);
    if trimmed.is_empty()
        || ["• ", "● ", "■ ", "› ", "›\u{00A0}", "❯ ", "└", "⎿"]
            .iter()
            .any(|p| trimmed.starts_with(p))
        || trimmed == "›"
    {
        return false;
    }
    if is_agent_footer_hint(plain, AgentKind::Codex) || is_shell_mode_label(plain, terminal_line) {
        return true;
    }
    let lower = trimmed.to_lowercase();
    if lower.ends_with("· f2 to view") || (trimmed.contains('⚠') && lower.contains("f2 to view")) {
        return true;
    }
    if lower.starts_with("← for agents") || lower.contains("esc again to edit") {
        return true;
    }
    trimmed.contains(" · ")
        && (lower.contains("% left") || lower.contains("% used") || lower.contains("window"))
        && plain.starts_with("  ")
}

/// The colored `Shell mode` label at the right edge below the input box.
fn is_shell_mode_label(plain: &str, terminal_line: &TerminalLine) -> bool {
    trim_spaces(plain) == "Shell mode"
        && plain.starts_with("  ")
        && plain
            .find('S')
            .and_then(|start| run_at_byte(terminal_line, start))
            .is_some_and(|run| run.fg != TerminalColor::DefaultForeground)
}

/// Locate the live Codex input box at the tail of `plain_slice`, if present.
#[must_use]
pub(crate) fn locate_codex_composer_span(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
) -> Option<CodexComposerSpan> {
    let tail = trim_blanks_ignoring_band(plain_slice, plain_slice.len());
    if tail == 0 {
        return None;
    }
    let (footer_start, dropped_footer) = strip_codex_footer_rows(terminal_slice, plain_slice, tail);
    locate_codex_composer_above_footer(terminal_slice, plain_slice, footer_start, dropped_footer)
}

/// Return `true` when a live Codex composer box is open at the tail of the
/// terminal snapshot.
#[must_use]
pub(crate) fn has_live_codex_composer(terminal_slice: &[TerminalLine], plain_slice: &[String]) -> bool {
    locate_codex_composer_span(terminal_slice, plain_slice).is_some()
}

/// Return the line index where Codex footer rows begin (strictly below the
/// live composer box when one is located, or `None` when no footer exists).
#[must_use]
pub(crate) fn codex_footer_start(terminal_slice: &[TerminalLine], plain_slice: &[String]) -> Option<usize> {
    if let Some(span) = locate_codex_composer_span(terminal_slice, plain_slice) {
        return Some(span.box_end);
    }
    let tail = trim_blanks_ignoring_band(plain_slice, plain_slice.len());
    let (footer_start, dropped_footer) = strip_codex_footer_rows(terminal_slice, plain_slice, tail);
    dropped_footer.then_some(footer_start)
}

/// Drop trailing Codex footer, live composer box, completion popups directly
/// above the composer, queued follow-up input widget, and bottom-band overlays
/// (such as `/status` Session status).
#[must_use]
pub(crate) fn drop_codex_tail(terminal_slice: &[TerminalLine], plain_slice: &[String]) -> usize {
    drop_codex_tail_with_info(terminal_slice, plain_slice).body_end
}

/// Drop trailing Codex chrome and report whether a live composer box or Codex
/// footer was present below the returned `body_end`.
#[must_use]
pub(crate) fn drop_codex_tail_with_info(terminal_slice: &[TerminalLine], plain_slice: &[String]) -> CodexTailTrim {
    let tail = trim_blanks_ignoring_band(plain_slice, plain_slice.len());
    if tail == 0 {
        return CodexTailTrim {
            body_end: 0,
            stripped_composer_or_footer: false,
        };
    }
    let (footer_start, dropped_footer) = strip_codex_footer_rows(terminal_slice, plain_slice, tail);
    let composer = locate_codex_composer_above_footer(terminal_slice, plain_slice, footer_start, dropped_footer);
    let stripped_composer_or_footer = composer.is_some() || dropped_footer;

    let mut cut = if let Some(composer) = composer {
        let mut above = composer.box_start;
        above = strip_codex_popup_above_composer(
            terminal_slice,
            plain_slice,
            above,
            Some(&plain_slice[composer.prompt_idx]),
        );
        strip_codex_queued_inputs_above(plain_slice, above)
    } else {
        let mut fallback = if dropped_footer { footer_start } else { tail };
        if let Some(overlay_start) = strip_codex_bottom_band_overlay(terminal_slice, plain_slice, fallback) {
            fallback = overlay_start;
        } else {
            // Half-drawn frame showing only a popup before the composer box renders.
            let popup_cut = strip_codex_popup_above_composer(terminal_slice, plain_slice, fallback, None);
            if popup_cut < fallback {
                fallback = popup_cut;
            }
            fallback = strip_codex_queued_inputs_above(plain_slice, fallback);
        }
        fallback
    };

    cut = trim_blanks_ignoring_band(plain_slice, cut);
    CodexTailTrim {
        body_end: cut,
        stripped_composer_or_footer,
    }
}

/// Strip unproved trailing plain-text Codex `› ` blocks when no ANSI style,
/// live composer box, Codex footer, or subsequent non-person marker separates
/// them from a bare live draft.
#[must_use]
pub(crate) fn strip_unproved_plain_codex_tail(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    body_end: usize,
) -> usize {
    if body_end == 0 {
        return 0;
    }
    let wrap = compute_wrap_info(plain_slice, terminal_slice, body_end, None, false);
    let mut in_fence_at = vec![false; body_end];
    let mut fence: Option<(char, usize)> = None;
    for idx in 0..body_end {
        in_fence_at[idx] = fence.is_some();
        if !wrap.is_wrapped(idx) {
            update_fence(&mut fence, trim_spaces(&plain_slice[idx]));
        }
    }

    let mut cut = body_end;
    while cut > 0 {
        let Some(last_non_empty) = (0..cut).rev().find(|&i| !plain_slice[i].is_empty()) else {
            break;
        };
        if terminal_slice[last_non_empty].has_ansi() {
            break;
        }
        let min_idx = last_non_empty.saturating_sub(MAX_CODEX_COMPOSER_SCAN_LINES);
        let mut lead = last_non_empty;
        while lead > min_idx && (plain_slice[lead].is_empty() || plain_slice[lead].starts_with("  ")) {
            lead -= 1;
        }
        if terminal_slice[lead].has_ansi()
            || in_fence_at[lead]
            || codex_prompt_prefix_len(&plain_slice[lead]).is_none()
            || is_prompt_option_line_in_list(plain_slice, lead, cut, &['›', '❯'])
        {
            break;
        }
        cut = trim_blanks_ignoring_band(plain_slice, lead);
    }
    cut
}

/// Whether `plain` is the notice bullet that Codex prints when the model or
/// the effort changes (`• Model changed to ...`). The notice is a status of
/// the session, not a reply, so it does not start a conversation.
#[must_use]
pub(crate) fn is_codex_model_change_notice(plain: &str) -> bool {
    plain
        .strip_prefix("• ")
        .is_some_and(|body| match_local_command_model_result_prefix(body).is_some())
}

/// Skip the model change notices and the blank lines before the first real
/// conversation marker.
#[must_use]
pub(crate) fn skip_codex_model_change_notices(plain_slice: &[String], mut cur: usize, first_marker: usize) -> usize {
    while cur < first_marker && (plain_slice[cur].is_empty() || is_codex_model_change_notice(&plain_slice[cur])) {
        cur += 1;
    }
    cur
}

/// Skip Codex v0.176+ startup welcome command rows (`To get started, describe
/// a task or try one of these commands:` followed by `/cmd - description` rows)
/// strictly before the first real conversation marker.
#[must_use]
pub(crate) fn skip_codex_welcome_commands(plain_slice: &[String], mut cur: usize, first_marker: usize) -> usize {
    while cur < first_marker && plain_slice[cur].is_empty() {
        cur += 1;
    }
    if cur >= first_marker {
        return cur;
    }
    let header = trim_spaces(&plain_slice[cur]).to_lowercase();
    if !header.starts_with("to get started, describe a task") {
        return cur;
    }
    cur += 1;
    while cur < first_marker {
        let trimmed = trim_spaces(&plain_slice[cur]);
        if trimmed.is_empty() {
            cur += 1;
            continue;
        }
        if is_codex_welcome_command_row(trimmed) {
            cur += 1;
            continue;
        }
        break;
    }
    cur
}

fn is_codex_welcome_command_row(trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix('/') else {
        return false;
    };
    let Some((cmd, desc)) = rest.split_once(" - ") else {
        return false;
    };
    !cmd.is_empty()
        && !trim_spaces(desc).is_empty()
        && cmd
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ':'))
}

fn strip_codex_footer_rows(terminal_slice: &[TerminalLine], plain_slice: &[String], tail: usize) -> (usize, bool) {
    if let Some(start) = rows_below_ruled_box(terminal_slice, plain_slice, tail) {
        return (start, true);
    }
    let mut cut = tail;
    let mut dropped = false;
    let mut seen_non_empty = 0usize;
    for idx in (0..tail).rev() {
        let p = &plain_slice[idx];
        let term = &terminal_slice[idx];
        if p.is_empty() {
            if full_row_band_bg(term).is_some() {
                break;
            }
            continue;
        }
        if seen_non_empty >= MAX_CODEX_FOOTER_ROWS {
            break;
        }
        if !is_codex_footer_line(p, term) {
            if let Some(start) = wrapped_status_start(&terminal_slice[..tail], &plain_slice[..tail], idx) {
                cut = start;
                dropped = true;
            }
            break;
        }
        cut = idx;
        dropped = true;
        seen_non_empty += 1;
    }
    (cut, dropped)
}

fn locate_codex_composer_above_footer(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    footer_start: usize,
    dropped_footer: bool,
) -> Option<CodexComposerSpan> {
    if footer_start == 0 {
        return None;
    }
    if let Some(span) = locate_banded_composer(terminal_slice, plain_slice, footer_start) {
        return Some(span);
    }
    if let Some(span) = locate_bordered_composer(terminal_slice, plain_slice, footer_start) {
        return Some(span);
    }
    if let Some(span) = locate_styled_unbanded_composer(terminal_slice, plain_slice, footer_start, dropped_footer) {
        return Some(span);
    }
    if dropped_footer {
        return locate_plain_draft_above_footer(terminal_slice, plain_slice, footer_start);
    }
    None
}

/// The marker that the live input box draws instead of `›`: `»` for the ultra
/// effort and `!` for a shell command. A submitted turn never has it, and the
/// marker has a color of its own.
#[must_use]
pub(crate) fn special_field_marker(plain: &str) -> Option<char> {
    let marker = plain.chars().next().filter(|ch| matches!(ch, '»' | '!'))?;
    let rest = &plain[marker.len_utf8()..];
    (rest.is_empty() || rest.starts_with([' ', '\u{00A0}'])).then_some(marker)
}

/// The truecolor field can use the same foreground as a submitted turn, or a
/// color of its own for the marker, as for the max effort. Only the live
/// marker drops bold and its color before the space inside the shaded band.
fn is_rgb_field_marker(line: &TerminalLine, band_bg: TerminalColor) -> bool {
    let special = special_field_marker(&line.text);
    if !matches!(band_bg, TerminalColor::Rgb(..))
        || (special.is_none() && codex_prompt_prefix_len(&line.text).is_none())
    {
        return false;
    }
    let marker_len = special.unwrap_or('›').len_utf8();
    let Some((marker, space)) = run_at_byte(line, 0).zip(run_at_byte(line, marker_len)) else {
        return false;
    };
    let has_marker_color = special.is_some()
        || (matches!((marker.fg, space.fg), (TerminalColor::Rgb(..), TerminalColor::Rgb(..)))
            && !is_chromatic_color(space.fg));
    marker.attributes == CellAttributes::BOLD
        && space.attributes.is_empty()
        && has_marker_color
        && !line.has_links()
        && full_row_band_bg(line) == Some(band_bg)
}

/// Detector A: Codex v0.176+ full-row neutral shaded composer band (complete
/// or half-drawn without bottom pad or footer).
fn locate_banded_composer(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    end: usize,
) -> Option<CodexComposerSpan> {
    let last_idx = (0..end)
        .rev()
        .find(|&i| !plain_slice[i].is_empty() || full_row_band_bg(&terminal_slice[i]).is_some())?;
    let band_bg = full_row_band_bg(&terminal_slice[last_idx])?;
    if is_chromatic_color(band_bg) {
        return None;
    }
    let min_band = last_idx.saturating_sub(MAX_CODEX_COMPOSER_SCAN_LINES);
    let mut band_start = last_idx;
    while band_start > min_band
        && row_belongs_to_band_bg(&terminal_slice[band_start - 1], band_bg)
        && !is_proved_codex_person_line(&plain_slice[band_start - 1], &terminal_slice[band_start - 1])
    {
        band_start -= 1;
    }
    let first_text = (band_start..=last_idx).find(|&i| !plain_slice[i].is_empty())?;
    let prompt = &terminal_slice[first_text];
    if !is_codex_live_composer_prompt_row(&plain_slice[first_text], prompt, true)
        && !is_rgb_field_marker(prompt, band_bg)
    {
        return None;
    }
    let last_text = (first_text..=last_idx).rev().find(|&i| !plain_slice[i].is_empty())?;
    Some(CodexComposerSpan {
        box_start: band_start,
        prompt_idx: first_text,
        content_end: last_text + 1,
        box_end: last_idx + 1,
    })
}

/// Detector B: Codex v0.174 paired `───` horizontal-rule composer box.
pub(super) fn locate_bordered_composer(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    end: usize,
) -> Option<CodexComposerSpan> {
    let last_non_empty = (0..end).rev().find(|&i| !plain_slice[i].is_empty())?;
    if !is_border(&plain_slice[last_non_empty]) {
        return None;
    }
    let lower = last_non_empty;
    if lower < 2 {
        return None;
    }
    let upper_min = lower.saturating_sub(MAX_CODEX_COMPOSER_SCAN_LINES);
    for upper in (upper_min..lower).rev() {
        if !is_border(&plain_slice[upper]) {
            continue;
        }
        let inner: Vec<usize> = ((upper + 1)..lower).filter(|&i| !plain_slice[i].is_empty()).collect();
        if inner.is_empty() {
            return None;
        }
        let prompt_idx = inner[0];
        let first = &plain_slice[prompt_idx];
        let next = terminal_slice.get(prompt_idx + 1);
        if !trim_spaces(first).starts_with('›')
            || is_proved_codex_person_start(first, &terminal_slice[prompt_idx], next)
        {
            return None;
        }
        let rest_ok = inner[1..].iter().all(|&i| plain_slice[i].starts_with("  "));
        if !rest_ok {
            return None;
        }
        let last_text = *inner.last()?;
        return Some(CodexComposerSpan {
            box_start: upper,
            prompt_idx,
            content_end: last_text + 1,
            box_end: lower + 1,
        });
    }
    None
}

/// Detector C: styled `BOLD`-only `›` composer without full-row band (covers
/// older `.txt` fixtures where top pad had empty text with `\x1b[48;2;...m`
/// and 16-color `TERM=xterm` / `NO_COLOR=1` live Codex).
fn locate_styled_unbanded_composer(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    end: usize,
    dropped_footer: bool,
) -> Option<CodexComposerSpan> {
    let last_non_empty = (0..end).rev().find(|&i| !plain_slice[i].is_empty())?;
    let min_idx = last_non_empty.saturating_sub(MAX_CODEX_COMPOSER_SCAN_LINES);
    let mut lead = last_non_empty;
    while lead > min_idx {
        let p = &plain_slice[lead];
        if p.is_empty() || p.starts_with("  ") {
            lead -= 1;
            continue;
        }
        break;
    }
    if !terminal_slice[lead].has_ansi()
        || !is_codex_live_composer_prompt_row(&plain_slice[lead], &terminal_slice[lead], true)
    {
        return None;
    }
    if !dropped_footer
        && is_numbered_picker_row(&plain_slice[lead])
        && is_prompt_option_line_in_list(plain_slice, lead, end, &['›', '❯'])
    {
        return None;
    }
    let mut box_start = lead;
    if box_start > 0 && plain_slice[box_start - 1].is_empty() && terminal_slice[box_start - 1].has_ansi() {
        box_start -= 1;
    }
    Some(CodexComposerSpan {
        box_start,
        prompt_idx: lead,
        content_end: last_non_empty + 1,
        box_end: last_non_empty + 1,
    })
}

/// Detector D: unstyled plain-text draft directly above a stripped Codex footer
/// (for plain-text fixtures such as `c18-codex-draft.txt`, including
/// multi-paragraph drafts separated by blank rows).
fn locate_plain_draft_above_footer(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    end: usize,
) -> Option<CodexComposerSpan> {
    let last_non_empty = (0..end).rev().find(|&i| !plain_slice[i].is_empty())?;
    if terminal_slice[last_non_empty].has_ansi() {
        return None;
    }
    let min_idx = last_non_empty.saturating_sub(MAX_CODEX_COMPOSER_SCAN_LINES);
    let mut lead = last_non_empty;
    while lead > min_idx && (plain_slice[lead].is_empty() || plain_slice[lead].starts_with("  ")) {
        lead -= 1;
    }
    if terminal_slice[lead].has_ansi() {
        return None;
    }
    let p = &plain_slice[lead];
    let is_plain_prompt = is_agent_empty_prompt(p) || codex_prompt_prefix_len(p).is_some();
    if !is_plain_prompt {
        return None;
    }
    Some(CodexComposerSpan {
        box_start: lead,
        prompt_idx: lead,
        content_end: last_non_empty + 1,
        box_end: last_non_empty + 1,
    })
}

/// Strip Codex completion popups directly above the composer box:
/// - Slash-command popup (`› /status ...`, `  /statusline ...`)
/// - `@` Mentions popup (`  Mentions` ... `enter/tab insert · esc close ...`)
fn strip_codex_popup_above_composer(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    above: usize,
    composer_prompt: Option<&str>,
) -> usize {
    if above == 0 {
        return 0;
    }
    if let Some(mentions_start) = strip_codex_mentions_popup(terminal_slice, plain_slice, above) {
        return mentions_start;
    }
    if let Some(slash_start) = strip_codex_slash_popup(terminal_slice, plain_slice, above, composer_prompt) {
        return slash_start;
    }
    above
}

fn strip_codex_mentions_popup(terminal_slice: &[TerminalLine], plain_slice: &[String], above: usize) -> Option<usize> {
    let last = above.checked_sub(1)?;
    let hint = trim_spaces(&plain_slice[last]).to_lowercase();
    let is_mentions_hint =
        hint.contains("esc close") && (hint.contains("enter/tab insert") || hint.contains("↑/↓ select"));
    if !is_mentions_hint {
        return None;
    }
    let min_idx = last.saturating_sub(MAX_CODEX_POPUP_SCAN_LINES);
    for idx in (min_idx..last).rev() {
        let p = &plain_slice[idx];
        if p.starts_with("• ")
            || p.starts_with("● ")
            || p.starts_with("■ ")
            || is_proved_codex_person_line(p, &terminal_slice[idx])
        {
            return None;
        }
        if trim_spaces(p) == "Mentions" && p.starts_with("  ") {
            return Some(idx);
        }
    }
    None
}

fn strip_codex_slash_popup(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    above: usize,
    composer_prompt: Option<&str>,
) -> Option<usize> {
    let last = above.checked_sub(1)?;
    if plain_slice[last].is_empty() {
        return None;
    }
    let min_idx = last.saturating_sub(MAX_CODEX_POPUP_SCAN_LINES);
    let mut start = above;
    let mut saw_selected = false;
    let mut saw_slash_row = false;
    let mut saw_continuation = false;
    let composer_has_slash = composer_prompt.is_some_and(|p| {
        p.strip_prefix(['›', '»'])
            .is_some_and(|draft| trim_spaces(draft).starts_with('/'))
    });

    for idx in (min_idx..=last).rev() {
        let p = &plain_slice[idx];
        let term = &terminal_slice[idx];
        if p.is_empty() {
            break;
        }
        if is_codex_popup_selected_slash_row(p, term) {
            saw_selected = true;
            saw_slash_row = true;
            start = idx;
            continue;
        }
        if is_codex_popup_unselected_slash_row(p) {
            saw_slash_row = true;
            start = idx;
            continue;
        }
        if is_codex_popup_wrapped_desc_row(p, term) {
            saw_continuation = true;
            start = idx;
            continue;
        }
        break;
    }

    if start < above && (saw_selected || (composer_has_slash && saw_slash_row && !saw_continuation)) {
        Some(start)
    } else {
        None
    }
}

fn is_codex_popup_wrapped_desc_row(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !plain.starts_with("  ") || is_proved_codex_person_line(plain, terminal_line) {
        return false;
    }
    let trimmed = trim_spaces(plain);
    !trimmed.is_empty()
        && !["• ", "● ", "■ ", "› ", "❯ ", "└", "⎿", "↳ "]
            .iter()
            .any(|p| trimmed.starts_with(p))
}

fn is_codex_popup_selected_slash_row(plain: &str, terminal_line: &TerminalLine) -> bool {
    let Some(prefix_len) = codex_prompt_prefix_len(plain) else {
        return false;
    };
    let rest = trim_spaces(&plain[prefix_len..]);
    if !rest.starts_with('/') || is_proved_codex_person_line(plain, terminal_line) {
        return false;
    }
    if !terminal_line.has_ansi() {
        return true;
    }
    run_at_byte(terminal_line, 0).is_some_and(|run| {
        run.attributes.contains(CellAttributes::BOLD)
            && !run.attributes.contains(CellAttributes::DIM)
            && (is_chromatic_color(run.bg) || run.fg != TerminalColor::DefaultForeground)
    })
}

fn is_codex_popup_unselected_slash_row(plain: &str) -> bool {
    let Some(after_indent) = plain.strip_prefix("  ") else {
        return false;
    };
    let trimmed = trim_spaces(after_indent);
    if matches!(trimmed, "↓" | "↑") {
        return true;
    }
    let Some(after_slash) = after_indent.strip_prefix('/') else {
        return false;
    };
    let Some(cmd) = after_slash.split_whitespace().next() else {
        return false;
    };
    !cmd.is_empty()
        && cmd
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ':'))
}

/// Strip Codex's queued follow-up inputs widget directly above the composer:
/// `• Queued follow-up inputs` / `  ↳ <queued text>` / `shift+← edit last queued message`.
fn strip_codex_queued_inputs_above(plain_slice: &[String], above: usize) -> usize {
    let Some(last) = (0..above).rev().find(|&i| !plain_slice[i].is_empty()) else {
        return above;
    };
    let last_lower = trim_spaces(&plain_slice[last]).to_lowercase();
    let looks_like_queued_tail = (plain_slice[last].starts_with("  ")
        && last_lower.contains("edit last queued message"))
        || plain_slice[last].starts_with("  ↳ ");
    if !looks_like_queued_tail {
        return above;
    }
    let min_idx = last.saturating_sub(MAX_CODEX_QUEUED_SCAN_LINES);
    for idx in (min_idx..last).rev() {
        let p = &plain_slice[idx];
        let trimmed = trim_spaces(p);
        if trimmed == "• Queued follow-up inputs" || trimmed == "• Queued follow-up input" {
            return idx;
        }
        if p.is_empty() || p.starts_with("  ") {
            continue;
        }
        break;
    }
    above
}

/// Strip a Codex bottom-band informational overlay (such as `/status` `>_ Session status`)
/// that shares a neutral full-row background band and ends with an overlay close hint.
fn strip_codex_bottom_band_overlay(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    end: usize,
) -> Option<usize> {
    let last_idx = (0..end)
        .rev()
        .find(|&i| !plain_slice[i].is_empty() || full_row_band_bg(&terminal_slice[i]).is_some())?;
    let band_bg = full_row_band_bg(&terminal_slice[last_idx])?;
    if is_chromatic_color(band_bg) {
        return None;
    }
    let mut band_start = last_idx;
    while band_start > 0
        && row_belongs_to_band_bg(&terminal_slice[band_start - 1], band_bg)
        && !is_proved_codex_person_line(&plain_slice[band_start - 1], &terminal_slice[band_start - 1])
    {
        band_start -= 1;
    }
    let first_text = (band_start..=last_idx).find(|&i| !plain_slice[i].is_empty())?;
    if is_proved_codex_person_line(&plain_slice[first_text], &terminal_slice[first_text]) {
        return None;
    }
    let last_text = (first_text..=last_idx).rev().find(|&i| !plain_slice[i].is_empty())?;
    let hint = trim_spaces(&plain_slice[last_text]).to_lowercase();
    let has_overlay_close_hint = hint.contains(" · ")
        && (hint.ends_with("esc close") || hint.ends_with("esc to close") || hint.ends_with("esc back"));
    has_overlay_close_hint.then_some(band_start)
}

fn codex_prompt_prefix_len(plain: &str) -> Option<usize> {
    if plain.starts_with("› ") {
        Some("› ".len())
    } else if plain.starts_with("›\u{00A0}") {
        Some("›\u{00A0}".len())
    } else {
        None
    }
}

fn is_numbered_picker_row(plain: &str) -> bool {
    let Some(len) = codex_prompt_prefix_len(plain) else {
        return false;
    };
    let rest = trim_spaces(&plain[len..]);
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && rest[digits..].starts_with(". ")
}

fn trim_blanks_ignoring_band(plain_slice: &[String], end: usize) -> usize {
    plain_slice[..end]
        .iter()
        .rposition(|line| !line.is_empty())
        .map_or(0, |i| i + 1)
}

pub(super) fn run_at_byte(line: &TerminalLine, byte_offset: usize) -> Option<&StyleRun> {
    line.runs
        .iter()
        .find(|run| byte_offset >= run.start && byte_offset < run.end)
}

/// Return `true` when every cell on `line` has a non-default background and
/// its outer padding runs match `band_bg` (allowing inner accent pills such as
/// active tab badges inside a Codex overlay band).
pub(crate) fn row_belongs_to_band_bg(line: &TerminalLine, band_bg: TerminalColor) -> bool {
    if full_row_band_bg(line) == Some(band_bg) {
        return true;
    }
    if !line.has_ansi() || line.runs.is_empty() {
        return false;
    }
    let first_ok = line.runs.first().is_some_and(|r| r.bg == band_bg);
    let last_ok = line.runs.last().is_some_and(|r| r.bg == band_bg);
    if !first_ok || !last_ok {
        return false;
    }
    let all_non_default = line.runs.iter().all(|r| r.bg != TerminalColor::DefaultBackground);
    all_non_default && line.text.chars().count() >= 20
}
