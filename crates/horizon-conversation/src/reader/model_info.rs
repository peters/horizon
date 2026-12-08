//! Extract current model and effort level from recorded agent status lines and
//! banners without maintaining a separate model catalog.
//!
//! Recorded screen forms (evidence in `crates/horizon-conversation/tests/fixtures/terminal/`):
//! - `Claude`: startup banner in `c21-claude-wrapped-table.txt`
//!   (`Claude Code v2.1.337` followed by
//!   `▝▜██████▀  Opus 5.5 with medium effort · Claude Ultra`).
//!   Real Claude Code footers (`c20-claude-layout.txt`, `c21-claude-wrapped-table.txt`,
//!   `c17-input-draft.txt`, `c17-notices.txt`) do not show a model name; when the
//!   banner is not in the parsed window this reader returns `None` and the composer
//!   shows the neutral `Model` control.
//! - `Codex`: status line in `c20-codex-layout.txt`
//!   (`GPT-6.2-Astra max ultrafast · Context 93% left · /home/demo/codex ·`).
//! - `Agy`: status line in `c18-agy.txt`, `c18-agy-draft.txt`, `c20-agy-layout.txt`,
//!   and `c22-agy-tip-interrupted.txt`
//!   (`? for shortcuts ... plan|auto · Gemini 4 Neon · high · AI Credits: ...`),
//!   with startup banner fallback in `c22-agy-tip-interrupted.txt`
//!   (`▀▀▀▀▀▀▀▀      Gemini 4 Neon (High)`).
//! - `OpenCode`: composer footer in `c18-opencode.txt`, `c18-opencode-wide.txt`,
//!   and `c20-opencode-layout.txt` (`┃  Build · Big Pickle OpenCode Zen`,
//!   `┃  Build · Big Pickle OpenCode`, and turn footer `▣  Build · Big Pickle · 8.2s`).
//! - `KiloCode`: composer footer in `c18-kilo.txt` and `c18-kilo-wide.txt`
//!   (`┃  Code  · Auto Free Kilo Gateway`).
//! - `Pi`: status footer in `c18-pi-draft.txt` (`sample-model · 10%`).
//! - `Grok`: input-box bottom border in `c18-grok-draft.txt`
//!   (`╰─ sample model ────────────────────────────────────────────────╯`).

use serde::{Deserialize, Serialize};

use crate::model::{AgentKind, is_deceptive_display_char};
use crate::reader::common::{is_border, trim_right, trim_spaces};
use crate::reader::input::{ReaderLimits, TerminalLines, clamp_utf8};

/// Maximum byte length of a parsed model display name.
pub const MAX_MODEL_NAME_BYTES: usize = 128;
/// Maximum byte length of a parsed effort level label.
pub const MAX_EFFORT_BYTES: usize = 32;

const EFFORT_WORDS: &[&str] = &["low", "medium", "high", "xhigh", "max", "minimal"];

/// Current model (and optional effort level) read from an agent's terminal
/// status bar or startup banner.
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

/// Read the current [`ModelInfo`] from `input` for `kind` using only the
/// agent's own status line or banner forms present in the recorded fixtures.
#[must_use]
pub fn extract_model_info(kind: AgentKind, input: &TerminalLines) -> Option<ModelInfo> {
    if input.lines.is_empty() {
        return None;
    }
    let slice_start = input.lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
    let plain: Vec<String> = input.lines[slice_start..]
        .iter()
        .map(|line| trim_right(&line.text))
        .collect();

    match kind {
        AgentKind::Claude => extract_claude_model(&plain),
        AgentKind::Codex => extract_codex_model(&plain),
        AgentKind::Agy => extract_agy_model(&plain),
        AgentKind::OpenCode => extract_boxed_footer_model(&plain, "Build", &["OpenCode Zen", "OpenCode"]),
        AgentKind::KiloCode => extract_boxed_footer_model(&plain, "Code", &["Kilo Gateway", "Kilo"]),
        AgentKind::Pi => extract_pi_model(&plain),
        AgentKind::Grok => extract_grok_model(&plain),
    }
}

