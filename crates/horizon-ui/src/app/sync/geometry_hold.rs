//! Away-side hold on the layout of a mirror panel that the user drags or resizes.
//!
//! The home republishes its board while the gesture runs, and it applies the gesture only after
//! the pointer is released. Without a hold, each board summary moves the panel back to its old
//! home layout in the middle of the gesture.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use horizon_core::PanelId;

/// Upper limit of a hold while the pointer is down, in case the release never arrives.
const GESTURE_HOLD: Duration = Duration::from_secs(10);
/// Time that the home has to confirm the released layout before its own layout applies again.
const SETTLE_HOLD: Duration = Duration::from_secs(3);
const LAYOUT_EPSILON: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct PanelGeometry {
    pub position: [f32; 2],
    pub size: [f32; 2],
}

impl PanelGeometry {
    fn matches(self, other: Self) -> bool {
        let close =
            |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() <= LAYOUT_EPSILON && (a[1] - b[1]).abs() <= LAYOUT_EPSILON;
        close(self.position, other.position) && close(self.size, other.size)
    }
}

#[derive(Clone, Copy, Debug)]
struct Hold {
    gesture: bool,
    until: Instant,
}

#[derive(Debug, Default)]
pub(in crate::app) struct GeometryHolds(HashMap<PanelId, Hold>);

impl GeometryHolds {
    /// Keep the local layout of `panel_id` while the pointer moves or resizes it.
    pub(in crate::app) fn note_gesture(&mut self, panel_id: PanelId, now: Instant) {
        self.0.insert(
            panel_id,
            Hold {
                gesture: true,
                until: now + GESTURE_HOLD,
            },
        );
    }

    /// End the gesture on `panel_id` and wait a short time for the home to confirm it.
    pub(in crate::app) fn release_gesture(&mut self, panel_id: PanelId, now: Instant) {
        self.0.insert(
            panel_id,
            Hold {
                gesture: false,
                until: now + SETTLE_HOLD,
            },
        );
    }

    /// Whether reconcile keeps `local` instead of the home's `remote` layout for `panel_id`.
    /// A released hold ends when the home publishes the local layout or when it times out.
    pub(in crate::app) fn keeps_local(
        &mut self,
        panel_id: PanelId,
        local: PanelGeometry,
        remote: PanelGeometry,
        now: Instant,
    ) -> bool {
        let Some(hold) = self.0.get(&panel_id).copied() else {
            return false;
        };
        let confirmed = !hold.gesture && local.matches(remote);
        if now >= hold.until || confirmed {
            self.0.remove(&panel_id);
            return false;
        }
        true
    }

    pub(in crate::app) fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: PanelGeometry = PanelGeometry {
        position: [400.0, 120.0],
        size: [700.0, 420.0],
    };
    const HOME_OLD: PanelGeometry = PanelGeometry {
        position: [40.0, 40.0],
        size: [600.0, 400.0],
    };

    #[test]
    fn a_running_gesture_keeps_the_local_layout_even_when_it_matches() {
        let (mut holds, now) = (GeometryHolds::default(), Instant::now());
        let id = PanelId(7);
        holds.note_gesture(id, now);
        assert!(holds.keeps_local(id, LOCAL, HOME_OLD, now));
        assert!(holds.keeps_local(id, LOCAL, LOCAL, now));
        assert!(!holds.keeps_local(id, LOCAL, HOME_OLD, now + GESTURE_HOLD));
    }

    #[test]
    fn a_released_hold_ends_when_the_home_confirms_or_times_out() {
        let (mut holds, now) = (GeometryHolds::default(), Instant::now());
        let id = PanelId(7);
        holds.release_gesture(id, now);
        assert!(
            holds.keeps_local(id, LOCAL, HOME_OLD, now),
            "a stale summary must not move the panel back"
        );
        assert!(
            !holds.keeps_local(id, LOCAL, LOCAL, now),
            "the confirmed layout ends the hold"
        );
        assert!(
            !holds.keeps_local(id, LOCAL, HOME_OLD, now),
            "after the hold the home layout applies"
        );

        holds.release_gesture(id, now);
        assert!(!holds.keeps_local(id, LOCAL, HOME_OLD, now + SETTLE_HOLD));
    }

    #[test]
    fn panels_without_a_hold_follow_the_home() {
        let mut holds = GeometryHolds::default();
        assert!(!holds.keeps_local(PanelId(1), LOCAL, HOME_OLD, Instant::now()));
    }
}
