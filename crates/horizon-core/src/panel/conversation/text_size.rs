//! Per-panel text size scale for the Conversation view.

/// Percentage scale for the Conversation view text of one panel.
///
/// The inner value is always one of [`Self::STOPS`]. `100` means automatic
/// sizing from the panel width.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ConversationTextSize(u16);

impl ConversationTextSize {
    pub const STOPS: [u16; 8] = [80, 90, 100, 110, 125, 150, 175, 200];
    pub const AUTO: Self = Self(100);

    /// Snaps an arbitrary percentage to the nearest stop in [`Self::STOPS`].
    /// Ties break toward the smaller stop.
    #[must_use]
    pub fn from_percent(percent: u16) -> Self {
        let mut best = Self::STOPS[0];
        let mut best_distance = percent.abs_diff(best);
        for &stop in &Self::STOPS[1..] {
            let distance = percent.abs_diff(stop);
            if distance < best_distance {
                best = stop;
                best_distance = distance;
            }
        }
        Self(best)
    }

    #[must_use]
    pub const fn percent(self) -> u16 {
        self.0
    }

    #[must_use]
    pub fn factor(self) -> f32 {
        f32::from(self.0) / 100.0
    }

    #[must_use]
    pub const fn is_auto(self) -> bool {
        self.0 == Self::AUTO.0
    }

    /// Returns the next larger stop, staying at 200 %.
    #[must_use]
    pub fn larger(self) -> Self {
        let index = self.stop_index();
        let next = (index + 1).min(Self::STOPS.len() - 1);
        Self(Self::STOPS[next])
    }

    /// Returns the previous smaller stop, staying at 80 %.
    #[must_use]
    pub fn smaller(self) -> Self {
        let index = self.stop_index();
        Self(Self::STOPS[index.saturating_sub(1)])
    }

    fn stop_index(self) -> usize {
        Self::STOPS.iter().position(|&stop| stop == self.0).unwrap_or(2)
    }
}

impl Default for ConversationTextSize {
    fn default() -> Self {
        Self::AUTO
    }
}

#[cfg(test)]
mod tests {
    use super::ConversationTextSize;

    #[test]
    fn stops_and_auto_match_spec() {
        assert_eq!(ConversationTextSize::STOPS, [80, 90, 100, 110, 125, 150, 175, 200]);
        assert_eq!(ConversationTextSize::AUTO.percent(), 100);
        assert!(ConversationTextSize::AUTO.is_auto());
        assert_eq!(ConversationTextSize::default(), ConversationTextSize::AUTO);
        assert!((ConversationTextSize::AUTO.factor() - 1.0).abs() < f32::EPSILON);
        assert!((ConversationTextSize::from_percent(125).factor() - 1.25).abs() < f32::EPSILON);
        assert!(!ConversationTextSize::from_percent(125).is_auto());
    }

    #[test]
    fn from_percent_snaps_to_nearest_stop_with_ties_going_down() {
        assert_eq!(ConversationTextSize::from_percent(0).percent(), 80);
        assert_eq!(ConversationTextSize::from_percent(95).percent(), 90);
        assert_eq!(ConversationTextSize::from_percent(100).percent(), 100);
        assert_eq!(ConversationTextSize::from_percent(137).percent(), 125);
        assert_eq!(ConversationTextSize::from_percent(138).percent(), 150);
        assert_eq!(ConversationTextSize::from_percent(999).percent(), 200);
    }

    #[test]
    fn larger_and_smaller_step_and_clamp_at_ends() {
        let mut size = ConversationTextSize::from_percent(80);
        assert_eq!(size.smaller().percent(), 80);
        let mut forward = vec![size.percent()];
        for _ in 0..8 {
            size = size.larger();
            forward.push(size.percent());
        }
        assert_eq!(forward, vec![80, 90, 100, 110, 125, 150, 175, 200, 200]);

        let mut backward = vec![size.percent()];
        for _ in 0..8 {
            size = size.smaller();
            backward.push(size.percent());
        }
        assert_eq!(backward, vec![200, 175, 150, 125, 110, 100, 90, 80, 80]);
    }
}
