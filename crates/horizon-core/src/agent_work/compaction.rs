//! How often an agent compacts its conversation, counted from its own transcript.
//!
//! An agent compacts its conversation when the context reaches a limit, and then continues with a summary. Each
//! compaction writes a new context to the prompt cache and drops detail. A session whose context is almost full
//! again directly after a compaction compacts after a few requests, which costs tokens and loses detail each time.
//! Only the cycles between two automatic compactions count: the first cycle of a session starts with an empty
//! context, and a compaction that the person asked for says nothing about the limit.

use std::collections::VecDeque;

/// The newest cycles that give the pace, so that an old limit does not hide a new one.
const COUNTED_CYCLES: usize = 5;
/// The fewest cycles that show a pace and not one large request.
const MIN_CYCLES: usize = 3;
/// A session with fewer requests than this between two compactions compacts often.
const OFTEN_BELOW_REQUESTS: u32 = 20;

/// The pace of the newest automatic compactions of a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CompactionPace {
    /// The median count of requests between two compactions.
    pub requests: u32,
    /// The context of the first request after the compaction that started the newest full cycle.
    pub start_tokens: u64,
    /// The context of the last request before the compaction that ended that cycle.
    pub end_tokens: u64,
}

impl CompactionPace {
    /// Whether the session compacts so often that the person must know.
    #[must_use]
    pub fn is_often(&self) -> bool {
        self.requests < OFTEN_BELOW_REQUESTS
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cycle {
    requests: u32,
    start_tokens: u64,
    end_tokens: u64,
}

/// Counts the requests between the compactions of one transcript.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct CompactionTracker {
    /// Whether an automatic compaction started the cycle that runs now.
    counts: bool,
    current: Option<Cycle>,
    last_request: Option<String>,
    cycles: VecDeque<Cycle>,
}

impl CompactionTracker {
    /// Counts one request with the context `tokens`. An agent can write more than one record for a request: records
    /// that follow each other with the same `id` are one request.
    pub(super) fn request(&mut self, id: Option<&str>, tokens: u64) {
        let repeated = id.is_some() && self.last_request.as_deref() == id;
        if !repeated {
            self.last_request = id.map(str::to_owned);
        }
        match &mut self.current {
            Some(cycle) => {
                cycle.end_tokens = tokens;
                cycle.requests = cycle.requests.saturating_add(u32::from(!repeated));
            }
            None if repeated => {}
            None => {
                self.current = Some(Cycle {
                    requests: 1,
                    start_tokens: tokens,
                    end_tokens: tokens,
                });
            }
        }
    }

    /// Ends the cycle that runs now at a compaction.
    pub(super) fn compacted(&mut self, automatic: bool) {
        if let Some(cycle) = self.current.take()
            && self.counts
            && automatic
        {
            if self.cycles.len() == COUNTED_CYCLES {
                self.cycles.pop_front();
            }
            self.cycles.push_back(cycle);
        }
        self.counts = automatic;
    }

    /// The pace, or `None` before the session has enough full cycles.
    pub(super) fn pace(&self) -> Option<CompactionPace> {
        if self.cycles.len() < MIN_CYCLES {
            return None;
        }
        let newest = self.cycles.back()?;
        let mut requests: Vec<u32> = self.cycles.iter().map(|cycle| cycle.requests).collect();
        requests.sort_unstable();
        Some(CompactionPace {
            requests: *requests.get(requests.len() / 2)?,
            start_tokens: newest.start_tokens,
            end_tokens: newest.end_tokens,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cycle(tracker: &mut CompactionTracker, requests: u32, start: u64) {
        for n in 0..requests {
            tracker.request(None, start + u64::from(n) * 1_000);
        }
        tracker.compacted(true);
    }

    #[test]
    fn three_full_cycles_give_the_median_and_the_newest_sizes() {
        let mut tracker = CompactionTracker::default();
        cycle(&mut tracker, 200, 20_000);
        cycle(&mut tracker, 9, 120_000);
        cycle(&mut tracker, 30, 90_000);
        assert_eq!(tracker.pace(), None, "the first cycle starts empty and does not count");
        cycle(&mut tracker, 10, 128_000);
        let pace = tracker.pace().expect("pace");
        assert_eq!(
            pace,
            CompactionPace {
                requests: 10,
                start_tokens: 128_000,
                end_tokens: 137_000
            }
        );
        assert!(pace.is_often());
    }

    #[test]
    fn a_session_with_room_does_not_compact_often_and_old_cycles_leave() {
        let mut tracker = CompactionTracker::default();
        for _ in 0..4 {
            cycle(&mut tracker, 8, 130_000);
        }
        assert!(tracker.pace().is_some_and(|pace| pace.is_often()));
        for _ in 0..COUNTED_CYCLES {
            cycle(&mut tracker, OFTEN_BELOW_REQUESTS, 60_000);
        }
        let pace = tracker.pace().expect("pace");
        assert_eq!(pace.requests, OFTEN_BELOW_REQUESTS);
        assert!(!pace.is_often());
    }

    #[test]
    fn a_compaction_that_the_person_asked_for_ends_and_starts_no_counted_cycle() {
        let mut tracker = CompactionTracker::default();
        for automatic in [true, true, true, false, true] {
            tracker.request(None, 100_000);
            tracker.compacted(automatic);
        }
        assert_eq!(
            tracker.pace(),
            None,
            "only two cycles lie between automatic compactions"
        );
        tracker.request(None, 100_000);
        tracker.compacted(true);
        assert_eq!(tracker.pace().map(|pace| pace.requests), Some(1));
    }

    #[test]
    fn records_of_the_same_request_count_once_and_a_cycle_without_a_request_does_not_count() {
        let mut tracker = CompactionTracker::default();
        tracker.request(Some("r0"), 1_000);
        tracker.compacted(true);
        for id in ["a", "b", "c"] {
            tracker.request(Some(id), 50_000);
            tracker.request(Some(id), 50_000);
            tracker.compacted(true);
            tracker.request(Some(id), 50_000);
            tracker.compacted(true);
        }
        assert_eq!(tracker.pace().map(|pace| pace.requests), Some(1));
    }
}
