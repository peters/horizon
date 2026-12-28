//! Transcript extraction of structured pull-request links and `gh pr create` tool calls/results.

use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::super::prompt_harmless::is_shell_tool;
use super::super::repository::{MAX_PULL_REQUEST_NUMBER, parse_pull_request_str};
use super::command::{command_value_runs_gh_pr_create, tool_input_runs_gh_pr_create};
use super::{
    MAX_OPEN_PR_CREATE_CALLS, MAX_OPENED_PRS_PER_RESULT, PullRequestSource, RepositoryName, SessionPullRequests,
    extract_github_pull_request_urls, parse_github_pull_request_url,
};

/// Tracks in-flight `gh pr create` shell tool calls across incremental transcript polls.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::agent_work) struct PrCreateTracker {
    open_ids: Vec<String>,
}

impl PrCreateTracker {
    #[must_use]
    pub(in crate::agent_work) fn has_open(&self) -> bool {
        !self.open_ids.is_empty()
    }

    pub(in crate::agent_work) fn discard_ids(&mut self, ids: &[String]) {
        if self.open_ids.is_empty() {
            return;
        }
        self.open_ids.retain(|open| !ids.iter().any(|id| id == open));
    }

    fn track_id(&mut self, id: &str) {
        let id = id.trim();
        if id.is_empty() || self.open_ids.iter().any(|existing| existing == id) {
            return;
        }
        if self.open_ids.len() >= MAX_OPEN_PR_CREATE_CALLS {
            self.open_ids.remove(0);
        }
        self.open_ids.push(id.to_owned());
    }

    fn take_open(&mut self, id: &str) -> bool {
        let id = id.trim();
        let Some(pos) = self.open_ids.iter().position(|existing| existing == id) else {
            return false;
        };
        self.open_ids.remove(pos);
        true
    }

    #[cfg(test)]
    pub(super) fn track_id_for_test(&mut self, id: &str) {
        self.track_id(id);
    }

    #[cfg(test)]
    pub(super) fn take_open_for_test(&mut self, id: &str) -> bool {
        self.take_open(id)
    }
}

/// Applies structured pull-request records and `gh pr create` tool calls/results
/// from one non-sidechain transcript record to `pull_requests` and `tracker`.
pub(in crate::agent_work) fn apply_jsonl_pull_requests(
    pull_requests: &mut SessionPullRequests,
    tracker: &mut PrCreateTracker,
    val: &Value,
    active_branch: Option<&str>,
) {
    let timestamp_ms = record_timestamp_ms(val);

    if let Some((repository, number)) = extract_structured_pull_request(val) {
        pull_requests.record(
            repository,
            number,
            active_branch,
            timestamp_ms,
            PullRequestSource::Linked,
        );
    }

    match val.get("type").and_then(Value::as_str) {
        Some("assistant") => {
            track_assistant_content(tracker, val.pointer("/message/content"));
        }
        Some("user") if tracker.has_open() => {
            apply_tool_result_blocks(
                pull_requests,
                tracker,
                val.pointer("/message/content"),
                active_branch,
                timestamp_ms,
            );
        }
        Some("message") => {
            apply_pi_message(pull_requests, tracker, val, active_branch, timestamp_ms);
        }
        Some("response_item") => {
            apply_codex_response_item(pull_requests, tracker, val, active_branch, timestamp_ms);
        }
        _ => {}
    }
}

