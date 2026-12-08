//! Extract current model and effort level from recorded agent status lines and
//! banners without maintaining a separate model catalog.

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
    /// Format as a single chip label (for example `"Opus 4"` or `"Gemini 4 Neon · high"`).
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
    // Recorded form: `  ? for shortcuts · Opus 4 · 18% context`
    for line in lines.iter().rev().take(12) {
        let t = trim_spaces(line);
        if !t.to_lowercase().contains("? for shortcuts") {
            continue;
        }
        let segments: Vec<&str> = t.split('·').map(trim_spaces).filter(|s| !s.is_empty()).collect();
        let mut model: Option<String> = None;
        let mut effort: Option<String> = None;
        for seg in segments.iter().skip(1) {
            let lower = seg.to_lowercase();
            if lower.contains("context")
                || lower.contains("token")
                || lower.contains("agent")
                || lower.contains("task")
                || lower.contains("shift+tab")
                || lower.contains("mode")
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
    None
}

fn extract_codex_model(lines: &[String]) -> Option<ModelInfo> {
    // Recorded form: `  GPT-6.2-Astra max ultrafast · Context 93% left · /home/demo/codex ·`
    for line in lines.iter().rev().take(12) {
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
    // Recorded status form:
    // `? for shortcuts    plan · Gemini 4 Neon · high · AI Credits: 100`
    // `? for shortcuts    auto · Gemini 4 Neon · high · AI Credits: 13811`
    for line in lines.iter().rev().take(12) {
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

    // Banner fallback: `    ▀▀▀▀▀▀▀▀      Gemini 4 Neon (High)`
    for line in lines.iter().take(10) {
        if let Some(open) = line.rfind('(')
            && line.ends_with(')')
        {
            let inside = trim_spaces(&line[open + 1..line.len() - 1]);
            if is_effort_word(&inside.to_lowercase()) {
                let before = trim_spaces(&line[..open]);
                // Strip leading ASCII art banner tokens separated by 2+ spaces.
                let model_part = before.rsplit("  ").next().map_or(before, trim_spaces);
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
    // OpenCode: `  ┃  Build · Big Pickle OpenCode Zen` / `  ┃  Build · Big Pickle OpenCode`
    // KiloCode: `  ┃  Code  · Auto Free Kilo Gateway`
    for line in lines.iter().rev().take(16) {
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
    // Recorded form: `  sample-model · 10%`
    for line in lines.iter().rev().take(8) {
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
    // Recorded form: `╰─ sample model ────────────────────────────────────────────────╯`
    for line in lines.iter().rev().take(8) {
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
