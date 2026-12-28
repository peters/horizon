//! Bounded in-memory prompt detail extraction and conservative home-side
//! harmlessness classification for waiting agent prompts.

use std::fmt::Write as _;

use horizon_sync_protocol::{
    MAX_PROMPT_DETAIL_BYTES, MAX_PROMPT_DETAIL_CHARS, sanitize_prompt_detail, sanitize_prompt_line,
    sanitize_prompt_option_label, sanitize_prompt_tool,
};
use serde_json::Value;

use super::prompt_harmless::{classify_prompt_harmless, is_shell_tool};

/// Minimum number of options required to append a numbered menu to a question.
const MIN_PROMPT_OPTIONS: usize = 2;

/// Maximum number of options appended as single-digit menu lines (`1.`..`9.`).
const MAX_PROMPT_OPTIONS: usize = 9;

/// Maximum number of identified pending tool calls tracked in memory per
/// transcript before older entries are evicted.
const MAX_PENDING_PROMPT_CALLS: usize = 64;

/// Maximum number of leading bytes inspected when a JSONL transcript line
/// exceeds `MAX_JSONL_LINE_BYTES`, avoiding full-line allocation or parsing.
pub(super) const OVERSIZED_LINE_PREFIX_BYTES: usize = 4096;

/// Action derived from the bounded leading prefix of an oversized JSONL line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OversizedLineAction {
    /// Ignore the line (for example, a Claude Code sidechain record).
    Ignore,
    /// Oversized tool result whose completed call IDs appeared in the prefix.
    CompleteToolCalls(Vec<String>),
    /// Oversized line whose impact on pending calls cannot be proven safely.
    MarkUnknown,
}

/// In-memory detail of the pending tool call or question an agent waits on.
/// Never persisted to `WorkStore` or any new file on disk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct PromptDetail {
    pub detail: String,
    pub tool: String,
    pub harmless: bool,
}

impl PromptDetail {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.detail.is_empty() && self.tool.is_empty() && !self.harmless
    }
}

/// Tracks pending tool calls in arrival order so parallel tool calls never let
/// a harmless sibling hide a non-harmless call or clear it on another call's
/// result. When an oversized line or mid-turn resume makes pending state
/// uncertain, `unknown` suppresses publishing until the next tool call or turn
/// boundary establishes a fresh state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PendingPromptCalls {
    by_id: Vec<(String, PromptDetail)>,
    unidentified: Option<PromptDetail>,
    unknown: bool,
}

impl PendingPromptCalls {
    pub(super) fn mark_unknown(&mut self) {
        self.by_id.clear();
        self.unidentified = None;
        self.unknown = true;
    }

    pub(super) fn record(&mut self, id: Option<&str>, detail: Option<PromptDetail>) {
        self.unknown = false;
        let id = id.map(str::trim).filter(|s| !s.is_empty());
        match (id, detail) {
            (Some(id), Some(detail)) => {
                if let Some((_, existing)) = self.by_id.iter_mut().find(|(existing_id, _)| existing_id == id) {
                    *existing = detail;
                } else {
                    if self.by_id.len() >= MAX_PENDING_PROMPT_CALLS {
                        self.by_id.remove(0);
                    }
                    self.by_id.push((id.to_owned(), detail));
                }
            }
            (Some(id), None) => {
                self.by_id.retain(|(existing_id, _)| existing_id != id);
            }
            (None, detail) => {
                self.unidentified = detail;
            }
        }
    }

    pub(super) fn complete(&mut self, id: Option<&str>) {
        if self.unknown {
            return;
        }
        let id = id.map(str::trim).filter(|s| !s.is_empty());
        if let Some(id) = id {
            if let Some(pos) = self.by_id.iter().position(|(existing_id, _)| existing_id == id) {
                self.by_id.remove(pos);
            } else {
                // Output had an id that matched no tracked call; clear any legacy id-less slot.
                self.unidentified = None;
            }
        } else {
            self.unidentified = None;
        }
    }

    pub(super) fn clear(&mut self) {
        self.by_id.clear();
        self.unidentified = None;
        self.unknown = false;
    }

    #[must_use]
    pub(super) fn published_for(&self, preferred_id: Option<&str>) -> Option<PromptDetail> {
        if self.unknown {
            return None;
        }
        let total = self.by_id.len() + usize::from(self.unidentified.is_some());
        if total == 0 {
            return None;
        }
        if let Some(preferred) = preferred_id.map(str::trim).filter(|s| !s.is_empty()) {
            let (_, detail) = self.by_id.iter().find(|(id, _)| id == preferred)?;
            let mut published = detail.clone();
            if total > 1 {
                published.harmless = false;
            }
            return Some(published);
        }
        if total == 1 {
            self.by_id
                .first()
                .map(|(_, detail)| detail.clone())
                .or_else(|| self.unidentified.clone())
        } else {
            let mut iter = self
                .by_id
                .iter()
                .map(|(_, detail)| detail)
                .chain(self.unidentified.iter());
            let first = iter.next()?;
            let chosen = if first.harmless {
                iter.find(|detail| !detail.harmless).unwrap_or(first)
            } else {
                first
            };
            let mut published = chosen.clone();
            published.harmless = false;
            Some(published)
        }
    }
}

/// Inspects at most [`OVERSIZED_LINE_PREFIX_BYTES`] of an oversized JSONL line
/// without allocating or parsing the full line.
///
/// - Real Claude Code (`tool_result`), Codex (`function_call_output` /
///   `custom_tool_call_output` / `local_shell_call_output`), and Pi
///   (`role: "toolResult"`) result lines place their result marker and call ID
///   ahead of the large body, so they take the prefix-completion path.
/// - Any oversized tool-call line (`assistant` / `tool_use` / `toolCall` /
///   `function_call` / `custom_tool_call` / `local_shell_call`) or any result
///   whose ID falls past the prefix takes the conservative `MarkUnknown` path.
pub(super) fn inspect_oversized_jsonl_prefix(prefix: &[u8]) -> OversizedLineAction {
    let bounded = &prefix[..prefix.len().min(OVERSIZED_LINE_PREFIX_BYTES)];
    let mut scanner = JsonPrefixScanner::new(bounded);
    let mut is_result = false;
    let mut ids = Vec::new();
    while let Some((key, value)) = scanner.next_pair() {
        match (key, value) {
            ("isSidechain", JsonPrefixValue::Bool(true)) => return OversizedLineAction::Ignore,
            (
                "type",
                JsonPrefixValue::Str(
                    "assistant" | "tool_use" | "toolCall" | "function_call" | "custom_tool_call" | "local_shell_call",
                ),
            )
            | ("role", JsonPrefixValue::Str("assistant"))
                if !is_result =>
            {
                return OversizedLineAction::MarkUnknown;
            }
            (
                "type",
                JsonPrefixValue::Str(
                    "tool_result"
                    | "toolResult"
                    | "function_call_output"
                    | "custom_tool_call_output"
                    | "local_shell_call_output",
                ),
            )
            | ("role", JsonPrefixValue::Str("toolResult" | "tool")) => {
                is_result = true;
            }
            ("tool_use_id" | "call_id" | "toolCallId" | "tool_call_id", JsonPrefixValue::Str(id)) => {
                let trimmed = id.trim();
                if !trimmed.is_empty() && !ids.iter().any(|existing| existing == trimmed) {
                    ids.push(trimmed.to_owned());
                }
            }
            _ => {}
        }
    }
    if is_result && !ids.is_empty() {
        OversizedLineAction::CompleteToolCalls(ids)
    } else {
        OversizedLineAction::MarkUnknown
    }
}

