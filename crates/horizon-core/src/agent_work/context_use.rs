//! The context size of an agent's last request and the end of its prompt cache lifetime, read from the agent's
//! own transcript.
//!
//! Claude Code writes the token usage of each request into the `assistant` records of its transcript. The context
//! of a request is its uncached input plus the input that it wrote to and read from the prompt cache. The provider
//! keeps a cache entry for a fixed lifetime after its last use. A request after that time writes the whole context
//! to the cache again at the cache-write price, so a large context with an ended cache makes the next message
//! expensive. Only records of the main conversation count: a subagent has its own context and cache. When Claude
//! Code compacts the conversation, its `compact_boundary` record gives the size of the new, smaller context.
//!
//! Codex writes a `token_count` event after each request and a `compacted` record for each compaction. Its input
//! count holds the cached part. Agy and Pi give separate counts for the input and the cache. Grok gives a size in
//! its session signals. Only Claude Code gives a cache lifetime.

use std::time::Duration;

use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::compaction::CompactionTracker;

/// The most tokens that a context record can name; a larger value is not a real context size.
pub const MAX_CONTEXT_TOKENS: u64 = horizon_sync_protocol::MAX_AGENT_CONTEXT_TOKENS;

const SHORT_CACHE_LIFETIME: Duration = Duration::from_mins(5);
const LONG_CACHE_LIFETIME: Duration = Duration::from_hours(1);

/// The context size of the last request of an agent's main conversation, and when the prompt cache entry of that
/// request ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AgentContextUse {
    /// The tokens of the context of the last request.
    pub context_tokens: u64,
    /// When the prompt cache entry ends, in Unix milliseconds. `None` when the record does not give the time of
    /// the request or the cache lifetime that it asked for.
    pub cache_expires_at_ms: Option<u64>,
}

impl AgentContextUse {
    pub(super) fn from_input_parts(usage: &Value, fields: &[&str]) -> Option<Self> {
        let tokens = fields
            .iter()
            .try_fold(0_u64, |sum, &key| sum.checked_add(usage.get(key)?.as_u64()?))?;
        Self::without_cache_time(tokens)
    }

    pub(super) fn without_cache_time(context_tokens: u64) -> Option<Self> {
        (1..=MAX_CONTEXT_TOKENS).contains(&context_tokens).then_some(Self {
            context_tokens,
            cache_expires_at_ms: None,
        })
    }

    /// Whether the prompt cache entry ended at `now_ms`, so the next request writes the whole context again.
    /// `false` when the end of the cache lifetime is not known.
    #[must_use]
    pub fn cache_ended(&self, now_ms: u64) -> bool {
        self.cache_expires_at_ms.is_some_and(|end| now_ms >= end)
    }
}

/// Whether a transcript line can hold a context record, so other lines are not parsed for it.
pub(super) fn line_may_hold_context(bytes: &[u8]) -> bool {
    let holds = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    (holds(b"\"usage\"") && holds(b"assistant"))
        || holds(COMPACT_BOUNDARY.as_bytes())
        || holds(b"\"token_count\"")
        || holds(CODEX_COMPACTED_TYPE)
}

/// Whether the start of a line that is too long to parse belongs to a Codex `compacted` record. The record holds the
/// new history, so it is often longer than the line limit. Its type stands before its payload.
pub(super) fn oversized_line_is_codex_compaction(prefix: &[u8]) -> bool {
    let position = |needle: &[u8]| prefix.windows(needle.len()).position(|w| w == needle);
    position(CODEX_COMPACTED_TYPE).is_some_and(|at| position(b"\"payload\"").is_none_or(|payload| at < payload))
}

/// Applies one parsed transcript record of the main conversation to the context use of the session, and counts it in
/// `compactions`. A request replaces the context use. A compaction replaces it with the size of the compacted context, which has no cache entry yet, or
/// removes it when the record does not give that size. Other records leave it as it is.
pub(super) fn apply_context_record(
    current: &mut Option<AgentContextUse>,
    compactions: &mut CompactionTracker,
    val: &Value,
) {
    if let Some(request) = request_context(val) {
        compactions.request(request_id(val), request.context_tokens);
        *current = Some(request);
    } else if let Some((request, id)) = codex_request_context(val) {
        compactions.request(id.as_deref(), request.context_tokens);
        *current = Some(request);
    } else if is_codex_compaction(val) {
        apply_codex_compaction(current, compactions);
    } else if is_compaction(val) {
        compactions.compacted(val.pointer("/compactMetadata/trigger").and_then(Value::as_str) != Some("manual"));
        *current = val
            .pointer("/compactMetadata/postTokens")
            .and_then(Value::as_u64)
            .and_then(AgentContextUse::without_cache_time);
    }
}

