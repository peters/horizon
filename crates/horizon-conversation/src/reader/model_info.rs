//! Extract current model and effort level from recorded agent status lines,
//! banners, and switch confirmations without maintaining a separate model catalog.
//!
//! # Governing rule
//!
//! A wrong model name is worse than no name. [`extract_model_info`] returns
//! `Some(ModelInfo)` only when the evidence is current; otherwise it returns
//! `None` so the composer shows the neutral `Model` control (or hides the chip
//! for read-only agent kinds).
//!
//! One forward pass walks the bounded trailing window
//! (`input.lines[slice_start..]`, at most [`ReaderLimits::MAX_PARSED_LINES`]
//! lines) in document order, tracking `model` and `effort` separately:
//!
//! 1. **Newest evidence wins in document order** among:
//!    - the agent's recorded startup banner or live status/footer line, and
//!    - a recorded model or effort confirmation line for that agent kind.
//! 2. **Invalidation drops stale evidence to neutral (`None`)** when anything
//!    that can change the model or effort appears *after* the newest evidence
//!    without a newer confirmation or live status line below it:
//!    - a user `/model` command (invalidates both model and effort),
//!    - a user `/effort` command (invalidates effort only; model stays current),
//!    - a user `/resume` or `/clear` command, an agent restart / banner-less
//!      session start, a shell relaunch of the agent binary, or a resume notice
//!      (invalidates both model and effort),
//!    - the evidence having scrolled out of the bounded trailing window
//!      (`extract_model_info` is stateless and holds no cross-parse or
//!      cross-panel memory, so once a banner or confirmation leaves
//!      `input.lines[slice_start..]` it is no longer present and returns `None`).
//! 3. **Confirmation forms use real repository recordings only:**
//!    - `Claude`: `Set model to <name>` (and optional `and saved...`),
//!      `Kept model as <name>`, and `Set effort level to <level>` (recorded in
//!      `horizon-core::sync::agent_model_switch` and `reader/common.rs`).
//!    - `Codex`: `Model changed to <model> [<effort>] [for this session only]`
//!      (recorded in `horizon-core::sync::agent_model_switch` and `reader/common.rs`).
//!    - `Agy`: `Model set to <name>` (recorded in
//!      `horizon-core::sync::agent_model_switch` and `reader/common.rs`).
//!    - `OpenCode`, `KiloCode`, `Pi`, `Grok`: no confirmation line is recorded in
//!      the repository; after a model or effort command without a newer live
//!      footer below it, the chip stays neutral (`None`).
//!
//! # Recorded screen forms
//!
//! Evidence in `crates/horizon-conversation/tests/fixtures/terminal/`:
//! - `Claude`: startup banner in `c21-claude-wrapped-table.txt`
//!   (`Claude Code v2.1.337` followed by
//!   `▝▜██████▀  Opus 5.5 with medium effort · Claude Ultra`).
//!   Real Claude Code footers (`c20-claude-layout.txt`, `c21-claude-wrapped-table.txt`,
//!   `c17-input-draft.txt`, `c17-notices.txt`) do not show a model name.
//! - `Codex`: status line in `c20-codex-layout.txt`
//!   (`GPT-6.2-Astra max ultrafast · Context 93% left · /home/demo/codex ·`).
//! - `Agy`: status line in `c18-agy.txt`, `c18-agy-draft.txt`, `c20-agy-layout.txt`,
//!   and `c22-agy-tip-interrupted.txt`
//!   (`? for shortcuts ... plan|auto · Gemini 4 Neon · high · AI Credits: ...`),
//!   with startup banner in `c22-agy-tip-interrupted.txt`
//!   (`Antigravity CLI 1.5.24` followed by `▀▀▀▀▀▀▀▀      Gemini 4 Neon (High)`).
//! - `OpenCode`: composer footer in `c18-opencode.txt`, `c18-opencode-wide.txt`,
//!   and `c20-opencode-layout.txt` (`┃  Build · Big Pickle OpenCode Zen`,
//!   `┃  Build · Big Pickle OpenCode`, and turn footer `▣  Build · Big Pickle · 8.2s`).
//! - `KiloCode`: composer footer in `c18-kilo.txt` and `c18-kilo-wide.txt`
//!   (`┃  Code  · Auto Free Kilo Gateway`).
//! - `Pi`: status footer in `c18-pi-draft.txt` (`sample-model · 10%`).
//! - `Grok`: input-box bottom border in `c18-grok-draft.txt`
//!   (`╰─ sample model ────────────────────────────────────────────────╯`).

mod agy;
mod session_start;

use serde::{Deserialize, Serialize};

use crate::model::{AgentKind, is_deceptive_display_char};
use crate::reader::claude::history::{
    ClaudeLinePosition, ClaudeLinePositions, ProvedLocalCommandResultKind, claude_banner_preamble_end_after,
    is_proved_claude_person_prompt_line, prove_claude_local_command_pair_for_result,
    prove_claude_orphaned_model_result, take_clears,
};
use crate::reader::common::{
    is_banner_line, is_border, parse_status, parse_tool_call, trim_right, trim_spaces, update_fence,
};
use crate::reader::input::{ReaderLimits, TerminalColor, TerminalLine, TerminalLines, clamp_utf8, is_zero_width};
use crate::reader::wrap::compute_wrap_info;
use agy::{parse_agy_confirmation, parse_agy_status_line};
use session_start::SessionStart;

