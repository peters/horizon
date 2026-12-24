//! Congestion window of one sender, in segments.
//!
//! The growth after a loss is linear. A kernel can use a cubic curve, which is faster only when
//! losses are rare: see the limits of the model in the architecture record.

/// Window of a new connection and of a connection that was idle.
const INITIAL_SEGMENTS: u64 = 10;
/// Smallest window after a loss.
const MIN_THRESHOLD: u64 = 2;

pub(super) struct Window {
    segments: u64,
    /// Below this the window doubles in each round trip, above it the growth is linear.
    threshold: u64,
    linear_credit: u64,
}

impl Window {
    pub(super) const fn new() -> Self {
        Self::with_segments(INITIAL_SEGMENTS)
    }

    /// The connection setup has one packet on its way.
    pub(super) const fn for_setup() -> Self {
        Self::with_segments(1)
    }

    const fn with_segments(segments: u64) -> Self {
        Self {
            segments,
            threshold: u64::MAX,
            linear_credit: 0,
        }
    }

    pub(super) const fn segments(&self) -> u64 {
        self.segments
    }

    pub(super) fn acknowledged(&mut self, count: u64) {
        if self.segments < self.threshold {
            self.segments = self.segments.saturating_add(count).min(self.threshold);
            return;
        }
        // 9/17 segment in each round trip has the same average rate as the standard sender,
        // which adds one segment and halves its window after a loss.
        let price = 17 * self.segments;
        self.linear_credit += 9 * count;
        self.segments += self.linear_credit / price;
        self.linear_credit %= price;
    }

    /// Reduces the window to 0.7 after a loss.
    pub(super) fn lost(&mut self) {
        self.threshold = (self.segments * 7 / 10).max(MIN_THRESHOLD);
        self.segments = self.threshold;
    }

    /// Starts again from one segment after a timeout.
    pub(super) const fn timed_out(&mut self) {
        self.segments = 1;
    }

    /// Goes back to the window of a new connection after an idle time.
    pub(super) fn restarted(&mut self) {
        self.threshold = self.threshold.max(self.segments / 4 * 3);
        self.segments = self.segments.min(INITIAL_SEGMENTS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_doubles_until_a_loss_and_then_grows_by_nine_segments_in_seventeen_round_trips() {
        let mut window = Window::new();
        window.acknowledged(10);
        window.acknowledged(20);
        assert_eq!(window.segments(), 40);
        window.lost();
        assert_eq!(window.segments(), 28);
        for _ in 0..17 {
            window.acknowledged(window.segments());
        }
        assert!((36..=37).contains(&window.segments()), "{}", window.segments());
    }

    #[test]
    fn a_timeout_starts_from_one_segment_and_doubles_up_to_the_threshold() {
        let mut window = Window::with_segments(40);
        window.lost();
        window.timed_out();
        assert_eq!(window.segments(), 1);
        for count in [1, 2, 4, 8, 16] {
            window.acknowledged(count);
        }
        assert_eq!(window.segments(), 28);
    }

    #[test]
    fn an_idle_time_ends_a_large_window() {
        let mut window = Window::with_segments(100);
        window.lost();
        window.restarted();
        assert_eq!(window.segments(), 10);
        window.acknowledged(60);
        assert_eq!(window.segments(), 70);
    }
}