pub(super) enum JsonPrefixValue<'a> {
    Str(&'a str),
    Bool(bool),
}

pub(super) struct JsonPrefixScanner<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonPrefixScanner<'a> {
    pub(super) const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    pub(super) fn next_pair(&mut self) -> Option<(&'a str, JsonPrefixValue<'a>)> {
        while self.pos < self.bytes.len() {
            self.skip_non_string();
            if self.pos >= self.bytes.len() {
                return None;
            }
            let key = self.read_string_token()?;
            self.skip_whitespace();
            if self.bytes.get(self.pos) != Some(&b':') {
                continue;
            }
            self.pos += 1;
            self.skip_whitespace();
            match self.bytes.get(self.pos).copied() {
                Some(b'"') => {
                    let value = self.read_string_token()?;
                    if let Ok(key_str) = std::str::from_utf8(key)
                        && let Ok(val_str) = std::str::from_utf8(value)
                    {
                        return Some((key_str, JsonPrefixValue::Str(val_str)));
                    }
                }
                Some(b't') if self.bytes[self.pos..].starts_with(b"true") => {
                    self.pos += 4;
                    if let Ok(key_str) = std::str::from_utf8(key) {
                        return Some((key_str, JsonPrefixValue::Bool(true)));
                    }
                }
                Some(b'f') if self.bytes[self.pos..].starts_with(b"false") => {
                    self.pos += 5;
                    if let Ok(key_str) = std::str::from_utf8(key) {
                        return Some((key_str, JsonPrefixValue::Bool(false)));
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn skip_non_string(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos] != b'"' {
            self.pos += 1;
        }
    }

    fn skip_whitespace(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn read_string_token(&mut self) -> Option<&'a [u8]> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return None;
        }
        self.pos += 1;
        let start = self.pos;
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'\\' => {
                    if self.pos + 1 >= self.bytes.len() {
                        self.pos = self.bytes.len();
                        return None;
                    }
                    self.pos += 2;
                }
                b'"' => {
                    let slice = &self.bytes[start..self.pos];
                    self.pos += 1;
                    return Some(slice);
                }
                _ => self.pos += 1,
            }
        }
        None
    }
}

/// Extracts a bounded, sanitized [`PromptDetail`] from a transcript tool call
/// (`Claude` `tool_use`, `Pi` `toolCall`, or `Codex` `function_call` /
/// `custom_tool_call`), classifying `harmless` against the raw tool input
/// before sanitization.
pub(super) fn extract_prompt_detail_from_tool_call(name: &str, input: Option<&Value>) -> Option<PromptDetail> {
    let raw_tool = name.trim();
    if raw_tool.is_empty() {
        return None;
    }
    let raw_detail = input
        .and_then(|val| extract_raw_tool_detail(raw_tool, val))
        .unwrap_or_default();
    let harmless = classify_prompt_harmless(raw_tool, &raw_detail);
    let tool = sanitize_prompt_tool(raw_tool);
    let detail = sanitize_prompt_detail(&raw_detail);
    if tool.is_empty() && detail.is_empty() {
        return None;
    }
    Some(PromptDetail { detail, tool, harmless })
}

/// Extracts a [`PromptDetail`] from a Codex `local_shell_call` response item.
pub(super) fn extract_prompt_detail_from_local_shell(action: &Value) -> Option<PromptDetail> {
    let raw_detail = action.get("command").and_then(extract_command_value)?;
    let harmless = classify_prompt_harmless("local_shell", &raw_detail);
    let tool = sanitize_prompt_tool("local_shell");
    let detail = sanitize_prompt_detail(&raw_detail);
    if detail.is_empty() {
        return None;
    }
    Some(PromptDetail { detail, tool, harmless })
}

fn extract_raw_tool_detail(tool: &str, input: &Value) -> Option<String> {
    if let Some(obj) = input.as_object() {
        if matches!(tool, "AskUserQuestion" | "request_user_input")
            && let Some(question) = extract_question_detail(tool, obj)
        {
            return Some(question);
        }
        if is_shell_tool(tool)
            && let Some(cmd) = obj
                .get("command")
                .or_else(|| obj.get("cmd"))
                .and_then(extract_command_value)
        {
            return Some(cmd);
        }
        if let Some(cmd) = obj
            .get("command")
            .or_else(|| obj.get("cmd"))
            .and_then(extract_command_value)
        {
            return Some(cmd);
        }
        if let Some(pattern) = obj
            .get("pattern")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            if let Some(path) = obj
                .get("path")
                .or_else(|| obj.get("file_path"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                return Some(format!("{pattern} in {path}"));
            }
            return Some(pattern.to_owned());
        }
        for key in [
            "file_path",
            "path",
            "target_file",
            "notebook_path",
            "url",
            "query",
            "question",
            "prompt",
            "description",
        ] {
            if let Some(raw) = obj.get(key).and_then(Value::as_str)
                && !raw.trim().is_empty()
            {
                return Some(raw.to_owned());
            }
        }
        if let Some(patch) = obj.get("patch").or_else(|| obj.get("input")).and_then(Value::as_str) {
            return extract_patch_summary(patch);
        }
        return None;
    }
    if let Some(raw) = input.as_str() {
        if let Some(summary) = extract_patch_summary(raw) {
            return Some(summary);
        }
        if !raw.trim().is_empty() {
            return Some(raw.to_owned());
        }
    }
    None
}

