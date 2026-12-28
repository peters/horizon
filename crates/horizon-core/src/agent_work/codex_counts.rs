//! Decides which Codex `token_count` events belong to the session of the transcript.
//!
//! A Codex session or helper can continue from another session. Codex then writes copies of the
//! records of that session in one burst, within [`CODEX_COPY_WINDOW_MS`] of the first `session_meta`
//! line. Codex also writes a `token_count` that only repeats the newest total, for example before the
//! first own request ends. Such an event still has the last request of the other session, so the
//! first total of a file counts only after an own answer, reasoning record or tool call.

use serde_json::Value;

use super::context_use::record_time_ms;
use super::session_tokens::codex_usage;

/// The burst of copies takes about 100 ms, with new times. No request ends this soon after the start
/// of a session, so a record in this time belongs to the other session.
const CODEX_COPY_WINDOW_MS: u64 = 1_000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct CodexOwnCounts {
    /// End of the time in which records are copies, from the first `session_meta` record.
    copied_until_ms: Option<u64>,
    /// The newest running total in the file, also from copied records and repeats.
    newest_total: Option<u64>,
    /// The session wrote an own output, so a request of its own can have ended.
    has_own_output: bool,
}

impl CodexOwnCounts {
    /// Whether a `session_meta` line can still set the start time.
    pub(super) const fn wants_start(&self) -> bool {
        self.copied_until_ms.is_none()
    }

    /// Whether an own output can still change the result. After a total in the file, only a new total
    /// is an own request.
    pub(super) fn wants_output_line(&self, line: &[u8]) -> bool {
        let holds = |needle: &[u8]| line.windows(needle.len()).any(|w| w == needle);
        !self.has_own_output
            && self.newest_total.is_none()
            && (holds(b"\"response_item\"") || holds(b"\"item_completed\""))
    }

    /// Only the first `session_meta` record counts: a copied session brings its own record with it.
    pub(super) fn apply_session_start(&mut self, start_ms: Option<u64>) {
        self.copied_until_ms
            .get_or_insert_with(|| start_ms.map_or(0, |start| start.saturating_add(CODEX_COPY_WINDOW_MS)));
    }

    /// Notes a `response_item` record or an `item_completed` event of the session itself. Codex can
    /// write the event before the count of a request and the record after it.
    pub(super) fn apply_output(&mut self, val: &Value) {
        if !self.has_own_output && is_model_output(val) && !self.is_copy(val) {
            self.has_own_output = true;
        }
    }

    /// Notes the running total of a `token_count` event, and tells if a request of the session ended.
    pub(super) fn is_own_request(&mut self, val: &Value) -> bool {
        let Some(total) = codex_usage_total_tokens(val, "/payload/info/total_token_usage").filter(|&total| total > 0)
        else {
            return false;
        };
        let previous = self.newest_total.replace(total);
        !self.is_copy(val) && previous.map_or(self.has_own_output, |previous| previous != total)
    }

    fn is_copy(&self, val: &Value) -> bool {
        record_time_ms(val)
            .zip(self.copied_until_ms)
            .is_some_and(|(at_ms, until_ms)| at_ms < until_ms)
    }
}

/// Total token count of one Codex `total_token_usage` or `last_token_usage` object.
pub(super) fn codex_usage_total_tokens(val: &Value, pointer: &str) -> Option<u64> {
    if let Some(total) = val.pointer(pointer)?.get("total_tokens").and_then(Value::as_u64) {
        return Some(total);
    }
    codex_usage(val, pointer).map(super::tokens::TokenTotals::total)
}

/// An answer, a reasoning record or a tool call. All other kinds are no proof of an answer: input such
/// as the text of a person or the result of a tool, and records that Codex writes before the model
/// answers, such as `ghost_snapshot` or `configuration_update`.
fn is_model_output(val: &Value) -> bool {
    let kind = val.pointer("/payload/type").and_then(Value::as_str);
    match (val.get("type").and_then(Value::as_str), kind) {
        (Some("response_item"), Some("message")) => {
            val.pointer("/payload/role").and_then(Value::as_str) == Some("assistant")
        }
        (
            Some("response_item"),
            Some(
                "reasoning"
                | "function_call"
                | "custom_tool_call"
                | "local_shell_call"
                | "web_search_call"
                | "tool_search_call"
                | "image_generation_call",
            ),
        ) => true,
        (Some("event_msg"), Some("item_completed")) => matches!(
            val.pointer("/payload/item/type").and_then(Value::as_str),
            Some(
                "AgentMessage" | "Reasoning" | "Plan" | "CommandExecution" | "FileChange" | "McpToolCall" | "WebSearch"
            )
        ),
        _ => false,
    }
}
