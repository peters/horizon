//! Claude Code startup/redrawn banner stripping, start-screen notice chrome
//! removal, `/clear` and `/compact` session dividers, and local command echo /
//! orphaned result cleanup.
//!
//! # Redrawn banner proof when an earlier code fence is unclosed
//!
//! A long Claude Code session can leave an unclosed Markdown code fence in the
//! parsed window (for example a fence opened in tool output, a fence truncated
//! by scrollback eviction, or an unclosed ` ``` ` / `~~~` in an earlier answer).
//! If the user then runs `/clear`, Claude Code redraws its 3-row startup banner
//! and prints `❯ /clear`.
//!
//! To clear the old session without ever hiding a banner quoted inside a real
//! fenced code block of an answer, [`super::position::ClaudeLinePositions`]
//! allows a redrawn banner to override an active `in_fence` state only when ALL
//! of these structural proof signals hold:
//! 1. **Complete 3-row logo form**: three consecutive rows (`idx..=idx + 2`)
//!    inside the window, each at column 0 or 1 (`leading_spaces <= 1`; answer
//!    content under `●` is indented 2 spaces), none starting with a column-0
//!    Claude conversation marker.
//! 2. **Real terminal cell styling on every logo row**: each of the three rows
//!    carries ANSI styling and its first block-drawing glyph (`U+2580..=U+259F`)
//!    has a non-default foreground color.
//! 3. **Versioned header on row 0**: row `idx` contains `Claude Code v<digit>`
//!    (ASCII case-insensitive).
//! 4. **Not inside a closed fenced block**: no matching closing fence for the
//!    active fence appears within [`MAX_FENCED_BANNER_CLOSE_LOOKAHEAD`] lines
//!    after the banner block before the next non-`/clear` conversation marker.
//!
//! When these four signals hold, `ClaudeLinePositions` resets `in_fence` at the
//! proved banner so banner/notice stripping (see [`super::notices`]), `/clear`,
//! `/compact`, and `model_info` all consult the same position classification.

use crate::reader::claude::answered_plan::{self, AnsweredPlans};
use crate::reader::claude::plan_file_line::{self, PlanFileLines};
use crate::reader::common::{LocalCommandEcho, classify_local_command_echo, is_banner_line, parse_status, trim_spaces};
use crate::reader::input::{TerminalColor, TerminalLine};
use crate::reader::layout::collapsed_tool;

use super::local_actions::prepare_local_actions;
use super::local_commands::{
    hide_proved_claude_local_command_echoes, is_proved_claude_local_command_echo, is_proved_claude_person_prompt_line,
    strip_orphaned_local_command_results,
};
use super::notices::{
    StandaloneNoticeOutcome, is_proved_compacted_notice_line, scan_known_notices_without_positions,
    strip_banner_notices, strip_compact_echoes, try_strip_standalone_start_notices,
};
use super::position::{ClaudeLinePosition, ClaudeLinePositions};
use super::thinking;
use super::time_row;
use super::{
    all_visible_runs_match, is_block_drawing_char, is_muted_fg, leading_spaces, run_at_byte,
    starts_with_col0_claude_marker,
};

/// Label emitted for a `/clear` session boundary divider.
pub(crate) const CONVERSATION_CLEARED_LABEL: &str = "Conversation cleared";
/// Label emitted for a `/compact` session boundary divider.
pub(crate) const CONVERSATION_COMPACTED_LABEL: &str = "Conversation compacted";

/// Maximum lines scanned after a candidate redrawn banner while `in_fence` is
/// active to check whether a closing fence proves the banner was quoted inside
/// a closed fenced code block.
pub(super) const MAX_FENCED_BANNER_CLOSE_LOOKAHEAD: usize = 24;

/// Maximum consecutive banner rows skipped before checking for a closing fence.
const MAX_CONTIGUOUS_BANNER_ROWS: usize = 12;

