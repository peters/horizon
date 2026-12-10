//! The context size of an agent's last request and the end of its prompt cache lifetime, read from the agent's
//! own transcript.
//!
//! Claude Code writes the token usage of each request into the `assistant` records of its transcript. The context
//! of a request is its uncached input plus the input that it wrote to and read from the prompt cache. The provider
//! keeps a cache entry for a fixed lifetime after its last use. A request after that time writes the whole context
//! to the cache again at the cache-write price, so a large context with an ended cache makes the next message
//! expensive. Only records of the main conversation count: a subagent has its own context and cache. When Claude
//! Code compacts the conversation, its `compact_boundary` record gives the size of the new, smaller context.

use std::time::Duration;

use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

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
    (holds(b"\"usage\"") && holds(b"assistant")) || holds(COMPACT_BOUNDARY.as_bytes())
}

/// Applies one parsed transcript record of the main conversation to the context use of the session. A request
/// replaces it. A compaction replaces it with the size of the compacted context, which has no cache entry yet, or
/// removes it when the record does not give that size. Other records leave it as it is.
pub(super) fn apply_context_record(current: &mut Option<AgentContextUse>, val: &Value) {
    if let Some(request) = request_context(val) {
        *current = Some(request);
    } else if is_compaction(val) {
        *current = val
            .pointer("/compactMetadata/postTokens")
            .and_then(Value::as_u64)
            .filter(|tokens| (1..=MAX_CONTEXT_TOKENS).contains(tokens))
            .map(|context_tokens| AgentContextUse {
                context_tokens,
                cache_expires_at_ms: None,
            });
    }
}

const COMPACT_BOUNDARY: &str = "compact_boundary";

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
    let cache_expires_at_ms = request_time_ms(val)
        .zip(cache_lifetime(val, usage))
        .and_then(|(at, lifetime)| at.checked_add(u64::try_from(lifetime.as_millis()).ok()?));
    Some(AgentContextUse {
        context_tokens,
        cache_expires_at_ms,
    })
}

fn request_time_ms(val: &Value) -> Option<u64> {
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
        apply_context_record(&mut current, &request(&json!({"promptCacheRequested": "5m"})));
        assert_eq!(current.map(|c| c.context_tokens), Some(230_677));

        apply_context_record(&mut current, &json!({"type": "user", "message": {"content": "next"}}));
        assert_eq!(
            current.map(|c| c.context_tokens),
            Some(230_677),
            "other records change nothing"
        );

        let compaction =
            |metadata: Value| json!({"type": "system", "subtype": "compact_boundary", "compactMetadata": metadata});
        apply_context_record(
            &mut current,
            &compaction(json!({"preTokens": 366_807, "postTokens": 46_965})),
        );
        assert_eq!(
            current,
            Some(AgentContextUse {
                context_tokens: 46_965,
                cache_expires_at_ms: None
            })
        );

        apply_context_record(&mut current, &compaction(json!({"preTokens": 366_807})));
        assert_eq!(current, None, "a compaction without the new size removes the old size");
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
