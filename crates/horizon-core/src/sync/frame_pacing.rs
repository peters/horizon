use std::time::{Duration, Instant};

use horizon_sync_protocol::{MAX_BROWSER_FPS, MIN_BROWSER_FPS};

/// How often the publisher looks for a frame that is late after its due time.
pub(crate) const FRAME_LOOK_INTERVAL: Duration = Duration::from_millis(5);

/// How long after a due time the publisher checks at `FRAME_LOOK_INTERVAL`
/// before returning to the normal poll interval for a still page.
pub(crate) const FRAME_LOOK_WINDOW: Duration = Duration::from_millis(50);

/// Lower bound for the socket read timeout (a timeout of zero is an error).
pub(crate) const MIN_READ_WAIT: Duration = Duration::from_millis(1);

const MIN_PUBLISHER_READ_POLL: Duration = Duration::from_millis(5);
const MAX_PUBLISHER_READ_POLL: Duration = Duration::from_millis(25);

/// The shortest time between two exported frames of one panel for a requested
/// frame rate. A request outside the protocol bounds gets the nearest bound.
pub(crate) fn export_interval(max_fps: u32) -> Duration {
    let fps = max_fps.clamp(MIN_BROWSER_FPS, MAX_BROWSER_FPS);
    Duration::from_millis(1_000 / u64::from(fps))
}

/// The schedule slot of an export at `now`, or `None` while the panel is not due.
///
/// Slots are at least one `interval` apart and each frame goes out at or after
/// its slot, so a panel sends at most `n + 1` frames in any time of `n`
/// intervals, and two frames are at least `3/4` of an interval apart.
///
/// When an export runs at most `interval / 4` after `due`, the slot stays at
/// `due` so wake lateness or encoding another panel does not lower the rate.
/// When it is later than that, a new schedule starts at `now` with no catch-up
/// burst.
pub(crate) fn due_slot(prev_slot: Option<Instant>, now: Instant, interval: Duration) -> Option<Instant> {
    let Some(prev) = prev_slot else {
        return Some(now);
    };
    let due = prev.checked_add(interval)?;
    if now < due {
        return None;
    }
    if now.saturating_duration_since(due) <= interval / 4 {
        Some(due)
    } else {
        Some(now)
    }
}

/// How long the publisher may wait before it must look at this panel again.
///
/// Returns `None` before the first export or after `FRAME_LOOK_WINDOW` past the
/// due time, so an unwatched or still page uses the normal poll interval.
pub(crate) fn frame_wait(prev_slot: Option<Instant>, now: Instant, interval: Duration) -> Option<Duration> {
    let prev = prev_slot?;
    let due = prev.checked_add(interval)?;
    if now < due {
        return Some(due.saturating_duration_since(now));
    }
    if now.saturating_duration_since(due) < FRAME_LOOK_WINDOW {
        Some(FRAME_LOOK_INTERVAL)
    } else {
        None
    }
}

/// The shorter of the waits of two frame sources (a browser page and a device panel),
/// so that one read wait for each publisher pass keeps the rate of both.
pub(crate) fn earliest_wait(first: Option<Duration>, second: Option<Duration>) -> Option<Duration> {
    match (first, second) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (wait, None) | (None, wait) => wait,
    }
}

/// Socket read wait for the next publisher pass, clamped below by `MIN_READ_WAIT`.
pub(crate) fn read_wait(poll: Duration, frame_wait: Option<Duration>) -> Duration {
    frame_wait.map_or(poll, |wait| poll.min(wait)).max(MIN_READ_WAIT)
}

