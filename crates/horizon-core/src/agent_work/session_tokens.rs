//! Cumulative token counts for the main conversation of a Claude Code or Codex
//! session, accumulated in memory during the existing incremental JSONL scan.

use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::codex_counts::CodexOwnCounts;
use super::context_use::{record_time_ms, request_id};
use super::tokens::TokenTotals;

const SESSION_META_TYPE: &[u8] = b"\"type\":\"session_meta\"";
const TIMESTAMP_KEY: &[u8] = b"\"timestamp\":\"";

/// Incremental in-memory token counter for one session transcript file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SessionTokenTracker {
    saw_claude_usage: bool,
    claude_committed: TokenTotals,
    claude_pending: Option<(String, TokenTotals)>,
    codex: CodexTokenState,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct CodexTokenState {
    own_counts: CodexOwnCounts,
    /// Running total of the newest record.
    newest_total: TokenTotals,
    /// Sum of the requests of this session, or `None` before the first one.
    used: Option<TokenTotals>,
}

impl SessionTokenTracker {
    /// Whether a JSONL transcript line can affect the session token total.
    pub(super) fn wants_line(&self, bytes: &[u8]) -> bool {
        let holds = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
        (holds(b"\"usage\"") && holds(b"assistant"))
            || holds(b"\"token_count\"")
            || holds(b"\"session_meta\"")
            || self.codex.own_counts.wants_output_line(bytes)
    }

    /// Applies one parsed main-conversation JSONL record.
    pub(super) fn apply_record(&mut self, val: &Value, file_session_id: Option<&str>) {
        if val.get("isSidechain").and_then(Value::as_bool) == Some(true)
            || val.get("recordType").is_some_and(Value::is_string)
        {
            return;
        }
        match val.get("type").and_then(Value::as_str) {
            Some("assistant") => self.apply_claude_assistant(val, file_session_id),
            Some("session_meta") => self.codex.own_counts.apply_session_start(record_time_ms(val)),
            Some("response_item") => self.codex.own_counts.apply_output(val),
            Some("event_msg") => self.codex.apply_event_msg(val),
            _ => {}
        }
    }

    /// Reads the start time of a Codex session from the leading prefix of an oversized
    /// `session_meta` line, which can hold large instructions.
    pub(super) fn apply_oversized_prefix(&mut self, prefix: &[u8]) {
        if prefix_is_session_meta(prefix) {
            self.codex.own_counts.apply_session_start(prefix_time_ms(prefix));
        }
    }

    /// Current cumulative token total, or `None` when no usage record has been counted.
    #[must_use]
    pub(super) fn tokens(&self) -> Option<TokenTotals> {
        if !self.saw_claude_usage {
            return self.codex.used;
        }
        let mut total = self.claude_committed;
        if let Some((_, pending)) = &self.claude_pending {
            total.add_assign(*pending);
        }
        Some(total)
    }

    fn apply_claude_assistant(&mut self, val: &Value, file_session_id: Option<&str>) {
        let Some(expected_sid) = file_session_id.filter(|s| !s.is_empty()) else {
            return;
        };
        let Some(record_sid) = val.get("sessionId").and_then(Value::as_str) else {
            return;
        };
        if record_sid != expected_sid {
            return;
        }
        let Some(totals) = extract_claude_usage(val) else {
            return;
        };
        self.saw_claude_usage = true;
        if let Some(id) = request_id(val).filter(|id| !id.is_empty()) {
            match &mut self.claude_pending {
                Some((pending_id, pending_totals)) if pending_id == id => {
                    *pending_totals = totals;
                }
                Some((_, prev_totals)) => {
                    let completed = *prev_totals;
                    self.claude_committed.add_assign(completed);
                    self.claude_pending = Some((id.to_owned(), totals));
                }
                None => {
                    self.claude_pending = Some((id.to_owned(), totals));
                }
            }
        } else {
            if let Some((_, prev_totals)) = self.claude_pending.take() {
                self.claude_committed.add_assign(prev_totals);
            }
            self.claude_committed.add_assign(totals);
        }
    }
}

