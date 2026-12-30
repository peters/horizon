//! Reads the messages that an agent chose to send to the person, from the session log of Claude Code.

use std::sync::Arc;

use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::util::truncate_chars;

const NOTICE_TOOL: &str = "PushNotification";
/// The newest messages of one session that a scan keeps in memory.
const MAX_AGENT_NOTICES: usize = 8;
/// The calls without a result yet that a scan keeps in memory.
const MAX_OPEN_CALLS: usize = 8;
const MAX_NOTICE_CHARS: usize = 1_000;

/// One message that an agent sent to the person with its own notification tool. Never persisted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentNotice {
    /// The ID of the call.
    pub call: String,
    /// The text of the agent, not cleaned.
    pub text: String,
    /// The time of the result of the call, in Unix seconds.
    pub sent_at: u64,
}

/// The messages that the scan of one session log found, with the newest last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct AgentNoticeLog {
    open: Vec<(String, String)>,
    sent: Arc<Vec<AgentNotice>>,
}

impl AgentNoticeLog {
    pub(super) fn notices(&self) -> Arc<Vec<AgentNotice>> {
        Arc::clone(&self.sent)
    }

    /// Whether a line can hold a call of the tool, or the result of a call that is open.
    pub(super) fn wants(&self, line: &[u8]) -> bool {
        let has = |needle: &str| line.windows(needle.len()).any(|window| window == needle.as_bytes());
        has(NOTICE_TOOL) || self.open.iter().any(|(call, _)| has(call))
    }

    pub(super) fn apply(&mut self, record: &Value) {
        let blocks = record.pointer("/message/content").and_then(Value::as_array);
        let blocks = blocks.into_iter().flatten();
        match record.get("type").and_then(Value::as_str) {
            Some("assistant") => blocks.for_each(|block| self.open_call(block)),
            Some("user") => {
                let sent_at = record.get("timestamp").and_then(Value::as_str).and_then(unix_seconds);
                blocks.for_each(|block| self.finish_call(block, sent_at));
            }
            _ => {}
        }
    }

    /// The scan can read the last line of a log two times, so a known call changes nothing.
    fn open_call(&mut self, block: &Value) {
        let text = |field: &str| block.get(field).and_then(Value::as_str);
        if text("type") != Some("tool_use") || text("name") != Some(NOTICE_TOOL) {
            return;
        }
        let (Some(call), Some(message)) = (
            text("id").filter(|id| !id.is_empty()),
            block.pointer("/input/message").and_then(Value::as_str),
        ) else {
            return;
        };
        if self.open.iter().any(|(id, _)| id == call) || self.sent.iter().any(|notice| notice.call == call) {
            return;
        }
        if self.open.len() >= MAX_OPEN_CALLS {
            self.open.remove(0);
        }
        self.open
            .push((call.to_owned(), truncate_chars(message, MAX_NOTICE_CHARS).into()));
    }

    /// A refused or failed call has an error result: the agent sent nothing.
    fn finish_call(&mut self, block: &Value, sent_at: Option<u64>) {
        if block.get("type").and_then(Value::as_str) != Some("tool_result") {
            return;
        }
        let id = block.get("tool_use_id").and_then(Value::as_str);
        let Some(index) = self.open.iter().position(|(call, _)| Some(call.as_str()) == id) else {
            return;
        };
        let (call, text) = self.open.remove(index);
        let failed = block.get("is_error").and_then(Value::as_bool) == Some(true);
        let Some(sent_at) = sent_at.filter(|_| !failed) else {
            return;
        };
        let sent = Arc::make_mut(&mut self.sent);
        if sent.len() >= MAX_AGENT_NOTICES {
            sent.remove(0);
        }
        sent.push(AgentNotice { call, text, sent_at });
    }
}

