//! Shared structural line-position classification for Claude Code terminal
//! snapshots.
//!
//! Computed once per reader or model-info pass and consulted by every strip,
//! seam, overlay, and model-info rule so nothing inside agent prose, a fenced
//! code block, a tool header/result, or a person message is ever stripped,
//! reclassified, or allowed to mutate the model chip or record a redraw seam.
//!
//! # Region open and end rules
//!
//! Each [`ClaudeLinePosition`] has an explicit open condition and structural
//! end condition so truncated or unbalanced inputs (such as an unclosed code
//! fence in prose or truncated Bash/Read output with `… +N lines`) never bleed
//! across turns:
//!
//! - **`LeadingPreamble`**
//!   - *Opens*: initial state at line 0 of the window, and below a clear.
//!   - *Ends*: first conversation marker (`●`/`⏺` prose or tool header,
//!     collapsed tool summary, `✻` turn-end status row, col-0 `❯` prompt or
//!     local command echo, or `⎿` result hook). Proved startup/partial banners
//!     and start-screen notices stay in `LeadingPreamble`. Fences never open
//!     here.
//! - **`TurnBoundary`**
//!   - *Opens*: after conversation markers begin, on a `✻` turn-end status row,
//!     a proved startup/redrawn/partial banner, a proved boundary local command
//!     echo or muted `  ⎿ \u{00A0}` result hook, an interrupted/rejected tool
//!     hook (`  ⎿ \u{00A0}Interrupted` / `  ⎿ \u{00A0}User rejected`), or when a
//!     `PersonMessage` ends.
//!   - *Ends*: next `PersonMessage`, `AgentProse`, or `ToolCallOrResult`.
//!     Fences never open here.
//! - **`AgentProse`**
//!   - *Opens*: col-0 `● <text>` / `⏺ <text>` that is not a tool header.
//!   - *Ends*: any structural boundary (`✻` status row, col-0 `●`/`⏺` prose or
//!     tool header, collapsed tool summary, proved col-0 `❯` person prompt or
//!     boundary local command echo, proved startup/redrawn/partial banner, or
//!     proved boundary `  ⎿ \u{00A0}` hook). Code fences may open **only**
//!     inside `AgentProse`.
//! - **`CodeFence`**
//!   - *Opens*: **only** while the active region is `AgentProse`, on a
//!     Markdown fence opener (`` ``` `` or `~~~`). A fence never opens inside
//!     `ToolCallOrResult`, `PersonMessage`, `LeadingPreamble`, or
//!     `TurnBoundary`.
//!   - *Ends*:
//!     1. Matching closing fence, returning to `AgentProse`.
//!     2. Any unconditional structural boundary (`✻` turn-end status row,
//!        col-0 `●`/`⏺` prose or tool header, col-0 collapsed tool summary, or
//!        proved col-0 non-local-command `❯` person prompt), no matter what the
//!        fence contains.
//!     3. A proved 3-row styled redrawn banner or proved col-0 local command
//!        echo when no matching closing fence follows within
//!        [`MAX_FENCED_BANNER_CLOSE_LOOKAHEAD`] lines before the next
//!        conversation marker (recorded as an overridden fence so incremental
//!        stability clamps across the lookahead window).
//! - **`ToolCallOrResult`**
//!   - *Opens*: col-0 `● ToolName(...)` / `⏺ ToolName(...)` or collapsed tool
//!     summary (`<Tool> ... (ctrl+o to expand)`). A reply can start with the
//!     same text (CONV-230), and then this region does not open.
//!   - *Ends*: any structural boundary (`✻` status row, col-0 `●`/`⏺` prose or
//!     next tool header, collapsed tool summary, proved col-0 `❯` person prompt
//!     or local command echo on the prompt band, proved banner, or
//!     `  ⎿ \u{00A0}Interrupted` / `  ⎿ \u{00A0}User rejected`). The program
//!     indents each row of tool output, so a column-0 row on the prompt band is
//!     not tool output. Fences never open here, so truncated tool
//!     output showing an opening fence or `… +N lines` ends cleanly at the next
//!     boundary.
//! - **`LocalControl`** covers a proved local control and its immediate
//!   result rows. The next row starts at a turn boundary.
//! - **`ShellCommand`** covers a proved command from the person's shell.
//!   Its result and continuation rows open the tool region.
//! - **`PersonMessage`**
//!   - *Opens*: col-0 non-local-command `❯ <prompt>` (requiring the recorded
//!     prompt band when ANSI styling is present).
//!   - *Ends*: blank line or non-continuation line where the prompt background
//!     band ends (styled), or any structural boundary (`●`/`⏺`, `✻`, collapsed
//!     tool, col-0 `❯`, border). Fences never open here.