impl CodexTokenState {
    /// Adds the newest request each time that a request of this session ends. The running total itself
    /// is not the use of this session: it can start with the total of a copied session, and it goes
    /// down when the person goes back in the conversation or when the context is full.
    fn apply_event_msg(&mut self, val: &Value) {
        if val.pointer("/payload/type").and_then(Value::as_str) != Some("token_count") {
            self.own_counts.apply_output(val);
            return;
        }
        let is_own = self.own_counts.is_own_request(val);
        let Some(total) = codex_usage(val, "/payload/info/total_token_usage").filter(|total| !total.is_zero()) else {
            return;
        };
        let previous = std::mem::replace(&mut self.newest_total, total);
        if is_own {
            let request =
                codex_usage(val, "/payload/info/last_token_usage").unwrap_or_else(|| total.saturating_sub(previous));
            self.used.get_or_insert(TokenTotals::ZERO).add_assign(request);
        }
    }
}

fn extract_claude_usage(val: &Value) -> Option<TokenTotals> {
    let usage = val.pointer("/message/usage")?.as_object()?;
    let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let totals = TokenTotals {
        input: count("input_tokens"),
        cache_write: count("cache_creation_input_tokens"),
        cache_read: count("cache_read_input_tokens"),
        output: count("output_tokens"),
    };
    (!totals.is_zero()).then_some(totals)
}

pub(super) fn codex_usage(val: &Value, pointer: &str) -> Option<TokenTotals> {
    let usage = val.pointer(pointer)?.as_object()?;
    let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let cache_read = count("cached_input_tokens");
    Some(TokenTotals {
        input: count("input_tokens").saturating_sub(cache_read),
        cache_write: 0,
        cache_read,
        output: count("output_tokens"),
    })
}

