//! Shared structural line-position classification for Claude Code terminal
//! snapshots.
//!
//! Computed once per reader or model-info pass and consulted by every strip,
//! seam, overlay, and model-info rule so nothing inside agent prose, a fenced
//! code block, a tool header/result, or a person message is ever stripped,
//! reclassified, or allowed to mutate the model chip or record a redraw seam.

use crate::reader::common::{
    classify_local_command_echo, is_border, parse_status, parse_tool_call, trim_spaces, update_fence,
};
use crate::reader::input::{TerminalColor, TerminalLine};
use crate::reader::layout::collapsed_tool;

use super::super::is_result_hook;
use super::banners::{
    MAX_FENCED_BANNER_CLOSE_LOOKAHEAD, check_fenced_redrawn_claude_banner, is_proved_claude_banner_header,
};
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
        let mut positions = Vec::with_capacity(len);
        let mut fences: Vec<(usize, Option<usize>)> = Vec::new();
        let mut overridden_fences: Vec<OverriddenFence> = Vec::new();
        let mut in_fence: Option<(char, usize)> = None;
        let mut active = ActiveRegion::LeadingPreamble;

        for idx in 0..len {
            let trimmed = trim_spaces(&plain_slice[idx]);

            // Code fence state takes precedence over every other region,
            // except when a proved 3-row styled redrawn Claude Code banner
            // breaks out of an unclosed old-session fence.
            let fence_before = in_fence;
            update_fence(&mut in_fence, trimmed);
            if in_fence != fence_before {
                if in_fence.is_some() {
                    fences.push((idx, None));
                } else if let Some(last) = fences.last_mut() {
                    last.1 = Some(idx);
                }
                positions.push(ClaudeLinePosition::CodeFence);
                continue;
            }
            if let Some(active_fence) = in_fence {
                if !trimmed.is_empty()
                    && let Some(overridden) =
                        check_fenced_redrawn_claude_banner(plain_slice, terminal_slice, idx, len, active_fence)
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

            let pos = classify_non_fence_line(plain_slice, terminal_slice, idx, len, any_ansi, &mut active);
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

    // Proved Claude Code startup or redrawn banner header sits at
    // LeadingPreamble or TurnBoundary.
    if is_proved_claude_banner_header(
        plain,
        term,
        plain_slice.get(idx + 1).map(String::as_str),
        *active == ActiveRegion::LeadingPreamble,
    ) {
        if *active != ActiveRegion::LeadingPreamble {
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
        if parse_tool_call(rest).is_some() {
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

fn classify_col0_prompt_line(
    plain_slice: &[String],
    idx: usize,
    len: usize,
    any_ansi: bool,
    term: &TerminalLine,
    active: &mut ActiveRegion,
) -> ClaudeLinePosition {
    let plain = &plain_slice[idx];
    let is_session_cmd = plain
        .strip_prefix("❯ ")
        .or_else(|| plain.strip_prefix("❯\u{00A0}"))
        .is_some_and(|rest| matches!(trim_spaces(rest), "/clear" | "/compact" | "/resume"));
    let is_local_cmd = classify_local_command_echo(plain).is_some() || is_session_cmd;
    if is_local_cmd {
        if *active == ActiveRegion::ToolCallOrResult {
            return ClaudeLinePosition::ToolCallOrResult;
        }
        if any_ansi && !is_proved_claude_person_prompt_line(plain, term) {
            return active.to_position();
        }
        if is_inside_claude_agent_turn(plain_slice, idx + 1, len) {
            return ClaudeLinePosition::AgentProse;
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
