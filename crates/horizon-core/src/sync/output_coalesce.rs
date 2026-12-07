//! Per-panel terminal output coalescing for the home sync publisher.
//!
//! After a quiet period of at least `cadence`, the first terminal change exports
//! after `FIRST_OUTPUT_COALESCE` (currently immediate) so isolated keystroke echoes
//! do not wait for a poll tick. Subsequent changes within `cadence` wait until
//! `last_export + cadence`, keeping burst output batched under the existing rate bound.

use std::time::{Duration, Instant};

/// Delay before exporting the first terminal change after a quiet period.
/// Bounded to at most 5 ms so isolated keystroke echoes leave without waiting
/// for a poll tick.
pub(crate) const FIRST_OUTPUT_COALESCE: Duration = Duration::ZERO;

/// Result of evaluating whether a panel should export terminal output now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CoalesceDecision {
    /// No pending terminal change.
    Idle,
    /// Export now; the coalescer has recorded this export timestamp.
    ExportNow,
    /// Defer export until the returned instant to batch burst output.
    WaitUntil(Instant),
}

/// Deterministic per-panel coalescing state (injected `Instant`, zero sleeps).
#[derive(Default, Debug)]
pub(crate) struct OutputCoalescer {
    last_export: Option<Instant>,
    pending_since: Option<Instant>,
}

impl OutputCoalescer {
    pub(crate) fn reset(&mut self) {
        self.last_export = None;
        self.pending_since = None;
    }

    pub(crate) fn mark_exported(&mut self, now: Instant) {
        self.last_export = Some(now);
        self.pending_since = None;
    }

    pub(crate) fn check(&mut self, has_change: bool, now: Instant, cadence: Duration) -> CoalesceDecision {
        if !has_change {
            self.pending_since = None;
            return CoalesceDecision::Idle;
        }
        let first_seen = *self.pending_since.get_or_insert(now);
        let due = match self.last_export {
            Some(last) if now.saturating_duration_since(last) < cadence => last + cadence,
            _ => first_seen + FIRST_OUTPUT_COALESCE,
        };
        if now >= due {
            self.last_export = Some(now);
            self.pending_since = None;
            CoalesceDecision::ExportNow
        } else {
            CoalesceDecision::WaitUntil(due)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{CoalesceDecision, FIRST_OUTPUT_COALESCE, OutputCoalescer};

    const CADENCE: Duration = Duration::from_millis(35);

    #[test]
    fn first_change_after_quiet_exports_without_waiting_for_cadence() {
        let mut c = OutputCoalescer::default();
        let t0 = Instant::now();
        assert_eq!(c.check(false, t0, CADENCE), CoalesceDecision::Idle);

        let d = c.check(true, t0 + Duration::from_millis(10), CADENCE);
        if FIRST_OUTPUT_COALESCE.is_zero() {
            assert_eq!(d, CoalesceDecision::ExportNow);
        } else {
            assert_eq!(
                d,
                CoalesceDecision::WaitUntil(t0 + Duration::from_millis(10) + FIRST_OUTPUT_COALESCE)
            );
            assert_eq!(
                c.check(true, t0 + Duration::from_millis(10) + FIRST_OUTPUT_COALESCE, CADENCE),
                CoalesceDecision::ExportNow
            );
        }

        // After another quiet period >= cadence, the next isolated change exports at once again.
        let t_later = t0 + Duration::from_millis(10) + FIRST_OUTPUT_COALESCE + CADENCE;
        assert_eq!(c.check(true, t_later, CADENCE), CoalesceDecision::ExportNow);
    }

    #[test]
    fn burst_output_within_cadence_batches_under_rate_bound() {
        let mut c = OutputCoalescer::default();
        let t0 = Instant::now();
        assert_eq!(c.check(true, t0, CADENCE), CoalesceDecision::ExportNow);

        // Simulate 100 rapid output chunks 1 ms apart (100 ms total).
        let mut exports = 1usize;
        for ms in 1..=100 {
            let now = t0 + Duration::from_millis(ms);
            match c.check(true, now, CADENCE) {
                CoalesceDecision::ExportNow => exports += 1,
                CoalesceDecision::WaitUntil(due) => {
                    assert!(due > now);
                    assert!(due <= now + CADENCE);
                }
                CoalesceDecision::Idle => panic!("unexpected idle during burst"),
            }
        }
        // At 35 ms cadence over 100 ms: t=0, t=35, t=70 -> 3 exports total.
        assert_eq!(exports, 3);
    }

    #[test]
    fn reset_allows_immediate_export_after_reconnect() {
        let mut c = OutputCoalescer::default();
        let t0 = Instant::now();
        assert_eq!(c.check(true, t0, CADENCE), CoalesceDecision::ExportNow);
        assert!(matches!(
            c.check(true, t0 + Duration::from_millis(5), CADENCE),
            CoalesceDecision::WaitUntil(_)
        ));
        c.reset();
        assert_eq!(
            c.check(true, t0 + Duration::from_millis(6), CADENCE),
            CoalesceDecision::ExportNow
        );
    }

    #[test]
    fn panels_coalesce_independently() {
        let mut panel_a = OutputCoalescer::default();
        let mut panel_b = OutputCoalescer::default();
        let t0 = Instant::now();

        assert_eq!(panel_a.check(true, t0, CADENCE), CoalesceDecision::ExportNow);
        assert!(matches!(
            panel_a.check(true, t0 + Duration::from_millis(2), CADENCE),
            CoalesceDecision::WaitUntil(_)
        ));
        // Quiet panel B still exports immediately while panel A is throttled.
        assert_eq!(
            panel_b.check(true, t0 + Duration::from_millis(2), CADENCE),
            CoalesceDecision::ExportNow
        );
    }
}