fn extract_claude_model(lines: &[String]) -> Option<ModelInfo> {
    // Real recorded startup banner (`c21-claude-wrapped-table.txt`):
    //   ` ▐▛███▛█   Claude Code v2.1.337`
    //   `▝▜██████▀  Opus 5.5 with medium effort · Claude Ultra`
    //   ` ▝▝   ▝▝   /home/demo/claude`
    let top_non_empty: Vec<&str> = lines
        .iter()
        .map(String::as_str)
        .filter(|line| !trim_spaces(line).is_empty())
        .take(16)
        .collect();

    for (idx, line) in top_non_empty.iter().enumerate() {
        if !line.contains("Claude Code") {
            continue;
        }
        for candidate in top_non_empty.iter().skip(idx + 1).take(2) {
            if let Some(info) = parse_claude_banner_model_line(candidate) {
                return Some(info);
            }
        }
    }
    None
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

fn extract_codex_model(lines: &[String]) -> Option<ModelInfo> {
    // Recorded form (`c20-codex-layout.txt`):
    // `  GPT-6.2-Astra max ultrafast · Context 93% left · /home/demo/codex ·`
    for line in lines.iter().rev().filter(|l| !trim_spaces(l).is_empty()).take(12) {
        let t = trim_spaces(line);
        if !t.contains(" · ") || !t.to_lowercase().contains("context") {
            continue;
        }
        let first = trim_spaces(t.split('·').next()?);
        let first_lower = first.to_lowercase();
        if first.is_empty()
            || first.starts_with('?')
            || first_lower.contains("shortcuts")
            || first_lower.contains('%')
            || first_lower.starts_with("weekly ")
            || first_lower.starts_with("daily ")
        {
            continue;
        }
        let mut words = first.split_whitespace();
        let model_tok = words.next()?;
        if !model_tok.chars().any(char::is_alphabetic) {
            continue;
        }
        let effort = words
            .find(|w| is_effort_word(&w.to_lowercase()))
            .map(|w| sanitize_bounded(w, MAX_EFFORT_BYTES));
        let model = sanitize_bounded(model_tok, MAX_MODEL_NAME_BYTES);
        if !model.is_empty() {
            return Some(ModelInfo { model, effort });
        }
    }
    None
}

fn extract_agy_model(lines: &[String]) -> Option<ModelInfo> {
    // Recorded status forms (`c18-agy.txt`, `c18-agy-draft.txt`, `c20-agy-layout.txt`,
    // `c22-agy-tip-interrupted.txt`):
    // `? for shortcuts    plan · Gemini 4 Neon · high · AI Credits: 100`
    // `? for shortcuts    auto · Gemini 4 Neon · high · AI Credits: 13811`
    for line in lines.iter().rev().filter(|l| !trim_spaces(l).is_empty()).take(12) {
        let t = trim_spaces(line);
        if !t.contains(" · ") {
            continue;
        }
        let after_shortcuts = t.strip_prefix("? for shortcuts").map_or(t, trim_spaces);
        let segments: Vec<&str> = after_shortcuts
            .split('·')
            .map(trim_spaces)
            .filter(|s| !s.is_empty())
            .collect();
        if segments.len() >= 2 {
            let mut model: Option<String> = None;
            let mut effort: Option<String> = None;
            for seg in segments {
                let lower = seg.to_lowercase();
                if matches!(lower.as_str(), "plan" | "auto" | "ask" | "fast")
                    || lower.starts_with("ai credits")
                    || lower.contains("shortcuts")
                {
                    continue;
                }
                if is_effort_word(&lower) {
                    effort = Some(sanitize_bounded(seg, MAX_EFFORT_BYTES));
                } else if model.is_none() {
                    model = Some(sanitize_bounded(seg, MAX_MODEL_NAME_BYTES));
                }
            }
            if let Some(m) = model.filter(|m| !m.is_empty()) {
                return Some(ModelInfo { model: m, effort });
            }
        }
    }

    // Banner fallback (`c22-agy-tip-interrupted.txt`): `    ▀▀▀▀▀▀▀▀      Gemini 4 Neon (High)`
    for line in lines.iter().filter(|l| !trim_spaces(l).is_empty()).take(10) {
        if let Some(open) = line.rfind('(')
            && line.ends_with(')')
        {
            let inside = trim_spaces(&line[open + 1..line.len() - 1]);
            if is_effort_word(&inside.to_lowercase()) {
                let before = trim_spaces(&line[..open]);
                let model_part = strip_banner_art_prefix(before);
                let model = sanitize_bounded(model_part, MAX_MODEL_NAME_BYTES);
                if !model.is_empty() {
                    return Some(ModelInfo {
                        model,
                        effort: Some(sanitize_bounded(&inside.to_lowercase(), MAX_EFFORT_BYTES)),
                    });
                }
            }
        }
    }
    None
}

fn extract_boxed_footer_model(lines: &[String], mode_prefix: &str, provider_suffixes: &[&str]) -> Option<ModelInfo> {
    // Recorded forms:
    // OpenCode (`c18-opencode.txt`, `c18-opencode-wide.txt`, `c20-opencode-layout.txt`):
    //   `  ┃  Build · Big Pickle OpenCode Zen` / `  ┃  Build · Big Pickle OpenCode`
    // KiloCode (`c18-kilo.txt`, `c18-kilo-wide.txt`):
    //   `  ┃  Code  · Auto Free Kilo Gateway`
    for line in lines.iter().rev().filter(|l| !trim_spaces(l).is_empty()).take(16) {
        let t = trim_spaces(line);
        let body = t
            .strip_prefix('┃')
            .or_else(|| t.strip_prefix('▣'))
            .map_or(t, trim_spaces);
        let Some((left, right)) = body.split_once('·') else {
            continue;
        };
        if !trim_spaces(left).eq_ignore_ascii_case(mode_prefix) {
            continue;
        }
        // Take the first `·` segment after the mode (ignores trailing `· 8.2s` on turn footers).
        let mut candidate = trim_spaces(right.split('·').next().unwrap_or(right));
        // Ignore right-sidebar text separated by 4+ spaces.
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
        if !model.is_empty() {
            return Some(ModelInfo { model, effort: None });
        }
    }
    None
}

fn extract_pi_model(lines: &[String]) -> Option<ModelInfo> {
    // Recorded form (`c18-pi-draft.txt`): `  sample-model · 10%`
    for line in lines.iter().rev().filter(|l| !trim_spaces(l).is_empty()).take(8) {
        let t = trim_spaces(line);
        if let Some((left, right)) = t.split_once('·')
            && trim_spaces(right).ends_with('%')
        {
            let candidate = sanitize_bounded(trim_spaces(left), MAX_MODEL_NAME_BYTES);
            if !candidate.is_empty() && !is_border(&candidate) {
                return Some(ModelInfo {
                    model: candidate,
                    effort: None,
                });
            }
        }
    }
    None
}

fn extract_grok_model(lines: &[String]) -> Option<ModelInfo> {
    // Recorded form (`c18-grok-draft.txt`): `╰─ sample model ────────────────────────────────────────────────╯`
    for line in lines.iter().rev().filter(|l| !trim_spaces(l).is_empty()).take(8) {
        let t = trim_spaces(line);
        if let Some(rest) = t.strip_prefix("╰─ ")
            && let Some((name, _)) = rest.split_once(" ─")
        {
            let candidate = sanitize_bounded(trim_spaces(name), MAX_MODEL_NAME_BYTES);
            if !candidate.is_empty() {
                return Some(ModelInfo {
                    model: candidate,
                    effort: None,
                });
            }
        }
    }
    None
}

fn is_effort_word(lower: &str) -> bool {
    EFFORT_WORDS.contains(&lower)
}

fn sanitize_bounded(raw: &str, max_bytes: usize) -> String {
    let cleaned: String = raw.chars().filter(|&ch| !is_deceptive_display_char(ch)).collect();
    clamp_utf8(cleaned.trim(), max_bytes).to_owned()
}