/// Maximum byte length of a parsed model display name.
pub const MAX_MODEL_NAME_BYTES: usize = 128;
/// Maximum byte length of a parsed effort level label.
pub const MAX_EFFORT_BYTES: usize = 32;

const EFFORT_WORDS: &[&str] = &["low", "medium", "high", "xhigh", "max", "minimal"];

/// Current model (and optional effort level) read from an agent's terminal
/// status bar, startup banner, or switch confirmation line.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelInfo {
    /// Model display name as shown by the agent.
    pub model: String,
    /// Optional effort / reasoning level as shown by the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl ModelInfo {
    /// Format as a single chip label (for example `"Opus 5.5 · medium"` or `"Gemini 4 Neon · high"`).
    #[must_use]
    pub fn display_label(&self) -> String {
        match self.effort.as_deref().filter(|e| !e.is_empty()) {
            Some(effort) => format!("{} · {effort}", self.model),
            None => self.model.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Invalidation {
    /// Another session of the agent starts at this line.
    SessionStart,
    ModelAndEffort,
    EffortOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ConfirmationEvidence {
    /// Model changed without stating an effort level; clears stale effort.
    ModelClearingEffort(String),
    /// Model confirmed unchanged (`Kept model as ...`); keeps effort as-is.
    ModelKeepingEffort(String),
    /// Model and optional effort confirmed together.
    ModelAndEffort { model: String, effort: Option<String> },
    /// Effort changed independently; keeps current model.
    EffortOnly(String),
}

/// Read the current [`ModelInfo`] from `input` for `kind` using the single
/// document-order evidence and invalidation rule documented on this module.
///
/// Pure and stateless: never caches evidence across calls or across panels, so
/// evidence that scrolls out of the trailing [`ReaderLimits::MAX_PARSED_LINES`]
/// window automatically yields `None`.
#[must_use]
pub fn extract_model_info(kind: AgentKind, input: &TerminalLines) -> Option<ModelInfo> {
    read_model_and_session_start(kind, input).0
}

/// [`extract_model_info`], and the absolute line of the newest session start
/// in the same window: a startup banner, a launch of the agent in a shell,
/// a clear, `/resume` or a resume notice.
#[must_use]
pub fn read_model_and_session_start(kind: AgentKind, input: &TerminalLines) -> (Option<ModelInfo>, Option<u64>) {
    let slice_start = input.lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
    let (model_info, start_row) = scan_window(kind, &input.lines[slice_start..]);
    let line_of = |row: usize| u64::try_from(slice_start + row).ok()?.checked_add(input.base_line);
    (model_info, start_row.and_then(line_of))
}

/// The active model, and the row of the newest session start.
fn scan_window(kind: AgentKind, windowed: &[TerminalLine]) -> (Option<ModelInfo>, Option<usize>) {
    let plain = plain_rows(kind, windowed);
    let footer_start = footer_window_start(kind, &plain);
    let any_ansi = windowed.iter().any(TerminalLine::has_ansi);
    let claude_positions =
        (kind == AgentKind::Claude).then(|| ClaudeLinePositions::classify(&plain, windowed, plain.len()));
    let non_claude_wrap = (kind != AgentKind::Claude)
        .then(|| compute_wrap_info(&plain, windowed, plain.len(), None, kind != AgentKind::Codex));
    let mut session_start = SessionStart::default();
    let mut current_model: Option<String> = None;
    let mut current_effort: Option<String> = None;
    let mut claude_banner_preamble_end: Option<usize> = None;
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_tool_call = false;

    for (idx, (line, raw_line)) in plain.iter().zip(windowed.iter()).enumerate() {
        let trimmed = trim_spaces(line);
        if trimmed.is_empty() {
            continue;
        }
        // The model stays the same in the session after a clear.
        if kind == AgentKind::Claude && raw_line.is_clear_mark() {
            session_start.starts_at(idx);
            claude_banner_preamble_end = None;
            continue;
        }

        if idx >= footer_start
            && let Some(info) = parse_live_footer_line(kind, line, raw_line, &plain, idx)
        {
            (current_model, current_effort) = (Some(info.model), info.effort);
            continue;
        }
        session_start.read_row(kind, line, raw_line);
        if let Some(positions) = &claude_positions {
            match positions.at(idx) {
                ClaudeLinePosition::CodeFence
                | ClaudeLinePosition::LocalControl
                | ClaudeLinePosition::ShellCommand
                | ClaudeLinePosition::ToolCallOrResult
                | ClaudeLinePosition::PersonMessage => {
                    claude_banner_preamble_end = None;
                    continue;
                }
                ClaudeLinePosition::AgentProse => {
                    if handle_claude_agent_prose_line(
                        &plain,
                        windowed,
                        positions,
                        idx,
                        &mut current_model,
                        &mut current_effort,
                        &mut claude_banner_preamble_end,
                    ) {
                        session_start.starts_at(idx);
                    }
                    continue;
                }
                ClaudeLinePosition::LeadingPreamble | ClaudeLinePosition::TurnBoundary => {}
            }
        } else {
            let fence_before = in_fence;
            if non_claude_wrap.as_ref().is_none_or(|wrap| !wrap.is_wrapped(idx)) {
                update_fence(&mut in_fence, trimmed);
            }
            if in_fence != fence_before || in_fence.is_some() {
                continue;
            }
            update_non_claude_tool_call_state(&mut in_tool_call, line);
        }
        if is_session_start_or_restart(kind, line) {
            in_tool_call = false;
            session_start.starts_at(idx);
            let info = parse_banner_after_header(kind, &plain, idx);
            (current_model, current_effort) = info.map_or((None, None), |info| (Some(info.model), info.effort));
            claude_banner_preamble_end = claude_positions
                .as_ref()
                .filter(|_| current_model.is_some())
                .map(|positions| claude_banner_preamble_end_after(&plain, windowed, positions, idx));
            continue;
        }

        if skip_claude_banner_preamble_or_clear(line, trimmed, idx, &mut claude_banner_preamble_end) || in_tool_call {
            continue;
        }
        if let Some(inv) = detect_invalidation(kind, &plain, windowed, idx, any_ansi, claude_positions.as_ref()) {
            if inv == Invalidation::SessionStart {
                session_start.starts_at(idx);
            }
            apply_invalidation(inv, &mut current_model, &mut current_effort);
            continue;
        }
        if let Some(confirm) =
            parse_proved_confirmation_line(kind, &plain, windowed, idx, any_ansi, claude_positions.as_ref())
        {
            apply_confirmation_evidence(confirm, &mut current_model, &mut current_effort);
        }
    }

    let model_info = current_model.map(|model| ModelInfo {
        model,
        effort: current_effort,
    });
    (model_info, session_start.row())
}

fn plain_rows(kind: AgentKind, windowed: &[TerminalLine]) -> Vec<String> {
    let mut plain: Vec<String> = windowed.iter().map(|line| trim_right(&line.text)).collect();
    if kind == AgentKind::Claude {
        take_clears(&mut plain, windowed);
    }
    plain
}

fn apply_invalidation(invalidation: Invalidation, model: &mut Option<String>, effort: &mut Option<String>) {
    if invalidation != Invalidation::EffortOnly {
        *model = None;
    }
    *effort = None;
}

fn skip_claude_banner_preamble_or_clear(
    line: &str,
    trimmed: &str,
    idx: usize,
    claude_banner_preamble_end: &mut Option<usize>,
) -> bool {
    let Some(preamble_end) = *claude_banner_preamble_end else {
        return false;
    };
    if idx < preamble_end || is_banner_line(trimmed) {
        return true;
    }
    *claude_banner_preamble_end = None;
    !line.starts_with(' ') && extract_user_slash_command(trimmed).is_some_and(|cmd| cmd.eq_ignore_ascii_case("/clear"))
}

fn apply_confirmation_evidence(
    confirm: ConfirmationEvidence,
    current_model: &mut Option<String>,
    current_effort: &mut Option<String>,
) {
    match confirm {
        ConfirmationEvidence::ModelClearingEffort(m) => (*current_model, *current_effort) = (Some(m), None),
        ConfirmationEvidence::ModelKeepingEffort(m) => *current_model = Some(m),
        ConfirmationEvidence::ModelAndEffort { model, effort } => {
            (*current_model, *current_effort) = (Some(model), effort);
        }
        ConfirmationEvidence::EffortOnly(e) => *current_effort = Some(e),
    }
}

/// Returns whether another session of the agent starts at this line.
fn handle_claude_agent_prose_line(
    plain: &[String],
    windowed: &[TerminalLine],
    positions: &ClaudeLinePositions,
    idx: usize,
    current_model: &mut Option<String>,
    current_effort: &mut Option<String>,
    claude_banner_preamble_end: &mut Option<usize>,
) -> bool {
    let line = &plain[idx];
    let trimmed = trim_spaces(line);
    let col0_or_col1 = !line.starts_with("  ");
    if col0_or_col1 && is_session_start_or_restart(AgentKind::Claude, line) {
        (*current_model, *current_effort) = (None, None);
        if let Some(info) = parse_banner_after_header(AgentKind::Claude, plain, idx) {
            (*current_model, *current_effort) = (Some(info.model), info.effort);
        }
        *claude_banner_preamble_end = current_model
            .is_some()
            .then(|| claude_banner_preamble_end_after(plain, windowed, positions, idx));
        return true;
    }
    if claude_banner_preamble_end.is_some_and(|end| idx < end || is_banner_line(trimmed)) {
        return false;
    }
    *claude_banner_preamble_end = None;
    let is_launch = col0_or_col1 && is_shell_agent_launch(AgentKind::Claude, trimmed);
    if is_launch {
        (*current_model, *current_effort) = (None, None);
    }
    is_launch
}

fn update_non_claude_tool_call_state(in_tool_call: &mut bool, plain: &str) {
    if parse_status(plain).is_some()
        || plain.starts_with("› ")
        || plain.starts_with("> ")
        || plain.starts_with("❯ ")
        || plain.starts_with("┃ ")
    {
        *in_tool_call = false;
        return;
    }
    if let Some(rest) = plain.strip_prefix("● ").or_else(|| plain.strip_prefix("⏺ ")) {
        *in_tool_call = parse_tool_call(rest).is_some();
    } else if plain.starts_with("• ") {
        *in_tool_call = false;
    }
}

fn footer_window_start(kind: AgentKind, lines: &[String]) -> usize {
    let trailing_non_empty = match kind {
        AgentKind::Claude => return lines.len(),
        AgentKind::Codex | AgentKind::Agy => 12,
        AgentKind::OpenCode | AgentKind::KiloCode => 16,
        AgentKind::Pi | AgentKind::Grok => 8,
    };
    let mut seen = 0usize;
    for (idx, line) in lines.iter().enumerate().rev() {
        if trim_spaces(line).is_empty() {
            continue;
        }
        seen += 1;
        if seen == trailing_non_empty {
            return idx;
        }
    }
    0
}

fn is_session_start_or_restart(kind: AgentKind, line: &str) -> bool {
    let trimmed = trim_spaces(line);
    if trimmed.is_empty() || starts_with_prompt_or_reply_marker(trimmed) {
        return false;
    }
    let body = strip_banner_art_prefix(trimmed);
    match kind {
        AgentKind::Claude => {
            body == "Claude Code"
                || body
                    .strip_prefix("Claude Code v")
                    .is_some_and(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_digit()))
        }
        AgentKind::Codex => {
            trimmed.starts_with(">_ OpenAI Codex")
                || body
                    .strip_prefix("OpenAI Codex (v")
                    .is_some_and(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_digit()))
        }
        AgentKind::Agy => body
            .strip_prefix("Antigravity CLI ")
            .is_some_and(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_digit())),
        AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Pi | AgentKind::Grok => false,
    }
}