/// Result of pre-scanning Claude Code session chrome and `/clear` / `/compact`
/// boundaries over `plain_slice[..body_end]`.
pub(crate) struct ClaudeHistoryPrepass {
    /// Command rows that start a shell call of the person.
    pub(super) shell_rows: Vec<usize>,
    /// If `/clear` followed a redrawn startup banner, the index of that
    /// `❯ /clear` line. Lines before it belong to the cleared session.
    pub clear_divider_idx: Option<usize>,
    /// Line indices of proved `∷ Conversation compacted` notices that appeared
    /// at column 0 with muted/italic cells immediately after a redrawn banner.
    pub compacted_divider_indices: Vec<usize>,
    /// Line indices where a proved redrawn startup banner or redraw notice
    /// cut-in started mid-body, closing any prior active block and marking a
    /// redraw seam.
    pub redrawn_banner_starts: Vec<usize>,
    /// Line indices where a mid-body orphaned local command result row (an
    /// ANSI-proved model/effort confirmation with no paired local command above
    /// it and with prior conversation content in the window) was cleared.
    pub orphaned_local_command_results: Vec<usize>,
    /// Line indices of unhidden ANSI-proved bare local command echo rows
    /// (`❯ /model`, `❯ /effort`, `❯ /config`, `❯ /status`, `❯ /rewind`) at
    /// `TurnBoundary` whose result row was not present (for example cut off by
    /// a terminal resize repaint).
    pub orphan_bare_local_command_echoes: Vec<usize>,
    /// Line index of a `❯ /compact` command echo whose `⎿ Compacted...`
    /// result should become a divider (only when no `∷ Conversation compacted`
    /// notice already appeared in the window).
    pub fallback_compact_divider_idx: Option<usize>,
    /// Line index where an unclosed code fence opened during banner scanning
    /// (if a fence remained open through `body_end`, after any `/clear`).
    pub open_fence_start: Option<usize>,
    /// Earliest line index of an open fence overridden by a proved redrawn
    /// banner whose closing-fence lookahead still reaches `body_end` (so a
    /// future closing fence appended after `body_end` could flip the override).
    pub overridden_fence_start: Option<usize>,
    /// Earliest line index of a stripped banner whose notice tail reached
    /// `body_end` (with only blank lines after it), so a future `/clear` or
    /// `∷ Conversation compacted` line could pair with it.
    pub trailing_banner_start: Option<usize>,
    /// Earliest `❯ /compact` line near `body_end` that could still pair with a
    /// `⎿ Compacted...` line appended after `body_end`.
    pub pending_compact_echo_start: Option<usize>,
    /// Earliest proved local command echo line near `body_end` whose result
    /// pairing, wrapped continuation, or `is_inside_claude_agent_turn` boundary
    /// check could still be decided by lines appended after `body_end`.
    pub pending_local_command_start: Option<usize>,
    /// Earliest candidate orphaned local command result row (model/effort or
    /// dismissed/cancelled hook remnant) followed only by blank lines through
    /// `body_end`, so a future proved `❯` prompt could trigger stripping or
    /// redraw-seam marking.
    pub pending_orphan_result_start: Option<usize>,
    /// Earliest mid-body standalone ANSI start-screen notice block followed
    /// only by blank lines through `body_end`, so a future proved `❯` prompt
    /// could trigger stripping and redraw-seam marking.
    pub pending_start_notice_start: Option<usize>,
    /// Whether the first non-empty line of the body slice is a local action
    /// echo (meaning a tail splice at this line could miss an active
    /// `in_tool_call` state from before the slice).
    pub starts_with_local_command_echo: bool,
    /// Rows of answered plan forms, which this prepass cleared.
    pub answered_plans: AnsweredPlans,
    /// Rows with the path of a plan file, which this prepass cleared.
    plan_file_lines: PlanFileLines,
}

impl ClaudeHistoryPrepass {
    /// Whether a row is a part of a form that this prepass cleared.
    #[must_use]
    pub(crate) fn hides_form_row(&self, idx: usize) -> bool {
        self.answered_plans.removed(idx) || self.plan_file_lines.removed(idx)
    }

    /// Stop the startup banner scan at markers that only the prepass can prove.
    pub(crate) fn first_body_marker(&self) -> Option<usize> {
        self.compacted_divider_indices
            .first()
            .into_iter()
            .chain(self.shell_rows.first())
            .copied()
            .min()
    }

