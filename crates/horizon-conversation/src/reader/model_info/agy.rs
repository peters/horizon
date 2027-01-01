//! The model and effort that agy shows: its confirmation line and its status row.

use super::{
    ConfirmationEvidence, MAX_EFFORT_BYTES, MAX_MODEL_NAME_BYTES, ModelInfo, is_effort_word,
    parse_parenthesized_effort_model, sanitize_bounded,
};
use crate::reader::agent_common::tail::after_agy_footer_hint;
use crate::reader::common::trim_spaces;

pub(super) fn parse_agy_confirmation(body: &str) -> Option<ConfirmationEvidence> {
    // Recorded form (`horizon-core/src/sync/agent_model_switch.rs` & `reader/common.rs`):
    //   `Model set to Gemini 4 Neon`
    let rest = body.strip_prefix("Model set to ")?;
    let trimmed = trim_spaces(rest).trim_end_matches('.');
    if let Some(info) = parse_parenthesized_effort_model(trimmed) {
        return Some(ConfirmationEvidence::ModelAndEffort {
            model: info.model,
            effort: info.effort,
        });
    }
    let model = sanitize_bounded(trimmed, MAX_MODEL_NAME_BYTES);
    (!model.is_empty()).then_some(ConfirmationEvidence::ModelClearingEffort(model))
}

pub(super) fn parse_agy_status_line(line: &str) -> Option<ModelInfo> {
    // Recorded status forms (`c18-agy.txt`, `c18-agy-draft.txt`, `c20-agy-layout.txt`,
    // `c22-agy-tip-interrupted.txt`):
    // `? for shortcuts    plan · Gemini 4 Neon · high · AI Credits: 100`
    // `? for shortcuts    auto · Gemini 4 Neon · high · AI Credits: 13811`
    let t = trim_spaces(line);
    if !t.contains(" · ") {
        return None;
    }
    let segments: Vec<&str> = after_agy_footer_hint(t)
        .split('·')
        .map(trim_spaces)
        .filter(|s| !s.is_empty())
        .collect();
    if segments.len() < 2 {
        return None;
    }
    let mut model: Option<String> = None;
    let mut effort: Option<String> = None;
    for seg in segments {
        let lower = seg.to_lowercase();
        if matches!(lower.as_str(), "plan" | "auto" | "ask" | "fast")
            || lower.starts_with("ai credits")
            || lower.contains("shortcuts")
            // The count of waiting agents or running work and its key or
            // command. A narrow terminal shows them without the model.
            || lower.starts_with('⚑')
            || lower.starts_with("alt+")
            || lower.starts_with('/')
            || is_agy_footer_count(&lower)
        {
            continue;
        }
        if is_effort_word(&lower) {
            effort = Some(sanitize_bounded(seg, MAX_EFFORT_BYTES));
        } else if model.is_none() {
            model = Some(sanitize_bounded(seg, MAX_MODEL_NAME_BYTES));
        }
    }
    model.filter(|m| !m.is_empty()).map(|m| ModelInfo { model: m, effort })
}

fn is_agy_footer_count(lower: &str) -> bool {
    let Some((count, noun)) = lower.split_once(' ') else {
        return false;
    };
    !count.is_empty()
        && count.bytes().all(|b| b.is_ascii_digit())
        && matches!(
            trim_spaces(noun),
            "subagent" | "subagents" | "task" | "tasks" | "task(s)"
        )
}