fn parse_banner_after_header(kind: AgentKind, lines: &[String], header_idx: usize) -> Option<ModelInfo> {
    let lookahead = match kind {
        AgentKind::Claude => 2,
        AgentKind::Agy => 3,
        _ => return None,
    };
    let mut checked = 0usize;
    for candidate in lines.iter().skip(header_idx + 1) {
        if trim_spaces(candidate).is_empty() {
            continue;
        }
        checked += 1;
        let parsed = match kind {
            AgentKind::Claude => parse_claude_banner_model_line(candidate),
            AgentKind::Agy => parse_agy_banner_model_line(candidate),
            _ => None,
        };
        if parsed.is_some() {
            return parsed;
        }
        if checked >= lookahead {
            break;
        }
    }
    None
}

fn detect_invalidation(
    kind: AgentKind,
    plain: &[String],
    windowed: &[TerminalLine],
    idx: usize,
    any_ansi: bool,
    claude_positions: Option<&ClaudeLinePositions>,
) -> Option<Invalidation> {
    let line = &plain[idx];
    let trimmed = trim_spaces(line);
    if let Some(cmd) = extract_user_slash_command(trimmed) {
        let valid_slash_position = if kind == AgentKind::Claude {
            claude_positions.is_some_and(|pos| pos.is_turn_boundary(idx))
                && (!any_ansi || is_proved_claude_person_prompt_line(line, &windowed[idx]))
        } else {
            !line.starts_with(' ')
        };
        if valid_slash_position {
            let is_resume = cmd.eq_ignore_ascii_case("/resume");
            // These two draw their banner for the session that the person
            // selects. The command alone can end with no selection.
            let banner_proves_resume = matches!(kind, AgentKind::Claude | AgentKind::Codex);
            if cmd.eq_ignore_ascii_case("/clear") || (is_resume && !banner_proves_resume) {
                return Some(Invalidation::SessionStart);
            }
            if is_resume || cmd.eq_ignore_ascii_case("/model") {
                return Some(Invalidation::ModelAndEffort);
            }
            if cmd.eq_ignore_ascii_case("/effort") {
                return Some(Invalidation::EffortOnly);
            }
        }
    }

    if is_shell_agent_launch(kind, trimmed) || is_resume_notice(trimmed) {
        return Some(Invalidation::SessionStart);
    }

    None
}