fn parse_rfc3339_ms(raw: &str) -> Option<u64> {
    let parsed = OffsetDateTime::parse(raw, &Rfc3339).ok()?;
    u64::try_from(parsed.unix_timestamp_nanos() / 1_000_000).ok()
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

pub(super) fn prefix_is_session_meta(prefix: &[u8]) -> bool {
    find_bytes(prefix, SESSION_META_TYPE)
        .is_some_and(|at| find_bytes(prefix, b"\"payload\"").is_none_or(|payload| at < payload))
}

pub(super) fn prefix_time_ms(prefix: &[u8]) -> Option<u64> {
    let start = find_bytes(prefix, TIMESTAMP_KEY)? + TIMESTAMP_KEY.len();
    let rest = &prefix[start..];
    let end = rest.iter().position(|&byte| byte == b'"')?;
    parse_rfc3339_ms(std::str::from_utf8(&rest[..end]).ok()?)
}

#[cfg(test)]
mod tests {
    use std::fs::{self, OpenOptions};
    use std::io::Write as _;
    use std::path::PathBuf;

    use serde_json::json;

    use super::super::lifecycle::{SessionFactsCache, WatchedAgentPoll, WatchedPanelGitTarget};
    use super::super::repository::{
        JsonlGitScanState, MAX_JSONL_LINE_BYTES, scan_jsonl_git_facts, scan_jsonl_session_facts_with_budget,
    };
    use super::super::store::WorkStore;
    use super::*;
    use crate::PanelKind;

    fn claude_line(
        session_id: &str,
        req_id: Option<&str>,
        msg_id: Option<&str>,
        input: u64,
        cache_write: u64,
        cache_read: u64,
        output: u64,
    ) -> String {
        let mut msg = json!({
            "usage": {
                "input_tokens": input,
                "cache_creation_input_tokens": cache_write,
                "cache_read_input_tokens": cache_read,
                "output_tokens": output,
            }
        });
        if let Some(id) = msg_id {
            msg["id"] = json!(id);
        }
        let mut record = json!({
            "type": "assistant",
            "sessionId": session_id,
            "message": msg,
        });
        if let Some(id) = req_id {
            record["requestId"] = json!(id);
        }
        record.to_string()
    }

    /// One Codex count: `(input, cached, output)` of the running total and of the newest request.
    fn codex_token_count(total: (u64, u64, u64), last: (u64, u64, u64), timestamp: Option<&str>) -> String {
        let usage = |(input, cached, output): (u64, u64, u64)| {
            json!({
                "input_tokens": input,
                "cached_input_tokens": cached,
                "output_tokens": output,
                "total_tokens": input.saturating_add(output),
            })
        };
        let mut record = json!({
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "info": {"total_token_usage": usage(total), "last_token_usage": usage(last)}
            }
        });
        if let Some(ts) = timestamp {
            record["timestamp"] = json!(ts);
        }
        record.to_string()
    }

    fn codex_meta(timestamp: &str) -> String {
        json!({"timestamp": timestamp, "type": "session_meta", "payload": {"id": "codex-1", "timestamp": timestamp}})
            .to_string()
    }

    fn codex_record(record_type: &str, timestamp: Option<&str>, payload: &Value) -> String {
        let mut record = json!({"type": record_type, "payload": payload});
        if let Some(ts) = timestamp {
            record["timestamp"] = json!(ts);
        }
        record.to_string()
    }

    fn codex_output(timestamp: Option<&str>) -> String {
        codex_record("response_item", timestamp, &json!({"type": "reasoning", "summary": []}))
    }

    fn scan_codex(lines: &[String]) -> Option<TokenTotals> {
        let dir = tempfile::tempdir().expect("fixture");
        let tx = dir.path().join("rollout-codex.jsonl");
        fs::write(&tx, format!("{}\n", lines.join("\n"))).expect("write");
        let facts = scan_jsonl_git_facts(&tx, &mut JsonlGitScanState::default()).expect("facts");
        assert!(facts.tokens_complete);
        facts.tokens
    }

    fn codex_totals(input: u64, cache_read: u64, output: u64) -> TokenTotals {
        TokenTotals {
            input,
            cache_write: 0,
            cache_read,
            output,
        }
    }

    #[test]
    fn three_lines_of_one_request_count_once_with_final_output_by_request_id_and_message_id() {
        let dir = tempfile::tempdir().expect("fixture");
        let tx = dir.path().join("sess-one.jsonl");
        let lines = [
            // Three lines of req-1: output grows from 10 to 45 to 120.
            claude_line("sess-one", Some("req-1"), Some("msg-1"), 20, 1_000, 50_000, 10),
            claude_line("sess-one", Some("req-1"), Some("msg-1"), 20, 1_000, 50_000, 45),
            claude_line("sess-one", Some("req-1"), Some("msg-1"), 20, 1_000, 50_000, 120),
            // Two lines of a second request with only message.id fallback.
            claude_line("sess-one", None, Some("msg-2"), 30, 500, 60_000, 15),
            claude_line("sess-one", None, Some("msg-2"), 30, 500, 60_000, 80),
        ];
        fs::write(&tx, format!("{}\n", lines.join("\n"))).expect("write");

        let mut state = JsonlGitScanState::default();
        let facts = scan_jsonl_git_facts(&tx, &mut state).expect("facts");
        assert!(facts.tokens_complete);
        assert_eq!(
            facts.tokens,
            Some(TokenTotals {
                input: 50,
                cache_write: 1_500,
                cache_read: 110_000,
                output: 200,
            })
        );
    }

    #[test]
    fn a_request_still_open_at_end_of_pass_replaces_without_double_counting() {
        let dir = tempfile::tempdir().expect("fixture");
        let tx = dir.path().join("sess-open.jsonl");
        let first_pass = format!(
            "{}\n{}\n",
            claude_line("sess-open", Some("req-1"), None, 10, 200, 5_000, 12),
            claude_line("sess-open", Some("req-1"), None, 10, 200, 5_000, 40),
        );
        fs::write(&tx, &first_pass).expect("write pass 1");

        let mut state = JsonlGitScanState::default();
        let facts1 = scan_jsonl_git_facts(&tx, &mut state).expect("pass 1");
        assert!(facts1.tokens_complete);
        assert_eq!(
            facts1.tokens,
            Some(TokenTotals {
                input: 10,
                cache_write: 200,
                cache_read: 5_000,
                output: 40,
            })
        );

        // Pass 2 appends the final line of req-1 (replacing 40 with 150) and starts req-2.
        let mut file = OpenOptions::new().append(true).open(&tx).expect("append");
        writeln!(
            file,
            "{}",
            claude_line("sess-open", Some("req-1"), None, 10, 200, 5_000, 150)
        )
        .expect("append final line of req-1");
        let facts2 = scan_jsonl_git_facts(&tx, &mut state).expect("pass 2");
        assert_eq!(
            facts2.tokens,
            Some(TokenTotals {
                input: 10,
                cache_write: 200,
                cache_read: 5_000,
                output: 150,
            })
        );

        writeln!(
            file,
            "{}",
            claude_line("sess-open", Some("req-2"), None, 5, 100, 6_000, 25)
        )
        .expect("append req-2");
        let facts3 = scan_jsonl_git_facts(&tx, &mut state).expect("pass 3");
        assert_eq!(
            facts3.tokens,
            Some(TokenTotals {
                input: 15,
                cache_write: 300,
                cache_read: 11_000,
                output: 175,
            })
        );
    }

    #[test]
    fn a_copied_record_of_a_parent_session_and_sidechain_do_not_count() {
        let dir = tempfile::tempdir().expect("fixture");
        let tx = dir.path().join("sess-child.jsonl");
        let sidechain = json!({
            "type": "assistant",
            "sessionId": "sess-child",
            "isSidechain": true,
            "requestId": "req-side",
            "message": {
                "usage": {
                    "input_tokens": 9_999,
                    "cache_creation_input_tokens": 9_999,
                    "cache_read_input_tokens": 9_999,
                    "output_tokens": 9_999,
                }
            }
        })
        .to_string();
        let no_sid = json!({
            "type": "assistant",
            "requestId": "req-nosid",
            "message": {
                "usage": {
                    "input_tokens": 777,
                    "output_tokens": 777,
                }
            }
        })
        .to_string();
        let lines = [
            // Copied from parent session during resume or fork.
            claude_line("sess-parent", Some("req-old-1"), None, 5_000, 20_000, 300_000, 1_500),
            claude_line("sess-parent", Some("req-old-2"), None, 4_000, 10_000, 400_000, 2_000),
            // Sidechain record in the main file.
            sidechain,
            // Record without sessionId.
            no_sid,
            // Actual record of this session.
            claude_line("sess-child", Some("req-new-1"), None, 120, 800, 40_000, 350),
        ];
        fs::write(&tx, format!("{}\n", lines.join("\n"))).expect("write");

        let mut state = JsonlGitScanState::default();
        let facts = scan_jsonl_git_facts(&tx, &mut state).expect("facts");
        assert!(facts.tokens_complete);
        assert_eq!(
            facts.tokens,
            Some(TokenTotals {
                input: 120,
                cache_write: 800,
                cache_read: 40_000,
                output: 350,
            })
        );
    }

    #[test]
    fn codex_adds_each_request_once_and_continues_after_the_running_total_goes_down() {
        let tokens = scan_codex(&[
            codex_meta("2026-12-10T12:00:00.000Z"),
            codex_output(Some("2026-12-10T12:00:04.000Z")),
            codex_token_count(
                (10_000, 6_000, 400),
                (10_000, 6_000, 400),
                Some("2026-12-10T12:00:05.000Z"),
            ),
            codex_token_count(
                (25_000, 18_000, 1_200),
                (15_000, 12_000, 800),
                Some("2026-12-10T12:00:20.000Z"),
            ),
            // Codex repeats the same total, and writes records without counts.
            codex_token_count(
                (25_000, 18_000, 1_200),
                (15_000, 12_000, 800),
                Some("2026-12-10T12:00:21.000Z"),
            ),
            json!({"type": "event_msg", "payload": {"type": "token_count", "info": null}}).to_string(),
            // The person goes back in the conversation: the total continues from an earlier one.
            codex_token_count(
                (18_000, 13_000, 700),
                (8_000, 7_000, 300),
                Some("2026-12-10T12:01:00.000Z"),
            ),
        ]);
        assert_eq!(
            tokens,
            Some(codex_totals(4_000 + 3_000 + 1_000, 6_000 + 12_000 + 7_000, 1_500))
        );
    }

    #[test]
    fn codex_does_not_count_the_requests_that_were_copied_from_another_session() {
        let start = "2026-12-10T12:00:00.000Z";
        // The copies come in the first moment, and the first own total continues from them.
        let copied = [
            codex_token_count(
                (40_000, 30_000, 1_000),
                (40_000, 30_000, 1_000),
                Some("2026-12-10T12:00:00.020Z"),
            ),
            codex_token_count(
                (100_000, 80_000, 3_000),
                (60_000, 50_000, 2_000),
                Some("2026-12-10T12:00:00.110Z"),
            ),
        ];
        let own = codex_token_count(
            (115_000, 92_000, 3_500),
            (15_000, 12_000, 500),
            Some("2026-12-10T12:00:01.140Z"),
        );
        let mut lines = vec![codex_meta(start)];
        lines.extend(copied.clone());
        assert_eq!(scan_codex(&lines), None, "only copies");
        lines.push(own.clone());
        assert_eq!(scan_codex(&lines), Some(codex_totals(3_000, 12_000, 500)));

        // A `session_meta` line above the limit of the scan still gives the start time.
        let big_meta = format!(
            "{{\"timestamp\":\"{start}\",\"type\":\"session_meta\",\"payload\":{{\"id\":\"codex-2\",\"base_instructions\":\"{}\"}}}}",
            "p".repeat(MAX_JSONL_LINE_BYTES + 1_024)
        );
        // The copied `session_meta` record of the other session does not change the start time.
        let mut lines = vec![big_meta, codex_meta("2026-12-01T08:00:00.000Z")];
        lines.extend(copied);
        lines.push(own);
        assert_eq!(scan_codex(&lines), Some(codex_totals(3_000, 12_000, 500)));
    }

    #[test]
    fn codex_does_not_count_a_repeat_of_the_inherited_total_before_the_first_own_answer() {
        let meta = codex_meta("2026-12-10T12:00:00.000Z");
        let inherited =
            |timestamp| codex_token_count((100_000, 80_000, 3_000), (60_000, 50_000, 2_000), Some(timestamp));
        let repeat = inherited("2026-12-10T12:00:01.500Z");
        let own = codex_token_count(
            (115_000, 92_000, 3_500),
            (15_000, 12_000, 500),
            Some("2026-12-10T12:00:04.100Z"),
        );
        let before_answer = Some("2026-12-10T12:00:01.400Z");
        let person = codex_record(
            "response_item",
            before_answer,
            &json!({"type": "message", "role": "user", "content": []}),
        );
        let tool_result = codex_record(
            "response_item",
            before_answer,
            &json!({"type": "function_call_output", "call_id": "call-1", "output": "done"}),
        );
        let snapshot = codex_record("response_item", before_answer, &json!({"type": "ghost_snapshot"}));
        let completed = |timestamp, kind: &str| {
            codex_record(
                "event_msg",
                Some(timestamp),
                &json!({"type": "item_completed", "item": {"type": kind}}),
            )
        };
        let person_event = completed("2026-12-10T12:00:01.450Z", "UserMessage");
        let own_tokens = Some(codex_totals(3_000, 12_000, 500));
        let answer = codex_output(Some("2026-12-10T12:00:04.000Z"));

        // The other session gave no copied records, so the repeat is the first total in the file.
        let mut lines = vec![
            meta.clone(),
            person,
            tool_result,
            snapshot,
            person_event,
            repeat.clone(),
        ];
        assert_eq!(scan_codex(&lines), None, "no own request has ended");
        lines.extend([repeat.clone(), answer.clone(), own.clone()]);
        assert_eq!(scan_codex(&lines), own_tokens, "continued without copied records");

        // With copied records, the repeat comes after the same total and a copied answer.
        let copied = [
            codex_output(Some("2026-12-10T12:00:00.050Z")),
            inherited("2026-12-10T12:00:00.100Z"),
        ];
        let mut lines = vec![meta.clone()];
        lines.extend(copied);
        lines.extend([repeat, answer.clone(), own.clone()]);
        assert_eq!(scan_codex(&lines), own_tokens, "copied");

        // Without a repeat, the first total is the end of an own request. Codex can write the record
        // of the answer after the count: then only the event shows the answer.
        let event = completed("2026-12-10T12:00:03.900Z", "Reasoning");
        for (name, lines) in [
            ("record before the count", [meta.clone(), answer.clone(), own.clone()]),
            ("event before the count", [meta.clone(), event, own.clone()]),
        ] {
            assert_eq!(scan_codex(&lines), own_tokens, "{name}");
        }
    }

    #[test]
    fn a_line_above_the_limit_skips_safely_and_later_lines_still_count() {
        let dir = tempfile::tempdir().expect("fixture");
        let tx = dir.path().join("sess-oversized.jsonl");
        let oversized = format!(
            "{{\"type\":\"assistant\",\"sessionId\":\"sess-oversized\",\"requestId\":\"req-huge\",\"pad\":\"{}\",\"message\":{{\"usage\":{{\"input_tokens\":5000,\"output_tokens\":5000}}}}}}",
            "x".repeat(MAX_JSONL_LINE_BYTES + 256)
        );
        let content = format!(
            "{}\n{oversized}\n{}\n",
            claude_line("sess-oversized", Some("req-1"), None, 10, 100, 1_000, 20),
            claude_line("sess-oversized", Some("req-2"), None, 30, 200, 2_000, 40),
        );
        fs::write(&tx, content).expect("write");

        let mut state = JsonlGitScanState::default();
        let facts = scan_jsonl_git_facts(&tx, &mut state).expect("facts");
        assert!(facts.tokens_complete);
        assert_eq!(
            facts.tokens,
            Some(TokenTotals {
                input: 40,
                cache_write: 300,
                cache_read: 3_000,
                output: 60,
            })
        );
    }

    #[test]
    fn a_file_that_shrinks_or_is_replaced_resets_tokens_from_zero() {
        let dir = tempfile::tempdir().expect("fixture");
        let tx = dir.path().join("sess-shrink.jsonl");
        let initial = format!(
            "{}\n{}\n",
            claude_line("sess-shrink", Some("req-1"), None, 500, 5_000, 50_000, 1_000),
            claude_line("sess-shrink", Some("req-2"), None, 600, 6_000, 60_000, 1_200),
        );
        fs::write(&tx, &initial).expect("write initial");

        let mut state = JsonlGitScanState::default();
        let first = scan_jsonl_git_facts(&tx, &mut state).expect("first");
        assert_eq!(first.tokens.map(TokenTotals::total), Some(124_300));

        // Truncate/shrink the file with a single smaller record.
        let smaller = format!("{}\n", claude_line("sess-shrink", Some("req-a"), None, 10, 20, 30, 40));
        assert!(smaller.len() < initial.len());
        fs::write(&tx, &smaller).expect("shrink");

        let second = scan_jsonl_git_facts(&tx, &mut state).expect("second");
        assert!(second.tokens_complete);
        assert_eq!(
            second.tokens,
            Some(TokenTotals {
                input: 10,
                cache_write: 20,
                cache_read: 30,
                output: 40,
            })
        );
    }

    #[test]
    fn saturating_sums_do_not_overflow_for_claude_or_codex() {
        let mut claude = SessionTokenTracker::default();
        let huge = json!({
            "type": "assistant",
            "sessionId": "sess-max",
            "requestId": "req-1",
            "message": {
                "usage": {
                    "input_tokens": u64::MAX - 5,
                    "cache_creation_input_tokens": u64::MAX - 5,
                    "cache_read_input_tokens": u64::MAX - 5,
                    "output_tokens": u64::MAX - 5,
                }
            }
        });
        let more = json!({
            "type": "assistant",
            "sessionId": "sess-max",
            "requestId": "req-2",
            "message": {
                "usage": {
                    "input_tokens": 100,
                    "cache_creation_input_tokens": 100,
                    "cache_read_input_tokens": 100,
                    "output_tokens": 100,
                }
            }
        });
        claude.apply_record(&huge, Some("sess-max"));
        claude.apply_record(&more, Some("sess-max"));
        let totals = claude.tokens().expect("claude totals");
        assert_eq!(
            totals,
            TokenTotals {
                input: u64::MAX,
                cache_write: u64::MAX,
                cache_read: u64::MAX,
                output: u64::MAX,
            }
        );
        assert_eq!(totals.total(), u64::MAX);
        assert_eq!(totals.new_tokens(), u64::MAX);

        // The sum of the Codex requests saturates too.
        let mut codex = SessionTokenTracker::default();
        let part1: Value = serde_json::from_str(&codex_token_count(
            (u64::MAX, 10, u64::MAX),
            (u64::MAX, 10, u64::MAX),
            None,
        ))
        .expect("part1");
        let part2: Value =
            serde_json::from_str(&codex_token_count((1_000, 500, 500), (1_000, 500, 500), None)).expect("part2");
        codex.apply_record(&serde_json::from_str(&codex_output(None)).expect("output"), None);
        codex.apply_record(&part1, None);
        codex.apply_record(&part2, None);
        let codex_totals = codex.tokens().expect("codex totals");
        assert_eq!(codex_totals.input, u64::MAX);
        assert_eq!(codex_totals.cache_read, 510);
        assert_eq!(codex_totals.output, u64::MAX);
        assert_eq!(codex_totals.total(), u64::MAX);
    }

    #[test]
    fn multi_pass_scan_marks_tokens_complete_only_after_reaching_end_of_file() {
        let dir = tempfile::tempdir().expect("fixture");
        let tx = dir.path().join("sess-multi.jsonl");
        let mut content = String::new();
        for idx in 0..8 {
            content.push_str(&claude_line(
                "sess-multi",
                Some(&format!("req-{idx}")),
                None,
                10,
                20,
                30,
                40,
            ));
            content.push('\n');
        }
        fs::write(&tx, &content).expect("write");

        let mut state = JsonlGitScanState::default();
        let pass1 = scan_jsonl_session_facts_with_budget(&tx, &mut state, 400, 350).expect("pass 1");
        assert!(!pass1.facts.tokens_complete, "pass 1 stopped before EOF");
        assert!(pass1.facts.tokens.is_some(), "in-progress scan reports counting state");

        let mut final_facts = pass1.facts;
        for _ in 0..16 {
            if final_facts.tokens_complete {
                break;
            }
            final_facts = scan_jsonl_session_facts_with_budget(&tx, &mut state, 400, 350)
                .expect("next pass")
                .facts;
        }
        assert!(final_facts.tokens_complete);
        assert_eq!(
            final_facts.tokens,
            Some(TokenTotals {
                input: 80,
                cache_write: 160,
                cache_read: 240,
                output: 320,
            })
        );
    }

    #[test]
    fn session_facts_cache_counts_claude_and_codex_and_reports_none_for_pi_and_agy() {
        let dir = tempfile::tempdir().expect("fixture");
        let home = dir.path().join("home");
        let store = WorkStore::new(&dir.path().join(".horizon"));

        let claude_sid = "00000000-0000-4000-8000-000000000501";
        let codex_sid = "00000000-0000-4000-8000-000000000502";
        let pi_sid = "00000000-0000-4000-8000-000000000503";

        let claude_path = home.join(format!(".claude/projects/-example-board/{claude_sid}.jsonl"));
        fs::create_dir_all(claude_path.parent().expect("parent")).expect("dir");
        fs::write(
            &claude_path,
            format!("{}\n", claude_line(claude_sid, Some("r1"), None, 100, 200, 3_000, 50)),
        )
        .expect("write claude");

        let rollout = home.join(".codex/rollout-tokens.jsonl");
        fs::create_dir_all(rollout.parent().expect("parent")).expect("dir");
        fs::write(
            &rollout,
            format!(
                "{}\n{}\n{}\n",
                json!({"type": "session_meta", "payload": {"id": codex_sid, "source": "cli"}}),
                codex_output(None),
                codex_token_count((10_000, 7_000, 400), (10_000, 7_000, 400), None),
            ),
        )
        .expect("write codex");
        let conn = rusqlite::Connection::open(home.join(".codex/state_5.sqlite")).expect("sqlite");
        conn.execute_batch("CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT NOT NULL, source TEXT NOT NULL, title TEXT NOT NULL, cwd TEXT NOT NULL, updated_at INTEGER NOT NULL, archived INTEGER NOT NULL DEFAULT 0);").expect("schema");
        conn.execute(
            "INSERT INTO threads VALUES (?1, ?2, 'cli', 'Session', '/tmp/example', 100, 0)",
            rusqlite::params![codex_sid, rollout.display().to_string()],
        )
        .expect("insert");

        let pi_path = home.join(".pi/agent/sessions/example/conv.jsonl");
        fs::create_dir_all(pi_path.parent().expect("parent")).expect("dir");
        fs::write(
            &pi_path,
            format!(
                "{{\"type\":\"session\",\"id\":\"{pi_sid}\"}}\n{}\n",
                claude_line("conv", Some("r-pi"), None, 500, 500, 500, 500)
            ),
        )
        .expect("write pi");

        let target = |id: &str, kind: PanelKind, sid: Option<&str>| WatchedPanelGitTarget {
            local_id: id.to_owned(),
            kind,
            cwd: Option::<PathBuf>::None,
            session_id: sid.map(str::to_owned),
            work_owner_token: None,
        };
        let targets = vec![
            target("p-claude", PanelKind::Claude, Some(claude_sid)),
            target("p-codex", PanelKind::Codex, Some(codex_sid)),
            target("p-pi", PanelKind::Pi, Some(pi_sid)),
            target("p-agy", PanelKind::Agy, Some("agy-1")),
        ];

        let mut cache = SessionFactsCache::default();
        let resolved = cache.resolve_with_briefs(&store, Some(&home), &targets, &WatchedAgentPoll::default());

        let claude_facts = resolved.git_facts.get("p-claude").expect("claude facts");
        assert!(claude_facts.tokens_complete);
        assert_eq!(
            claude_facts.tokens,
            Some(TokenTotals {
                input: 100,
                cache_write: 200,
                cache_read: 3_000,
                output: 50,
            })
        );

        let codex_facts = resolved.git_facts.get("p-codex").expect("codex facts");
        assert!(codex_facts.tokens_complete);
        assert_eq!(
            codex_facts.tokens,
            Some(TokenTotals {
                input: 3_000,
                cache_write: 0,
                cache_read: 7_000,
                output: 400,
            })
        );

        assert_eq!(resolved.git_facts.get("p-pi").and_then(|f| f.tokens), None);
        assert!(!resolved.git_facts.get("p-pi").is_some_and(|f| f.tokens_complete));
        assert_eq!(resolved.git_facts.get("p-agy").and_then(|f| f.tokens), None);
        assert!(!resolved.git_facts.get("p-agy").is_some_and(|f| f.tokens_complete));
    }
}