fn extract_question_detail(tool: &str, obj: &serde_json::Map<String, Value>) -> Option<String> {
    if let Some(questions) = obj.get("questions").and_then(Value::as_array) {
        if tool == "AskUserQuestion"
            && questions.len() == 1
            && let Some(formatted) = extract_single_claude_question(&questions[0])
        {
            return Some(formatted);
        }
        let mut parts = Vec::new();
        for item in questions.iter().take(4) {
            if let Some(q) = extract_item_question_line(item) {
                parts.push(q);
            }
        }
        if !parts.is_empty() {
            return Some(parts.join(" "));
        }
    }
    for key in ["question", "prompt", "message"] {
        if let Some(raw) = obj.get(key).and_then(Value::as_str) {
            let line = sanitize_prompt_line(raw);
            if !line.is_empty() {
                return Some(line);
            }
        }
    }
    None
}

fn extract_item_question_line(item: &Value) -> Option<String> {
    let raw = item
        .get("question")
        .or_else(|| item.get("text"))
        .and_then(Value::as_str)?;
    let line = sanitize_prompt_line(raw);
    (!line.is_empty()).then_some(line)
}

fn is_multi_select_question(item: &Value) -> bool {
    for key in ["multiSelect", "multi_select"] {
        match item.get(key) {
            None | Some(Value::Bool(false)) => {}
            Some(_) => return true,
        }
    }
    false
}

fn extract_single_claude_question(item: &Value) -> Option<String> {
    let question = extract_item_question_line(item)?;
    if is_multi_select_question(item) {
        return Some(question);
    }
    let Some(options) = item.get("options").and_then(Value::as_array) else {
        return Some(question);
    };
    if !(MIN_PROMPT_OPTIONS..=MAX_PROMPT_OPTIONS).contains(&options.len()) {
        return Some(question);
    }

    let mut candidate = question.clone();
    for (idx, option) in options.iter().enumerate() {
        let Some(raw_label) = option.get("label").and_then(Value::as_str) else {
            return Some(question);
        };
        let label = sanitize_prompt_option_label(raw_label);
        if label.is_empty() {
            return Some(question);
        }
        let _ = write!(&mut candidate, "\n{}. {label}", idx + 1);
    }

    if candidate.len() <= MAX_PROMPT_DETAIL_BYTES && candidate.chars().count() <= MAX_PROMPT_DETAIL_CHARS {
        Some(candidate)
    } else {
        Some(question)
    }
}

pub(super) fn extract_command_value(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        Value::Array(items) => {
            let parts: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
            if parts.is_empty() {
                return None;
            }
            // Codex often wraps shell commands as ["bash", "-lc", "<cmd>"] or ["sh", "-c", "<cmd>"].
            if parts.len() == 3
                && matches!(parts[0], "bash" | "sh" | "zsh" | "/bin/bash" | "/bin/sh" | "/bin/zsh")
                && matches!(parts[1], "-c" | "-lc")
                && !parts[2].trim().is_empty()
            {
                return Some(parts[2].to_owned());
            }
            let joined = parts.join(" ");
            (!joined.trim().is_empty()).then_some(joined)
        }
        _ => None,
    }
}

