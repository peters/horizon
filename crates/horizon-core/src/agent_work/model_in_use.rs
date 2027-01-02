//! The model and the effort level that an agent used for its last request, read from the agent's own transcript.
//!
//! Claude Code writes an `api-request` record with the model and `output_config.effort` of each request of the
//! main conversation, Codex writes a `turn_context` record with the model and effort of each turn, and Pi writes
//! `model_change` (`provider` and `modelId`) and `thinking_level_change` (`thinkingLevel`) records at session
//! start and on each change. Agy gives the ID of each completed planner response. Grok gives the model and
//! effort of each assistant message. The session scan ignores side queries and subagent records.

use horizon_sync_protocol::{is_valid_agent_effort, is_valid_agent_model_id};
use serde_json::Value;

/// The model ID and the effort level of the last request of an agent; the effort is empty when the record has none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentModelInUse {
    pub model: String,
    pub effort: String,
}

/// Whether a transcript line can hold a model record, so other lines are not parsed for it.
pub(super) fn line_may_name_model(bytes: &[u8]) -> bool {
    [
        b"api-request".as_slice(),
        b"turn_context",
        b"model_change",
        b"thinking_level_change",
    ]
    .iter()
    .any(|needle| bytes.windows(needle.len()).any(|w| w == *needle))
}

/// Apply one parsed transcript record to `current` when it names a model or thinking level.
pub(super) fn apply_model_record(current: &mut Option<AgentModelInUse>, val: &Value) {
    match val.get("type").and_then(Value::as_str) {
        Some("model_change") => {
            let Some(provider) = val
                .get("provider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return;
            };
            let Some(model_id) = val
                .get("modelId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return;
            };
            let full = format!("{provider}/{model_id}");
            if !is_valid_agent_model_id(&full) {
                return;
            }
            let kept_effort = current.as_ref().map(|c| c.effort.clone()).unwrap_or_default();
            *current = Some(AgentModelInUse {
                model: full,
                effort: kept_effort,
            });
        }
        Some("thinking_level_change") => {
            let Some(effort) = val
                .get("thinkingLevel")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
                .filter(|e| is_valid_agent_effort(e))
            else {
                return;
            };
            if let Some(existing) = current.as_mut().filter(|c| !c.model.is_empty()) {
                existing.effort = effort;
            }
        }
        _ => {
            if let Some(next) = model_record(val) {
                *current = Some(next);
            }
        }
    }
}

/// The model in use after one parsed transcript record, or `None` when the record does not name one.
pub(super) fn model_record(val: &Value) -> Option<AgentModelInUse> {
    let (model, effort) = match val.get("type").and_then(Value::as_str)? {
        "api-request" if val.get("querySource").and_then(Value::as_str) == Some("repl_main_thread") => (
            val.pointer("/params/model")?,
            val.pointer("/params/output_config/effort"),
        ),
        "turn_context" => (val.pointer("/payload/model")?, val.pointer("/payload/effort")),
        _ => return None,
    };
    AgentModelInUse::from_fields(Some(model), effort)
}