    #[must_use]
    pub(crate) fn is_compacted_divider(&self, idx: usize) -> bool {
        self.compacted_divider_indices.binary_search(&idx).is_ok()
    }

    #[must_use]
    pub(crate) fn is_redrawn_banner_start(&self, idx: usize) -> bool {
        self.redrawn_banner_starts.binary_search(&idx).is_ok()
    }

    #[must_use]
    pub(crate) fn is_orphaned_local_command_result(&self, idx: usize) -> bool {
        self.orphaned_local_command_results.binary_search(&idx).is_ok()
    }

    #[must_use]
    pub(crate) fn is_orphan_bare_local_command_echo(&self, idx: usize) -> bool {
        self.orphan_bare_local_command_echoes.binary_search(&idx).is_ok()
    }
}

pub(super) struct FencedBannerOverride {
    pub after_banner: usize,
    pub resolved_at: Option<usize>,
}

/// Result of checking whether `plain_slice[idx..]` begins a proved partial
/// Claude Code 3-row logo banner (row 1 + row 2, or row 2 alone).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PartialBannerMatch {
    None,
    PendingAtTail,
    Proved { banner_end: usize },
}

struct BannerStripResult {
    banner_notice_end: Vec<bool>,
    redrawn_banner_starts: Vec<usize>,
    trailing_banner_start: Option<usize>,
    pending_start_notice_start: Option<usize>,
}

/// Strip Claude Code startup/redrawn banners and their start-screen notices,
/// locate any `/clear` or `/compact` boundaries paired with a startup banner,
/// hide paired local command echoes using the shared command definition, and
/// clear orphaned local command results.
pub(crate) fn preprocess_claude_history(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    body_end: usize,
) -> ClaudeHistoryPrepass {
    time_row::strip(&mut plain_slice[..body_end], terminal_slice);
    thinking::strip(&mut plain_slice[..body_end], terminal_slice);
    let answered_plans = answered_plan::strip(&mut plain_slice[..body_end]);
    let plan_file_lines = plan_file_line::strip(&mut plain_slice[..body_end], terminal_slice);
    let stripped = strip_claude_banners_and_notices(plain_slice, terminal_slice, positions, body_end);
    let overridden_fence_start = positions.overridden_fence_start_before(body_end);

    // Locate the latest standalone `❯ /clear` at column 0 immediately preceded
    // by a stripped Claude Code startup banner (only blank lines between them).
    let clear_divider_idx = find_latest_clear_after_banner(
        plain_slice,
        terminal_slice,
        positions,
        body_end,
        &stripped.banner_notice_end,
    );
    if let Some(clear_idx) = clear_divider_idx {
        for line in &mut plain_slice[..=clear_idx] {
            line.clear();
        }
    }

    let start = clear_divider_idx.map_or(0, |i| i + 1);
    let mut redrawn_banner_starts = stripped.redrawn_banner_starts;
    redrawn_banner_starts.retain(|&i| i >= start);
    let open_fence_start = positions.open_fence_start_before(body_end).filter(|&i| i >= start);
    let trailing_banner_start = stripped.trailing_banner_start.filter(|&i| i >= start);
    let pending_start_notice_start = stripped.pending_start_notice_start.filter(|&i| i >= start);

    // Locate proved `∷ Conversation compacted` notices (column 0, muted/italic
    // cells, immediately after a stripped redrawn banner).
    let compacted_divider_indices = find_compacted_dividers_after_banner(
        plain_slice,
        terminal_slice,
        positions,
        start,
        body_end,
        &stripped.banner_notice_end,
    );
    let has_compacted_notice = !compacted_divider_indices.is_empty();
    let (fallback_compact_divider_idx, pending_compact_echo_start) = strip_compact_echoes(
        plain_slice,
        terminal_slice,
        positions,
        start,
        body_end,
        has_compacted_notice,
    );

    // Record the first non-empty body line before paired echo hiding so that
    // an ANSI-proved result row cut at the very top of the parse window is not
    // misclassified as a mid-body Ink redraw orphan.
    let first_non_empty_before_echo_hide = (start..body_end).find(|&j| !trim_spaces(&plain_slice[j]).is_empty());
    let starts_with_local_command_echo = first_non_empty_before_echo_hide.is_some_and(|j| {
        classify_local_command_echo(&plain_slice[j]).is_some()
            || matches!(
                positions.at(j),
                ClaudeLinePosition::LocalControl | ClaudeLinePosition::ShellCommand
            )
    });
    let shell_rows = prepare_local_actions(plain_slice, positions, start, body_end);

    // The remaining overlay commands require the recorded ANSI style.
    // A paired echo does not mark a redraw seam.
    let pending_local_command_start =
        hide_proved_claude_local_command_echoes(plain_slice, terminal_slice, positions, start, body_end);

    let (orphaned_local_command_results, pending_orphan_result_start) = strip_orphaned_local_command_results(
        plain_slice,
        terminal_slice,
        positions,
        start,
        body_end,
        first_non_empty_before_echo_hide,
    );

    let orphan_bare_local_command_echoes: Vec<usize> = (start..body_end)
        .filter(|&idx| {
            positions.is_turn_boundary(idx)
                && !plain_slice[idx].is_empty()
                && matches!(
                    is_proved_claude_local_command_echo(&plain_slice[idx], &terminal_slice[idx]),
                    Some(LocalCommandEcho::BareOverlay)
                )
        })
        .collect();

    ClaudeHistoryPrepass {
        shell_rows,
        clear_divider_idx,
        compacted_divider_indices,
        redrawn_banner_starts,
        orphaned_local_command_results,
        orphan_bare_local_command_echoes,
        fallback_compact_divider_idx,
        open_fence_start,
        overridden_fence_start,
        trailing_banner_start,
        pending_compact_echo_start,
        pending_local_command_start,
        pending_orphan_result_start,
        pending_start_notice_start,
        starts_with_local_command_echo,
        answered_plans,
        plan_file_lines,
    }
}