fn extract_patch_summary(raw: &str) -> Option<String> {
    let mut headers = Vec::new();
    for line in raw.lines().take(64) {
        let trimmed = line.trim();
        if trimmed.starts_with("*** Update File: ")
            || trimmed.starts_with("*** Add File: ")
            || trimmed.starts_with("*** Delete File: ")
        {
            headers.push(trimmed);
            if headers.len() >= 4 {
                break;
            }
        }
    }
    (!headers.is_empty()).then(|| headers.join("\n"))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use serde_json::json;
    use tempfile::NamedTempFile;

    use super::{PromptDetail, extract_prompt_detail_from_tool_call};
    use crate::agent_work::repository::{
        JsonlGitScanState, MAX_JSONL_LINE_BYTES, scan_jsonl_session_facts, scan_jsonl_session_facts_for,
        scan_jsonl_session_facts_with_budget,
    };

    fn append_and_scan(file: &mut NamedTempFile, state: &mut JsonlGitScanState, text: &str) -> Option<PromptDetail> {
        writeln!(file, "{text}").expect("write");
        file.flush().expect("flush");
        scan_jsonl_session_facts(file.path(), state)
            .expect("scan")
            .prompt_detail
    }

    /// This is why the buttons of the notice do not allow a tool of an MCP server.
    #[test]
    fn a_notice_does_not_hold_the_arguments_of_a_tool_of_a_server() {
        let input = json!({"region": "north", "note": "Close the bridge", "query": "bench"});
        let detail = extract_prompt_detail_from_tool_call("mcp__demo__list", Some(&input)).expect("detail");
        assert_eq!(
            (detail.tool.as_str(), detail.detail.as_str()),
            ("mcp__demo__list", "bench")
        );
        let input = json!({"region": "north"});
        let detail = extract_prompt_detail_from_tool_call("mcp__demo__list", Some(&input)).expect("detail");
        assert_eq!(detail.detail, "");
        let input = json!({"command": "touch map"});
        let detail = extract_prompt_detail_from_tool_call("Bash", Some(&input)).expect("detail");
        assert_eq!(detail.detail, "touch map");
    }

    #[test]
    fn classifier_checks_raw_command_before_truncation() {
        let long_attack = format!("cargo test {} ; rm -rf /", "a".repeat(350));
        let detail = extract_prompt_detail_from_tool_call("Bash", Some(&json!({"command": long_attack})))
            .expect("detail extracted");
        assert_eq!(detail.tool, "Bash");
        assert!(
            !detail.harmless,
            "hidden chained command past 300 chars must not be harmless"
        );
    }

    #[test]
    fn extracts_claude_code_tool_use_and_clears_on_tool_result_and_end_turn() {
        let mut file = NamedTempFile::new().expect("temp file");
        let mut state = JsonlGitScanState::default();

        assert_eq!(
            append_and_scan(
                &mut file,
                &mut state,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test -p horizon-core"}}],"stop_reason":"tool_use"}}"#,
            ),
            Some(PromptDetail {
                detail: "cargo test -p horizon-core".into(),
                tool: "Bash".into(),
                harmless: true,
            })
        );
        assert_eq!(
            append_and_scan(
                &mut file,
                &mut state,
                r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#,
            ),
            None
        );

        // AskUserQuestion extracts question text and is never harmless; end_turn clears it.
        assert_eq!(
            append_and_scan(
                &mut file,
                &mut state,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t2","name":"AskUserQuestion","input":{"questions":[{"question":"Which branch should I target?"}]}}],"stop_reason":"tool_use"}}"#,
            ),
            Some(PromptDetail {
                detail: "Which branch should I target?".into(),
                tool: "AskUserQuestion".into(),
                harmless: false,
            })
        );
        assert_eq!(
            append_and_scan(
                &mut file,
                &mut state,
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Done."}],"stop_reason":"end_turn"}}"#,
            ),
            None
        );

        // Parallel tool calls: non-harmless push + harmless read publishes the push
        // with harmless = false, and keeps it when only the read's result arrives.
        let expected_push = Some(PromptDetail {
            detail: "git push origin main".into(),
            tool: "Bash".into(),
            harmless: false,
        });
        assert_eq!(
            append_and_scan(
                &mut file,
                &mut state,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t3","name":"Bash","input":{"command":"git push origin main"}},{"type":"tool_use","id":"t4","name":"Read","input":{"file_path":"/repo/src/lib.rs"}}],"stop_reason":"tool_use"}}"#,
            ),
            expected_push
        );
        assert_eq!(
            append_and_scan(
                &mut file,
                &mut state,
                r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t4","content":"file body"}]}}"#,
            ),
            expected_push
        );
        assert_eq!(
            append_and_scan(
                &mut file,
                &mut state,
                r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t3","content":"pushed"}]}}"#,
            ),
            None
        );

        // Two parallel harmless calls: harmless stays false while more than one call is pending,
        // then becomes true once only one harmless call remains.
        assert_eq!(
            append_and_scan(
                &mut file,
                &mut state,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t5","name":"Read","input":{"file_path":"/repo/README.md"}},{"type":"tool_use","id":"t6","name":"Bash","input":{"command":"cargo test -p horizon-core"}}],"stop_reason":"tool_use"}}"#,
            ),
            Some(PromptDetail {
                detail: "/repo/README.md".into(),
                tool: "Read".into(),
                harmless: false,
            })
        );
        assert_eq!(
            append_and_scan(
                &mut file,
                &mut state,
                r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t5","content":"ok"}]}}"#,
            ),
            Some(PromptDetail {
                detail: "cargo test -p horizon-core".into(),
                tool: "Bash".into(),
                harmless: true,
            })
        );
    }

    #[test]
    fn extracts_pi_and_codex_parallel_tool_calls_by_id_and_preserves_waiting_call() {
        // Pi: parallel bash push + read_file with toolCall ids and role: "toolResult".
        let mut pi_file = NamedTempFile::new().expect("pi temp file");
        let mut pi_state = JsonlGitScanState::default();
        let expected_pi = Some(PromptDetail {
            detail: "git push origin main".into(),
            tool: "bash".into(),
            harmless: false,
        });
        assert_eq!(
            append_and_scan(
                &mut pi_file,
                &mut pi_state,
                r#"{"type":"message","message":{"role":"assistant","content":[{"type":"toolCall","id":"pi-1","name":"bash","arguments":{"command":"git push origin main"}},{"type":"toolCall","id":"pi-2","name":"read_file","arguments":{"path":"/repo/src/lib.rs"}}],"stopReason":"toolUse"}}"#,
            ),
            expected_pi
        );
        assert_eq!(
            append_and_scan(
                &mut pi_file,
                &mut pi_state,
                r#"{"type":"message","message":{"role":"toolResult","toolCallId":"pi-2","toolName":"read_file","content":[{"type":"text","text":"ok"}]}}"#,
            ),
            expected_pi
        );
        assert_eq!(
            append_and_scan(
                &mut pi_file,
                &mut pi_state,
                r#"{"type":"message","message":{"role":"toolResult","toolCallId":"pi-1","toolName":"bash","content":[{"type":"text","text":"ok"}]}}"#,
            ),
            None
        );

        // Codex: parallel function_call with call_id (read_file first, then push).
        let mut codex_file = NamedTempFile::new().expect("codex temp file");
        let mut codex_state = JsonlGitScanState::default();
        let expected_codex = Some(PromptDetail {
            detail: "git push origin main".into(),
            tool: "shell".into(),
            harmless: false,
        });
        assert_eq!(
            append_and_scan(
                &mut codex_file,
                &mut codex_state,
                concat!(
                    r#"{"type":"response_item","payload":{"type":"function_call","call_id":"c1","name":"read_file","arguments":"{\"path\":\"/repo/src/lib.rs\"}"}}"#,
                    "\n",
                    r#"{"type":"response_item","payload":{"type":"function_call","call_id":"c2","name":"shell","arguments":"{\"command\":[\"bash\",\"-lc\",\"git push origin main\"]}"}}"#,
                ),
            ),
            expected_codex
        );
        assert_eq!(
            append_and_scan(
                &mut codex_file,
                &mut codex_state,
                r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"ok"}}"#,
            ),
            expected_codex
        );
        // An id-less harmless call alongside an identified call never yields harmless = true.
        assert_eq!(
            append_and_scan(
                &mut codex_file,
                &mut codex_state,
                r#"{"type":"response_item","payload":{"type":"function_call","name":"read_file","arguments":"{\"path\":\"/repo/Cargo.toml\"}"}}"#,
            ),
            expected_codex
        );
        // Push completes; only the id-less harmless call remains, so it becomes harmless = true.
        assert_eq!(
            append_and_scan(
                &mut codex_file,
                &mut codex_state,
                r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c2","output":"ok"}}"#,
            ),
            Some(PromptDetail {
                detail: "/repo/Cargo.toml".into(),
                tool: "read_file".into(),
                harmless: true,
            })
        );
        // task_complete clears all pending calls.
        assert_eq!(
            append_and_scan(
                &mut codex_file,
                &mut codex_state,
                r#"{"type":"event_msg","payload":{"type":"task_complete","last_agent_message":"Done."}}"#,
            ),
            None
        );
    }

    #[test]
    fn extracts_codex_function_call_local_shell_and_custom_tool_call() {
        let mut file = NamedTempFile::new().expect("temp file");
        writeln!(
            file,
            r#"{{"type":"response_item","payload":{{"type":"function_call","name":"shell","arguments":"{{\"command\":[\"bash\",\"-lc\",\"git diff --stat\"]}}"}}}}"#
        )
        .expect("write shell");
        file.flush().expect("flush");

        let mut state = JsonlGitScanState::default();
        let scanned = scan_jsonl_session_facts(file.path(), &mut state).expect("scan 1");
        assert_eq!(
            scanned.prompt_detail,
            Some(PromptDetail {
                detail: "git diff --stat".into(),
                tool: "shell".into(),
                harmless: true,
            })
        );

        // function_call_output clears pending prompt.
        writeln!(
            file,
            r#"{{"type":"response_item","payload":{{"type":"function_call_output","call_id":"c1","output":"ok"}}}}"#
        )
        .expect("write output");
        file.flush().expect("flush");
        let scanned = scan_jsonl_session_facts(file.path(), &mut state).expect("scan 2");
        assert_eq!(scanned.prompt_detail, None);

        // apply_patch custom tool call is not harmless.
        writeln!(
            file,
            r#"{{"type":"response_item","payload":{{"type":"custom_tool_call","name":"apply_patch","input":"*** Begin Patch\n*** Update File: crates/horizon-core/src/lib.rs\n@@"}}}}"#
        )
        .expect("write patch");
        file.flush().expect("flush");
        let scanned = scan_jsonl_session_facts(file.path(), &mut state).expect("scan 3");
        assert_eq!(
            scanned.prompt_detail,
            Some(PromptDetail {
                detail: "*** Update File: crates/horizon-core/src/lib.rs".into(),
                tool: "apply_patch".into(),
                harmless: false,
            })
        );

        // local_shell_call with mutating command is not harmless.
        writeln!(
            file,
            r#"{{"type":"response_item","payload":{{"type":"local_shell_call","action":{{"command":["bash","-lc","git push origin main"]}}}}}}"#
        )
        .expect("write local_shell_call");
        file.flush().expect("flush");
        let scanned = scan_jsonl_session_facts(file.path(), &mut state).expect("scan 4");
        assert_eq!(
            scanned.prompt_detail,
            Some(PromptDetail {
                detail: "git push origin main".into(),
                tool: "local_shell".into(),
                harmless: false,
            })
        );

        // task_complete clears pending prompt.
        writeln!(
            file,
            r#"{{"type":"event_msg","payload":{{"type":"task_complete","last_agent_message":"All set."}}}}"#
        )
        .expect("write complete");
        file.flush().expect("flush");
        let scanned = scan_jsonl_session_facts(file.path(), &mut state).expect("scan 5");
        assert_eq!(scanned.prompt_detail, None);
    }

    #[test]
    fn oversized_tool_result_lines_complete_pending_calls_and_show_next_prompt() {
        let big_output = "x".repeat(MAX_JSONL_LINE_BYTES + 4096);

        // Example 1: Read (oversized result) then Bash git push -> publishes git push (harmless = false).
        let mut file1 = NamedTempFile::new().expect("temp file 1");
        let mut state1 = JsonlGitScanState::default();
        assert_eq!(
            append_and_scan(
                &mut file1,
                &mut state1,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"r1","name":"Read","input":{"file_path":"src/big.rs"}}],"stop_reason":"tool_use"}}"#,
            ),
            Some(PromptDetail {
                detail: "src/big.rs".into(),
                tool: "Read".into(),
                harmless: true,
            })
        );
        let oversized_read_result = format!(
            r#"{{"type":"user","message":{{"role":"user","content":[{{"tool_use_id":"r1","type":"tool_result","content":"{big_output}"}}]}},"toolUseResult":"{big_output}"}}"#
        );
        assert!(oversized_read_result.len() > MAX_JSONL_LINE_BYTES);
        assert_eq!(append_and_scan(&mut file1, &mut state1, &oversized_read_result), None);
        assert_eq!(
            append_and_scan(
                &mut file1,
                &mut state1,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"b1","name":"Bash","input":{"command":"git push origin main"}}],"stop_reason":"tool_use"}}"#,
            ),
            Some(PromptDetail {
                detail: "git push origin main".into(),
                tool: "Bash".into(),
                harmless: false,
            })
        );

        // Example 2: Read (oversized result) then harmless Bash cargo test -> publishes cargo test (harmless = true), not stale Read.
        let mut file2 = NamedTempFile::new().expect("temp file 2");
        let mut state2 = JsonlGitScanState::default();
        let _ = append_and_scan(
            &mut file2,
            &mut state2,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"r2","name":"Read","input":{"file_path":"src/big.rs"}}],"stop_reason":"tool_use"}}"#,
        );
        let oversized_read_two = format!(
            r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"r2","content":"{big_output}"}}]}}}}"#
        );
        assert_eq!(append_and_scan(&mut file2, &mut state2, &oversized_read_two), None);
        assert_eq!(
            append_and_scan(
                &mut file2,
                &mut state2,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"b2","name":"Bash","input":{"command":"cargo test -p x"}}],"stop_reason":"tool_use"}}"#,
            ),
            Some(PromptDetail {
                detail: "cargo test -p x".into(),
                tool: "Bash".into(),
                harmless: true,
            })
        );

        // Example 3: non-harmless Bash cargo build 2>&1 (oversized result) then Bash git push -> publishes git push, not stale cargo build.
        let mut file3 = NamedTempFile::new().expect("temp file 3");
        let mut state3 = JsonlGitScanState::default();
        assert_eq!(
            append_and_scan(
                &mut file3,
                &mut state3,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"b3","name":"Bash","input":{"command":"cargo build 2>&1"}}],"stop_reason":"tool_use"}}"#,
            ),
            Some(PromptDetail {
                detail: "cargo build 2>&1".into(),
                tool: "Bash".into(),
                harmless: false,
            })
        );
        let oversized_build_result = format!(
            r#"{{"type":"user","message":{{"role":"user","content":[{{"tool_use_id":"b3","type":"tool_result","content":"{big_output}"}}]}}}}"#
        );
        assert_eq!(append_and_scan(&mut file3, &mut state3, &oversized_build_result), None);
        assert_eq!(
            append_and_scan(
                &mut file3,
                &mut state3,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"b4","name":"Bash","input":{"command":"git push origin main"}}],"stop_reason":"tool_use"}}"#,
            ),
            Some(PromptDetail {
                detail: "git push origin main".into(),
                tool: "Bash".into(),
                harmless: false,
            })
        );
    }

    #[test]
    fn oversized_codex_and_pi_results_complete_and_unidentified_or_tool_call_lines_mark_unknown() {
        let big = "y".repeat(MAX_JSONL_LINE_BYTES + 2048);

        // Codex oversized function_call_output completes call_id via prefix.
        let mut codex = NamedTempFile::new().expect("codex temp");
        let mut codex_state = JsonlGitScanState::default();
        let _ = append_and_scan(
            &mut codex,
            &mut codex_state,
            r#"{"type":"response_item","payload":{"type":"function_call","call_id":"c1","name":"shell","arguments":"{\"command\":[\"bash\",\"-lc\",\"cargo build 2>&1\"]}"}}"#,
        );
        let big_codex_out = format!(
            r#"{{"timestamp":"2026-01-01T00:00:00Z","type":"response_item","payload":{{"type":"function_call_output","call_id":"c1","output":"{big}"}}}}"#
        );
        assert_eq!(append_and_scan(&mut codex, &mut codex_state, &big_codex_out), None);
        assert_eq!(
            append_and_scan(
                &mut codex,
                &mut codex_state,
                r#"{"type":"response_item","payload":{"type":"function_call","call_id":"c2","name":"shell","arguments":"{\"command\":[\"bash\",\"-lc\",\"git push origin main\"]}"}}"#,
            ),
            Some(PromptDetail {
                detail: "git push origin main".into(),
                tool: "shell".into(),
                harmless: false,
            })
        );

        // Oversized Codex custom_tool_call (e.g. huge apply_patch) must mark unknown, never show older call.
        let big_codex_call = format!(
            r#"{{"type":"response_item","payload":{{"type":"custom_tool_call","call_id":"c3","name":"apply_patch","input":"{big}"}}}}"#
        );
        assert_eq!(append_and_scan(&mut codex, &mut codex_state, &big_codex_call), None);

        // Pi oversized toolResult completes toolCallId via prefix.
        let mut pi = NamedTempFile::new().expect("pi temp");
        let mut pi_state = JsonlGitScanState::default();
        let _ = append_and_scan(
            &mut pi,
            &mut pi_state,
            r#"{"type":"message","message":{"role":"assistant","content":[{"type":"toolCall","id":"pi-1","name":"read_file","arguments":{"path":"src/big.rs"}}],"stopReason":"toolUse"}}"#,
        );
        let big_pi_out = format!(
            r#"{{"type":"message","id":"m2","message":{{"role":"toolResult","toolCallId":"pi-1","toolName":"read_file","content":[{{"type":"text","text":"{big}"}}]}}}}"#
        );
        assert_eq!(append_and_scan(&mut pi, &mut pi_state, &big_pi_out), None);

        // Oversized result whose ID is past the 4 KiB prefix marks state unknown until next tool call.
        let mut claude = NamedTempFile::new().expect("claude temp");
        let mut claude_state = JsonlGitScanState::default();
        let _ = append_and_scan(
            &mut claude,
            &mut claude_state,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"src/a.rs"}},{"type":"tool_use","id":"t2","name":"Bash","input":{"command":"git status"}}],"stop_reason":"tool_use"}}"#,
        );
        // Sidechain oversized line is ignored and preserves main-thread pending calls.
        let big_sidechain = format!(
            r#"{{"parentUuid":"p0","isSidechain":true,"type":"assistant","message":{{"content":[{{"type":"text","text":"{big}"}}]}}}}"#
        );
        assert!(append_and_scan(&mut claude, &mut claude_state, &big_sidechain).is_some());

        // Result with content before tool_use_id -> ID past 4 KiB prefix -> unknown -> None.
        let id_after_body = format!(
            r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","content":"{big}","tool_use_id":"t1"}}]}}}}"#
        );
        assert_eq!(append_and_scan(&mut claude, &mut claude_state, &id_after_body), None);
        // Next tool call starts a fresh state.
        assert_eq!(
            append_and_scan(
                &mut claude,
                &mut claude_state,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t3","name":"Bash","input":{"command":"cargo test"}}],"stop_reason":"tool_use"}}"#,
            ),
            Some(PromptDetail {
                detail: "cargo test".into(),
                tool: "Bash".into(),
                harmless: true,
            })
        );

        // Oversized Claude tool_use (huge Write input) clears older call and marks unknown.
        let big_write = format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"t4","name":"Write","input":{{"file_path":"src/gen.rs","content":"{big}"}}}}],"stop_reason":"tool_use"}}}}"#
        );
        assert_eq!(append_and_scan(&mut claude, &mut claude_state, &big_write), None);
        // Completing the older call while unknown keeps publishing None.
        assert_eq!(
            append_and_scan(
                &mut claude,
                &mut claude_state,
                r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t3","content":"ok"}]}}"#,
            ),
            None
        );
    }

    #[test]
    fn handles_eof_truncation_duplicates_unknown_ids_and_interrupts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("session.jsonl");

        // 1. Truncated last line at EOF completed later (mid-JSON, then complete without newline, then newline).
        let line = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test"}}],"stop_reason":"tool_use"}}"#;
        std::fs::write(&path, &line[..40]).expect("write partial");
        let mut state = JsonlGitScanState::default();
        assert_eq!(
            scan_jsonl_session_facts(&path, &mut state)
                .expect("scan 1")
                .prompt_detail,
            None
        );

        // Complete JSON without trailing newline -> published once.
        std::fs::write(&path, line).expect("write no newline");
        let expected_test = Some(PromptDetail {
            detail: "cargo test".into(),
            tool: "Bash".into(),
            harmless: true,
        });
        assert_eq!(
            scan_jsonl_session_facts(&path, &mut state)
                .expect("scan 2")
                .prompt_detail,
            expected_test
        );
        // Append trailing newline -> re-scanned without double-adding (harmless stays true).
        std::fs::write(&path, format!("{line}\n")).expect("write with newline");
        assert_eq!(
            scan_jsonl_session_facts(&path, &mut state)
                .expect("scan 3")
                .prompt_detail,
            expected_test
        );

        // 2. Duplicate tool-call ID updates in place without double-adding.
        let mut file = std::fs::OpenOptions::new().append(true).open(&path).expect("open");
        writeln!(file, "{line}").expect("write dup");
        file.flush().expect("flush");
        assert_eq!(
            scan_jsonl_session_facts(&path, &mut state)
                .expect("scan dup")
                .prompt_detail,
            expected_test
        );

        // 3. Result for an unknown ID is ignored and keeps t1 pending.
        writeln!(
            file,
            r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"other-id","content":"ok"}}]}}}}"#
        )
        .expect("write unknown result");
        file.flush().expect("flush");
        assert_eq!(
            scan_jsonl_session_facts(&path, &mut state)
                .expect("scan unknown id")
                .prompt_detail,
            expected_test
        );

        // 4. Interrupted turn (user message with no result) clears pending calls.
        writeln!(
            file,
            r#"{{"type":"user","message":{{"content":"[Request interrupted by user]"}}}}"#
        )
        .expect("write interrupt");
        file.flush().expect("flush");
        assert_eq!(
            scan_jsonl_session_facts(&path, &mut state)
                .expect("scan interrupt")
                .prompt_detail,
            None
        );
    }

    #[test]
    fn handles_shrink_rotation_mid_turn_resume_and_partial_budget_scans() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("session.jsonl");
        let line = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test"}}],"stop_reason":"tool_use"}}"#;
        let expected_test = Some(PromptDetail {
            detail: "cargo test".into(),
            tool: "Bash".into(),
            harmless: true,
        });
        let mut state = JsonlGitScanState::default();

        // 1. File shrink resets pending state.
        std::fs::write(&path, format!("{line}\n")).expect("write t1");
        assert_eq!(
            scan_jsonl_session_facts(&path, &mut state)
                .expect("scan before shrink")
                .prompt_detail,
            expected_test
        );
        std::fs::write(&path, "{\"type\":\"user\",\"message\":{\"content\":\"fresh\"}}\n").expect("shrink");
        assert_eq!(
            scan_jsonl_session_facts(&path, &mut state)
                .expect("scan shrunk")
                .prompt_detail,
            None
        );

        // 2. File rotation (new inode at same path) resets pending state.
        let mut append_before_rotate = std::fs::OpenOptions::new().append(true).open(&path).expect("open");
        writeln!(append_before_rotate, "{line}").expect("write before rotate");
        append_before_rotate.flush().expect("flush");
        assert_eq!(
            scan_jsonl_session_facts(&path, &mut state)
                .expect("scan before rotate")
                .prompt_detail,
            expected_test
        );
        let replacement = dir.path().join("replacement.jsonl");
        std::fs::write(
            &replacement,
            "{\"type\":\"user\",\"message\":{\"content\":\"rotated\"}}\n",
        )
        .expect("replacement");
        std::fs::rename(&replacement, &path).expect("rotate");
        assert_eq!(
            scan_jsonl_session_facts(&path, &mut state)
                .expect("scan rotated")
                .prompt_detail,
            None
        );

        // 3. Resumed session whose scan starts mid-turn: calls before offset are unknown until a tool-call line is seen.
        let before = format!("{line}\n");
        let mid_offset = u64::try_from(before.len()).expect("offset");
        let after_result =
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#;
        std::fs::write(&path, format!("{before}{after_result}\n")).expect("write mid-turn");
        let mut resumed = JsonlGitScanState::resumed_at_offset(&path, mid_offset).expect("resumed state");
        assert_eq!(
            scan_jsonl_session_facts(&path, &mut resumed)
                .expect("scan resumed 1")
                .prompt_detail,
            None
        );
        let mut append_resumed = std::fs::OpenOptions::new().append(true).open(&path).expect("open");
        writeln!(
            append_resumed,
            r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"t2","name":"Bash","input":{{"command":"git push origin main"}}}}],"stop_reason":"tool_use"}}}}"#
        )
        .expect("write resumed call");
        append_resumed.flush().expect("flush");
        assert_eq!(
            scan_jsonl_session_facts(&path, &mut resumed)
                .expect("scan resumed 2")
                .prompt_detail,
            Some(PromptDetail {
                detail: "git push origin main".into(),
                tool: "Bash".into(),
                harmless: false,
            })
        );

        // 4. Partial scan that hits scan_budget before EOF suppresses prompt_detail until caught up.
        let mut budgeted = JsonlGitScanState::default();
        let partial = scan_jsonl_session_facts_with_budget(&path, &mut budgeted, 200, MAX_JSONL_LINE_BYTES)
            .expect("partial scan");
        assert_eq!(partial.prompt_detail, None);
        let caught_up = scan_jsonl_session_facts_with_budget(&path, &mut budgeted, 4096, MAX_JSONL_LINE_BYTES)
            .expect("caught up scan");
        assert_eq!(
            caught_up.prompt_detail,
            Some(PromptDetail {
                detail: "git push origin main".into(),
                tool: "Bash".into(),
                harmless: false,
            })
        );
    }

    #[test]
    fn preferred_blocked_tool_use_id_selects_waiting_call_and_hides_unrelated_calls() {
        let mut file = NamedTempFile::new().expect("temp file");
        writeln!(
            file,
            r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"t1","name":"Read","input":{{"file_path":"src/a.rs"}}}},{{"type":"tool_use","id":"t2","name":"Bash","input":{{"command":"cargo test -p x"}}}}],"stop_reason":"tool_use"}}}}"#
        )
        .expect("write parallel");
        file.flush().expect("flush");

        let mut state = JsonlGitScanState::default();
        let picked = scan_jsonl_session_facts_for(file.path(), &mut state, Some("t2"))
            .expect("scan t2")
            .prompt_detail;
        assert_eq!(
            picked,
            Some(PromptDetail {
                detail: "cargo test -p x".into(),
                tool: "Bash".into(),
                harmless: false,
            })
        );
        // When ledger names a blocked tool ID not present in pending calls, publish nothing rather than a wrong call.
        let missing = scan_jsonl_session_facts_for(file.path(), &mut state, Some("t-missing"))
            .expect("scan missing")
            .prompt_detail;
        assert_eq!(missing, None);
    }

    #[test]
    fn extracts_claude_question_options_and_leaves_codex_as_question_text_only() {
        let two_options = extract_prompt_detail_from_tool_call(
            "AskUserQuestion",
            Some(&json!({
                "questions": [{
                    "question": "Which branch should I target?",
                    "multiSelect": false,
                    "options": [
                        {"label": "main", "description": "Default branch"},
                        {"label": "release/v2", "description": "Release branch"}
                    ]
                }]
            })),
        )
        .expect("two options extracted");
        assert_eq!(two_options.tool, "AskUserQuestion");
        assert!(!two_options.harmless);
        assert_eq!(
            two_options.detail,
            "Which branch should I target?\n1. main\n2. release/v2"
        );

        let nine_options_json: Vec<serde_json::Value> =
            (1..=9).map(|n| json!({"label": format!("Option {n}")})).collect();
        let nine_options = extract_prompt_detail_from_tool_call(
            "AskUserQuestion",
            Some(&json!({
                "questions": [{
                    "question": "Pick one target",
                    "options": nine_options_json
                }]
            })),
        )
        .expect("nine options extracted");
        assert!(!nine_options.harmless);
        assert_eq!(
            nine_options.detail,
            "Pick one target\n1. Option 1\n2. Option 2\n3. Option 3\n4. Option 4\n5. Option 5\n6. Option 6\n7. Option 7\n8. Option 8\n9. Option 9"
        );

        // Codex request_user_input option shape is unverified in this repo: emit flattened question text only.
        let codex = extract_prompt_detail_from_tool_call(
            "request_user_input",
            Some(&json!({
                "questions": [{
                    "question": "Which mode?\n1. fake\n2. fake",
                    "options": [
                        {"label": "Fast"},
                        {"label": "Thorough"}
                    ]
                }]
            })),
        )
        .expect("codex question extracted");
        assert_eq!(codex.tool, "request_user_input");
        assert!(!codex.harmless);
        assert_eq!(codex.detail, "Which mode? 1. fake 2. fake");
        assert!(!codex.detail.contains('\n'));
    }

    #[test]
    fn suppresses_question_options_for_multi_question_multi_select_and_invalid_option_counts() {
        // Multi-question: question texts only, flattened to one line.
        let multi_q = extract_prompt_detail_from_tool_call(
            "AskUserQuestion",
            Some(&json!({
                "questions": [
                    {
                        "question": "Which branch?",
                        "options": [{"label": "main"}, {"label": "dev"}]
                    },
                    {
                        "question": "Run tests?",
                        "options": [{"label": "Yes"}, {"label": "No"}]
                    }
                ]
            })),
        )
        .expect("multi-question extracted");
        assert!(!multi_q.harmless);
        assert_eq!(multi_q.detail, "Which branch? Run tests?");
        assert!(!multi_q.detail.contains('\n'));

        // Multi-select: question text only.
        let multi_select = extract_prompt_detail_from_tool_call(
            "AskUserQuestion",
            Some(&json!({
                "questions": [{
                    "question": "Which checks should run?",
                    "multiSelect": true,
                    "options": [{"label": "fmt"}, {"label": "clippy"}]
                }]
            })),
        )
        .expect("multi-select extracted");
        assert!(!multi_select.harmless);
        assert_eq!(multi_select.detail, "Which checks should run?");

        // 1 option: question text only.
        let one_opt = extract_prompt_detail_from_tool_call(
            "AskUserQuestion",
            Some(&json!({
                "questions": [{
                    "question": "Continue?",
                    "options": [{"label": "Yes"}]
                }]
            })),
        )
        .expect("one option extracted");
        assert!(!one_opt.harmless);
        assert_eq!(one_opt.detail, "Continue?");

        // 10 options: question text only.
        let ten_options_json: Vec<serde_json::Value> =
            (1..=10).map(|n| json!({"label": format!("Option {n}")})).collect();
        let ten_opt = extract_prompt_detail_from_tool_call(
            "AskUserQuestion",
            Some(&json!({
                "questions": [{
                    "question": "Pick one",
                    "options": ten_options_json
                }]
            })),
        )
        .expect("ten options extracted");
        assert!(!ten_opt.harmless);
        assert_eq!(ten_opt.detail, "Pick one");

        // Any empty or control-only option label drops the whole menu (never renumbers).
        let empty_label = extract_prompt_detail_from_tool_call(
            "AskUserQuestion",
            Some(&json!({
                "questions": [{
                    "question": "Pick one",
                    "options": [{"label": "   \n\x07"}, {"label": "Second"}, {"label": "Third"}]
                }]
            })),
        )
        .expect("empty label fallback");
        assert!(!empty_label.harmless);
        assert_eq!(empty_label.detail, "Pick one");
    }

    #[test]
    fn sanitizes_question_and_option_labels_and_drops_menu_on_byte_overflow() {
        // Fake menu lines in question text are flattened to one line; labels with newlines,
        // control chars, ANSI escapes, and leading "2. " stay on their own option line.
        let tricky = extract_prompt_detail_from_tool_call(
            "AskUserQuestion",
            Some(&json!({
                "questions": [{
                    "question": "Choose target:\n1. fake\n2. also fake",
                    "options": [
                        {"label": "2. First\x07\n3. injected"},
                        {"label": "\x1b[32mSecond\x1b[0m\r\noption"}
                    ]
                }]
            })),
        )
        .expect("tricky question extracted");
        assert!(!tricky.harmless);
        assert_eq!(
            tricky.detail,
            "Choose target: 1. fake 2. also fake\n1. 2. First 3. injected\n2. Second option"
        );

        // Long option label is truncated to 60 chars with ellipsis without cutting "N. ".
        let long_label = format!("Deploy {}", "production ".repeat(10));
        let truncated = extract_prompt_detail_from_tool_call(
            "AskUserQuestion",
            Some(&json!({
                "questions": [{
                    "question": "Target?",
                    "options": [
                        {"label": long_label},
                        {"label": "Cancel"}
                    ]
                }]
            })),
        )
        .expect("long label extracted");
        let lines: Vec<&str> = truncated.detail.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "Target?");
        assert!(lines[1].starts_with("1. Deploy "));
        assert!(lines[1].ends_with('\u{2026}'));
        assert!(lines[1].strip_prefix("1. ").expect("prefix").chars().count() <= 60);
        assert_eq!(lines[2], "2. Cancel");

        // Question text with fake menu lines and no options stays a single line.
        let fake_only = extract_prompt_detail_from_tool_call(
            "AskUserQuestion",
            Some(&json!({
                "questions": [{
                    "question": "Pick one:\n1. Alpha\n2. Beta"
                }]
            })),
        )
        .expect("fake menu question extracted");
        assert_eq!(fake_only.detail, "Pick one: 1. Alpha 2. Beta");
        assert!(!fake_only.detail.contains('\n'));

        // Byte cap overflow: 9 options of ~59 chars each (> 512 bytes) sends NO option lines.
        let big_options: Vec<serde_json::Value> = (1..=9)
            .map(|n| json!({"label": format!("Choice {n} with enough words to stay close to sixty chars")}))
            .collect();
        let overflow = extract_prompt_detail_from_tool_call(
            "AskUserQuestion",
            Some(&json!({
                "questions": [{
                    "question": "Which long option should I use?",
                    "options": big_options
                }]
            })),
        )
        .expect("overflow fallback extracted");
        assert!(!overflow.harmless);
        assert_eq!(overflow.detail, "Which long option should I use?");
        assert!(!overflow.detail.contains('\n'));
    }
}
