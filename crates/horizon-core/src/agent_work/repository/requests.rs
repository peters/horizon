//! Model and context fields in the request records of each session format.

use serde_json::Value;

use super::super::context_use::{
    apply_codex_compaction, apply_context_record, line_may_hold_context, oversized_line_is_codex_compaction,
};
use super::super::model_in_use::{apply_model_record, line_may_name_model};
use super::{AgentContextUse, AgentModelInUse, JsonlGitScanState, PanelKind};

impl JsonlGitScanState {
    pub(super) fn may_hold_request(&self, bytes: &[u8]) -> bool {
        let has = |needle: &[u8]| bytes.windows(needle.len()).any(|part| part == needle);
        match self.kind {
            PanelKind::Agy => has(b"PLANNER_RESPONSE") || has(b"CHECKPOINT"),
            PanelKind::Grok => has(b"\"model_id\""),
            PanelKind::Pi => line_may_name_model(bytes) || has(b"\"usage\"") || has(b"\"compaction\""),
            _ => line_may_name_model(bytes) || line_may_hold_context(bytes),
        }
    }

    pub(super) fn apply_request(&mut self, value: &Value) {
        let record = value.get("type").and_then(Value::as_str);
        match self.kind {
            PanelKind::Agy => self.agy_request(record, value),
            PanelKind::Pi => self.pi_request(record, value),
            PanelKind::Grok => {
                if record == Some("assistant")
                    && let Some(model) =
                        AgentModelInUse::from_fields(value.get("model_id"), value.get("reasoning_effort"))
                {
                    self.facts.model_in_use = Some(model);
                }
            }
            _ => {
                apply_model_record(&mut self.facts.model_in_use, value);
                apply_context_record(&mut self.facts.context_use, &mut self.compactions, value);
                self.facts.compaction_pace = self.compactions.pace();
            }
        }
    }

    fn agy_request(&mut self, record: Option<&str>, value: &Value) {
        if value.get("status").and_then(Value::as_str) != Some("DONE") {
            return;
        }
        match (record, value.get("source").and_then(Value::as_str)) {
            (Some("PLANNER_RESPONSE"), Some("MODEL")) => {
                if let Some(model) = AgentModelInUse::agy(value) {
                    self.facts.model_in_use = Some(model);
                }
                if let Some(context) = AgentContextUse::from_input_parts(value, &["input_tokens", "cache_read_tokens"])
                {
                    self.facts.context_use = Some(context);
                }
            }
            // The token counts here belong to the summary request, before the next turn.
            (Some("CHECKPOINT"), Some("SYSTEM")) => self.facts.context_use = None,
            _ => {}
        }
    }

    fn pi_request(&mut self, record: Option<&str>, value: &Value) {
        match record {
            Some("model_change" | "thinking_level_change") => apply_model_record(&mut self.facts.model_in_use, value),
            Some("compaction") => self.facts.context_use = None,
            Some("message") => {
                if let Some(message) = value.get("message")
                    && message.get("role").and_then(Value::as_str) == Some("assistant")
                    && !matches!(
                        message.get("stopReason").and_then(Value::as_str),
                        Some("error" | "aborted")
                    )
                    && let Some(usage) = message.get("usage")
                    && let Some(context) =
                        AgentContextUse::from_input_parts(usage, &["input", "cacheRead", "cacheWrite"])
                {
                    self.facts.context_use = Some(context);
                }
            }
            _ => {}
        }
    }

    pub(super) fn oversized_request(&mut self, prefix: &[u8]) {
        match self.kind {
            // The type appears before the large summary. Ignore examples inside a message.
            PanelKind::Pi if prefix.starts_with(br#"{"type":"compaction","#) => self.facts.context_use = None,
            PanelKind::Codex | PanelKind::Shell if oversized_line_is_codex_compaction(prefix) => {
                apply_codex_compaction(&mut self.facts.context_use, &mut self.compactions);
                self.facts.compaction_pace = self.compactions.pace();
            }
            _ => {}
        }
    }
}