fn strip_claude_banners_and_notices(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    body_end: usize,
) -> BannerStripResult {
    let mut banner_notice_end = vec![false; body_end];
    let mut redrawn_banner_starts = Vec::new();
    let mut last_banner_span: Option<(usize, usize)> = None;
    let mut pending_start_notice_start: Option<usize> = None;
    let mut idx = 0usize;

    while idx < body_end {
        let pos = positions.at(idx);
        let trimmed = trim_spaces(&plain_slice[idx]);
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }
        if !positions.is_boundary_or_preamble(idx) {
            if matches!(
                pos,
                ClaudeLinePosition::AgentProse | ClaudeLinePosition::ToolCallOrResult
            ) && check_proved_partial_claude_banner(plain_slice, terminal_slice, idx, body_end, false)
                == PartialBannerMatch::PendingAtTail
            {
                pending_start_notice_start = Some(pending_start_notice_start.map_or(idx, |cur| cur.min(idx)));
            }
            idx += 1;
            continue;
        }
        let is_leading_preamble = pos == ClaudeLinePosition::LeadingPreamble;

        if let Some(next_idx) = try_strip_banner_and_notices_at(
            plain_slice,
            terminal_slice,
            positions,
            idx,
            body_end,
            is_leading_preamble,
        ) {
            if !is_leading_preamble && terminal_slice[idx].has_ansi() {
                redrawn_banner_starts.push(idx);
            }
            let mark = next_idx.saturating_sub(1);
            if mark < body_end {
                banner_notice_end[mark] = true;
                last_banner_span = Some((idx, mark));
            }
            idx = next_idx;
            continue;
        }

        match check_proved_partial_claude_banner(plain_slice, terminal_slice, idx, body_end, is_leading_preamble) {
            PartialBannerMatch::Proved { banner_end } => {
                for line in &mut plain_slice[idx..banner_end] {
                    line.clear();
                }
                let next_idx = strip_banner_notices(plain_slice, terminal_slice, positions, banner_end, body_end);
                if !is_leading_preamble {
                    redrawn_banner_starts.push(idx);
                }
                let mark = next_idx.saturating_sub(1);
                if mark < body_end {
                    banner_notice_end[mark] = true;
                    last_banner_span = Some((idx, mark));
                }
                idx = next_idx;
                continue;
            }
            PartialBannerMatch::PendingAtTail => {
                pending_start_notice_start = Some(pending_start_notice_start.map_or(idx, |cur| cur.min(idx)));
            }
            PartialBannerMatch::None => {}
        }

        match try_strip_standalone_start_notices(plain_slice, terminal_slice, positions, idx, body_end) {
            StandaloneNoticeOutcome::Stripped(notice_end) => {
                if !is_leading_preamble {
                    redrawn_banner_starts.push(idx);
                }
                idx = notice_end;
                continue;
            }
            StandaloneNoticeOutcome::PendingAtTail => {
                pending_start_notice_start = Some(pending_start_notice_start.map_or(idx, |cur| cur.min(idx)));
            }
            StandaloneNoticeOutcome::None => {}
        }

        idx += 1;
    }

    let trailing_banner_start = last_banner_span.and_then(|(start_idx, mark)| {
        let only_blanks_after = ((mark + 1)..body_end).all(|j| trim_spaces(&plain_slice[j]).is_empty());
        only_blanks_after.then_some(start_idx)
    });

    BannerStripResult {
        banner_notice_end,
        redrawn_banner_starts,
        trailing_banner_start,
        pending_start_notice_start,
    }
}