fn extract_user_slash_command(trimmed: &str) -> Option<&str> {
    let rest = trimmed
        .strip_prefix('❯')
        .or_else(|| trimmed.strip_prefix('›'))
        .or_else(|| trimmed.strip_prefix('>'))
        .or_else(|| trimmed.strip_prefix('┃'))?;
    // Ignore Codex startup header `>_ OpenAI Codex`.
    if trimmed.starts_with(">_") {
        return None;
    }
    let body = trim_spaces(rest);
    if !body.starts_with('/') {
        return None;
    }
    body.split_whitespace().next()
}

fn is_shell_agent_launch(kind: AgentKind, trimmed: &str) -> bool {
    if starts_with_prompt_or_reply_marker(trimmed) {
        return false;
    }
    let Some((prefix, after_dollar)) = trimmed.split_once("$ ") else {
        return false;
    };
    if !prefix.is_empty()
        && !prefix
            .chars()
            .last()
            .is_some_and(|ch| ch.is_whitespace() || matches!(ch, ':' | '~' | ']' | ')' | '/'))
    {
        return false;
    }
    let Some(cmd) = trim_spaces(after_dollar).split_whitespace().next() else {
        return false;
    };
    let binary = cmd.rsplit('/').next().unwrap_or(cmd);
    let expected = match kind {
        AgentKind::Claude => "claude",
        AgentKind::Codex => "codex",
        AgentKind::Agy => "agy",
        AgentKind::OpenCode => "opencode",
        AgentKind::KiloCode => "kilo",
        AgentKind::Pi => "pi",
        AgentKind::Grok => "grok",
    };
    binary.eq_ignore_ascii_case(expected)
}

