//! Bounded in-memory agent brief (`Goal`, `Now`, `Result`) extracted from
//! Claude Code, Codex, and Pi `.jsonl` session transcripts off the UI thread.

use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use horizon_sync_protocol::sanitize_brief_field;
use serde_json::Value;

use crate::util::truncate_chars;

/// Maximum number of lines inspected at the head of a transcript for `goal`.
pub const MAX_BRIEF_HEAD_LINES: usize = 64;

/// Maximum number of bytes inspected at the head of a transcript for `goal`.
pub const MAX_BRIEF_HEAD_BYTES: u64 = 64 * 1024;

/// Maximum number of characters kept from a command or query tool target.
const MAX_TOOL_TARGET_CHARS: usize = 40;

/// In-memory one-line summary of an agent session (`Goal`, `Now`, `Result`).
/// Never persisted to `WorkStore` or any new file on disk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct AgentBrief {
    pub goal: String,
    pub now: String,
    pub result: String,
}

impl AgentBrief {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.goal.is_empty() && self.now.is_empty() && self.result.is_empty()
    }
}

/// Per-file incremental brief state held next to `JsonlGitScanState` inside
/// `SessionFactsCache`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct JsonlBriefState {
    pub(super) head_scanned: bool,
    pub(super) goal: String,
    pub(super) now: String,
    pub(super) result: String,
    pub(super) last_assistant_text: String,
}

impl JsonlBriefState {
    #[must_use]
    pub(super) fn to_brief(&self) -> AgentBrief {
        AgentBrief {
            goal: self.goal.clone(),
            now: self.now.clone(),
            result: self.result.clone(),
        }
    }
}

/// Reads at most [`MAX_BRIEF_HEAD_LINES`] lines and [`MAX_BRIEF_HEAD_BYTES`]
/// bytes from the start of `file` to populate `state.goal` once per session.
pub(super) fn scan_head_goal(file: &mut fs::File, state: &mut JsonlBriefState) {
    if state.head_scanned || !state.goal.is_empty() {
        state.head_scanned = true;
        return;
    }
    if file.seek(SeekFrom::Start(0)).is_err() {
        return;
    }
    let mut reader = BufReader::new(file.take(MAX_BRIEF_HEAD_BYTES));
    let mut line = String::new();
    let mut lines_read = 0usize;
    let mut bytes_read = 0u64;

    while lines_read < MAX_BRIEF_HEAD_LINES {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            break;
        };
        if n == 0 {
            break;
        }
        lines_read += 1;
        bytes_read = bytes_read.saturating_add(u64::try_from(n).unwrap_or(0));
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(goal) = extract_goal_from_value(&val) {
            state.goal = goal;
            state.head_scanned = true;
            return;
        }
    }

    if lines_read >= MAX_BRIEF_HEAD_LINES || bytes_read >= MAX_BRIEF_HEAD_BYTES {
        state.head_scanned = true;
    }
}

/// Fast pre-filter before JSON decoding during incremental tail scans.
#[must_use]
pub(super) fn line_may_contain_brief(bytes: &[u8]) -> bool {
    if contains_needle(bytes, b"\"api-request-blob\"") || contains_needle(bytes, b"\"data-flow-records\"") {
        return false;
    }
    [
        b"\"assistant\"".as_slice(),
        b"\"user\"",
        b"\"response_item\"",
        b"\"task_started\"",
        b"\"task_complete\"",
        b"\"turn_aborted\"",
        b"\"user_message\"",
        b"\"agent_message\"",
    ]
    .iter()
    .any(|needle| contains_needle(bytes, needle))
}