/// Applies a Codex compaction. Its record gives no size of the new context: the next request gives it.
pub(super) fn apply_codex_compaction(current: &mut Option<AgentContextUse>, compactions: &mut CompactionTracker) {
    compactions.compacted(true);
    *current = None;
}

const COMPACT_BOUNDARY: &str = "compact_boundary";
const CODEX_COMPACTED_TYPE: &[u8] = b"\"type\":\"compacted\"";

fn is_codex_compaction(val: &Value) -> bool {
    val.get("type").and_then(Value::as_str) == Some("compacted") && val.get("payload").is_some()
}

/// The context use of a Codex `token_count` event, and the token total of the session as the identity of the request:
/// Codex can write the event again when only its rate limits changed.
fn codex_request_context(val: &Value) -> Option<(AgentContextUse, Option<String>)> {
    if val.get("type").and_then(Value::as_str) != Some("event_msg")
        || val.pointer("/payload/type").and_then(Value::as_str) != Some("token_count")
    {
        return None;
    }
    let info = val.pointer("/payload/info")?;
    let context_tokens = info.pointer("/last_token_usage/input_tokens").and_then(Value::as_u64)?;
    let total = info.pointer("/total_token_usage/total_tokens").and_then(Value::as_u64);
    let context = AgentContextUse::without_cache_time(context_tokens)?;
    Some((context, total.map(|total| total.to_string())))
}

/// The identity of a Claude Code request: one request can give an `assistant` record for each part of its answer.
fn request_id(val: &Value) -> Option<&str> {
    val.get("requestId")
        .or_else(|| val.pointer("/message/id"))
        .and_then(Value::as_str)
}

fn is_compaction(val: &Value) -> bool {
    val.get("type").and_then(Value::as_str) == Some("system")
        && val.get("subtype").and_then(Value::as_str) == Some(COMPACT_BOUNDARY)
}

/// The context use of one request record, or `None` when the record is not a request with a context.
fn request_context(val: &Value) -> Option<AgentContextUse> {
    if val.get("type").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let usage = val.pointer("/message/usage")?.as_object()?;
    let tokens = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let context_tokens = tokens("input_tokens")
        .saturating_add(tokens("cache_creation_input_tokens"))
        .saturating_add(tokens("cache_read_input_tokens"));
    if context_tokens == 0 || context_tokens > MAX_CONTEXT_TOKENS {
        return None;
    }
    let cache_expires_at_ms = record_time_ms(val)
        .zip(cache_lifetime(val, usage))
        .and_then(|(at, lifetime)| at.checked_add(u64::try_from(lifetime.as_millis()).ok()?));
    Some(AgentContextUse {
        context_tokens,
        cache_expires_at_ms,
    })
}

pub(super) fn record_time_ms(val: &Value) -> Option<u64> {
    let raw = val.get("timestamp")?.as_str()?;
    let parsed = OffsetDateTime::parse(raw, &Rfc3339).ok()?;
    u64::try_from(parsed.unix_timestamp_nanos() / 1_000_000).ok()
}