fn unix_seconds(raw: &str) -> Option<u64> {
    let parsed = OffsetDateTime::parse(raw, &Rfc3339).ok()?;
    u64::try_from(parsed.unix_timestamp()).ok()
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use serde_json::json;
    use tempfile::NamedTempFile;

    use super::super::repository::{JsonlGitScanState, scan_jsonl_session_facts};
    use super::*;

    fn call(id: &str, name: &str, message: &str) -> Value {
        json!({"type": "assistant", "isSidechain": false,
            "message": {"role": "assistant", "stop_reason": "tool_use", "content": [
                {"type": "text", "text": "The build is ready."},
                {"type": "tool_use", "id": id, "name": name, "input": {"message": message, "status": "proactive"}}]}})
    }

    fn result(id: &str, failed: bool) -> Value {
        json!({"type": "user", "isSidechain": false, "timestamp": "2026-04-01T10:00:00.250Z",
            "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": id, "is_error": failed, "content": "Requested."}]}})
    }

    #[test]
    fn a_scan_of_a_growing_log_finds_each_message_one_time_after_its_result() {
        let mut file = NamedTempFile::new().expect("log");
        let mut state = JsonlGitScanState::default();
        let mut add = |record: &Value, end: &str| {
            write!(file, "{record}{end}").expect("write");
            file.flush().expect("flush");
            let scan = scan_jsonl_session_facts(file.path(), &mut state).expect("scan");
            scan.agent_notices
        };
        assert!(add(&call("t1", NOTICE_TOOL, "Approve the login"), "\n").is_empty());
        // The scan reads a last line without its line end now, and again when the log grows.
        let sent = add(&result("t1", false), "");
        let expected = AgentNotice {
            call: "t1".into(),
            text: "Approve the login".into(),
            sent_at: 1_775_037_600,
        };
        assert_eq!(*sent, [expected]);
        assert_eq!(add(&json!({"type": "system"}), "\n"), sent);
    }

    #[test]
    fn a_failed_call_a_subagent_and_other_records_give_no_message() {
        let mut state = AgentNoticeLog::default();
        state.apply(&call("t1", NOTICE_TOOL, "Refused"));
        state.apply(&result("t1", true));
        state.apply(&call("t2", "Bash", "Not a message"));
        state.apply(&result("t2", false));
        state.apply(&result("t3", false));
        let mut copy = call("t4", NOTICE_TOOL, "A copy of a request");
        copy["type"] = json!("api-request-blob");
        state.apply(&copy);
        state.apply(&result("t4", false));
        let mut without_time = result("t5", false);
        without_time["timestamp"] = Value::Null;
        state.apply(&call("t5", NOTICE_TOOL, "No time"));
        state.apply(&without_time);
        assert!(state.notices().is_empty() && state.open.is_empty());

        let mut file = NamedTempFile::new().expect("log");
        for mut record in [call("t6", NOTICE_TOOL, "From a subagent"), result("t6", false)] {
            record["isSidechain"] = json!(true);
            writeln!(file, "{record}").expect("write");
        }
        let scan = scan_jsonl_session_facts(file.path(), &mut JsonlGitScanState::default()).expect("scan");
        assert!(scan.agent_notices.is_empty());
    }

    #[test]
    fn the_log_keeps_only_the_newest_messages_and_open_calls() {
        let mut log = AgentNoticeLog::default();
        for index in 0..=MAX_AGENT_NOTICES {
            let id = format!("t{index}");
            log.apply(&call(&id, NOTICE_TOOL, &"x".repeat(MAX_NOTICE_CHARS * 2)));
            log.apply(&result(&id, false));
        }
        let sent = log.notices();
        assert_eq!((sent.len(), sent[0].call.as_str()), (MAX_AGENT_NOTICES, "t1"));
        assert!(sent[0].text.chars().count() <= MAX_NOTICE_CHARS + 1);
        for index in 0..=MAX_OPEN_CALLS {
            log.apply(&call(&format!("open{index}"), NOTICE_TOOL, "Waits"));
        }
        assert_eq!((log.open.len(), log.open[0].0.as_str()), (MAX_OPEN_CALLS, "open1"));
        assert!(log.wants(b"{\"tool_use_id\":\"open1\"}") && !log.wants(b"{\"tool_use_id\":\"t1\"}"));
    }
}
