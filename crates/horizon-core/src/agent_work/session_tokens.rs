//! Cumulative token counts for the main conversation of a Claude Code or Codex
//! session, accumulated in memory during the existing incremental JSONL scan.

use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::context_use::{record_time_ms, request_id};
use super::tokens::TokenTotals;

const SESSION_META_COMPACT: &[u8] = b"\"type\":\"session_meta\"";
const SESSION_META_SPACED: &[u8] = b"\"type\": \"session_meta\"";
const FORKED_FROM_KEY: &[u8] = b"\"forked_from_id\"";

/// Whether a JSONL transcript line can affect the session token total.
pub(super) fn line_may_hold_session_tokens(bytes: &[u8]) -> bool {
    let holds = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    (holds(b"\"usage\"") && holds(b"assistant")) || holds(b"\"token_count\"") || holds(b"\"session_meta\"")
}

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
    saw_session_meta: bool,
    is_fork: bool,
    fork_time_ms: Option<u64>,
    fork_base_set: bool,
    saw_post_fork: bool,
    part_base: TokenTotals,
    current: Option<TokenTotals>,
    committed: TokenTotals,
}

impl SessionTokenTracker {
    /// Applies one parsed main-conversation JSONL record.
    pub(super) fn apply_record(&mut self, val: &Value, file_session_id: Option<&str>) {
        if val.get("isSidechain").and_then(Value::as_bool) == Some(true)
            || val.get("recordType").is_some_and(Value::is_string)
        {
            return;
        }
        match val.get("type").and_then(Value::as_str) {
            Some("assistant") => self.apply_claude_assistant(val, file_session_id),
            Some("session_meta") => self.codex.apply_session_meta(val),
            Some("event_msg") => self.codex.apply_event_msg(val),
            _ => {}
        }
    }

    /// Inspects the leading prefix of an oversized JSONL line so a forked Codex
    /// `session_meta` carrying large instructions still marks the session as a fork.
    pub(super) fn apply_oversized_prefix(&mut self, prefix: &[u8]) {
        if self.codex.saw_session_meta || !prefix_is_session_meta(prefix) {
            return;
        }
        self.codex.saw_session_meta = true;
        if prefix_has_forked_from_id(prefix) {
            self.codex.is_fork = true;
        }
    }