impl AgentModelInUse {
    pub(super) fn from_fields(model: Option<&Value>, effort: Option<&Value>) -> Option<Self> {
        let model = model?.as_str().filter(|m| is_valid_agent_model_id(m))?;
        let effort = effort
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase)
            .filter(|e| is_valid_agent_effort(e))
            .unwrap_or_default();
        Some(Self {
            model: model.to_owned(),
            effort,
        })
    }

    pub(super) fn agy(value: &Value) -> Option<Self> {
        let id = value.get("model")?.as_str().filter(|id| is_valid_agent_model_id(id))?;
        let (model, effort) = crate::sync::split_agy_effort(id).unwrap_or((id, ""));
        Some(Self {
            model: model.to_owned(),
            effort: effort.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn claude_main_request_and_codex_turn_name_the_model_and_effort() {
        let claude = json!({"type": "api-request", "querySource": "repl_main_thread",
            "params": {"model": "claude-opus-5-5", "output_config": {"effort": "High"}}});
        assert_eq!(
            model_record(&claude),
            Some(AgentModelInUse {
                model: "claude-opus-5-5".into(),
                effort: "high".into()
            })
        );
        let codex = json!({"type": "turn_context", "payload": {"model": "gpt-6.2-astra", "effort": "max"}});
        assert_eq!(
            model_record(&codex),
            Some(AgentModelInUse {
                model: "gpt-6.2-astra".into(),
                effort: "max".into()
            })
        );
        let no_effort = json!({"type": "turn_context", "payload": {"model": "gpt-6.2-mini", "effort": null}});
        assert_eq!(model_record(&no_effort).map(|m| m.effort), Some(String::new()));
    }

    #[test]
    fn side_queries_other_records_and_bad_values_name_no_model() {
        for val in [
            json!({"type": "api-request", "querySource": "agent_title", "params": {"model": "claude-haiku-4-5"}}),
            json!({"type": "api-request", "params": {"model": "claude-haiku-4-5"}}),
            json!({"type": "assistant", "message": {"model": "claude-opus-5-5"}}),
            json!({"type": "turn_context", "payload": {"model": "gpt 6\nx"}}),
            json!({"type": "turn_context", "payload": {"model": "m".repeat(97)}}),
            json!({"type": "turn_context", "payload": {"model": ""}}),
        ] {
            assert_eq!(model_record(&val), None, "{val}");
        }
        let bad_effort = json!({"type": "turn_context", "payload": {"model": "gpt-6.2-mini", "effort": "very high"}});
        assert_eq!(model_record(&bad_effort).map(|m| m.effort), Some(String::new()));
        assert!(line_may_name_model(br#"{"type":"turn_context"}"#));
        assert!(line_may_name_model(br#"{"type":"model_change"}"#));
        assert!(line_may_name_model(br#"{"type":"thinking_level_change"}"#));
        assert!(!line_may_name_model(br#"{"type":"assistant"}"#));
    }

    #[test]
    fn pi_model_and_thinking_change_records_track_provider_model_and_level() {
        let mut current = None;
        // Thinking change before any model is ignored so model is never empty.
        apply_model_record(
            &mut current,
            &json!({"type": "thinking_level_change", "thinkingLevel": "high"}),
        );
        assert_eq!(current, None);

        apply_model_record(
            &mut current,
            &json!({"type": "model_change", "provider": "demo-pool", "modelId": "sample-v4"}),
        );
        assert_eq!(
            current,
            Some(AgentModelInUse {
                model: "demo-pool/sample-v4".into(),
                effort: String::new(),
            })
        );

        apply_model_record(
            &mut current,
            &json!({"type": "thinking_level_change", "thinkingLevel": "XHigh"}),
        );
        assert_eq!(
            current,
            Some(AgentModelInUse {
                model: "demo-pool/sample-v4".into(),
                effort: "xhigh".into(),
            })
        );

        // Switching model preserves effort until a newer thinking_level_change updates it; bad records are ignored.
        apply_model_record(
            &mut current,
            &json!({"type": "model_change", "provider": "other-pool", "modelId": "sample-small"}),
        );
        assert_eq!(
            current,
            Some(AgentModelInUse {
                model: "other-pool/sample-small".into(),
                effort: "xhigh".into(),
            })
        );
        apply_model_record(
            &mut current,
            &json!({"type": "model_change", "provider": "--bad", "modelId": "x"}),
        );
        apply_model_record(
            &mut current,
            &json!({"type": "thinking_level_change", "thinkingLevel": "bad level"}),
        );
        assert_eq!(
            current,
            Some(AgentModelInUse {
                model: "other-pool/sample-small".into(),
                effort: "xhigh".into(),
            })
        );
    }
}