fn try_strip_banner_and_notices_at(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    idx: usize,
    body_end: usize,
    is_leading_preamble: bool,
) -> Option<usize> {
    let plain = &plain_slice[idx];

    // Boxed startup banner at column 0 (`╭...╮` or `┌...┐`).
    if (plain.starts_with('╭') || plain.starts_with('┌'))
        && let Some(close) = find_claude_banner_box_close(plain_slice, idx, body_end)
    {
        for line in &mut plain_slice[idx..=close] {
            line.clear();
        }
        return Some(strip_banner_notices(
            plain_slice,
            terminal_slice,
            positions,
            close + 1,
            body_end,
        ));
    }

    if !is_proved_claude_banner_header(
        plain,
        &terminal_slice[idx],
        plain_slice.get(idx + 1).map(String::as_str),
        is_leading_preamble,
    ) {
        return None;
    }

    // Clear the contiguous banner block (including consecutive redrawn
    // banners such as after `/clear`) and its immediately following notices.
    let after_banner = clear_plain_banner_run(plain_slice, terminal_slice, idx, body_end, is_leading_preamble);
    Some(strip_banner_notices(
        plain_slice,
        terminal_slice,
        positions,
        after_banner,
        body_end,
    ))
}

/// Check whether `plain_slice[idx..]` begins a proved 3-row styled Claude Code
/// redrawn startup banner that overrides an active `in_fence` state.
///
/// Returns `None` if the banner is not proved or is followed by a closing fence
/// within [`MAX_FENCED_BANNER_CLOSE_LOOKAHEAD`] lines. Otherwise returns the
/// end of the contiguous banner rows and the index of the first non-`/clear`
/// conversation marker that terminated the lookahead (if any).
pub(super) fn check_fenced_redrawn_claude_banner(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
    active_fence: (char, usize),
) -> Option<FencedBannerOverride> {
    if idx + 2 >= body_end {
        return None;
    }
    if !contains_claude_code_version(trim_spaces(&plain_slice[idx])) {
        return None;
    }
    for row in idx..=(idx + 2) {
        if !is_styled_logo_row(&plain_slice[row], &terminal_slice[row]) {
            return None;
        }
    }

    // Skip past any consecutive redrawn banner rows (bounded).
    let mut after_banner = idx + 3;
    let banner_limit = body_end.min(after_banner + MAX_CONTIGUOUS_BANNER_ROWS);
    while after_banner < banner_limit {
        let next_plain = &plain_slice[after_banner];
        let next_trimmed = trim_spaces(next_plain);
        if next_trimmed.is_empty()
            || starts_with_col0_claude_marker(next_plain)
            || leading_spaces(next_plain) > 1
            || !(is_styled_logo_row(next_plain, &terminal_slice[after_banner])
                || is_banner_line(next_trimmed)
                || next_trimmed.to_lowercase().starts_with("tip:"))
        {
            break;
        }
        after_banner += 1;
    }

    let lookahead_end = body_end.min(after_banner + MAX_FENCED_BANNER_CLOSE_LOOKAHEAD);
    for scan in after_banner..lookahead_end {
        let plain = &plain_slice[scan];
        let trimmed = trim_spaces(plain);
        if trimmed.is_empty() {
            continue;
        }
        if closes_active_fence(active_fence, trimmed) {
            return None;
        }
        if is_non_clear_conversation_marker(plain, &terminal_slice[scan]) {
            return Some(FencedBannerOverride {
                after_banner,
                resolved_at: Some(scan),
            });
        }
    }
    Some(FencedBannerOverride {
        after_banner,
        resolved_at: None,
    })
}

