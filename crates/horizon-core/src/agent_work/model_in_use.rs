//! The model and the effort level that an agent used for its last request, read from the agent's own transcript.
//!
//! Claude Code writes an `api-request` record with the model and `output_config.effort` of each request of the
//! main conversation, and Codex writes a `turn_context` record with the model and effort of each turn. Only those
//! records count, so a side query or a subagent with another model does not change the value.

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
    [b"api-request".as_slice(), b"turn_context"]
        .iter()
        .any(|needle| bytes.windows(needle.len()).any(|w| w == *needle))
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
    let model = model.as_str().filter(|m| is_valid_agent_model_id(m))?;
    let effort = effort
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .filter(|e| is_valid_agent_effort(e))
        .unwrap_or_default();
    Some(AgentModelInUse {
        model: model.to_owned(),
        effort,
    })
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
        assert!(!line_may_name_model(br#"{"type":"assistant"}"#));
    }
}