use crate::reader::common::{classify_local_command_echo, is_border, parse_status, trim_spaces, update_fence};
use crate::reader::input::{TerminalColor, TerminalLine};
use crate::reader::layout::collapsed_tool;
use crate::reader::program_notices::parse_claude_background_notice;
use crate::reader::wrap::compute_wrap_info;

use super::super::{is_result_hook, is_tool_call_row};
use super::banners::{
    FencedBannerOverride, MAX_FENCED_BANNER_CLOSE_LOOKAHEAD, PartialBannerMatch, check_fenced_redrawn_claude_banner,
    check_proved_partial_claude_banner, closes_active_fence, is_proved_claude_banner_header,
};
use super::local_actions::{LocalAction, is_control_echo, local_action_at};
use super::local_commands::{
    CLAUDE_LOCAL_HOOK_PREFIX, has_proved_muted_hook_glyph, is_inside_claude_agent_turn,
    is_proved_claude_person_prompt_line,
};
use super::{all_visible_runs_match, run_at_byte, starts_with_col0_claude_marker};

/// Structural position of a single line in a Claude Code terminal window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClaudeLinePosition {
    /// Before the first conversation marker in the window (startup banner and
    /// long-scrollback start-screen notices).
    LeadingPreamble,
    /// At a valid turn boundary after conversation markers have begun.
    TurnBoundary,
    /// Inside an open agent prose answer (`● <text>` / `⏺ <text>`) and its
    /// paragraphs and continuation lines.
    AgentProse,
    /// Inside a fenced code block (opening fence, body, or closing fence).
    CodeFence,
    /// Under a tool header (`● ToolName(...)` or collapsed tool summary) or
    /// inside a tool result (`  ⎿ ...`) and its continuations.
    ToolCallOrResult,
    /// A local control and its result, with no model or effort effect.
    LocalControl,
    /// The person's shell command. Its output belongs to the tool region.
    ShellCommand,
    /// Inside a person message (`❯ <prompt>`) and its continuation lines.
    PersonMessage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActiveRegion {
    LeadingPreamble,
    TurnBoundary,
    AgentProse,
    ToolCallOrResult,
    PersonMessage { prompt_bg: Option<TerminalColor> },
}