/// The cache lifetime of a request: the lifetime that Claude Code asked for, or else the lifetime of the cache
/// entry that the request wrote.
fn cache_lifetime(val: &Value, usage: &serde_json::Map<String, Value>) -> Option<Duration> {
    match val.get("promptCacheRequested").and_then(Value::as_str) {
        Some("5m") => return Some(SHORT_CACHE_LIFETIME),
        Some("1h") => return Some(LONG_CACHE_LIFETIME),
        _ => {}
    }
    let written = |key: &str| {
        usage
            .get("cache_creation")
            .and_then(|creation| creation.get(key))
            .and_then(Value::as_u64)
            .is_some_and(|tokens| tokens > 0)
    };
    if written("ephemeral_1h_input_tokens") {
        Some(LONG_CACHE_LIFETIME)
    } else if written("ephemeral_5m_input_tokens") {
        Some(SHORT_CACHE_LIFETIME)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::repository::{JsonlGitScanState, scan_jsonl_git_facts};
    use super::*;

    const AT_MS: u64 = 1_796_904_000_000;

    fn request(extra: &Value) -> Value {
        let mut val = json!({
            "type": "assistant",
            "timestamp": "2026-12-10T12:00:00.000Z",
            "message": {"usage": {
                "input_tokens": 2,
                "cache_creation_input_tokens": 52_675,
                "cache_read_input_tokens": 178_000,
                "output_tokens": 1_601
            }}
        });
        if let (Some(base), Some(more)) = (val.as_object_mut(), extra.as_object()) {
            base.extend(more.clone());
        }
        val
    }

    #[test]
    fn a_request_gives_the_context_size_and_the_end_of_the_requested_cache_lifetime() {
        let short = request_context(&request(&json!({"promptCacheRequested": "5m"})));
        assert_eq!(
            short,
            Some(AgentContextUse {
                context_tokens: 230_677,
                cache_expires_at_ms: Some(AT_MS + 300_000)
            })
        );
        let long = request_context(&request(&json!({"promptCacheRequested": "1h"})));
        assert_eq!(long.and_then(|c| c.cache_expires_at_ms), Some(AT_MS + 3_600_000));
    }

    #[test]
    fn the_written_cache_entry_gives_the_lifetime_when_the_record_does_not_name_it() {
        let mut val = request(&json!({}));
        val["message"]["usage"]["cache_creation"] = json!({"ephemeral_1h_input_tokens": 52_675});
        assert_eq!(
            request_context(&val).and_then(|c| c.cache_expires_at_ms),
            Some(AT_MS + 3_600_000)
        );
        val["message"]["usage"]["cache_creation"] =
            json!({"ephemeral_1h_input_tokens": 0, "ephemeral_5m_input_tokens": 9});
        assert_eq!(
            request_context(&val).and_then(|c| c.cache_expires_at_ms),
            Some(AT_MS + 300_000)
        );
    }

    #[test]
    fn a_record_without_a_time_or_a_lifetime_gives_the_size_only() {
        let no_lifetime = request_context(&request(&json!({}))).expect("context");
        assert_eq!(no_lifetime.context_tokens, 230_677);
        assert_eq!(no_lifetime.cache_expires_at_ms, None);
        assert!(!no_lifetime.cache_ended(u64::MAX));
        let bad_time = request(&json!({"promptCacheRequested": "5m", "timestamp": "yesterday"}));
        assert_eq!(request_context(&bad_time).and_then(|c| c.cache_expires_at_ms), None);
    }

    #[test]
    fn a_compaction_gives_the_compacted_size_without_a_cache_state_or_removes_the_context() {
        let mut current = None;
        let mut pace = CompactionTracker::default();
        apply_context_record(
            &mut current,
            &mut pace,
            &request(&json!({"promptCacheRequested": "5m"})),
        );
        assert_eq!(current.map(|c| c.context_tokens), Some(230_677));

        apply_context_record(
            &mut current,
            &mut pace,
            &json!({"type": "user", "message": {"content": "next"}}),
        );
        assert_eq!(
            current.map(|c| c.context_tokens),
            Some(230_677),
            "other records change nothing"
        );

        let compaction =
            |metadata: Value| json!({"type": "system", "subtype": "compact_boundary", "compactMetadata": metadata});
        apply_context_record(
            &mut current,
            &mut pace,
            &compaction(json!({"preTokens": 366_807, "postTokens": 46_965})),
        );
        assert_eq!(
            current,
            Some(AgentContextUse {
                context_tokens: 46_965,
                cache_expires_at_ms: None
            })
        );

        apply_context_record(&mut current, &mut pace, &compaction(json!({"preTokens": 366_807})));
        assert_eq!(current, None, "a compaction without the new size removes the old size");
    }

    fn token_count(input: u64, total: u64) -> Value {
        json!({"type": "event_msg", "payload": {"type": "token_count", "info": {
            "total_token_usage": {"total_tokens": total},
            "last_token_usage": {"input_tokens": input, "cached_input_tokens": input / 2, "output_tokens": 203}
        }}})
    }

    #[test]
    fn a_codex_request_gives_its_input_size_without_a_cache_state_until_a_compaction() {
        let mut current = None;
        let mut pace = CompactionTracker::default();
        apply_context_record(&mut current, &mut pace, &token_count(214_000, 900_000));
        assert_eq!(
            current,
            Some(AgentContextUse {
                context_tokens: 214_000,
                cache_expires_at_ms: None
            })
        );
        for ignored in [
            json!({"type": "event_msg", "payload": {"type": "token_count", "info": null}}),
            token_count(0, 1),
            token_count(MAX_CONTEXT_TOKENS + 1, 1),
            json!({"type": "response_item", "payload": {"type": "token_count"}}),
        ] {
            apply_context_record(&mut current, &mut pace, &ignored);
            assert_eq!(current.map(|c| c.context_tokens), Some(214_000), "{ignored}");
        }
        apply_context_record(
            &mut current,
            &mut pace,
            &json!({"type": "compacted", "payload": {"message": ""}}),
        );
        assert_eq!(current, None);
    }

    #[test]
    fn both_agents_give_a_compaction_pace_from_their_records() {
        let claude = |n: u64| {
            let mut val = request(&json!({"requestId": format!("req-{n}")}));
            val["message"]["usage"]["cache_read_input_tokens"] = json!(75_323 + n);
            val
        };
        let boundary = json!({"type": "system", "subtype": "compact_boundary", "compactMetadata": {"trigger": "auto"}});
        let codex_boundary = json!({"type": "compacted", "payload": {"message": ""}});
        let codex = |n: u64| token_count(128_000 + n, 1_000 + n);
        let runs: [(&dyn Fn(u64) -> Value, &Value); 2] = [(&claude, &boundary), (&codex, &codex_boundary)];
        for (request, boundary) in runs {
            let (mut current, mut pace) = (None, CompactionTracker::default());
            for n in 0..12 {
                // Each request writes two records with the same identity.
                apply_context_record(&mut current, &mut pace, &request(n));
                apply_context_record(&mut current, &mut pace, &request(n));
                if n % 3 == 2 {
                    apply_context_record(&mut current, &mut pace, boundary);
                }
            }
            let pace = pace.pace().expect("pace");
            assert_eq!(
                (pace.requests, pace.start_tokens, pace.end_tokens),
                (3, 128_009, 128_011)
            );
        }
    }

    #[test]
    fn a_codex_compaction_longer_than_the_line_limit_counts() {
        use std::io::Write as _;

        let dir = tempfile::tempdir().expect("fixture");
        let path = dir.path().join("rollout.jsonl");
        let mut file = std::fs::File::create(&path).expect("transcript");
        let mut state = JsonlGitScanState::default();
        let long = json!({"message": "x".repeat(200_000)});
        let mut facts = None;
        for cycle in 0..4 {
            for n in 0..10 {
                writeln!(file, "{}", token_count(128_000 + n * 1_000, 1 + cycle * 10 + n)).expect("request");
            }
            facts = scan_jsonl_git_facts(&path, &mut state);
            assert_eq!(
                facts
                    .as_ref()
                    .and_then(|facts| facts.context_use)
                    .map(|c| c.context_tokens),
                Some(137_000)
            );
            writeln!(
                file,
                r#"{{"timestamp":"t","ordinal":7,"type":"compacted","payload":{long}}}"#
            )
            .expect("compaction");
            facts = scan_jsonl_git_facts(&path, &mut state).or(facts);
        }
        let facts = facts.expect("facts");
        assert_eq!(facts.context_use, None);
        let pace = facts.compaction_pace.expect("pace");
        assert_eq!(
            (pace.requests, pace.start_tokens, pace.end_tokens),
            (10, 128_000, 137_000)
        );
    }

    #[test]
    fn only_the_type_of_a_long_line_makes_it_a_codex_compaction() {
        assert!(oversized_line_is_codex_compaction(
            br#"{"timestamp":"t","ordinal":9,"type":"compacted","payload":{"message":"#
        ));
        assert!(!oversized_line_is_codex_compaction(
            br#"{"timestamp":"t","type":"response_item","payload":{"x":{"type":"compacted"}"#
        ));
        assert!(!oversized_line_is_codex_compaction(br#"{"type":"response_item""#));
    }

    #[test]
    fn the_cache_ends_at_its_lifetime() {
        let context = request_context(&request(&json!({"promptCacheRequested": "5m"}))).expect("context");
        assert!(!context.cache_ended(AT_MS + 299_999));
        assert!(context.cache_ended(AT_MS + 300_000));
    }

    #[test]
    fn other_records_and_bad_sizes_give_no_context() {
        for val in [
            json!({"type": "user", "message": {"usage": {"input_tokens": 10}}}),
            json!({"type": "assistant", "message": {"usage": {"input_tokens": 0, "output_tokens": 0}}}),
            json!({"type": "assistant", "message": {"usage": "none"}}),
            json!({"type": "assistant", "message": {"content": []}}),
            json!({"type": "assistant", "message": {"usage": {"input_tokens": MAX_CONTEXT_TOKENS + 1}}}),
            json!({"type": "assistant", "message": {"usage": {"input_tokens": u64::MAX,
                "cache_read_input_tokens": u64::MAX}}}),
        ] {
            assert_eq!(request_context(&val), None, "{val}");
        }
        assert!(line_may_hold_context(
            br#"{"type":"system","subtype":"compact_boundary"}"#
        ));
        assert!(line_may_hold_context(br#"{"message":{"usage":{}},"type":"assistant"}"#));
        assert!(!line_may_hold_context(br#"{"type":"assistant","message":{}}"#));
        assert!(!line_may_hold_context(br#"{"type":"api-request","usage":{}}"#));
    }
}