fn is_styled_logo_row(plain: &str, terminal_line: &TerminalLine) -> bool {
    if leading_spaces(plain) > 1 || starts_with_col0_claude_marker(plain) || !terminal_line.has_ansi() {
        return false;
    }
    plain
        .char_indices()
        .find(|&(_, ch)| is_block_drawing_char(ch))
        .and_then(|(byte_idx, _)| run_at_byte(terminal_line, byte_idx))
        .is_some_and(|run| run.fg != TerminalColor::DefaultForeground)
}

fn contains_claude_code_version(trimmed: &str) -> bool {
    const NEEDLE: &[u8] = b"claude code v";
    let bytes = trimmed.as_bytes();
    if bytes.len() <= NEEDLE.len() {
        return false;
    }
    bytes
        .windows(NEEDLE.len() + 1)
        .any(|window| window[..NEEDLE.len()].eq_ignore_ascii_case(NEEDLE) && window[NEEDLE.len()].is_ascii_digit())
}

pub(super) fn closes_active_fence((fence_ch, fence_len): (char, usize), trimmed: &str) -> bool {
    let count = trimmed.bytes().take_while(|&b| b == fence_ch as u8).count();
    count >= fence_len && trim_spaces(&trimmed[count..]).is_empty()
}

/// Check whether `plain_slice[idx..]` begins a proved partial Claude Code
/// 3-row logo banner tail:
/// - Row 1 (`▝▜██████▀  <model> · <plan>`) immediately followed by Row 2, or
/// - Row 2 (` ▝▝   ▝▝   <path>`) with recorded non-default fg on both `▝▝`
///   glyph pairs and muted path text starting with `/` or `~`.
///
/// Outside `LeadingPreamble`, the partial banner tail must be followed (after
/// optional blank lines and proved start-screen notices) by a proved column-0
/// `❯ ` person prompt row. If only blanks/notices follow through `body_end`,
/// returns [`PartialBannerMatch::PendingAtTail`] so incremental stability clamps
/// to `idx`.
pub(super) fn check_proved_partial_claude_banner(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
    is_leading_preamble: bool,
) -> PartialBannerMatch {
    if idx >= body_end {
        return PartialBannerMatch::None;
    }
    let banner_end = if is_proved_claude_banner_row_1(&plain_slice[idx], &terminal_slice[idx]) {
        if idx + 1 >= body_end {
            return PartialBannerMatch::PendingAtTail;
        }
        if !is_proved_claude_banner_row_2(&plain_slice[idx + 1], &terminal_slice[idx + 1]) {
            return PartialBannerMatch::None;
        }
        idx + 2
    } else if is_proved_claude_banner_row_2(&plain_slice[idx], &terminal_slice[idx]) {
        idx + 1
    } else {
        return PartialBannerMatch::None;
    };

    if is_leading_preamble {
        return PartialBannerMatch::Proved { banner_end };
    }

    let notices_end = scan_known_notices_without_positions(plain_slice, terminal_slice, banner_end, body_end);
    let next_non_empty = (notices_end..body_end).find(|&j| !trim_spaces(&plain_slice[j]).is_empty());
    let Some(next_idx) = next_non_empty else {
        return PartialBannerMatch::PendingAtTail;
    };
    if is_proved_claude_person_prompt_line(&plain_slice[next_idx], &terminal_slice[next_idx]) {
        PartialBannerMatch::Proved { banner_end }
    } else {
        PartialBannerMatch::None
    }
}