impl ActiveRegion {
    const fn to_position(self) -> ClaudeLinePosition {
        match self {
            Self::LeadingPreamble => ClaudeLinePosition::LeadingPreamble,
            Self::TurnBoundary => ClaudeLinePosition::TurnBoundary,
            Self::AgentProse => ClaudeLinePosition::AgentProse,
            Self::ToolCallOrResult => ClaudeLinePosition::ToolCallOrResult,
            Self::PersonMessage { .. } => ClaudeLinePosition::PersonMessage,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct OverriddenFence {
    fence_open: usize,
    banner_start: usize,
    after_banner: usize,
    resolved_at: Option<usize>,
}

/// Precomputed per-line structural positions for a Claude Code terminal slice.
pub(crate) struct ClaudeLinePositions {
    positions: Vec<ClaudeLinePosition>,
    fences: Vec<(usize, Option<usize>)>,
    overridden_fences: Vec<OverriddenFence>,
}

impl ClaudeLinePositions {
    /// Classify every line in `0..len` once, tracking code fences, tool
    /// headers/results, agent prose, person messages, leading preamble, and
    /// valid turn boundaries.
    #[must_use]
    pub(crate) fn classify(plain_slice: &[String], terminal_slice: &[TerminalLine], len: usize) -> Self {
        let len = len.min(plain_slice.len()).min(terminal_slice.len());
        let any_ansi = terminal_slice[..len].iter().any(TerminalLine::has_ansi);
        let wrap = compute_wrap_info(plain_slice, terminal_slice, len, None, false);
        let mut positions = Vec::with_capacity(len);
        let mut fences: Vec<(usize, Option<usize>)> = Vec::new();
        let mut overridden_fences: Vec<OverriddenFence> = Vec::new();
        let mut in_fence: Option<(char, usize)> = None;
        let mut active = ActiveRegion::LeadingPreamble;

        while positions.len() < len {
            let idx = positions.len();
            let plain = &plain_slice[idx];
            let term = &terminal_slice[idx];
            let trimmed = trim_spaces(plain);

            // A clear ends every open region. The rows below it are the start
            // of a session, like the first rows of the window.
            if term.is_clear_mark() {
                close_fence(&mut in_fence, &mut fences, idx);
                active = ActiveRegion::LeadingPreamble;
                positions.push(ClaudeLinePosition::TurnBoundary);
                continue;
            }

            if let Some(active_fence) = in_fence {
                if closes_active_fence(active_fence, trimmed) {
                    close_fence(&mut in_fence, &mut fences, idx);
                    positions.push(ClaudeLinePosition::CodeFence);
                    continue;
                }
                if is_unconditional_fence_end_boundary(plain, term, any_ansi) {
                    close_fence(&mut in_fence, &mut fences, idx);
                    if active != ActiveRegion::LeadingPreamble {
                        active = ActiveRegion::TurnBoundary;
                    }
                } else if !trimmed.is_empty()
                    && let Some(overridden) =
                        check_fenced_redrawn_claude_banner(plain_slice, terminal_slice, idx, len, active_fence).or_else(
                            || {
                                check_fenced_local_command_override(
                                    plain_slice,
                                    terminal_slice,
                                    idx,
                                    len,
                                    active_fence,
                                    any_ansi,
                                )
                            },
                        )
                {
                    if let Some(last) = fences.last_mut() {
                        last.1 = Some(idx);
                        overridden_fences.push(OverriddenFence {
                            fence_open: last.0,
                            banner_start: idx,
                            after_banner: overridden.after_banner,
                            resolved_at: overridden.resolved_at,
                        });
                    }
                    in_fence = None;
                    if active != ActiveRegion::LeadingPreamble {
                        active = ActiveRegion::TurnBoundary;
                    }
                } else {
                    positions.push(ClaudeLinePosition::CodeFence);
                    continue;
                }
            }

            match local_action_at(&plain_slice[..len], terminal_slice, idx, any_ansi) {
                Some(LocalAction::Control { end }) => {
                    positions.resize(end, ClaudeLinePosition::LocalControl);
                    active = ActiveRegion::TurnBoundary;
                    continue;
                }
                Some(LocalAction::Shell) => {
                    positions.push(ClaudeLinePosition::ShellCommand);
                    active = ActiveRegion::ToolCallOrResult;
                    continue;
                }
                None => {}
            }
            let mut pos = classify_non_fence_line(plain_slice, terminal_slice, idx, len, any_ansi, &mut active);
            // Fences can open on the reply marker itself or a later prose row,
            // but never on a soft wrap. Keep the marker as the start of the reply.
            if pos == ClaudeLinePosition::AgentProse && !wrap.is_wrapped(idx) {
                let reply = plain.strip_prefix("● ").or_else(|| plain.strip_prefix("⏺ "));
                update_fence(&mut in_fence, trim_spaces(reply.unwrap_or(plain)));
                if in_fence.is_some() {
                    fences.push((idx, None));
                    if reply.is_none() {
                        pos = ClaudeLinePosition::CodeFence;
                    }
                }
            }
            positions.push(pos);
        }

        Self {
            positions,
            fences,
            overridden_fences,
        }
    }

    /// Return the classified position of line `idx` (defaults to
    /// [`ClaudeLinePosition::TurnBoundary`] if out of range).
    #[must_use]
    pub(crate) fn at(&self, idx: usize) -> ClaudeLinePosition {
        self.positions
            .get(idx)
            .copied()
            .unwrap_or(ClaudeLinePosition::TurnBoundary)
    }

    /// Return `true` when line `idx` sits at a valid turn boundary after
    /// conversation markers have begun.
    #[must_use]
    pub(crate) fn is_turn_boundary(&self, idx: usize) -> bool {
        self.at(idx) == ClaudeLinePosition::TurnBoundary
    }

    /// Return `true` when line `idx` is either in the leading preamble or at a
    /// valid turn boundary (never inside prose, a code fence, a tool call or
    /// result, or a person message).
    #[must_use]
    pub(crate) fn is_boundary_or_preamble(&self, idx: usize) -> bool {
        matches!(
            self.at(idx),
            ClaudeLinePosition::LeadingPreamble | ClaudeLinePosition::TurnBoundary
        )
    }

    /// Return the start line of any code fence that opened before `body_end`
    /// and remained unclosed at `body_end`.
    #[must_use]
    pub(crate) fn open_fence_start_before(&self, body_end: usize) -> Option<usize> {
        self.fences
            .iter()
            .find(|&&(open, close)| open < body_end && close.is_none_or(|c| c >= body_end))
            .map(|&(open, _)| open)
    }

    /// Return the earliest start line of an open code fence overridden by a
    /// proved redrawn banner whose closing-fence lookahead still reaches
    /// `body_end`.
    #[must_use]
    pub(crate) fn overridden_fence_start_before(&self, body_end: usize) -> Option<usize> {
        self.overridden_fences
            .iter()
            .filter(|of| {
                of.banner_start < body_end
                    && of.resolved_at.is_none_or(|r| r >= body_end)
                    && of.after_banner + MAX_FENCED_BANNER_CLOSE_LOOKAHEAD > body_end
            })
            .map(|of| of.fence_open)
            .min()
    }
}

fn classify_non_fence_line(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    len: usize,
    any_ansi: bool,
    active: &mut ActiveRegion,
) -> ClaudeLinePosition {
    let plain = &plain_slice[idx];
    let term = &terminal_slice[idx];
    let trimmed = trim_spaces(plain);

    // Blank lines keep AgentProse / ToolCallOrResult / LeadingPreamble open,
    // but close a PersonMessage when its prompt background band ends.
    if trimmed.is_empty() {
        if let ActiveRegion::PersonMessage { prompt_bg } = *active {
            let keeps_bg = prompt_bg.is_some_and(|bg| term.runs.iter().any(|run| run.bg == bg));
            if !keeps_bg {
                *active = ActiveRegion::TurnBoundary;
            }
        }
        return active.to_position();
    }

    // Continuation of an open PersonMessage.
    if let ActiveRegion::PersonMessage { prompt_bg } = *active {
        let still_person = match prompt_bg {
            Some(bg) => !starts_with_col0_prompt(plain) && line_has_prompt_bg(term, plain.len(), bg),
            None => {
                (plain.starts_with(' ') || !is_border(plain))
                    && collapsed_tool(plain).is_none()
                    && parse_status(plain).is_none()
                    && !starts_with_col0_claude_marker(plain)
            }
        };
        if still_person {
            return ClaudeLinePosition::PersonMessage;
        }
        *active = ActiveRegion::TurnBoundary;
    }

    // Proved Claude Code startup, redrawn, or partial logo banner sits at
    // LeadingPreamble or TurnBoundary.
    let is_leading = *active == ActiveRegion::LeadingPreamble;
    if is_proved_claude_banner_header(plain, term, plain_slice.get(idx + 1).map(String::as_str), is_leading)
        || matches!(
            check_proved_partial_claude_banner(plain_slice, terminal_slice, idx, len, is_leading),
            PartialBannerMatch::Proved { .. }
        )
    {
        if !is_leading {
            *active = ActiveRegion::TurnBoundary;
        }
        return active.to_position();
    }

    if parse_status(plain).is_some() {
        *active = ActiveRegion::TurnBoundary;
        return ClaudeLinePosition::TurnBoundary;
    }

    if collapsed_tool(plain).is_some() {
        *active = ActiveRegion::ToolCallOrResult;
        return ClaudeLinePosition::ToolCallOrResult;
    }

    if let Some(rest) = plain.strip_prefix("● ").or_else(|| plain.strip_prefix("⏺ ")) {
        if is_tool_call_row(&plain_slice[idx..len], term)
            || parse_claude_background_notice(plain_slice, terminal_slice, idx, len, false).is_some()
        {
            *active = ActiveRegion::ToolCallOrResult;
            return ClaudeLinePosition::ToolCallOrResult;
        }
        if trim_spaces(rest).is_empty() {
            return active.to_position();
        }
        *active = ActiveRegion::AgentProse;
        return ClaudeLinePosition::AgentProse;
    }

    if starts_with_col0_prompt(plain) {
        return classify_col0_prompt_line(plain_slice, idx, len, any_ansi, term, active);
    }

    if is_result_hook(plain) {
        return classify_result_hook_line(plain_slice, idx, len, term, active);
    }

    active.to_position()
}

fn is_local_or_session_command(plain: &str) -> bool {
    let is_session_cmd = plain
        .strip_prefix("❯ ")
        .or_else(|| plain.strip_prefix("❯\u{00A0}"))
        .is_some_and(|rest| matches!(trim_spaces(rest), "/clear" | "/compact" | "/resume"));
    classify_local_command_echo(plain).is_some() || is_session_cmd
}

/// Return `true` when `plain` is an unconditional structural boundary that
/// ends an open code fence regardless of its content: a column-0 `✻` turn-end
/// status row, column-0 `●`/`⏺` agent prose or tool header, column-0 collapsed
/// tool summary, or proved column-0 non-local-command `❯` person prompt.
fn is_unconditional_fence_end_boundary(plain: &str, term: &TerminalLine, any_ansi: bool) -> bool {
    if parse_status(plain).is_some() {
        return true;
    }
    if !plain.starts_with(' ') && collapsed_tool(plain).is_some() {
        return true;
    }
    if let Some(rest) = plain.strip_prefix("● ").or_else(|| plain.strip_prefix("⏺ ")) {
        return !trim_spaces(rest).is_empty();
    }
    if starts_with_col0_prompt(plain) && !is_local_or_session_command(plain) && !is_control_echo(plain) {
        return !any_ansi || is_proved_claude_person_prompt_line(plain, term);
    }
    false
}

/// End the open fence, if there is one, at row `idx`.
fn close_fence(in_fence: &mut Option<(char, usize)>, fences: &mut [(usize, Option<usize>)], idx: usize) {
    if in_fence.take().is_some()
        && let Some(last) = fences.last_mut()
    {
        last.1 = Some(idx);
    }
}

/// Check whether a column-0 proved local/session command echo (`❯ /model`,
/// `❯ /clear`, etc.) breaks out of an unclosed code fence in prose when no
/// matching closing fence follows within [`MAX_FENCED_BANNER_CLOSE_LOOKAHEAD`]
/// lines before the next non-local-command structural boundary.
fn check_fenced_local_command_override(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
    active_fence: (char, usize),
    any_ansi: bool,
) -> Option<FencedBannerOverride> {
    let plain = &plain_slice[idx];
    let term = &terminal_slice[idx];
    if !starts_with_col0_prompt(plain) || !is_local_or_session_command(plain) {
        return None;
    }
    if any_ansi && !is_proved_claude_person_prompt_line(plain, term) {
        return None;
    }
    if is_inside_claude_agent_turn(plain_slice, idx + 1, body_end) {
        return None;
    }
    let after_header = idx + 1;
    let lookahead_end = body_end.min(after_header + MAX_FENCED_BANNER_CLOSE_LOOKAHEAD);
    for scan in after_header..lookahead_end {
        let scan_plain = &plain_slice[scan];
        let scan_trimmed = trim_spaces(scan_plain);
        if scan_trimmed.is_empty() {
            continue;
        }
        if closes_active_fence(active_fence, scan_trimmed) {
            return None;
        }
        if is_unconditional_fence_end_boundary(scan_plain, &terminal_slice[scan], any_ansi) {
            return Some(FencedBannerOverride {
                after_banner: after_header,
                resolved_at: Some(scan),
            });
        }
    }
    Some(FencedBannerOverride {
        after_banner: after_header,
        resolved_at: None,
    })
}

fn classify_col0_prompt_line(
    plain_slice: &[String],
    idx: usize,
    len: usize,
    any_ansi: bool,
    term: &TerminalLine,
    active: &mut ActiveRegion,
) -> ClaudeLinePosition {
    let plain = &plain_slice[idx];
    if is_local_or_session_command(plain) {
        // The program indents each row of tool output and each continuation
        // row of an answer, so a column-0 row on the prompt band is an echo. A
        // status footer below it does not change that: a repaint from
        // scrollback leaves a stale footer below a real echo and its result.
        let is_proved_echo = any_ansi && is_proved_claude_person_prompt_line(plain, term);
        if !is_proved_echo {
            if *active == ActiveRegion::ToolCallOrResult {
                return ClaudeLinePosition::ToolCallOrResult;
            }
            if any_ansi {
                return active.to_position();
            }
            // Unstyled input has no prompt band. A status footer below the
            // row is then the only sign of an open agent turn.
            if is_inside_claude_agent_turn(plain_slice, idx + 1, len) {
                return ClaudeLinePosition::AgentProse;
            }
        }
        *active = ActiveRegion::TurnBoundary;
        return ClaudeLinePosition::TurnBoundary;
    }
    if any_ansi && !is_proved_claude_person_prompt_line(plain, term) {
        return active.to_position();
    }
    let prompt_bg = run_at_byte(term, 0)
        .map(|run| run.bg)
        .filter(|&bg| bg != TerminalColor::DefaultBackground);
    *active = ActiveRegion::PersonMessage { prompt_bg };
    ClaudeLinePosition::PersonMessage
}

fn classify_result_hook_line(
    plain_slice: &[String],
    idx: usize,
    len: usize,
    term: &TerminalLine,
    active: &mut ActiveRegion,
) -> ClaudeLinePosition {
    let plain = &plain_slice[idx];
    match *active {
        ActiveRegion::ToolCallOrResult => {
            if let Some(body) = plain.strip_prefix(CLAUDE_LOCAL_HOOK_PREFIX)
                && (body.starts_with("Interrupted") || body.starts_with("User rejected"))
            {
                *active = ActiveRegion::TurnBoundary;
            }
            ClaudeLinePosition::ToolCallOrResult
        }
        ActiveRegion::LeadingPreamble | ActiveRegion::TurnBoundary => {
            *active = ActiveRegion::TurnBoundary;
            ClaudeLinePosition::TurnBoundary
        }
        ActiveRegion::AgentProse => {
            let is_proved_hook_boundary = term.has_ansi()
                && plain.starts_with(CLAUDE_LOCAL_HOOK_PREFIX)
                && has_proved_muted_hook_glyph(term)
                && !is_inside_claude_agent_turn(plain_slice, idx + 1, len);
            if is_proved_hook_boundary {
                *active = ActiveRegion::TurnBoundary;
                ClaudeLinePosition::TurnBoundary
            } else {
                ClaudeLinePosition::AgentProse
            }
        }
        ActiveRegion::PersonMessage { .. } => ClaudeLinePosition::PersonMessage,
    }
}

fn starts_with_col0_prompt(plain: &str) -> bool {
    plain.starts_with("❯ ") || plain.starts_with("❯\u{00A0}")
}

fn line_has_prompt_bg(term: &TerminalLine, end: usize, prompt_bg: TerminalColor) -> bool {
    all_visible_runs_match(term, 0, end, |run| run.bg == prompt_bg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::claude::read_with_stability;
    use crate::reader::common::trim_right;
    use crate::reader::input::TerminalLines;

    fn classify_raw(lines: &[&str]) -> (TerminalLines, ClaudeLinePositions) {
        let owned: Vec<String> = lines.iter().map(|s| (*s).to_owned()).collect();
        let input = TerminalLines::from_raw_lines(0, &owned);
        let plain: Vec<String> = input.lines.iter().map(|l| trim_right(&l.text)).collect();
        let pos = ClaudeLinePositions::classify(&plain, &input.lines, plain.len());
        (input, pos)
    }

    const TRUNCATED_REGION_CASES: &[(&str, &[&str])] = &[
        (
            "unclosed_fence_in_prose_with_footer",
            &[
                "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mShow snippet\x1b[39m",
                "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Snippet:",
                "  ```rust",
                "  fn unclosed() {",
                "\x1b[38;2;153;153;153m✻ Worked for 2s · done 10:00 AM\x1b[39m",
            ],
        ),
        (
            "unclosed_fence_in_prose_without_footer",
            &[
                "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mShow snippet\x1b[39m",
                "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Snippet:",
                "  ```rust",
                "  fn unclosed_no_footer() {",
            ],
        ),
        (
            "opening_fence_in_truncated_bash_output",
            &[
                "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mRead README\x1b[39m",
                "\x1b[38;2;78;186;101m●\x1b[39m \x1b[1mBash\x1b[0m(cat README.md)",
                "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39m# Tide pools",
                "     ```bash",
                "     cargo build",
                "     … +20 lines (ctrl+o to expand)",
                "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Done.",
                "\x1b[38;2;153;153;153m✻ Worked for 3s · done 10:00 AM\x1b[39m",
            ],
        ),
        (
            "odd_number_of_fences",
            &[
                "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mFirst\x1b[39m",
                "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m First:",
                "  ```rust",
                "  let a = 1;",
                "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:00 AM\x1b[39m",
                "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mSecond\x1b[39m",
                "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Second:",
                "  ```rust",
                "  let b = 2;",
                "  ```",
                "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:01 AM\x1b[39m",
            ],
        ),
        (
            "fence_inside_person_message",
            &[
                "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mCheck this:\x1b[39m",
                "\x1b[48;2;55;55;55m  \x1b[38;2;255;255;255m```rust\x1b[39m",
                "\x1b[48;2;55;55;55m  \x1b[38;2;255;255;255mfn x() {}\x1b[39m",
                "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Checked.",
                "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:00 AM\x1b[39m",
            ],
        ),
        (
            "ellipsis_truncation_marker",
            &[
                "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mInspect\x1b[39m",
                "\x1b[38;2;78;186;101m●\x1b[39m \x1b[1mRead\x1b[0m(README.md)",
                "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39m~~~md",
                "     … +15 lines (ctrl+o to expand)",
                "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Summarized.",
                "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:00 AM\x1b[39m",
            ],
        ),
    ];

    fn assert_truncated_region_case(name: &str, prefix: &[&str]) {
        let mut lines: Vec<String> = prefix.iter().map(|s| (*s).to_owned()).collect();
        let boundary_idx = lines.len();
        lines
            .push("\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/model\x1b[39m".to_owned());
        lines.push(
            "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mHaiku 5.5\x1b[39m".to_owned(),
        );
        // Add enough subsequent turns so `stable_before_line` must advance
        // past `boundary_idx` (not stay clamped to the truncated region).
        for t in 0..30usize {
            lines.push(String::new());
            lines.push(format!(
                "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mFollow up {t}\x1b[39m"
            ));
            lines.push(format!("\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Answer {t}."));
            lines.push(format!(
                "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:{:02} AM\x1b[39m",
                t + 10
            ));
        }
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let (input, pos) = classify_raw(&refs);

        assert_eq!(
            pos.at(boundary_idx),
            ClaudeLinePosition::TurnBoundary,
            "[{name}] /model echo must classify as TurnBoundary"
        );
        assert_eq!(
            pos.at(boundary_idx + 1),
            ClaudeLinePosition::TurnBoundary,
            "[{name}] /model result must classify as TurnBoundary"
        );
        assert_eq!(
            pos.at(boundary_idx + 3),
            ClaudeLinePosition::PersonMessage,
            "[{name}] next person turn must classify as PersonMessage"
        );
        assert_eq!(
            pos.at(boundary_idx + 4),
            ClaudeLinePosition::AgentProse,
            "[{name}] next agent answer must classify as AgentProse"
        );
        assert_eq!(
            pos.open_fence_start_before(lines.len()),
            None,
            "[{name}] no fence may remain open after subsequent turns"
        );
        assert_eq!(
            pos.overridden_fence_start_before(lines.len()),
            None,
            "[{name}] overridden fence lookahead must resolve once subsequent turns follow"
        );

        let (_, stability) = read_with_stability(&input);
        assert!(
            !stability.has_open_fence,
            "[{name}] reader stability must not report has_open_fence"
        );
        assert!(
            stability.stable_before_line.is_some_and(|s| s > boundary_idx as u64),
            "[{name}] stable_before_line {:?} stayed clamped at or before {boundary_idx}",
            stability.stable_before_line
        );
    }

    #[test]
    fn truncated_and_unbalanced_regions_classify_next_turn_and_report_sane_stability() {
        for &(name, prefix) in TRUNCATED_REGION_CASES {
            assert_truncated_region_case(name, prefix);
        }

        // Tool result with an opening fence ending directly at the window edge
        // must never open a fence or report `has_open_fence`.
        let (edge_input, edge_pos) = classify_raw(&[
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mShow README\x1b[39m",
            "\x1b[38;2;78;186;101m●\x1b[39m \x1b[1mBash\x1b[0m(cat README.md)",
            "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39m# Tide pools",
            "     ```bash",
            "     cargo build",
            "     … +20 lines (ctrl+o to expand)",
        ]);
        assert_eq!(edge_pos.at(3), ClaudeLinePosition::ToolCallOrResult);
        assert_eq!(edge_pos.at(5), ClaudeLinePosition::ToolCallOrResult);
        assert_eq!(edge_pos.open_fence_start_before(6), None);
        let (_, edge_stability) = read_with_stability(&edge_input);
        assert!(!edge_stability.has_open_fence);
    }
}
