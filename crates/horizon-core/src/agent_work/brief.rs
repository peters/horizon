//! Bounded in-memory agent brief (`Goal`, `Now`, `Result`) extracted from
//! Claude Code, Codex, Pi, and Agy `.jsonl` session transcripts off the UI thread.

mod agy;

use std::borrow::Cow;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use horizon_conversation::LaneLog;
use horizon_sync_protocol::sanitize_brief_field;
use serde_json::Value;

use super::person_text::person_text;
use super::prompt_detail::{
    OversizedLineAction, PendingPromptCalls, PromptDetail, extract_prompt_detail_from_local_shell,
    extract_prompt_detail_from_tool_call, inspect_oversized_jsonl_prefix,
};
use crate::util::truncate_chars;

/// Maximum number of lines inspected at the head of a transcript for `goal`.
pub const MAX_BRIEF_HEAD_LINES: usize = 64;

/// Maximum total number of bytes inspected at the head of a transcript for `goal`.
pub const MAX_BRIEF_HEAD_BYTES: u64 = 1024 * 1024;

/// Maximum length of a single line buffered during the head scan for `goal`.
/// Longer lines are skipped whole without aborting the head scan.
pub const MAX_BRIEF_HEAD_LINE_BYTES: usize = 512 * 1024;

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
    pub(super) pending_prompts: PendingPromptCalls,
    pub(super) lanes: LaneLog,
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

    #[must_use]
    pub(super) fn prompt_detail_for(&self, preferred_id: Option<&str>) -> Option<PromptDetail> {
        self.pending_prompts.published_for(preferred_id)
    }

    #[cfg(test)]
    pub(super) fn mark_pending_prompts_unknown(&mut self) {
        self.pending_prompts.mark_unknown();
    }

    pub(super) fn apply_oversized_jsonl_prefix(&mut self, prefix: &[u8]) {
        match inspect_oversized_jsonl_prefix(prefix) {
            OversizedLineAction::Ignore => {}
            OversizedLineAction::CompleteToolCalls(ids) => {
                for id in ids {
                    self.pending_prompts.complete(Some(&id));
                }
            }
            OversizedLineAction::MarkUnknown => {
                self.pending_prompts.mark_unknown();
            }
        }
    }

    fn begin_turn(&mut self) {
        self.result.clear();
        self.now.clear();
        self.last_assistant_text.clear();
        self.pending_prompts.clear();
    }

    fn begin_person_turn(&mut self, goal: String) {
        if self.goal.is_empty() && !self.head_scanned {
            self.goal = goal;
        }
        self.begin_turn();
        self.lanes.person_message();
    }

    fn apply_agent_text(&mut self, text: &str) {
        self.lanes.agent_message(text);
        let line = sanitize_first_line(text);
        if !line.is_empty() {
            self.last_assistant_text.clone_from(&line);
            self.now = line;
        }
    }
}