fn is_proved_claude_banner_row_1(plain: &str, terminal_line: &TerminalLine) -> bool {
    if leading_spaces(plain) != 0 || !plain.starts_with("▝▜") || !is_styled_logo_row(plain, terminal_line) {
        return false;
    }
    plain.contains(" · ")
}

fn is_proved_claude_banner_row_2(plain: &str, terminal_line: &TerminalLine) -> bool {
    const PREFIX: &str = " ▝▝   ▝▝  ";
    const SECOND_GLYPH_OFFSET: usize = " ▝▝   ".len();
    if !terminal_line.has_ansi() || !plain.starts_with(PREFIX) {
        return false;
    }
    let first_ok = run_at_byte(terminal_line, 1)
        .is_some_and(|run| run.fg != TerminalColor::DefaultForeground && run.bg == TerminalColor::DefaultBackground);
    let second_ok = run_at_byte(terminal_line, SECOND_GLYPH_OFFSET)
        .is_some_and(|run| run.fg != TerminalColor::DefaultForeground && run.bg == TerminalColor::DefaultBackground);
    if !first_ok || !second_ok {
        return false;
    }
    let after_prefix = &plain[PREFIX.len()..];
    let extra_spaces = leading_spaces(after_prefix);
    let path_start = PREFIX.len() + extra_spaces;
    let path = trim_spaces(&plain[path_start..]);
    if !(path.starts_with('/') || path.starts_with('~')) {
        return false;
    }
    all_visible_runs_match(terminal_line, path_start, plain.len(), |run| {
        is_muted_fg(run.fg, run.attributes) && run.bg == TerminalColor::DefaultBackground
    })
}

fn is_non_clear_conversation_marker(plain: &str, terminal_line: &TerminalLine) -> bool {
    if starts_with_col0_claude_marker(plain) {
        return !is_proved_standalone_clear_command(plain, terminal_line);
    }
    parse_status(plain).is_some() || collapsed_tool(plain).is_some()
}

fn clear_plain_banner_run(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    mut idx: usize,
    body_end: usize,
    is_leading_preamble: bool,
) -> usize {
    let mut prev_was_styled_logo = is_styled_logo_row(&plain_slice[idx], &terminal_slice[idx]);
    let mut prev_was_banner_row_2 = is_proved_claude_banner_row_2(&plain_slice[idx], &terminal_slice[idx]);
    plain_slice[idx].clear();
    idx += 1;
    while idx < body_end {
        let next_plain = &plain_slice[idx];
        let next = trim_spaces(next_plain);
        if next.is_empty() || starts_with_col0_claude_marker(next_plain) || leading_spaces(next_plain) > 1 {
            break;
        }
        let is_logo = is_styled_logo_row(next_plain, &terminal_slice[idx]);
        let is_row_2 = is_proved_claude_banner_row_2(next_plain, &terminal_slice[idx]);
        let is_wrapped_muted_banner_tail = prev_was_styled_logo
            && terminal_slice[idx].has_ansi()
            && all_visible_runs_match(
                &terminal_slice[idx],
                leading_spaces(next_plain),
                next_plain.len(),
                |run| {
                    is_muted_fg(run.fg, run.attributes)
                        && run.bg == TerminalColor::DefaultBackground
                        && run.attributes.is_empty()
                },
            )
            && ((idx + 1 < body_end && is_styled_logo_row(&plain_slice[idx + 1], &terminal_slice[idx + 1]))
                || (prev_was_banner_row_2 && !next.contains(' ')));
        if is_proved_claude_banner_header(
            next_plain,
            &terminal_slice[idx],
            plain_slice.get(idx + 1).map(String::as_str),
            is_leading_preamble,
        ) || is_banner_line(next)
            || next.to_lowercase().starts_with("tip:")
            || is_wrapped_muted_banner_tail
        {
            plain_slice[idx].clear();
            prev_was_styled_logo = is_logo;
            prev_was_banner_row_2 = is_row_2;
            idx += 1;
        } else {
            break;
        }
    }
    idx
}

