//! When the background work of an agent has stopped.
//!
//! An agent that ends its turn with background work (a shell, a monitor or a
//! sub-agent) reports the count only when the turn ends. When that work dies
//! without a new turn, the panel keeps the count and looks busy for ever.
//! [`QuietWatch`] compares samples of the agent process: the work has stopped
//! when no child of the agent runs work in two samples and the agent used
//! almost no CPU time between them. An idle agent uses less than a tenth of a second a minute;
//! a sub-agent that streams a reply or runs tools uses more.
//!
//! Limit: a sub-agent that waits for a model reply with no output and no
//! process for the whole quiet time looks stopped.

use std::time::{Duration, Instant};

use super::AgentActivity;

/// The most CPU time, in clock ticks, that a quiet agent uses in one minute.
const QUIET_TICKS_PER_MINUTE: u64 = 20;

/// The samples of the agent process of one panel.
#[derive(Clone, Debug, Default)]
pub struct QuietWatch {
    last: Option<(AgentActivity, Instant)>,
    quiet_since: Option<Instant>,
}

impl QuietWatch {
    /// Records `sample`, read at `now`, and returns how long the agent has
    /// been quiet without a break. `None` when the agent is not quiet now, or
    /// when one sample of this process is not enough to know.
    pub fn observe(&mut self, sample: Option<AgentActivity>, now: Instant) -> Option<Duration> {
        let Some(sample) = sample else {
            *self = Self::default();
            return None;
        };
        let previous = self.last.replace((sample, now));
        let quiet_from = previous.filter(|(before, at)| {
            !before.child_work
                && !sample.child_work
                && before.pid == sample.pid
                && before.start_time == sample.start_time
                && quiet_between(before.cpu_ticks, sample.cpu_ticks, now.saturating_duration_since(*at))
        });
        let Some((_, at)) = quiet_from else {
            self.quiet_since = None;
            return None;
        };
        let since = *self.quiet_since.get_or_insert(at);
        Some(now.saturating_duration_since(since))
    }
}

fn quiet_between(before: u64, after: u64, elapsed: Duration) -> bool {
    let Some(used) = after.checked_sub(before) else {
        return false;
    };
    let elapsed_millis = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    elapsed_millis > 0 && used.saturating_mul(60_000) <= QUIET_TICKS_PER_MINUTE.saturating_mul(elapsed_millis)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{AgentActivity, QuietWatch};

    fn sample(pid: u32, cpu_ticks: u64, child_work: bool) -> AgentActivity {
        AgentActivity {
            pid,
            start_time: 1_000,
            cpu_ticks,
            child_work,
        }
    }

    #[test]
    fn an_agent_is_quiet_from_its_first_quiet_sample_until_it_works() {
        let start = Instant::now();
        let minute = |n: u64| start + Duration::from_mins(n);
        let mut watch = QuietWatch::default();

        assert_eq!(
            watch.observe(Some(sample(7, 100, false)), minute(0)),
            None,
            "one sample"
        );
        assert_eq!(
            watch.observe(Some(sample(7, 110, false)), minute(1)),
            Some(Duration::from_mins(1))
        );
        assert_eq!(
            watch.observe(Some(sample(7, 125, false)), minute(2)),
            Some(Duration::from_mins(2))
        );
        assert_eq!(
            watch.observe(Some(sample(7, 500, false)), minute(3)),
            None,
            "a busy minute"
        );
        assert_eq!(
            watch.observe(Some(sample(7, 505, false)), minute(4)),
            Some(Duration::from_mins(1)),
            "the quiet time starts again"
        );
    }

    #[test]
    fn the_cpu_limit_scales_with_the_time_between_samples() {
        let start = Instant::now();
        let mut watch = QuietWatch::default();
        watch.observe(Some(sample(7, 0, false)), start);
        assert_eq!(
            watch.observe(Some(sample(7, 100, false)), start + Duration::from_mins(5)),
            Some(Duration::from_mins(5)),
            "20 ticks a minute over five minutes"
        );
        assert_eq!(
            watch.observe(Some(sample(7, 121, false)), start + Duration::from_mins(6)),
            None
        );
        assert_eq!(
            watch.observe(Some(sample(7, 121, false)), start + Duration::from_mins(6)),
            None,
            "no time between two samples"
        );
    }

    #[test]
    fn child_work_another_process_or_no_process_is_not_quiet() {
        let start = Instant::now();
        let minute = |n: u64| start + Duration::from_mins(n);
        let mut watch = QuietWatch::default();
        watch.observe(Some(sample(7, 0, false)), minute(0));
        assert_eq!(
            watch.observe(Some(sample(7, 1, true)), minute(1)),
            None,
            "a background shell"
        );
        assert_eq!(
            watch.observe(Some(sample(8, 2, false)), minute(2)),
            None,
            "a new agent process"
        );
        assert_eq!(watch.observe(None, minute(3)), None, "no agent process");
        watch.observe(Some(sample(8, 2, true)), minute(3));
        assert_eq!(
            watch.observe(Some(sample(8, 2, false)), minute(4)),
            None,
            "the minute after child work does not count"
        );
        assert_eq!(
            watch.observe(Some(sample(8, 3, false)), minute(5)),
            Some(Duration::from_mins(1))
        );
    }
}