fn contains_needle(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

/// Applies one decoded JSONL transcript record to `state`.
pub(super) fn apply_jsonl_brief_value(state: &mut JsonlBriefState, val: &Value) {
    if val.get("isSidechain").and_then(Value::as_bool) == Some(true) {
        return;
    }
    match val.get("type").and_then(Value::as_str) {
        Some("user") => apply_claude_user(state, val),
        Some("assistant") => apply_claude_assistant(state, val),
        Some("message") => apply_pi_message(state, val),
        Some("response_item") => apply_codex_response_item(state, val),
        Some("event_msg") => apply_codex_event_msg(state, val),
        _ => {}
    }
}

fn extract_goal_from_value(val: &Value) -> Option<String> {
    if val.get("isSidechain").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    match val.get("type").and_then(Value::as_str)? {
        "user" => {
            if val.get("isMeta").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            let text = extract_claude_user_text(val)?;
            clean_real_user_goal(&text)
        }
        "message" => {
            let msg = val.get("message")?;
            if msg.get("role").and_then(Value::as_str) != Some("user") {
                return None;
            }
            let text = extract_content_text(msg.get("content")?)?;
            clean_real_user_goal(&text)
        }
        "response_item" => {
            let payload = val.get("payload")?;
            if payload.get("type").and_then(Value::as_str) != Some("message")
                || payload.get("role").and_then(Value::as_str) != Some("user")
            {
                return None;
            }
            let text = extract_codex_content_text(payload.get("content")?)?;
            clean_real_user_goal(&text)
        }
        "event_msg" => {
            let payload = val.get("payload")?;
            if payload.get("type").and_then(Value::as_str) != Some("user_message") {
                return None;
            }
            let text = payload.get("message").and_then(Value::as_str)?;
            clean_real_user_goal(text)
        }
        _ => None,
    }
}

fn apply_claude_user(state: &mut JsonlBriefState, val: &Value) {
    if val.get("isMeta").and_then(Value::as_bool) == Some(true) {
        return;
    }
    let Some(text) = extract_claude_user_text(val) else {
        return;
    };
    let Some(goal) = clean_real_user_goal(&text) else {
        return;
    };
    if state.goal.is_empty() && !state.head_scanned {
        state.goal = goal;
    }
    state.result.clear();
    state.now.clear();
}

fn apply_claude_assistant(state: &mut JsonlBriefState, val: &Value) {
    let Some(message) = val.get("message") else {
        return;
    };
    apply_assistant_content(state, message.get("content"));
    match message.get("stop_reason").and_then(Value::as_str) {
        Some("end_turn") => {
            state.result.clone_from(&state.last_assistant_text);
            state.now.clear();
        }
        Some("tool_use") => {
            state.result.clear();
        }
        Some("stop_sequence" | "refusal") => {
            state.now.clear();
        }
        _ => {}
    }
}

fn apply_pi_message(state: &mut JsonlBriefState, val: &Value) {
    let Some(message) = val.get("message") else {
        return;
    };
    match message.get("role").and_then(Value::as_str) {
        Some("user") => {
            if let Some(text) = message.get("content").and_then(extract_content_text)
                && let Some(goal) = clean_real_user_goal(&text)
            {
                if state.goal.is_empty() && !state.head_scanned {
                    state.goal = goal;
                }
                state.result.clear();
                state.now.clear();
            }
        }
        Some("assistant") => {
            apply_assistant_content(state, message.get("content"));
            match message
                .get("stopReason")
                .or_else(|| message.get("stop_reason"))
                .and_then(Value::as_str)
            {
                Some("stop" | "end_turn") => {
                    state.result.clone_from(&state.last_assistant_text);
                    state.now.clear();
                }
                Some("toolUse" | "tool_use") => {
                    state.result.clear();
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn apply_assistant_content(state: &mut JsonlBriefState, content: Option<&Value>) {
    let Some(content) = content else {
        return;
    };
    if let Some(text) = content.as_str() {
        let line = sanitize_first_line(text);
        if !line.is_empty() {
            state.last_assistant_text.clone_from(&line);
            state.now = line;
        }
        return;
    }
    let Some(blocks) = content.as_array() else {
        return;
    };
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    let line = sanitize_first_line(text);
                    if !line.is_empty() {
                        state.last_assistant_text.clone_from(&line);
                        state.now = line;
                    }
                }
            }
            Some("tool_use" | "toolCall") => {
                if let Some(name) = block.get("name").and_then(Value::as_str) {
                    let input = block.get("input").or_else(|| block.get("arguments"));
                    let formatted = format_tool_call(name, input);
                    if !formatted.is_empty() {
                        state.now = formatted;
                    }
                }
            }
            _ => {}
        }
    }
}

fn apply_codex_response_item(state: &mut JsonlBriefState, val: &Value) {
    let Some(payload) = val.get("payload") else {
        return;
    };
    match payload.get("type").and_then(Value::as_str) {
        Some("message") => match payload.get("role").and_then(Value::as_str) {
            Some("user") => {
                if let Some(text) = payload.get("content").and_then(extract_codex_content_text)
                    && let Some(goal) = clean_real_user_goal(&text)
                {
                    if state.goal.is_empty() && !state.head_scanned {
                        state.goal = goal;
                    }
                    state.result.clear();
                    state.now.clear();
                }
            }
            Some("assistant") => {
                if let Some(text) = payload.get("content").and_then(extract_codex_content_text) {
                    let line = sanitize_first_line(&text);
                    if !line.is_empty() {
                        state.last_assistant_text.clone_from(&line);
                        state.now = line;
                    }
                }
            }
            _ => {}
        },
        Some("function_call") => {
            if let Some(name) = payload.get("name").and_then(Value::as_str) {
                let parsed = payload.get("arguments").and_then(|v| match v {
                    Value::String(s) => serde_json::from_str::<Value>(s).ok(),
                    Value::Object(_) => Some(v.clone()),
                    _ => None,
                });
                let formatted = format_tool_call(name, parsed.as_ref());
                if !formatted.is_empty() {
                    state.now = formatted;
                    state.result.clear();
                }
            }
        }
        Some("custom_tool_call") => {
            if let Some(name) = payload.get("name").and_then(Value::as_str) {
                let formatted = format_tool_call(name, payload.get("input"));
                if !formatted.is_empty() {
                    state.now = formatted;
                    state.result.clear();
                }
            }
        }
        _ => {}
    }
}

fn apply_codex_event_msg(state: &mut JsonlBriefState, val: &Value) {
    let Some(payload) = val.get("payload") else {
        return;
    };
    match payload.get("type").and_then(Value::as_str) {
        Some("task_started") => {
            state.result.clear();
            state.now.clear();
        }
        Some("task_complete") => {
            let last = payload
                .get("last_agent_message")
                .and_then(Value::as_str)
                .map(sanitize_first_line)
                .filter(|s| !s.is_empty());
            if let Some(text) = last {
                state.result = text;
            } else {
                state.result.clone_from(&state.last_assistant_text);
            }
            state.now.clear();
        }
        Some("turn_aborted" | "error") => {
            state.now.clear();
        }
        Some("user_message") => {
            if let Some(text) = payload.get("message").and_then(Value::as_str)
                && let Some(goal) = clean_real_user_goal(text)
            {
                if state.goal.is_empty() && !state.head_scanned {
                    state.goal = goal;
                }
                state.result.clear();
                state.now.clear();
            }
        }
        Some("agent_message") => {
            if let Some(text) = payload.get("message").and_then(Value::as_str) {
                let line = sanitize_first_line(text);
                if !line.is_empty() {
                    state.last_assistant_text.clone_from(&line);
                    state.now = line;
                }
            }
        }
        _ => {}
    }
}

fn extract_claude_user_text(val: &Value) -> Option<String> {
    let content = val.get("message")?.get("content")?;
    extract_content_text(content)
}

fn extract_content_text(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => Some(s.clone()),
        Value::Array(blocks) => blocks.iter().find_map(|block| {
            if block.get("type").and_then(Value::as_str) == Some("text") {
                block.get("text").and_then(Value::as_str).map(str::to_owned)
            } else {
                None
            }
        }),
        _ => None,
    }
}

fn extract_codex_content_text(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => Some(s.clone()),
        Value::Array(blocks) => blocks.iter().find_map(|block| {
            let btype = block.get("type").and_then(Value::as_str);
            if matches!(btype, Some("input_text" | "output_text" | "text")) {
                let text = block.get("text").and_then(Value::as_str)?;
                if !is_wrapper_text(text) {
                    return Some(text.to_owned());
                }
            }
            None
        }),
        _ => None,
    }
}

