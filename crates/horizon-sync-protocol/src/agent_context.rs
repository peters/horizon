//! Bounds of the context use that a home publishes for an agent panel: the context size of the agent's last
//! request and the end of the prompt cache lifetime of that request. Both are display hints.

use crate::MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS;

/// The most tokens that `PanelSummary.agent_context_tokens` can name; a larger value is not a real context size.
pub const MAX_AGENT_CONTEXT_TOKENS: u64 = 100_000_000;

/// The longest prompt cache lifetime that an agent can ask for.
pub const MAX_AGENT_CACHE_LIFETIME_MS: u64 = 3_600_000;

/// Cleans the context use of a panel summary and returns `(agent_context_tokens, agent_cache_expires_at_ms)`.
///
/// Returns `(0, 0)` when the size is `0` (unknown) or above [`MAX_AGENT_CONTEXT_TOKENS`]. Returns `0` for the end
/// of the cache lifetime when it is later than `now_ms` plus [`MAX_AGENT_CACHE_LIFETIME_MS`] and
/// [`MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS`]: no cache entry can end that late. A time in the past stays, because
/// it tells that the cache ended.
#[must_use]
pub const fn sanitize_agent_context(tokens: u64, cache_expires_at_ms: u64, now_ms: u64) -> (u64, u64) {
    if tokens == 0 || tokens > MAX_AGENT_CONTEXT_TOKENS {
        return (0, 0);
    }
    let latest = now_ms
        .saturating_add(MAX_AGENT_CACHE_LIFETIME_MS)
        .saturating_add(MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS);
    if cache_expires_at_ms > latest {
        (tokens, 0)
    } else {
        (tokens, cache_expires_at_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW_MS: u64 = 1_796_904_000_000;

    #[test]
    fn a_real_size_and_a_possible_cache_end_stay() {
        let end = NOW_MS + 290_000;
        assert_eq!(sanitize_agent_context(230_677, end, NOW_MS), (230_677, end));
        assert_eq!(
            sanitize_agent_context(230_677, NOW_MS - 86_400_000, NOW_MS),
            (230_677, NOW_MS - 86_400_000),
            "a cache that ended long ago is still a cache that ended"
        );
        assert_eq!(sanitize_agent_context(46_965, 0, NOW_MS), (46_965, 0));
        let latest = NOW_MS + MAX_AGENT_CACHE_LIFETIME_MS + MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS;
        assert_eq!(
            sanitize_agent_context(MAX_AGENT_CONTEXT_TOKENS, latest, NOW_MS),
            (MAX_AGENT_CONTEXT_TOKENS, latest)
        );
    }

    #[test]
    fn an_unknown_or_impossible_size_clears_both_values_and_an_impossible_end_clears_the_end() {
        assert_eq!(sanitize_agent_context(0, NOW_MS + 1, NOW_MS), (0, 0));
        assert_eq!(
            sanitize_agent_context(MAX_AGENT_CONTEXT_TOKENS + 1, NOW_MS + 1, NOW_MS),
            (0, 0)
        );
        let too_late = NOW_MS + MAX_AGENT_CACHE_LIFETIME_MS + MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS + 1;
        assert_eq!(sanitize_agent_context(230_677, too_late, NOW_MS), (230_677, 0));
        assert_eq!(
            sanitize_agent_context(230_677, u64::MAX, u64::MAX - 5),
            (230_677, u64::MAX)
        );
    }
}
