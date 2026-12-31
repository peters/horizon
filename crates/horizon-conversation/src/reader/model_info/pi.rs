//! Parse Pi 1.x live status footers and `/model` / `/thinking` confirmation lines.

use crate::reader::agent_common::full_row_band_bg;
use crate::reader::common::{is_border, trim_spaces};
use crate::reader::input::TerminalLine;

use super::{ConfirmationEvidence, MAX_EFFORT_BYTES, MAX_MODEL_NAME_BYTES, ModelInfo, sanitize_bounded};

const PI_THINKING_LEVELS: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];

pub(super) fn is_pi_thinking_level(lower: &str) -> bool {
    PI_THINKING_LEVELS.contains(&lower)
}

fn is_pi_model_token(token: &str) -> bool {
    !token.is_empty()
        && !token.starts_with('-')
        && !token.contains("--")
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
}

/// Parse a Pi status confirmation row (`Model: <id>`, `Default model: <provider/id>`,
/// `Thinking level: <level>`, or `Default thinking level: <level>`).
///
/// Rejects full-row background bands (user messages and tool blocks), lines
/// indented past Pi's 1-column `outputPad`, and lines with trailing prose.
pub(super) fn parse_pi_confirmation(line: &str, raw_line: &TerminalLine) -> Option<ConfirmationEvidence> {
    if line.starts_with("  ") || full_row_band_bg(raw_line).is_some() {
        return None;
    }
    let trimmed = trim_spaces(line);
    if let Some(rest) = trimmed
        .strip_prefix("Model: ")
        .or_else(|| trimmed.strip_prefix("Default model: "))
    {
        let token = trim_spaces(rest);
        if !is_pi_model_token(token) {
            return None;
        }
        let model = sanitize_bounded(token, MAX_MODEL_NAME_BYTES);
        return (!model.is_empty()).then_some(ConfirmationEvidence::ModelKeepingEffort(model));
    }
    if let Some(rest) = trimmed
        .strip_prefix("Thinking level: ")
        .or_else(|| trimmed.strip_prefix("Default thinking level: "))
    {
        let lower = trim_spaces(rest).to_ascii_lowercase();
        if !is_pi_thinking_level(&lower) {
            return None;
        }
        let effort = sanitize_bounded(&lower, MAX_EFFORT_BYTES);
        return (!effort.is_empty()).then_some(ConfirmationEvidence::EffortOnly(effort));
    }
    None
}

/// Parse Pi's live status footer:
/// - Pi 1.x `FooterComponent`: `<stats> <pct>%/<window>[ (auto)]  [(<provider>) ]<model>[ • (<level>|thinking off)][ → <routed>]`
/// - Earlier fixture (`c18-pi-draft.txt`): `sample-model · 10%`
pub(super) fn parse_pi_footer_line(line: &str) -> Option<ModelInfo> {
    let t = trim_spaces(line);
    if let Some(info) = parse_pi_stats_footer(t) {
        return Some(info);
    }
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

fn parse_pi_stats_footer(trimmed: &str) -> Option<ModelInfo> {
    let (stats_left, right_raw) = trimmed.rsplit_once("  ")?;
    if !has_pi_context_ratio(stats_left) {
        return None;
    }
    let right = trim_spaces(right_raw);
    if right.is_empty() {
        return None;
    }
    // Virtual models append ` → <physical-model>`; keep the selected model on the left.
    let selected = right.split_once(" → ").map_or(right, |(before, _)| trim_spaces(before));
    let (model_part, effort) = match selected.split_once(" • ") {
        Some((before, after)) => (trim_spaces(before), parse_pi_footer_effort(trim_spaces(after))),
        None => (selected, None),
    };
    let model = normalize_pi_footer_model(model_part)?;
    (!is_border(&model)).then_some(ModelInfo { model, effort })
}

fn has_pi_context_ratio(stats_left: &str) -> bool {
    stats_left.split_whitespace().any(|tok| {
        if let Some((pct, win)) = tok.split_once("%/") {
            !pct.is_empty()
                && pct.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && !win.is_empty()
                && win.as_bytes()[0].is_ascii_digit()
        } else if let Some(win) = tok.strip_prefix("?/") {
            !win.is_empty() && win.as_bytes()[0].is_ascii_digit()
        } else {
            false
        }
    })
}

fn parse_pi_footer_effort(raw: &str) -> Option<String> {
    if raw.eq_ignore_ascii_case("thinking off") {
        return Some("off".to_owned());
    }
    let lower = raw.to_ascii_lowercase();
    is_pi_thinking_level(&lower).then(|| sanitize_bounded(&lower, MAX_EFFORT_BYTES))
}

fn normalize_pi_footer_model(raw: &str) -> Option<String> {
    if raw.is_empty() || raw == "no-model" {
        return None;
    }
    if let Some(after_open) = raw.strip_prefix('(') {
        // Truncated inside `(<provider>)` on a narrow terminal: drop rather than report garbage.
        let (provider, rest) = after_open.split_once(") ")?;
        let provider = trim_spaces(provider);
        let rest = trim_spaces(rest);
        if provider.is_empty() || rest.is_empty() {
            return None;
        }
        let combined = if !rest.contains(char::is_whitespace) && is_pi_model_token(provider) {
            format!("{provider}/{rest}")
        } else {
            rest.to_owned()
        };
        let clean = sanitize_bounded(&combined, MAX_MODEL_NAME_BYTES);
        return (!clean.is_empty()).then_some(clean);
    }
    let clean = sanitize_bounded(raw, MAX_MODEL_NAME_BYTES);
    (!clean.is_empty()).then_some(clean)
}