    /// Current cumulative token total, or `None` when no usage record has been counted.
    #[must_use]
    pub(super) fn tokens(&self) -> Option<TokenTotals> {
        if !self.saw_claude_usage && self.codex.current.is_none() {
            return None;
        }
        let mut total = TokenTotals::ZERO;
        if self.saw_claude_usage {
            total.add_assign(self.claude_committed);
            if let Some((_, pending)) = &self.claude_pending {
                total.add_assign(*pending);
            }
        }
        if let Some(current) = self.codex.current {
            total.add_assign(self.codex.committed);
            total.add_assign(current.saturating_sub(self.codex.part_base));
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
    fn apply_session_meta(&mut self, val: &Value) {
        if self.saw_session_meta {
            return;
        }
        self.saw_session_meta = true;
        let is_fork = val
            .pointer("/payload/forked_from_id")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        if is_fork {
            self.is_fork = true;
            self.fork_time_ms = val
                .pointer("/payload/timestamp")
                .and_then(Value::as_str)
                .and_then(parse_rfc3339_ms)
                .or_else(|| record_time_ms(val));
        }
    }

    fn apply_event_msg(&mut self, val: &Value) {
        if val.pointer("/payload/type").and_then(Value::as_str) != Some("token_count") {
            return;
        }
        let Some(totals) = extract_codex_total_usage(val) else {
            return;
        };
        let record_ts = record_time_ms(val);
        if self.is_fork {
            if !self.fork_base_set {
                self.fork_base_set = true;
                self.part_base = totals;
                self.current = Some(totals);
                return;
            }
            if !self.saw_post_fork
                && record_ts
                    .zip(self.fork_time_ms)
                    .is_some_and(|(rec_ms, fork_ms)| rec_ms < fork_ms)
            {
                self.part_base = totals;
                self.current = Some(totals);
                return;
            }
            self.saw_post_fork = true;
        }
        if let Some(prev) = self.current
            && codex_total_went_down(prev, totals)
        {
            self.committed.add_assign(prev.saturating_sub(self.part_base));
            self.part_base = TokenTotals::ZERO;
        }
        self.current = Some(totals);
    }
}

fn codex_total_went_down(prev: TokenTotals, next: TokenTotals) -> bool {
    next.total() < prev.total()
        || next.input < prev.input
        || next.cache_read < prev.cache_read
        || next.output < prev.output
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

fn extract_codex_total_usage(val: &Value) -> Option<TokenTotals> {
    let usage = val.pointer("/payload/info/total_token_usage")?.as_object()?;
    let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let raw_input = count("input_tokens");
    let cache_read = count("cached_input_tokens");
    let output = count("output_tokens");
    let totals = TokenTotals {
        input: raw_input.saturating_sub(cache_read),
        cache_write: 0,
        cache_read,
        output,
    };
    (!totals.is_zero()).then_some(totals)
}

fn parse_rfc3339_ms(raw: &str) -> Option<u64> {
    let parsed = OffsetDateTime::parse(raw, &Rfc3339).ok()?;
    u64::try_from(parsed.unix_timestamp_nanos() / 1_000_000).ok()
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn prefix_is_session_meta(prefix: &[u8]) -> bool {
    let at = find_bytes(prefix, SESSION_META_COMPACT).or_else(|| find_bytes(prefix, SESSION_META_SPACED));
    at.is_some_and(|pos| find_bytes(prefix, b"\"payload\"").is_none_or(|payload| pos < payload))
}

fn prefix_has_forked_from_id(prefix: &[u8]) -> bool {
    let search_start = find_bytes(prefix, b"\"payload\"").unwrap_or(0);
    let slice = &prefix[search_start..];
    let Some(pos) = find_bytes(slice, FORKED_FROM_KEY) else {
        return false;
    };
    let mut rest = &slice[pos + FORKED_FROM_KEY.len()..];
    while let Some((&b, tail)) = rest.split_first() {
        if b.is_ascii_whitespace() {
            rest = tail;
        } else {
            break;
        }
    }
    let Some(after_colon) = rest.strip_prefix(b":") else {
        return false;
    };
    let mut value = after_colon;
    while let Some((&b, tail)) = value.split_first() {
        if b.is_ascii_whitespace() {
            value = tail;
        } else {
            break;
        }
    }
    let Some(inside_quote) = value.strip_prefix(b"\"") else {
        return false;
    };
    inside_quote.first().is_some_and(|&b| b != b'"')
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

    fn codex_token_count(input: u64, cached: u64, output: u64, timestamp: Option<&str>) -> String {
        let mut record = json!({
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "info": {
                    "total_token_usage": {
                        "input_tokens": input,
                        "cached_input_tokens": cached,
                        "output_tokens": output,
                        "total_tokens": input.saturating_add(output),
                    },
                    "last_token_usage": {
                        "input_tokens": 100,
                        "cached_input_tokens": 50,
                        "output_tokens": 20,
                    }
                }
            }
        });
        if let Some(ts) = timestamp {
            record["timestamp"] = json!(ts);
        }
        record.to_string()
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
    fn a_codex_running_total_that_goes_down_starts_a_new_part_and_adds_earlier_part() {
        let dir = tempfile::tempdir().expect("fixture");
        let tx = dir.path().join("rollout-codex.jsonl");
        let lines = [
            json!({"type": "session_meta", "payload": {"id": "codex-1", "source": "cli"}}).to_string(),
            // Part 1 grows from 10k to 25k input, with a duplicate rate-limit repeat.
            codex_token_count(10_000, 6_000, 400, None),
            codex_token_count(25_000, 18_000, 1_200, None),
            codex_token_count(25_000, 18_000, 1_200, None),
            // Info null (rate-limit only) is ignored.
            json!({"type": "event_msg", "payload": {"type": "token_count", "info": null}}).to_string(),
            // Total goes down -> Part 1 (input 7_000, cache_read 18_000, output 1_200) commits, Part 2 starts.
            codex_token_count(5_000, 3_000, 250, None),
            codex_token_count(9_000, 6_000, 600, None),
        ];
        fs::write(&tx, format!("{}\n", lines.join("\n"))).expect("write");

        let mut state = JsonlGitScanState::default();
        let facts = scan_jsonl_git_facts(&tx, &mut state).expect("facts");
        assert!(facts.tokens_complete);
        assert_eq!(
            facts.tokens,
            Some(TokenTotals {
                // Part 1: (25_000 - 18_000) = 7_000; Part 2: (9_000 - 6_000) = 3_000.
                input: 10_000,
                cache_write: 0,
                // Part 1: 18_000; Part 2: 6_000.
                cache_read: 24_000,
                // Part 1: 1_200; Part 2: 600.
                output: 1_800,
            })
        );
    }

    #[test]
    fn a_codex_fork_subtracts_copied_parent_base_including_oversized_session_meta() {
        let dir = tempfile::tempdir().expect("fixture");

        // Case 1: normal session_meta with forked_from_id, copied parent record, child growth, then counter reset.
        let tx1 = dir.path().join("rollout-fork.jsonl");
        let lines = [
            json!({
                "timestamp": "2026-12-10T12:00:00.000Z",
                "type": "session_meta",
                "payload": {
                    "id": "codex-fork",
                    "forked_from_id": "codex-parent",
                    "timestamp": "2026-12-10T12:00:00.000Z"
                }
            })
            .to_string(),
            // Copied parent records before fork time.
            codex_token_count(40_000, 30_000, 1_000, Some("2026-12-10T11:50:00.000Z")),
            codex_token_count(100_000, 80_000, 3_000, Some("2026-12-10T11:55:00.000Z")),
            // Child adds 15_000 input (12_000 cached -> 3_000 uncached) and 500 output.
            codex_token_count(115_000, 92_000, 3_500, Some("2026-12-10T12:01:00.000Z")),
            // Later counter reset in the child adds a new part without re-applying the fork base.
            codex_token_count(4_000, 2_000, 200, Some("2026-12-10T12:05:00.000Z")),
        ];
        fs::write(&tx1, format!("{}\n", lines.join("\n"))).expect("write fork");
        let mut state1 = JsonlGitScanState::default();
        let facts1 = scan_jsonl_git_facts(&tx1, &mut state1).expect("fork facts");
        assert_eq!(
            facts1.tokens,
            Some(TokenTotals {
                // Child part 1: (115k - 92k) - (100k - 80k) = 23k - 20k = 3k; part 2: 4k - 2k = 2k.
                input: 5_000,
                cache_write: 0,
                // Child part 1: 92k - 80k = 12k; part 2: 2k.
                cache_read: 14_000,
                // Child part 1: 3_500 - 3_000 = 500; part 2: 200.
                output: 700,
            })
        );

        // Case 2: oversized session_meta (> 64 KiB) with forked_from_id and no timestamps on token_count.
        let tx2 = dir.path().join("rollout-fork-big-meta.jsonl");
        let big_pad = "p".repeat(MAX_JSONL_LINE_BYTES + 1_024);
        let big_meta = format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"codex-fork-2\",\"forked_from_id\":\"codex-parent\",\"base_instructions\":\"{big_pad}\"}}}}"
        );
        let content2 = format!(
            "{big_meta}\n{}\n{}\n",
            codex_token_count(50_000, 40_000, 2_000, None),
            codex_token_count(58_000, 45_000, 2_400, None),
        );
        fs::write(&tx2, content2).expect("write big meta fork");
        let mut state2 = JsonlGitScanState::default();
        let facts2 = scan_jsonl_git_facts(&tx2, &mut state2).expect("big meta fork facts");
        assert_eq!(
            facts2.tokens,
            Some(TokenTotals {
                // (58k - 45k) - (50k - 40k) = 13k - 10k = 3k.
                input: 3_000,
                cache_write: 0,
                cache_read: 5_000,
                output: 400,
            })
        );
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

        // Codex saturates across parts too.
        let mut codex = SessionTokenTracker::default();
        let part1: Value = serde_json::from_str(&codex_token_count(u64::MAX, 10, u64::MAX, None)).expect("part1");
        let part2: Value = serde_json::from_str(&codex_token_count(1_000, 500, 500, None)).expect("part2");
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
                "{}\n{}\n",
                json!({"type": "session_meta", "payload": {"id": codex_sid, "source": "cli"}}),
                codex_token_count(10_000, 7_000, 400, None),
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