fn is_resume_notice(trimmed: &str) -> bool {
    if starts_with_user_prompt_marker(trimmed) {
        return false;
    }
    let body = strip_agent_reply_prefix(trimmed);
    body.starts_with("Resuming session")
        || body.starts_with("Resumed session")
        || body.starts_with("Continuing conversation")
}

fn parse_proved_confirmation_line(
    kind: AgentKind,
    plain: &[String],
    windowed: &[TerminalLine],
    idx: usize,
    any_ansi: bool,
    claude_positions: Option<&ClaudeLinePositions>,
) -> Option<ConfirmationEvidence> {
    let line = &plain[idx];
    let trimmed = trim_spaces(line);
    if trimmed.is_empty() || starts_with_user_prompt_marker(trimmed) {
        return None;
    }

    match kind {
        AgentKind::Claude => parse_proved_claude_confirmation(plain, windowed, idx, any_ansi, claude_positions),
        AgentKind::Codex => {
            if line.starts_with(' ') {
                return None;
            }
            parse_codex_confirmation(strip_agent_reply_prefix(trimmed))
        }
        AgentKind::Agy => {
            if line.starts_with(' ') {
                return None;
            }
            parse_agy_confirmation(strip_agent_reply_prefix(trimmed))
        }
        AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Pi | AgentKind::Grok => None,
    }
}

/// Accept a Claude Code model/effort confirmation ONLY through the single
/// shared proof in [`prove_claude_local_command_pair`] (paired with any proved
/// local command echo at `TurnBoundary`) or
/// [`prove_claude_orphaned_model_result`] (orphaned accented model/effort row
/// at `TurnBoundary`).
///
/// Because the transcript reader uses the exact same predicates to decide what
/// is hidden, any row hidden as a model or effort change updates the chip and
/// quoted text inside agent prose, tool output, code fences, or person
/// messages is always rejected.
fn parse_proved_claude_confirmation(
    plain: &[String],
    windowed: &[TerminalLine],
    idx: usize,
    any_ansi: bool,
    claude_positions: Option<&ClaudeLinePositions>,
) -> Option<ConfirmationEvidence> {
    let positions = claude_positions?;
    if let Some(pair) =
        prove_claude_local_command_pair_for_result(plain, windowed, positions, idx, plain.len(), any_ansi)
        && matches!(
            pair.result_kind,
            ProvedLocalCommandResultKind::Model | ProvedLocalCommandResultKind::Effort
        )
    {
        return parse_claude_confirmation(&pair.result_body);
    }
    if any_ansi && let Some(orphan) = prove_claude_orphaned_model_result(plain, windowed, positions, idx, plain.len()) {
        return parse_claude_confirmation(&orphan.result_body);
    }
    None
}

fn parse_claude_confirmation(body: &str) -> Option<ConfirmationEvidence> {
    // Recorded forms (`horizon-core/src/sync/agent_model_switch/tests.rs` & `reader/common.rs`):
    //   `  ⎿  Set model to Sonnet 5.5 and saved as your default`
    //   `  ⎿  Set model to Opus 4.6 and saved as your default for new sessions`
    //   `  ⎿  Set model to Sonnet 5.5`
    //   `  ⎿  Kept model as Fable 5.2`
    //   `  ⎿  Set effort level to low`
    if let Some(rest) = body.strip_prefix("Set model to ") {
        let name_raw = strip_claude_saved_suffix(rest);
        let model = sanitize_bounded(name_raw.trim_end_matches('.'), MAX_MODEL_NAME_BYTES);
        if !model.is_empty() {
            return Some(ConfirmationEvidence::ModelClearingEffort(model));
        }
        return None;
    }
    if let Some(rest) = body.strip_prefix("Kept model as ") {
        let model = sanitize_bounded(rest.trim_end_matches('.'), MAX_MODEL_NAME_BYTES);
        if !model.is_empty() {
            return Some(ConfirmationEvidence::ModelKeepingEffort(model));
        }
        return None;
    }
    if let Some(rest) = body.strip_prefix("Set effort level to ") {
        let token = trim_spaces(rest)
            .split_whitespace()
            .next()?
            .trim_end_matches(['.', ',', ';']);
        let lower = token.to_ascii_lowercase();
        if is_effort_word(&lower) {
            let effort = sanitize_bounded(&lower, MAX_EFFORT_BYTES);
            if !effort.is_empty() {
                return Some(ConfirmationEvidence::EffortOnly(effort));
            }
        }
        return None;
    }
    None
}