fn is_wrapper_text(raw: &str) -> bool {
    let trimmed = raw.trim_start();
    trimmed.is_empty()
        || trimmed.starts_with("<command-")
        || trimmed.starts_with("<local-command")
        || trimmed.starts_with("<environment_context")
        || trimmed.starts_with("<system-reminder")
        || trimmed.starts_with("<INSTRUCTIONS")
        || trimmed.starts_with("# AGENTS.md")
}

fn clean_real_user_goal(raw: &str) -> Option<String> {
    if is_wrapper_text(raw) {
        return None;
    }
    let cleaned = sanitize_brief_field(raw);
    (!cleaned.is_empty()).then_some(cleaned)
}

fn sanitize_first_line(raw: &str) -> String {
    let line = raw.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("");
    sanitize_brief_field(line)
}

fn format_tool_call(name: &str, input: Option<&Value>) -> String {
    let tool = sanitize_brief_field(name);
    if tool.is_empty() {
        return String::new();
    }
    let target = input.and_then(extract_short_tool_target);
    match target {
        Some(target) if !target.is_empty() => sanitize_brief_field(&format!("{tool} {target}")),
        _ => tool,
    }
}

fn extract_short_tool_target(input: &Value) -> Option<String> {
    if let Some(obj) = input.as_object() {
        for key in ["file_path", "path", "target_file", "notebook_path"] {
            if let Some(raw) = obj.get(key).and_then(Value::as_str)
                && let Some(base) = path_basename(raw)
            {
                return Some(base);
            }
        }
        for key in ["command", "cmd", "pattern", "query"] {
            if let Some(raw) = obj.get(key).and_then(Value::as_str) {
                let first = sanitize_first_line(raw);
                if !first.is_empty() {
                    return Some(truncate_chars(&first, MAX_TOOL_TARGET_CHARS).into_owned());
                }
            }
        }
        return None;
    }
    if let Some(raw) = input.as_str() {
        for line in raw.lines().take(16) {
            let trimmed = line.trim();
            for prefix in ["*** Update File: ", "*** Add File: ", "*** Delete File: "] {
                if let Some(path) = trimmed.strip_prefix(prefix)
                    && let Some(base) = path_basename(path)
                {
                    return Some(base);
                }
            }
        }
    }
    None
}