/// Reads at most [`MAX_BRIEF_HEAD_LINES`] lines and [`MAX_BRIEF_HEAD_BYTES`]
/// bytes from the start of `file` to populate `state.goal` once per session,
/// skipping any single line longer than [`MAX_BRIEF_HEAD_LINE_BYTES`].
pub(super) fn scan_head_goal(file: &mut fs::File, state: &mut JsonlBriefState) {
    if state.head_scanned || !state.goal.is_empty() {
        state.head_scanned = true;
        return;
    }
    if file.seek(SeekFrom::Start(0)).is_err() {
        return;
    }
    let mut bounded = file.take(MAX_BRIEF_HEAD_BYTES);
    let mut chunk = [0u8; 8192];
    let mut line_buf: Vec<u8> = Vec::new();
    let mut oversized = false;
    let mut lines_read = 0usize;
    let mut bytes_read = 0u64;

    'outer: loop {
        match bounded.read(&mut chunk) {
            Ok(0) => {
                if !oversized
                    && !line_buf.is_empty()
                    && bounded.limit() > 0
                    && let Some(goal) = extract_goal_from_bytes(&line_buf)
                {
                    state.goal = goal;
                    state.head_scanned = true;
                    return;
                }
                break;
            }
            Ok(n) => {
                for piece in chunk[..n].split_inclusive(|&b| b == b'\n') {
                    bytes_read = bytes_read.saturating_add(u64::try_from(piece.len()).unwrap_or(0));
                    if let Some(body) = piece.strip_suffix(b"\n") {
                        lines_read += 1;
                        if !oversized {
                            let goal = if line_buf.is_empty() {
                                (body.len() <= MAX_BRIEF_HEAD_LINE_BYTES)
                                    .then(|| extract_goal_from_bytes(body))
                                    .flatten()
                            } else if line_buf.len() + body.len() <= MAX_BRIEF_HEAD_LINE_BYTES {
                                line_buf.extend_from_slice(body);
                                extract_goal_from_bytes(&line_buf)
                            } else {
                                None
                            };
                            if let Some(goal) = goal {
                                state.goal = goal;
                                state.head_scanned = true;
                                return;
                            }
                        }
                        line_buf.clear();
                        oversized = false;
                        if lines_read >= MAX_BRIEF_HEAD_LINES {
                            break 'outer;
                        }
                    } else if !oversized {
                        if line_buf.len() + piece.len() <= MAX_BRIEF_HEAD_LINE_BYTES {
                            line_buf.extend_from_slice(piece);
                        } else {
                            line_buf.clear();
                            oversized = true;
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }

    if lines_read >= MAX_BRIEF_HEAD_LINES || bytes_read >= MAX_BRIEF_HEAD_BYTES {
        state.head_scanned = true;
    }
}

fn extract_goal_from_bytes(raw: &[u8]) -> Option<String> {
    let trimmed = raw.strip_suffix(b"\r").unwrap_or(raw);
    if !contains_needle(trimmed, b"\"user\"")
        && !contains_needle(trimmed, b"\"user_message\"")
        && !contains_needle(trimmed, b"\"USER_INPUT\"")
    {
        return None;
    }
    let text = std::str::from_utf8(trimmed).ok()?.trim();
    if text.is_empty() {
        return None;
    }
    let val = serde_json::from_str::<Value>(text).ok()?;
    extract_goal_from_value(&val)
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
        b"\"toolResult\"",
        b"\"tool\"",
        b"\"response_item\"",
        b"\"task_started\"",
        b"\"task_complete\"",
        b"\"turn_aborted\"",
        b"\"user_message\"",
        b"\"agent_message\"",
        b"\"USER_INPUT\"",
        b"\"PLANNER_RESPONSE\"",
        b"\"ERROR_MESSAGE\"",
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
        Some("USER_INPUT") => agy::apply_user_input(state, val),
        Some("PLANNER_RESPONSE") => agy::apply_planner_response(state, val),
        Some("ERROR_MESSAGE") => agy::apply_error_message(state),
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
            goal_line(&text)
        }
        "message" => {
            let msg = val.get("message")?;
            if msg.get("role").and_then(Value::as_str) != Some("user") {
                return None;
            }
            let text = extract_content_text(msg.get("content")?)?;
            goal_line(&text)
        }
        "response_item" => {
            let payload = val.get("payload")?;
            if payload.get("type").and_then(Value::as_str) != Some("message")
                || payload.get("role").and_then(Value::as_str) != Some("user")
            {
                return None;
            }
            let text = extract_user_content_text(payload.get("content")?, &["input_text", "text"])?;
            goal_line(&text)
        }
        "event_msg" => {
            let payload = val.get("payload")?;
            if payload.get("type").and_then(Value::as_str) != Some("user_message") {
                return None;
            }
            let text = payload.get("message").and_then(Value::as_str)?;
            clean_real_user_goal(text)
        }
        "USER_INPUT" => agy::extract_user_goal(val),
        _ => None,
    }
}

fn apply_claude_user(state: &mut JsonlBriefState, val: &Value) {
    apply_tool_result_blocks(state, val.get("message").and_then(|m| m.get("content")));
    if val.get("isMeta").and_then(Value::as_bool) == Some(true) {
        return;
    }
    let Some(text) = extract_claude_user_text(val) else {
        return;
    };
    let Some(goal) = goal_line(&text) else {
        return;
    };
    state.begin_person_turn(goal);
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
            state.pending_prompts.clear();
        }
        Some("tool_use") => {
            state.result.clear();
        }
        Some("stop_sequence" | "refusal" | "max_tokens") => {
            state.now.clear();
            state.pending_prompts.clear();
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
            apply_tool_result_blocks(state, message.get("content"));
            if let Some(text) = message.get("content").and_then(extract_content_text)
                && let Some(goal) = goal_line(&text)
            {
                state.begin_person_turn(goal);
            }
        }
        Some("toolResult" | "tool") => {
            let id = message
                .get("toolCallId")
                .or_else(|| message.get("tool_call_id"))
                .or_else(|| message.get("tool_use_id"))
                .and_then(Value::as_str);
            state.pending_prompts.complete(id);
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
                    state.pending_prompts.clear();
                }
                Some("toolUse" | "tool_use") => {
                    state.result.clear();
                }
                Some("aborted" | "error" | "length") => {
                    state.now.clear();
                    state.pending_prompts.clear();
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
        state.apply_agent_text(text);
        return;
    }
    let Some(blocks) = content.as_array() else {
        return;
    };
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    state.apply_agent_text(text);
                }
            }
            Some("tool_use" | "toolCall") => {
                if let Some(name) = block.get("name").and_then(Value::as_str) {
                    let input = block.get("input").or_else(|| block.get("arguments"));
                    let formatted = format_tool_call(name, input);
                    if !formatted.is_empty() {
                        state.now = formatted;
                    }
                    let id = block
                        .get("id")
                        .or_else(|| block.get("toolCallId"))
                        .or_else(|| block.get("call_id"))
                        .and_then(Value::as_str);
                    state
                        .pending_prompts
                        .record(id, extract_prompt_detail_from_tool_call(name, input));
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
                if let Some(text) = payload
                    .get("content")
                    .and_then(|c| extract_user_content_text(c, &["input_text", "text"]))
                    && let Some(goal) = goal_line(&text)
                {
                    state.begin_person_turn(goal);
                }
            }
            Some("assistant") => {
                apply_codex_assistant_content(state, payload.get("content"));
                if payload.get("phase").and_then(Value::as_str) == Some("final_answer") {
                    if !state.last_assistant_text.is_empty() {
                        state.result.clone_from(&state.last_assistant_text);
                    }
                    state.now.clear();
                    state.pending_prompts.clear();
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
                let id = payload
                    .get("call_id")
                    .or_else(|| payload.get("id"))
                    .and_then(Value::as_str);
                state
                    .pending_prompts
                    .record(id, extract_prompt_detail_from_tool_call(name, parsed.as_ref()));
            }
        }
        Some("custom_tool_call") => {
            if let Some(name) = payload.get("name").and_then(Value::as_str) {
                let formatted = format_tool_call(name, payload.get("input"));
                if !formatted.is_empty() {
                    state.now = formatted;
                    state.result.clear();
                }
                let id = payload
                    .get("call_id")
                    .or_else(|| payload.get("id"))
                    .and_then(Value::as_str);
                state
                    .pending_prompts
                    .record(id, extract_prompt_detail_from_tool_call(name, payload.get("input")));
            }
        }
        Some("local_shell_call") => {
            if let Some(action) = payload.get("action") {
                let id = payload
                    .get("call_id")
                    .or_else(|| payload.get("id"))
                    .and_then(Value::as_str);
                state
                    .pending_prompts
                    .record(id, extract_prompt_detail_from_local_shell(action));
            }
        }
        Some("function_call_output" | "custom_tool_call_output" | "local_shell_call_output") => {
            let id = payload
                .get("call_id")
                .or_else(|| payload.get("id"))
                .and_then(Value::as_str);
            state.pending_prompts.complete(id);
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
            state.begin_turn();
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
            state.pending_prompts.clear();
        }
        Some("turn_aborted" | "error") => {
            state.now.clear();
            state.pending_prompts.clear();
        }
        Some("user_message") => {
            if let Some(text) = payload.get("message").and_then(Value::as_str)
                && let Some(goal) = clean_real_user_goal(text)
            {
                state.begin_person_turn(goal);
            }
        }
        Some("agent_message") => {
            if let Some(text) = payload.get("message").and_then(Value::as_str) {
                state.apply_agent_text(text);
            }
        }
        _ => {}
    }
}