fn strip_claude_saved_suffix(raw: &str) -> &str {
    let trimmed = trim_spaces(raw);
    let trimmed = trimmed
        .split_once(" and saved")
        .map_or(trimmed, |(before, _)| trim_spaces(before));
    trimmed
        .strip_suffix(" for this session only")
        .map_or(trimmed, trim_spaces)
}

fn parse_codex_confirmation(body: &str) -> Option<ConfirmationEvidence> {
    // Recorded forms (`horizon-core/src/sync/agent_model_switch/tests.rs` & `reader/common.rs`):
    //   `• Model changed to gpt-6 high`
    //   `Model changed to gpt-test high for this session only`
    let rest = body.strip_prefix("Model changed to ")?;
    let trimmed = trim_spaces(rest).trim_end_matches('.');
    let core = trimmed
        .strip_suffix(" for this session only")
        .map_or(trimmed, trim_spaces)
        .trim_end_matches('.');
    let mut words = core.split_whitespace();
    let model_tok = words.next()?;
    if !model_tok.chars().any(char::is_alphabetic) {
        return None;
    }
    let model = sanitize_bounded(model_tok, MAX_MODEL_NAME_BYTES);
    if model.is_empty() {
        return None;
    }
    let effort = words
        .next()
        .map(|w| w.trim_end_matches(['.', ',', ';']).to_ascii_lowercase())
        .filter(|w| is_effort_word(w) || (w == "persistent" && words.next().is_none()))
        .map(|w| sanitize_bounded(&w, MAX_EFFORT_BYTES))
        .filter(|w| !w.is_empty());
    Some(ConfirmationEvidence::ModelAndEffort { model, effort })
}

fn parse_live_footer_line(
    kind: AgentKind,
    line: &str,
    terminal_line: &TerminalLine,
    plain: &[String],
    idx: usize,
) -> Option<ModelInfo> {
    match kind {
        AgentKind::Claude => None,
        AgentKind::Codex => parse_codex_status_line(line, terminal_line, plain, idx),
        // The status row is the last row. The key help of an open card is above
        // it and has the same separators (`↑/↓ Navigate · tab Amend`).
        AgentKind::Agy => plain[idx + 1..]
            .iter()
            .all(String::is_empty)
            .then(|| parse_agy_status_line(line))
            .flatten(),
        AgentKind::OpenCode => parse_boxed_footer_line(line, "Build", &["OpenCode Zen", "OpenCode"]),
        AgentKind::KiloCode => parse_boxed_footer_line(line, "Code", &["Kilo Gateway", "Kilo"]),
        AgentKind::Pi => parse_pi_footer_line(line),
        AgentKind::Grok => parse_grok_footer_line(line),
    }
}

fn parse_claude_banner_model_line(line: &str) -> Option<ModelInfo> {
    let (left_raw, right_raw) = line.split_once('·')?;
    let plan = trim_spaces(right_raw);
    if plan.is_empty() {
        return None;
    }
    let left = strip_banner_art_prefix(left_raw);
    if left.is_empty() || left.starts_with('/') || left.starts_with('~') {
        return None;
    }

    if let Some((model_raw, effort_raw)) = split_model_with_effort(left) {
        let model = sanitize_bounded(model_raw, MAX_MODEL_NAME_BYTES);
        let effort = sanitize_bounded(&effort_raw.to_ascii_lowercase(), MAX_EFFORT_BYTES);
        if !model.is_empty() && !effort.is_empty() {
            return Some(ModelInfo {
                model,
                effort: Some(effort),
            });
        }
        return None;
    }

    if !left.chars().any(char::is_alphabetic) {
        return None;
    }
    let model = sanitize_bounded(left, MAX_MODEL_NAME_BYTES);
    (!model.is_empty()).then_some(ModelInfo { model, effort: None })
}

fn parse_agy_banner_model_line(line: &str) -> Option<ModelInfo> {
    // Recorded form (`c22-agy-tip-interrupted.txt`): `    ▀▀▀▀▀▀▀▀      Gemini 4 Neon (High)`
    let cleaned = strip_banner_art_prefix(line);
    parse_parenthesized_effort_model(cleaned)
}

fn parse_parenthesized_effort_model(text: &str) -> Option<ModelInfo> {
    let open = text.rfind('(')?;
    if !text.ends_with(')') {
        return None;
    }
    let inside = trim_spaces(&text[open + 1..text.len() - 1]);
    let inside_lower = inside.to_ascii_lowercase();
    if !is_effort_word(&inside_lower) {
        return None;
    }
    let before = trim_spaces(&text[..open]);
    let model = sanitize_bounded(before, MAX_MODEL_NAME_BYTES);
    if model.is_empty() {
        return None;
    }
    Some(ModelInfo {
        model,
        effort: Some(sanitize_bounded(&inside_lower, MAX_EFFORT_BYTES)),
    })
}