fn apply_pi_message(
    pull_requests: &mut SessionPullRequests,
    tracker: &mut PrCreateTracker,
    val: &Value,
    branch: Option<&str>,
    timestamp_ms: Option<i64>,
) {
    let Some(message) = val.get("message") else {
        return;
    };
    match message.get("role").and_then(Value::as_str) {
        Some("assistant") => track_assistant_content(tracker, message.get("content")),
        Some("user") if tracker.has_open() => {
            apply_tool_result_blocks(pull_requests, tracker, message.get("content"), branch, timestamp_ms);
        }
        Some("toolResult" | "tool") if tracker.has_open() => {
            let id = message
                .get("toolCallId")
                .or_else(|| message.get("tool_call_id"))
                .or_else(|| message.get("tool_use_id"))
                .and_then(Value::as_str);
            let is_error = message
                .get("isError")
                .or_else(|| message.get("is_error"))
                .and_then(Value::as_bool)
                == Some(true);
            if let Some(id) = id
                && tracker.take_open(id)
                && !is_error
                && let Some(content) = message.get("content")
            {
                record_opened_from_value(pull_requests, content, branch, timestamp_ms);
            }
        }
        _ => {}
    }
}

fn track_assistant_content(tracker: &mut PrCreateTracker, content: Option<&Value>) {
    let Some(blocks) = content.and_then(Value::as_array) else {
        return;
    };
    for block in blocks {
        if !matches!(block.get("type").and_then(Value::as_str), Some("tool_use" | "toolCall")) {
            continue;
        }
        let Some(name) = block.get("name").and_then(Value::as_str) else {
            continue;
        };
        if !is_shell_tool(name) {
            continue;
        }
        let Some(id) = block
            .get("id")
            .or_else(|| block.get("toolCallId"))
            .or_else(|| block.get("call_id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let input = block.get("input").or_else(|| block.get("arguments"));
        if input.is_some_and(tool_input_runs_gh_pr_create) {
            tracker.track_id(id);
        }
    }
}

fn apply_tool_result_blocks(
    pull_requests: &mut SessionPullRequests,
    tracker: &mut PrCreateTracker,
    content: Option<&Value>,
    branch: Option<&str>,
    timestamp_ms: Option<i64>,
) {
    let Some(blocks) = content.and_then(Value::as_array) else {
        return;
    };
    for block in blocks {
        if !matches!(
            block.get("type").and_then(Value::as_str),
            Some("tool_result" | "toolResult")
        ) {
            continue;
        }
        let Some(id) = block
            .get("tool_use_id")
            .or_else(|| block.get("toolCallId"))
            .or_else(|| block.get("tool_call_id"))
            .or_else(|| block.get("id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        if !tracker.take_open(id) {
            continue;
        }
        let is_error = block
            .get("is_error")
            .or_else(|| block.get("isError"))
            .and_then(Value::as_bool)
            == Some(true);
        if is_error {
            continue;
        }
        if let Some(body) = block.get("content") {
            record_opened_from_value(pull_requests, body, branch, timestamp_ms);
        }
    }
}

fn apply_codex_response_item(
    pull_requests: &mut SessionPullRequests,
    tracker: &mut PrCreateTracker,
    val: &Value,
    branch: Option<&str>,
    timestamp_ms: Option<i64>,
) {
    let Some(payload) = val.get("payload") else {
        return;
    };
    match payload.get("type").and_then(Value::as_str) {
        Some("function_call") => track_codex_function_call(tracker, payload),
        Some("custom_tool_call") => track_codex_custom_tool_call(tracker, payload),
        Some("local_shell_call") => track_codex_local_shell_call(tracker, payload),
        Some("function_call_output" | "custom_tool_call_output" | "local_shell_call_output") if tracker.has_open() => {
            apply_codex_tool_output(pull_requests, tracker, payload, branch, timestamp_ms);
        }
        _ => {}
    }
}

fn codex_call_id(payload: &Value) -> Option<&str> {
    payload
        .get("call_id")
        .or_else(|| payload.get("id"))
        .and_then(Value::as_str)
}

fn track_codex_function_call(tracker: &mut PrCreateTracker, payload: &Value) {
    let Some(name) = payload.get("name").and_then(Value::as_str) else {
        return;
    };
    if !is_shell_tool(name) {
        return;
    }
    let Some(id) = codex_call_id(payload) else {
        return;
    };
    let parsed = payload.get("arguments").and_then(|v| match v {
        Value::String(s) => serde_json::from_str::<Value>(s).ok(),
        Value::Object(_) => Some(v.clone()),
        _ => None,
    });
    if parsed.as_ref().is_some_and(tool_input_runs_gh_pr_create) {
        tracker.track_id(id);
    }
}

fn track_codex_custom_tool_call(tracker: &mut PrCreateTracker, payload: &Value) {
    let Some(name) = payload.get("name").and_then(Value::as_str) else {
        return;
    };
    if !is_shell_tool(name) {
        return;
    }
    let Some(id) = codex_call_id(payload) else {
        return;
    };
    if payload.get("input").is_some_and(tool_input_runs_gh_pr_create) {
        tracker.track_id(id);
    }
}

fn track_codex_local_shell_call(tracker: &mut PrCreateTracker, payload: &Value) {
    let Some(id) = codex_call_id(payload) else {
        return;
    };
    if payload
        .get("action")
        .and_then(|action| action.get("command").or_else(|| action.get("cmd")))
        .is_some_and(command_value_runs_gh_pr_create)
    {
        tracker.track_id(id);
    }
}

fn apply_codex_tool_output(
    pull_requests: &mut SessionPullRequests,
    tracker: &mut PrCreateTracker,
    payload: &Value,
    branch: Option<&str>,
    timestamp_ms: Option<i64>,
) {
    let Some(id) = codex_call_id(payload) else {
        return;
    };
    if !tracker.take_open(id) {
        return;
    }
    let is_error = payload
        .get("is_error")
        .or_else(|| payload.get("isError"))
        .and_then(Value::as_bool)
        == Some(true)
        || payload.get("status").and_then(Value::as_str) == Some("error");
    if is_error {
        return;
    }
    if let Some(output) = payload.get("output") {
        record_opened_from_codex_output(pull_requests, output, branch, timestamp_ms);
    }
}

fn record_opened_from_codex_output(
    pull_requests: &mut SessionPullRequests,
    output: &Value,
    branch: Option<&str>,
    timestamp_ms: Option<i64>,
) {
    if let Some(raw) = output.as_str() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with('{')
            && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
            && parsed.is_object()
        {
            if codex_json_output_is_error(&parsed) {
                return;
            }
            if let Some(inner) = parsed.get("output").and_then(Value::as_str) {
                if codex_text_output_is_error(inner) {
                    return;
                }
                record_opened_from_text(pull_requests, inner, branch, timestamp_ms);
                return;
            }
        }
        if codex_text_output_is_error(raw) {
            return;
        }
        record_opened_from_text(pull_requests, raw, branch, timestamp_ms);
        return;
    }
    if codex_json_output_is_error(output) {
        return;
    }
    record_opened_from_value(pull_requests, output, branch, timestamp_ms);
}

fn codex_json_output_is_error(val: &Value) -> bool {
    if val
        .get("is_error")
        .or_else(|| val.get("isError"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        return true;
    }
    let exit_code = val
        .get("exit_code")
        .or_else(|| val.pointer("/metadata/exit_code"))
        .and_then(Value::as_i64);
    exit_code.is_some_and(|code| code != 0)
}

fn codex_text_output_is_error(text: &str) -> bool {
    for line in text.lines().take(12) {
        let trimmed = line.trim();
        for prefix in ["Process exited with code ", "Exit code: "] {
            if let Some(rest) = trimmed.strip_prefix(prefix) {
                let code = rest.split_whitespace().next().unwrap_or("");
                if !code.is_empty() && code != "0" {
                    return true;
                }
            }
        }
    }
    false
}

fn record_opened_from_value(
    pull_requests: &mut SessionPullRequests,
    value: &Value,
    branch: Option<&str>,
    timestamp_ms: Option<i64>,
) {
    match value {
        Value::String(text) => record_opened_from_text(pull_requests, text, branch, timestamp_ms),
        Value::Array(blocks) => {
            let mut remaining = MAX_OPENED_PRS_PER_RESULT;
            for block in blocks {
                if remaining == 0 {
                    break;
                }
                let text = block
                    .as_str()
                    .or_else(|| block.get("text").and_then(Value::as_str))
                    .or_else(|| block.get("output").and_then(Value::as_str));
                if let Some(text) = text {
                    for (repo, number) in extract_github_pull_request_urls(text).into_iter().take(remaining) {
                        pull_requests.record(Some(repo), number, branch, timestamp_ms, PullRequestSource::Opened);
                        remaining -= 1;
                    }
                }
            }
        }
        Value::Object(map) => {
            if let Some(text) = map
                .get("output")
                .or_else(|| map.get("text"))
                .or_else(|| map.get("stdout"))
                .and_then(Value::as_str)
            {
                record_opened_from_text(pull_requests, text, branch, timestamp_ms);
            }
        }
        _ => {}
    }
}

fn record_opened_from_text(
    pull_requests: &mut SessionPullRequests,
    text: &str,
    branch: Option<&str>,
    timestamp_ms: Option<i64>,
) {
    for (repo, number) in extract_github_pull_request_urls(text) {
        pull_requests.record(Some(repo), number, branch, timestamp_ms, PullRequestSource::Opened);
    }
}

fn extract_structured_pull_request(val: &Value) -> Option<(Option<RepositoryName>, u64)> {
    let is_pr_link = val.get("type").and_then(Value::as_str) == Some("pr-link");
    extract_structured_pr_from_object(val, is_pr_link)
        .or_else(|| {
            val.pointer("/payload/git")
                .and_then(|obj| extract_structured_pr_from_object(obj, is_pr_link))
        })
        .or_else(|| {
            ["payload", "session", "metadata", "git"].iter().find_map(|key| {
                val.get(*key)
                    .and_then(|obj| extract_structured_pr_from_object(obj, is_pr_link))
            })
        })
}

fn extract_structured_pr_from_object(obj: &Value, is_pr_link: bool) -> Option<(Option<RepositoryName>, u64)> {
    let map = obj.as_object()?;
    let url_keys: &[&str] = if is_pr_link {
        &["prUrl", "pr_url", "url", "pull_request"]
    } else {
        &["prUrl", "pr_url", "pull_request"]
    };
    let mut saw_rejected_url = false;
    for key in url_keys {
        if let Some(raw) = map.get(*key).and_then(Value::as_str) {
            let trimmed = raw.trim();
            if trimmed.contains("://") {
                if let Some((repo, number)) = parse_github_pull_request_url(trimmed) {
                    return Some((Some(repo), number));
                }
                saw_rejected_url = true;
            }
        }
    }
    if saw_rejected_url {
        return None;
    }

    let number_keys: &[&str] = if is_pr_link {
        &["prNumber", "pr_number", "pull_request", "number"]
    } else {
        &["prNumber", "pr_number", "pull_request"]
    };
    let number = number_keys.iter().find_map(|key| match map.get(*key)? {
        Value::Number(num) => num.as_u64().filter(|v| (1..=MAX_PULL_REQUEST_NUMBER).contains(v)),
        Value::String(text) if !text.contains("://") => parse_pull_request_str(text),
        _ => None,
    })?;
    let repository = map
        .get("prRepository")
        .or_else(|| map.get("pr_repository"))
        .and_then(Value::as_str)
        .and_then(RepositoryName::parse);
    Some((repository, number))
}

pub(in crate::agent_work) fn record_timestamp_ms(val: &Value) -> Option<i64> {
    match val.get("timestamp")? {
        Value::String(raw) => {
            let parsed = OffsetDateTime::parse(raw, &Rfc3339).ok()?;
            i64::try_from(parsed.unix_timestamp_nanos().div_euclid(1_000_000)).ok()
        }
        Value::Number(num) => num.as_i64(),
        _ => None,
    }
}