fn apply_tool_result_blocks(state: &mut JsonlBriefState, content: Option<&Value>) {
    let Some(blocks) = content.and_then(Value::as_array) else {
        return;
    };
    for block in blocks {
        if matches!(
            block.get("type").and_then(Value::as_str),
            Some("tool_result" | "toolResult")
        ) {
            let id = block
                .get("tool_use_id")
                .or_else(|| block.get("toolCallId"))
                .or_else(|| block.get("tool_call_id"))
                .or_else(|| block.get("id"))
                .and_then(Value::as_str);
            state.pending_prompts.complete(id);
        }
    }
}

pub(super) fn extract_claude_user_text(val: &Value) -> Option<String> {
    let content = val.get("message")?.get("content")?;
    extract_content_text(content)
}

fn extract_content_text(content: &Value) -> Option<String> {
    extract_user_content_text(content, &["text"])
}

/// Returns the first person text of a user message: wrapper text is skipped
/// and the tag pair around pasted text is removed.
fn extract_user_content_text(content: &Value, block_types: &[&str]) -> Option<String> {
    match content {
        Value::String(s) => person_text(s).map(Cow::into_owned),
        Value::Array(blocks) => blocks.iter().find_map(|block| {
            let btype = block.get("type").and_then(Value::as_str)?;
            if !block_types.contains(&btype) {
                return None;
            }
            let text = block.get("text").and_then(Value::as_str)?;
            person_text(text).map(Cow::into_owned)
        }),
        _ => None,
    }
}