fn parse_codex_status_line(
    line: &str,
    terminal_line: &TerminalLine,
    plain: &[String],
    idx: usize,
) -> Option<ModelInfo> {
    // Recorded forms:
    // - `c20-codex-layout.txt`:
    //   `  GPT-6.2-Astra max ultrafast · Context 93% left · /home/demo/codex ·`
    // - `codex-start-screen.txt` / `codex-tool-rows.txt` / `codex-model-confirmed.txt`:
    //   `  GPT-6.2-Sol default · /home/demo/tide-pool`
    //   `  GPT-6-Luna medium · /home/demo/tide-pool · Reply with markdown...`
    let t = trim_spaces(line);
    if starts_with_prompt_or_reply_marker(t) || t.starts_with('✔') || !t.contains(" · ") {
        return None;
    }
    let mut segments = t.split(" · ").map(trim_spaces);
    let first = segments.next()?;
    let second = segments.next()?;
    let has_context =
        second.to_lowercase().contains("context") || segments.any(|s| s.to_lowercase().contains("context"));
    let has_path = second.starts_with('/') || second.starts_with("~/");
    if !has_context && !has_path {
        return None;
    }
    if !has_context {
        let separated_above = idx == 0 || trim_spaces(&plain[idx - 1]).is_empty() || is_border(&plain[idx - 1]);
        let has_turn_below = plain[idx + 1..]
            .iter()
            .any(|l| starts_with_prompt_or_reply_marker(trim_spaces(l)));
        if !line.starts_with("  ")
            || !separated_above
            || has_turn_below
            || !codex_status_segments_have_distinct_colors(terminal_line, first, second)
        {
            return None;
        }
    }

    let first_lower = first.to_lowercase();
    if first.is_empty()
        || first.starts_with('?')
        || first.starts_with('←')
        || first.starts_with('⚠')
        || first_lower.contains("shortcuts")
        || first_lower.contains("for agents")
        || first_lower.contains("warnings")
        || first_lower.contains('%')
        || first_lower.starts_with("weekly ")
        || first_lower.starts_with("daily ")
    {
        return None;
    }
    let words: Vec<&str> = first.split_whitespace().collect();
    if words.is_empty() {
        return None;
    }
    if !words[0].chars().any(char::is_alphabetic) {
        return None;
    }

    let is_codex_qualifier = |w: &str| {
        let lower = w.to_ascii_lowercase();
        is_effort_word(&lower) || matches!(lower.as_str(), "default" | "ultrafast" | "fast")
    };
    let first_qualifier_idx = words.iter().skip(1).position(|w| is_codex_qualifier(w)).map(|i| i + 1);
    let model_end = match first_qualifier_idx {
        Some(end) => end,
        None if !has_context => return None,
        // A final `persistent` can belong to a display name. As with a speed
        // suffix, let the catalog match the longest name before reading the level.
        None if words.last().is_some_and(|word| word.eq_ignore_ascii_case("persistent")) => words.len(),
        None => 1,
    };
    let model_raw = words[..model_end].join(" ");
    let effort = words[model_end..]
        .iter()
        .find(|w| is_effort_word(&w.to_ascii_lowercase()))
        .map(|w| sanitize_bounded(&w.to_ascii_lowercase(), MAX_EFFORT_BYTES));
    let model = sanitize_bounded(&model_raw, MAX_MODEL_NAME_BYTES);
    (!model.is_empty()).then_some(ModelInfo { model, effort })
}

fn codex_status_segments_have_distinct_colors(line: &TerminalLine, first: &str, second: &str) -> bool {
    if !line.has_ansi() {
        return false;
    }
    let Some(first_start) = line.text.find(first) else {
        return false;
    };
    let first_end = first_start + first.len();
    let Some(second_rel) = line.text[first_end..].find(second) else {
        return false;
    };
    let second_start = first_end + second_rel;
    let second_end = second_start + second.len();

    let Some(first_fg) = uniform_explicit_fg(line, first_start, first_end) else {
        return false;
    };
    let Some(second_fg) = uniform_explicit_fg(line, second_start, second_end) else {
        return false;
    };
    first_fg != second_fg
}

fn uniform_explicit_fg(line: &TerminalLine, start: usize, end: usize) -> Option<TerminalColor> {
    let mut fg: Option<TerminalColor> = None;
    for run in &line.runs {
        if run.end <= start || run.start >= end {
            continue;
        }
        let slice_start = run.start.max(start);
        let slice_end = run.end.min(end);
        let Some(slice) = line.text.get(slice_start..slice_end) else {
            continue;
        };
        if slice.chars().any(|ch| !ch.is_whitespace() && !is_zero_width(ch)) {
            if run.fg == TerminalColor::DefaultForeground {
                return None;
            }
            if let Some(prev) = fg {
                if prev != run.fg {
                    return None;
                }
            } else {
                fg = Some(run.fg);
            }
        }
    }
    fg
}