/// Clamp the configured publisher poll interval to the socket read-timeout bounds.
pub(crate) fn publisher_read_poll(poll_interval: Duration) -> Duration {
    poll_interval.clamp(MIN_PUBLISHER_READ_POLL, MAX_PUBLISHER_READ_POLL)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        FRAME_LOOK_INTERVAL, FRAME_LOOK_WINDOW, MIN_READ_WAIT, due_slot, earliest_wait, export_interval, frame_wait,
        publisher_read_poll, read_wait,
    };

    const POLL: Duration = Duration::from_millis(25);
    const ENCODE_COST: Duration = Duration::from_millis(8);
    const WAKE_LATENESS: Duration = Duration::from_millis(3);

    fn simulate_loop(max_fps: u32, total: Duration, paced: bool) -> Vec<Instant> {
        let interval = export_interval(max_fps);
        let start = Instant::now();
        let end = start + total;
        let mut now = start;
        let mut prev_slot = None;
        let mut sent = Vec::new();

        while now < end {
            let wait = if paced {
                read_wait(POLL, frame_wait(prev_slot, now, interval))
            } else {
                POLL
            };
            now += wait + WAKE_LATENESS;
            if now >= end {
                break;
            }
            let next_slot = if paced {
                due_slot(prev_slot, now, interval)
            } else if prev_slot.is_none_or(|prev| now.saturating_duration_since(prev) >= interval) {
                Some(now)
            } else {
                None
            };
            if let Some(slot) = next_slot {
                now += ENCODE_COST;
                prev_slot = Some(slot);
                sent.push(now);
            }
        }
        sent
    }

    #[test]
    fn the_export_interval_follows_the_request_up_to_twenty_frames_each_second() {
        assert_eq!(export_interval(4), Duration::from_millis(250));
        assert_eq!(export_interval(10), Duration::from_millis(100));
        assert_eq!(export_interval(20), Duration::from_millis(50));
        assert_eq!(export_interval(60), Duration::from_millis(50), "more than the cap");
        assert_eq!(export_interval(0), Duration::from_secs(1), "less than the minimum");
    }

    #[test]
    fn due_slot_handles_first_early_slightly_late_and_very_late() {
        let base = Instant::now();
        let interval = Duration::from_millis(50);

        // No previous slot: due immediately at now.
        assert_eq!(due_slot(None, base, interval), Some(base));

        // Before due: not due yet.
        assert_eq!(due_slot(Some(base), base + Duration::from_millis(49), interval), None);

        // Exactly at due: keeps phase at due.
        let due = base + interval;
        assert_eq!(due_slot(Some(base), due, interval), Some(due));

        // Slightly late (at most interval / 4 = 12 ms): keeps phase at due.
        assert_eq!(
            due_slot(Some(base), due + Duration::from_millis(12), interval),
            Some(due)
        );

        // Later than interval / 4 (13 ms): starts a new schedule at now.
        let very_late = due + Duration::from_millis(13);
        assert_eq!(due_slot(Some(base), very_late, interval), Some(very_late));
    }

    #[test]
    fn frame_wait_handles_first_before_due_look_window_and_still_page() {
        let base = Instant::now();
        let interval = Duration::from_millis(50);
        let due = base + interval;

        // No previous slot: normal poll finds the first frame.
        assert_eq!(frame_wait(None, base, interval), None);

        // Before due: exact remaining time.
        assert_eq!(
            frame_wait(Some(base), base + Duration::from_millis(32), interval),
            Some(Duration::from_millis(18))
        );

        // At due and inside the look window: check every FRAME_LOOK_INTERVAL.
        assert_eq!(frame_wait(Some(base), due, interval), Some(FRAME_LOOK_INTERVAL));
        assert_eq!(
            frame_wait(
                Some(base),
                due + FRAME_LOOK_WINDOW.saturating_sub(Duration::from_millis(1)),
                interval
            ),
            Some(FRAME_LOOK_INTERVAL)
        );

        // At and after the end of the look window: still page returns to normal poll.
        assert_eq!(frame_wait(Some(base), due + FRAME_LOOK_WINDOW, interval), None);
        assert_eq!(
            frame_wait(Some(base), due + FRAME_LOOK_WINDOW + Duration::from_secs(1), interval),
            None
        );
    }

    #[test]
    fn read_wait_uses_smaller_wait_and_never_drops_below_min_read_wait() {
        let poll = Duration::from_millis(25);
        assert_eq!(read_wait(poll, None), poll);
        assert_eq!(read_wait(poll, Some(Duration::from_millis(40))), poll);
        assert_eq!(
            read_wait(poll, Some(Duration::from_millis(10))),
            Duration::from_millis(10)
        );
        assert_eq!(read_wait(poll, Some(Duration::ZERO)), MIN_READ_WAIT);
        assert_eq!(read_wait(Duration::ZERO, None), MIN_READ_WAIT);
    }

    #[test]
    fn publisher_read_poll_clamps_to_five_through_twenty_five_milliseconds() {
        assert_eq!(publisher_read_poll(Duration::from_millis(1)), Duration::from_millis(5));
        assert_eq!(publisher_read_poll(Duration::from_millis(5)), Duration::from_millis(5));
        assert_eq!(
            publisher_read_poll(Duration::from_millis(15)),
            Duration::from_millis(15)
        );
        assert_eq!(
            publisher_read_poll(Duration::from_millis(35)),
            Duration::from_millis(25)
        );
    }

    #[test]
    fn simulated_loop_delivers_requested_rates_and_fixes_old_twenty_fps_shortfall() {
        let total = Duration::from_secs(10);

        let paced_20 = simulate_loop(20, total, true);
        assert!(
            (199..=201).contains(&paced_20.len()),
            "paced 20 fps produced {} frames in 10 s",
            paced_20.len()
        );

        let paced_10 = simulate_loop(10, total, true);
        assert!(
            (99..=101).contains(&paced_10.len()),
            "paced 10 fps produced {} frames in 10 s",
            paced_10.len()
        );

        let paced_4 = simulate_loop(4, total, true);
        assert!(
            (39..=41).contains(&paced_4.len()),
            "paced 4 fps produced {} frames in 10 s",
            paced_4.len()
        );

        let unpaced_20 = simulate_loop(20, total, false);
        assert!(
            unpaced_20.len() < 180,
            "old unpaced 20 fps should fall below 180 frames in 10 s, got {}",
            unpaced_20.len()
        );
    }

    #[test]
    fn simulated_loop_respects_window_and_spacing_bounds() {
        for fps in [4u32, 10, 20] {
            let interval = export_interval(fps);
            let min_gap = interval.saturating_sub(interval / 4);
            let sent = simulate_loop(fps, Duration::from_secs(10), true);
            assert!(sent.len() >= 2, "fps={fps}: the simulation sent {} frames", sent.len());

            for pair in sent.windows(2) {
                let gap = pair[1].saturating_duration_since(pair[0]);
                assert!(
                    gap >= min_gap,
                    "fps={fps}: two frames were only {gap:?} apart (min {min_gap:?})"
                );
            }

            for n in [1usize, 2, 5, 10, 20] {
                let window = interval.saturating_mul(u32::try_from(n).unwrap_or(1));
                for (i, &t_start) in sent.iter().enumerate() {
                    let count = sent[i..]
                        .iter()
                        .take_while(|&&t| t.saturating_duration_since(t_start) <= window)
                        .count();
                    assert!(
                        count <= n + 1,
                        "fps={fps}, n={n}: window held {count} frames (max {})",
                        n + 1
                    );
                }
            }
        }
    }

    #[test]
    fn still_page_returns_to_normal_poll_after_look_window() {
        let base = Instant::now();
        let interval = export_interval(20);
        let due = base + interval;
        let after_window = due + FRAME_LOOK_WINDOW;

        let fw = frame_wait(Some(base), after_window, interval);
        assert_eq!(fw, None);
        assert_eq!(read_wait(POLL, fw), POLL);
    }

    #[test]
    fn one_read_wait_keeps_the_rate_of_a_browser_page_and_a_device_panel() {
        let poll = Duration::from_millis(25);
        let ms = Duration::from_millis;
        // Each source alone, both together in either order, and neither.
        assert_eq!(read_wait(poll, earliest_wait(Some(ms(8)), None)), ms(8));
        assert_eq!(read_wait(poll, earliest_wait(None, Some(ms(12)))), ms(12));
        assert_eq!(read_wait(poll, earliest_wait(Some(ms(8)), Some(ms(12)))), ms(8));
        assert_eq!(read_wait(poll, earliest_wait(Some(ms(30)), Some(ms(3)))), ms(3));
        assert_eq!(read_wait(poll, earliest_wait(None, None)), poll);
        // A frame that is due now still gets a read wait above zero.
        assert_eq!(
            read_wait(poll, earliest_wait(Some(Duration::ZERO), Some(ms(12)))),
            MIN_READ_WAIT
        );
    }
}