fn apply_codex_assistant_content(state: &mut JsonlBriefState, content: Option<&Value>) {
    let Some(content) = content else {
        return;
    };
    if let Some(text) = content.as_str() {
        state.apply_agent_text(text);
        return;
    }
    let Some(blocks) = content.as_array() else {
        return;
    };
    for block in blocks {
        if matches!(block.get("type").and_then(Value::as_str), Some("output_text" | "text"))
            && let Some(text) = block.get("text").and_then(Value::as_str)
        {
            state.apply_agent_text(text);
        }
    }
}

/// Sanitizes raw user text to a goal line, or `None` for wrapper text.
fn clean_real_user_goal(raw: &str) -> Option<String> {
    goal_line(&person_text(raw)?)
}

/// Sanitizes text that [`person_text`] already accepted to a goal line.
fn goal_line(text: &str) -> Option<String> {
    let cleaned = sanitize_brief_field(text);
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
        for key in [
            "file_path",
            "path",
            "target_file",
            "notebook_path",
            "Path",
            "AbsolutePath",
        ] {
            if let Some(raw) = obj.get(key).and_then(Value::as_str)
                && let Some(base) = path_basename(raw)
            {
                return Some(base);
            }
        }
        for key in ["command", "cmd", "pattern", "query", "CommandLine"] {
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

    use crate::agent_work::repository::{JsonlGitScanState, scan_jsonl_facts_and_brief, scan_jsonl_session_facts};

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

    const PASTED_TIDE_TABLE: &str = "<pasted_content id=\"e73b\">\nTide tables for North Cove station:\nhigh water at 05:15 with 2.3 meters\nlow water at 11:40 with 0.4 meters\n</pasted_content id=\"e73b\">\n";
    const PASTED_TIDE_GOAL: &str =
        "Tide tables for North Cove station: high water at 05:15 with 2.3 meters low water at 11:40 with 0.4 meters";

    #[test]
    fn claude_pasted_first_message_is_the_goal() {
        for content in [
            serde_json::json!(PASTED_TIDE_TABLE),
            serde_json::json!([{ "type": "text", "text": PASTED_TIDE_TABLE }]),
        ] {
            let mut file = NamedTempFile::new().expect("temp file");
            writeln!(file, r#"{{"type":"permission-mode","permissionMode":"default"}}"#).expect("write mode");
            let pasted = serde_json::json!({ "type": "user", "message": { "role": "user", "content": content } });
            writeln!(file, "{pasted}").expect("write pasted");
            writeln!(
                file,
                r#"{{"type":"user","message":{{"role":"user","content":"Say the word cove. Then stop."}}}}"#
            )
            .expect("write second");
            file.flush().expect("flush");

            let mut state = JsonlGitScanState::default();
            let (_, brief) = scan_jsonl_facts_and_brief(file.path(), &mut state).expect("scan");
            assert_eq!(brief.goal, PASTED_TIDE_GOAL);
        }
    }

    #[test]
    fn claude_pasted_message_starts_a_new_turn() {
        let mut file = NamedTempFile::new().expect("temp file");
        let lines = [
            r#"{"type":"user","message":{"role":"user","content":"Read the buoy log"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Buoy log read"}],"stop_reason":"end_turn"}}"#,
        ];
        for line in lines {
            writeln!(file, "{line}").expect("write");
        }
        file.flush().expect("flush");

        let mut state = JsonlGitScanState::default();
        let (_, brief) = scan_jsonl_facts_and_brief(file.path(), &mut state).expect("scan 1");
        assert_eq!(brief.goal, "Read the buoy log");
        assert_eq!(brief.result, "Buoy log read");

        let pasted = serde_json::json!({ "type": "user", "message": { "role": "user", "content": PASTED_TIDE_TABLE } });
        writeln!(file, "{pasted}").expect("write pasted");
        file.flush().expect("flush");

        let (_, brief) = scan_jsonl_facts_and_brief(file.path(), &mut state).expect("scan 2");
        assert_eq!(brief.goal, "Read the buoy log");
        assert_eq!(brief.result, "", "a pasted message starts a new turn");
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

    #[test]
    fn codex_real_rollout_reads_goal_past_large_developer_lines_and_uses_output_text() {
        let mut file = NamedTempFile::new().expect("temp file");
        let developer_padding = "policy ".repeat(30_000); // ~210 KiB
        let oversized_padding = "blob".repeat(140_000); // ~560 KiB (> 512 KiB single-line cap)
        let lines = [
            serde_json::json!({
                "type": "session_meta",
                "payload": {"id": "rollout-1", "cwd": "/repo"}
            })
            .to_string(),
            serde_json::json!({
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "developer",
                    "content": [{"type": "input_text", "text": developer_padding}]
                }
            })
            .to_string(),
            serde_json::json!({
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "developer",
                    "content": [{"type": "input_text", "text": oversized_padding}]
                }
            })
            .to_string(),
            serde_json::json!({
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [
                        {"type": "input_text", "text": "<permissions instructions>workspace-write</permissions instructions>"},
                        {"type": "input_text", "text": "<environment_context><cwd>/repo</cwd></environment_context>"},
                        {"type": "input_text", "text": "Fix Codex head goal scanning"}
                    ]
                }
            })
            .to_string(),
            serde_json::json!({
                "type": "response_item",
                "payload": {
                    "type": "function_call",
                    "name": "exec_command",
                    "arguments": "{\"cmd\":\"cargo nextest run -p horizon-core\"}"
                }
            })
            .to_string(),
        ];
        for line in lines {
            writeln!(file, "{line}").expect("write");
        }
        file.flush().expect("flush");

        let mut state = JsonlGitScanState::default();
        let (_, brief) = scan_jsonl_facts_and_brief(file.path(), &mut state).expect("scan 1");
        assert_eq!(brief.goal, "Fix Codex head goal scanning");
        assert_eq!(brief.now, "exec_command cargo nextest run -p horizon-core");
        assert_eq!(brief.result, "");

        // Assistant output_text updates Now while working (no agent_message event).
        writeln!(
            file,
            "{}",
            serde_json::json!({
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "assistant",
                    "phase": "commentary",
                    "content": [{"type": "output_text", "text": "Updating brief head reader.\nDetails on line 2."}]
                }
            })
        )
        .expect("write commentary");
        file.flush().expect("flush");

        let (_, brief) = scan_jsonl_facts_and_brief(file.path(), &mut state).expect("scan 2");
        assert_eq!(brief.goal, "Fix Codex head goal scanning");
        assert_eq!(brief.now, "Updating brief head reader.");
        assert_eq!(brief.result, "");

        // Final assistant output_text populates Result and clears Now without needing task_complete.
        writeln!(
            file,
            "{}",
            serde_json::json!({
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "assistant",
                    "phase": "final_answer",
                    "content": [{"type": "output_text", "text": "Codex head scan reads past 200 KiB developer lines.\nAll tests pass."}]
                }
            })
        )
        .expect("write final_answer");
        file.flush().expect("flush");

        let (_, brief) = scan_jsonl_facts_and_brief(file.path(), &mut state).expect("scan 3");
        assert_eq!(brief.goal, "Fix Codex head goal scanning");
        assert_eq!(brief.now, "");
        assert_eq!(brief.result, "Codex head scan reads past 200 KiB developer lines.");
    }

    #[test]
    fn the_log_of_each_agent_gives_its_newest_lane() {
        const PLAN: &str = "I start.\\n\\n[lane tide] working | title: Tide report | plan: read; write";
        const MARK: &str = "Read.\\n\\n[lane tide] working | 1 done";
        let claude = |text: &str| {
            format!(r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"{text}"}}]}}}}"#)
        };
        let codex = |text: &str| {
            format!(
                r#"{{"type":"response_item","payload":{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"{text}"}}]}}}}"#
            )
        };
        let pi = |text: &str| {
            format!(
                r#"{{"type":"message","message":{{"role":"assistant","content":[{{"type":"text","text":"{text}"}}]}}}}"#
            )
        };
        let agy = |text: &str| {
            format!(r#"{{"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"{text}"}}"#)
        };
        let person = [
            r#"{"type":"user","message":{"content":"Go on"}}"#,
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"Go on"}}"#,
            r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"Go on"}]}}"#,
            r#"{"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nGo on\n</USER_REQUEST>"}"#,
        ];
        let agents: [&dyn Fn(&str) -> String; 4] = [&claude, &codex, &pi, &agy];
        for (agent, person) in agents.into_iter().zip(person) {
            let mut file = NamedTempFile::new().expect("temp file");
            writeln!(file, "{}\n{person}\n{}", agent(PLAN), agent(MARK)).expect("write");
            file.flush().expect("flush");
            let mut state = JsonlGitScanState::default();
            let lane = scan_jsonl_session_facts(file.path(), &mut state)
                .and_then(|scanned| scanned.lane)
                .expect("lane");
            assert_eq!(lane.title.as_deref(), Some("Tide report"), "{person}");
            assert_eq!((lane.done_count(), lane.step_count(), lane.fresh), (1, 2, true));

            // The plan stays through a long turn without a lane line, and the next message makes it stale.
            for _ in 0..500 {
                writeln!(file, "{}", agent("Still at work.")).expect("write");
            }
            writeln!(file, "{person}").expect("write");
            file.flush().expect("flush");
            let lane = scan_jsonl_session_facts(file.path(), &mut state)
                .and_then(|scanned| scanned.lane)
                .expect("lane");
            assert_eq!((lane.step_count(), lane.fresh), (2, false));
        }
    }

    #[test]
    fn a_subagent_gives_no_lane() {
        let mut file = NamedTempFile::new().expect("temp file");
        writeln!(
            file,
            r#"{{"type":"assistant","isSidechain":true,"message":{{"content":"[lane tide] working | title: Tide"}}}}"#
        )
        .expect("write");
        file.flush().expect("flush");
        let scanned = scan_jsonl_session_facts(file.path(), &mut JsonlGitScanState::default()).expect("scan");
        assert_eq!(scanned.lane, None);
    }

    #[test]
    fn claude_max_tokens_and_pi_non_final_stop_reasons_clear_now_without_setting_result() {
        let mut claude_file = NamedTempFile::new().expect("claude temp file");
        let claude_lines = [
            r#"{"type":"user","message":{"content":"Check stop reasons"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Edit","input":{"file_path":"/repo/src/lib.rs"}}],"stop_reason":"tool_use"}}"#,
        ];
        for line in claude_lines {
            writeln!(claude_file, "{line}").expect("write claude");
        }
        claude_file.flush().expect("flush claude");

        let mut claude_state = JsonlGitScanState::default();
        let (_, brief) = scan_jsonl_facts_and_brief(claude_file.path(), &mut claude_state).expect("claude scan 1");
        assert_eq!(brief.now, "Edit lib.rs");
        assert_eq!(brief.result, "");

        writeln!(
            claude_file,
            r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"Partial output truncated"}}],"stop_reason":"max_tokens"}}}}"#
        )
        .expect("write claude max_tokens");
        claude_file.flush().expect("flush claude max_tokens");

        let (_, brief) = scan_jsonl_facts_and_brief(claude_file.path(), &mut claude_state).expect("claude scan 2");
        assert_eq!(brief.goal, "Check stop reasons");
        assert_eq!(brief.now, "");
        assert_eq!(brief.result, "");

        let mut pi_file = NamedTempFile::new().expect("pi temp file");
        writeln!(
            pi_file,
            r#"{{"type":"message","message":{{"role":"user","content":[{{"type":"text","text":"Run checks on pi"}}]}}}}"#
        )
        .expect("write pi user");
        pi_file.flush().expect("flush pi user");

        let mut pi_state = JsonlGitScanState::default();
        for stop_reason in ["aborted", "error", "length"] {
            writeln!(
                pi_file,
                r#"{{"type":"message","message":{{"role":"assistant","content":[{{"type":"toolCall","name":"read","arguments":{{"path":"/repo/src/brief.rs"}}}}],"stopReason":"toolUse"}}}}"#
            )
            .expect("write pi toolCall");
            pi_file.flush().expect("flush pi toolCall");

            let (_, brief) = scan_jsonl_facts_and_brief(pi_file.path(), &mut pi_state).expect("pi tool scan");
            assert_eq!(brief.now, "read brief.rs");
            assert_eq!(brief.result, "");

            writeln!(
                pi_file,
                r#"{{"type":"message","message":{{"role":"assistant","content":[{{"type":"text","text":"Interrupted reply"}}],"stopReason":"{stop_reason}"}}}}"#
            )
            .expect("write pi stop");
            pi_file.flush().expect("flush pi stop");

            let (_, brief) = scan_jsonl_facts_and_brief(pi_file.path(), &mut pi_state).expect("pi stop scan");
            assert_eq!(brief.goal, "Run checks on pi");
            assert_eq!(brief.now, "");
            assert_eq!(brief.result, "");
        }
    }

    #[test]
    fn new_turn_clears_last_assistant_text_when_turn_ends_without_text() {
        // Claude: turn 1 ends with text, turn 2 has only tool calls and end_turn with no text.
        let mut claude_file = NamedTempFile::new().expect("claude temp file");
        let claude_turn_1 = [
            r#"{"type":"user","message":{"content":"Run tests"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"All tests pass."}],"stop_reason":"end_turn"}}"#,
        ];
        for line in claude_turn_1 {
            writeln!(claude_file, "{line}").expect("write claude turn 1");
        }
        claude_file.flush().expect("flush claude turn 1");

        let mut claude_state = JsonlGitScanState::default();
        let (_, brief) = scan_jsonl_facts_and_brief(claude_file.path(), &mut claude_state).expect("claude scan 1");
        assert_eq!(brief.result, "All tests pass.");
        assert_eq!(brief.now, "");

        let claude_turn_2 = [
            r#"{"type":"user","message":{"content":"Format code"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"cargo fmt"}}],"stop_reason":"tool_use"}}"#,
            r#"{"type":"assistant","message":{"content":[],"stop_reason":"end_turn"}}"#,
        ];
        for line in claude_turn_2 {
            writeln!(claude_file, "{line}").expect("write claude turn 2");
        }
        claude_file.flush().expect("flush claude turn 2");

        let (_, brief) = scan_jsonl_facts_and_brief(claude_file.path(), &mut claude_state).expect("claude scan 2");
        assert_eq!(brief.now, "");
        assert_eq!(brief.result, "");

        // Codex: turn 1 ends with text, turn 2 has only tool calls and task_complete with null last_agent_message.
        let mut codex_file = NamedTempFile::new().expect("codex temp file");
        let codex_turn_1 = [
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Run tests"}]}}"#,
            r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-1"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"All tests pass."}]}}"#,
            r#"{"type":"event_msg","payload":{"type":"task_complete","turn_id":"turn-1","last_agent_message":"All tests pass."}}"#,
        ];
        for line in codex_turn_1 {
            writeln!(codex_file, "{line}").expect("write codex turn 1");
        }
        codex_file.flush().expect("flush codex turn 1");

        let mut codex_state = JsonlGitScanState::default();
        let (_, brief) = scan_jsonl_facts_and_brief(codex_file.path(), &mut codex_state).expect("codex scan 1");
        assert_eq!(brief.result, "All tests pass.");
        assert_eq!(brief.now, "");

        let codex_turn_2 = [
            r#"{"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-2"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cargo fmt\"}"}}"#,
            r#"{"type":"event_msg","payload":{"type":"task_complete","turn_id":"turn-2","last_agent_message":null}}"#,
        ];
        for line in codex_turn_2 {
            writeln!(codex_file, "{line}").expect("write codex turn 2");
        }
        codex_file.flush().expect("flush codex turn 2");

        let (_, brief) = scan_jsonl_facts_and_brief(codex_file.path(), &mut codex_state).expect("codex scan 2");
        assert_eq!(brief.now, "");
        assert_eq!(brief.result, "");

        // Pi: turn 1 ends with text, turn 2 has only tool calls and stop with no text.
        let mut pi_file = NamedTempFile::new().expect("pi temp file");
        let pi_turn_1 = [
            r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"Run tests"}]}}"#,
            r#"{"type":"message","message":{"role":"assistant","content":[{"type":"text","text":"All tests pass."}],"stopReason":"stop"}}"#,
        ];
        for line in pi_turn_1 {
            writeln!(pi_file, "{line}").expect("write pi turn 1");
        }
        pi_file.flush().expect("flush pi turn 1");

        let mut pi_state = JsonlGitScanState::default();
        let (_, brief) = scan_jsonl_facts_and_brief(pi_file.path(), &mut pi_state).expect("pi scan 1");
        assert_eq!(brief.result, "All tests pass.");
        assert_eq!(brief.now, "");

        let pi_turn_2 = [
            r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"Format code"}]}}"#,
            r#"{"type":"message","message":{"role":"assistant","content":[{"type":"toolCall","name":"bash","arguments":{"command":"cargo fmt"}}],"stopReason":"toolUse"}}"#,
            r#"{"type":"message","message":{"role":"assistant","content":[],"stopReason":"stop"}}"#,
        ];
        for line in pi_turn_2 {
            writeln!(pi_file, "{line}").expect("write pi turn 2");
        }
        pi_file.flush().expect("flush pi turn 2");

        let (_, brief) = scan_jsonl_facts_and_brief(pi_file.path(), &mut pi_state).expect("pi scan 2");
        assert_eq!(brief.now, "");
        assert_eq!(brief.result, "");
    }
}