fn parse_boxed_footer_line(line: &str, mode_prefix: &str, provider_suffixes: &[&str]) -> Option<ModelInfo> {
    // Recorded forms:
    // OpenCode (`c18-opencode.txt`, `c18-opencode-wide.txt`, `c20-opencode-layout.txt`):
    //   `  ┃  Build · Big Pickle OpenCode Zen` / `  ┃  Build · Big Pickle OpenCode`
    // KiloCode (`c18-kilo.txt`, `c18-kilo-wide.txt`):
    //   `  ┃  Code  · Auto Free Kilo Gateway`
    let t = trim_spaces(line);
    let body = t
        .strip_prefix('┃')
        .or_else(|| t.strip_prefix('▣'))
        .map_or(t, trim_spaces);
    let (left, right) = body.split_once('·')?;
    if !trim_spaces(left).eq_ignore_ascii_case(mode_prefix) {
        return None;
    }
    let mut candidate = trim_spaces(right.split('·').next().unwrap_or(right));
    if let Some((main_col, _)) = candidate.split_once("    ") {
        candidate = trim_spaces(main_col);
    }
    for suffix in provider_suffixes {
        if let Some(stripped) = candidate.strip_suffix(suffix) {
            candidate = trim_spaces(stripped);
            break;
        }
    }
    let model = sanitize_bounded(candidate, MAX_MODEL_NAME_BYTES);
    (!model.is_empty()).then_some(ModelInfo { model, effort: None })
}

fn parse_pi_footer_line(line: &str) -> Option<ModelInfo> {
    // Recorded form (`c18-pi-draft.txt`): `  sample-model · 10%`
    let t = trim_spaces(line);
    let (left, right) = t.split_once('·')?;
    if !trim_spaces(right).ends_with('%') {
        return None;
    }
    let candidate = sanitize_bounded(trim_spaces(left), MAX_MODEL_NAME_BYTES);
    (!candidate.is_empty() && !is_border(&candidate)).then_some(ModelInfo {
        model: candidate,
        effort: None,
    })
}

fn parse_grok_footer_line(line: &str) -> Option<ModelInfo> {
    // Recorded form (`c18-grok-draft.txt`): `╰─ sample model ────────────────────────────────────────────────╯`
    let t = trim_spaces(line);
    let rest = t.strip_prefix("╰─ ")?;
    let (name, _) = rest.split_once(" ─")?;
    let candidate = sanitize_bounded(trim_spaces(name), MAX_MODEL_NAME_BYTES);
    (!candidate.is_empty()).then_some(ModelInfo {
        model: candidate,
        effort: None,
    })
}

fn starts_with_user_prompt_marker(trimmed: &str) -> bool {
    trimmed.chars().next().is_some_and(|ch| matches!(ch, '❯' | '›' | '>')) && !trimmed.starts_with(">_")
}

fn starts_with_prompt_or_reply_marker(trimmed: &str) -> bool {
    starts_with_user_prompt_marker(trimmed)
        || trimmed
            .chars()
            .next()
            .is_some_and(|ch| matches!(ch, '●' | '⏺' | '•' | '⎿' | '└' | '│' | '┃'))
}

fn strip_agent_reply_prefix(trimmed: &str) -> &str {
    trimmed.trim_start_matches(|ch: char| {
        ch == ' ' || ch == '\u{00A0}' || matches!(ch, '⎿' | '└' | '•' | '●' | '⏺' | '│' | '┃')
    })
}

fn strip_banner_art_prefix(raw: &str) -> &str {
    let trimmed = trim_spaces(raw);
    let after_gap = trimmed.rsplit("  ").next().map_or(trimmed, trim_spaces);
    after_gap.trim_start_matches(|ch: char| ch.is_whitespace() || ('\u{2580}'..='\u{259F}').contains(&ch))
}

fn split_model_with_effort(text: &str) -> Option<(&str, &str)> {
    let lower = text.to_ascii_lowercase();
    let suffix_start = lower.strip_suffix(" effort")?.len();
    let before_effort = trim_spaces(&text[..suffix_start]);
    let before_lower = before_effort.to_ascii_lowercase();
    let with_idx = before_lower.rfind(" with ")?;
    let model_part = trim_spaces(&before_effort[..with_idx]);
    let effort_word = trim_spaces(&before_effort[with_idx + " with ".len()..]);
    if !model_part.is_empty() && is_effort_word(&effort_word.to_ascii_lowercase()) {
        Some((model_part, effort_word))
    } else {
        None
    }
}

fn is_effort_word(lower: &str) -> bool {
    EFFORT_WORDS.contains(&lower)
}

fn sanitize_bounded(raw: &str, max_bytes: usize) -> String {
    let cleaned: String = raw.chars().filter(|&ch| !is_deceptive_display_char(ch)).collect();
    clamp_utf8(cleaned.trim(), max_bytes).to_owned()
}