fn path_basename(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let name = Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(trimmed);
    let cleaned = sanitize_brief_field(name);
    (!cleaned.is_empty()).then_some(cleaned)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use horizon_sync_protocol::{MAX_BRIEF_BYTES, MAX_BRIEF_CHARS};
    use tempfile::NamedTempFile;

    use crate::agent_work::repository::{JsonlGitScanState, scan_jsonl_facts_and_brief};

    #[test]
    fn claude_fixture_skips_meta_sidechain_and_wrappers_extracts_tool_and_result() {
        let mut file = NamedTempFile::new().expect("temp file");
        let lines = [
            r#"{"type":"user","isMeta":true,"message":{"content":"meta prompt"}}"#,
            r#"{"type":"user","isSidechain":true,"message":{"content":"sidechain prompt"}}"#,
            r#"{"type":"user","message":{"content":"<command-name>/clear</command-name>"}}"#,
            r#"{"type":"user","message":{"content":"<local-command-stdout>cleared</local-command-stdout>"}}"#,
            r#"{"type":"user","message":{"content":"\u001b[32mAdd agent brief\u001b[0m to sync catalog"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"internal"},{"type":"tool_use","name":"Edit","input":{"file_path":"/repo/crates/horizon-ui/src/app/sync/catalog.rs","old_string":"secret file content","new_string":"more secret content"}}],"stop_reason":"tool_use"}}"#,
        ];
        for line in lines {
            writeln!(file, "{line}").expect("write");
        }
        file.flush().expect("flush");

        let mut state = JsonlGitScanState::default();
        let (_, brief) = scan_jsonl_facts_and_brief(file.path(), &mut state).expect("scan 1");
        assert_eq!(brief.goal, "Add agent brief to sync catalog");
        assert_eq!(brief.now, "Edit catalog.rs");
        assert_eq!(brief.result, "");

        // Append a Bash tool call with a long command: truncated to 40 chars, no file contents.
        writeln!(
            file,
            r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"Bash","input":{{"command":"cargo nextest run -p horizon-sync-protocol -p horizon-hub -- sync"}}}}],"stop_reason":"tool_use"}}}}"#
        )
        .expect("write bash");
        file.flush().expect("flush");

        let (_, brief) = scan_jsonl_facts_and_brief(file.path(), &mut state).expect("scan 2");
        assert_eq!(brief.goal, "Add agent brief to sync catalog");
        assert_eq!(brief.now, "Bash cargo nextest run -p horizon-sync-proto\u{2026}");
        assert_eq!(brief.result, "");

        // Finish the turn with multi-line assistant text containing ANSI and >140 chars.
        let long_reply = format!("\x1b[1m{}\x1b[0m\nSecond line ignored", "passed ".repeat(30));
        let end_line = serde_json::json!({
            "type": "assistant",
            "message": {
                "content": [{ "type": "text", "text": long_reply }],
                "stop_reason": "end_turn"
            }
        });
        writeln!(file, "{end_line}").expect("write end");
        file.flush().expect("flush");

        let (_, brief) = scan_jsonl_facts_and_brief(file.path(), &mut state).expect("scan 3");
        assert_eq!(brief.goal, "Add agent brief to sync catalog");
        assert_eq!(brief.now, "");
        assert!(brief.result.starts_with("passed passed"));
        assert!(brief.result.ends_with('\u{2026}'));
        assert!(brief.result.chars().count() <= MAX_BRIEF_CHARS);
        assert!(brief.result.len() <= MAX_BRIEF_BYTES);
        assert!(!brief.result.contains('\x1b'));
        assert!(!brief.result.contains("Second line"));
    }

    #[test]
    fn codex_fixture_extracts_goal_tool_now_and_task_complete_result() {
        let mut file = NamedTempFile::new().expect("temp file");
        let lines = [
            r#"{"type":"session_meta","payload":{"id":"t1","cwd":"/repo"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>env</environment_context>"}]}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Fix sync brief throttle"}]}}"#,
            r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-1"}}"#,
            r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","input":"*** Begin Patch\n*** Update File: crates/horizon-core/src/sync/publisher.rs\n@@\n-old\n+new\n"}}"#,
        ];
        for line in lines {
            writeln!(file, "{line}").expect("write");
        }
        file.flush().expect("flush");

        let mut state = JsonlGitScanState::default();
        let (_, brief) = scan_jsonl_facts_and_brief(file.path(), &mut state).expect("scan 1");
        assert_eq!(brief.goal, "Fix sync brief throttle");
        assert_eq!(brief.now, "apply_patch publisher.rs");
        assert_eq!(brief.result, "");

        writeln!(
            file,
            r#"{{"type":"event_msg","payload":{{"type":"task_complete","turn_id":"turn-1","last_agent_message":"Throttle added and verified.\nMore detail on line 2."}}}}"#
        )
        .expect("write complete");
        file.flush().expect("flush");

        let (_, brief) = scan_jsonl_facts_and_brief(file.path(), &mut state).expect("scan 2");
        assert_eq!(brief.goal, "Fix sync brief throttle");
        assert_eq!(brief.now, "");
        assert_eq!(brief.result, "Throttle added and verified.");
    }
}