pub(super) fn is_proved_claude_banner_header(
    plain: &str,
    terminal_line: &TerminalLine,
    next_plain: Option<&str>,
    is_leading_preamble: bool,
) -> bool {
    let indent = leading_spaces(plain);
    if indent > 1 || starts_with_col0_claude_marker(plain) {
        return false;
    }
    let trimmed = trim_spaces(plain);
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_lowercase();

    // Modern 3-line block-drawing logo banner (` ▐▛███▛█   Claude Code v...`).
    if trimmed.chars().any(is_block_drawing_char) && lower.contains("claude code") {
        if is_styled_logo_row(plain, terminal_line) {
            return true;
        }
        // Plain-text (non-ANSI) leading banner capture (e.g. c21): require the
        // column-0 second logo row immediately below.
        if is_leading_preamble
            && next_plain.is_some_and(|next| !next.starts_with(' ') && next.chars().any(is_block_drawing_char))
        {
            return true;
        }
        return false;
    }

    // Legacy plain banner headers only at column 0 before any conversation turn,
    // or at column 0 when immediately followed by a column-0 banner line (such
    // as `/help for help, /status for your current setup`).
    if indent == 0
        && (lower.starts_with("welcome to claude")
            || lower.starts_with("✻ welcome to claude")
            || lower.starts_with("claude code v"))
    {
        return is_leading_preamble
            || next_plain.is_some_and(|next| !next.starts_with(' ') && is_banner_line(trim_spaces(next)));
    }
    false
}

fn find_claude_banner_box_close(plain_slice: &[String], open_idx: usize, body_end: usize) -> Option<usize> {
    let limit = body_end.min(open_idx + 12);
    let close =
        ((open_idx + 1)..limit).find(|&j| plain_slice[j].starts_with('╰') || plain_slice[j].starts_with('└'))?;
    let has_header = ((open_idx + 1)..close).any(|j| {
        let inner = plain_slice[j]
            .trim_start_matches(['│', '┃', ' '])
            .trim_end_matches(['│', '┃', ' '])
            .to_lowercase();
        inner.starts_with("welcome to claude")
            || inner.starts_with("✻ welcome to claude")
            || inner.starts_with("claude code v")
            || inner.contains("/help for help")
    });
    has_header.then_some(close)
}

fn find_latest_clear_after_banner(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    body_end: usize,
    banner_notice_end: &[bool],
) -> Option<usize> {
    let mut latest = None;
    for idx in 0..body_end {
        if !positions.is_boundary_or_preamble(idx)
            || !is_proved_standalone_clear_command(&plain_slice[idx], &terminal_slice[idx])
        {
            continue;
        }
        if immediately_follows_banner(plain_slice, idx, banner_notice_end) {
            latest = Some(idx);
        }
    }
    latest
}

fn find_compacted_dividers_after_banner(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    positions: &ClaudeLinePositions,
    start: usize,
    body_end: usize,
    banner_notice_end: &[bool],
) -> Vec<usize> {
    let mut indices = Vec::new();
    for idx in start..body_end {
        if !positions.is_boundary_or_preamble(idx) {
            continue;
        }
        if is_proved_compacted_notice_line(&plain_slice[idx], &terminal_slice[idx])
            && immediately_follows_banner(plain_slice, idx, banner_notice_end)
        {
            indices.push(idx);
        }
    }
    indices
}

fn immediately_follows_banner(plain_slice: &[String], idx: usize, banner_notice_end: &[bool]) -> bool {
    let mut scan = idx;
    while scan > 0 {
        scan -= 1;
        if banner_notice_end[scan] {
            return true;
        }
        if !trim_spaces(&plain_slice[scan]).is_empty() {
            return false;
        }
    }
    false
}

fn is_proved_standalone_clear_command(line: &str, terminal_line: &TerminalLine) -> bool {
    let Some(rest) = line.strip_prefix("❯ ").or_else(|| line.strip_prefix("❯\u{00A0}")) else {
        return false;
    };
    if trim_spaces(rest) != "/clear" {
        return false;
    }
    !terminal_line.has_ansi()
        || run_at_byte(terminal_line, 0)
            .is_some_and(|run| run.fg != TerminalColor::DefaultForeground || run.bg != TerminalColor::DefaultBackground)
}
