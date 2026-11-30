//! When a change becomes one notification: the group of two seconds, the least
//! time between two notifications, and the share of one window of ten minutes.
//!
//! Every rule here takes the time as a value, so a test moves a clock and never
//! sleeps. The state holds no clock of its own and starts no timer.

use std::time::{Duration, Instant};

use super::{Change, Notice, SILENCE, body};

/// How long changes collect into one notification.
pub const GROUP: Duration = Duration::from_secs(2);

/// The least time between two notifications.
pub const SPACING: Duration = Duration::from_secs(2);

/// The most notifications that one window holds.
pub const CAPACITY: usize = 20;

/// The length of that window.
pub const WINDOW: Duration = Duration::from_mins(10);

/// The changes that wait and the notifications that left.
#[derive(Debug, Default)]
pub struct Bounds {
    /// The changes that the next notification tells.
    pending: Vec<Change>,
    /// The moment that the first pending change arrived.
    held_since: Option<Instant>,
    /// The moment of the last notification.
    sent_at: Option<Instant>,
    /// The start of the window and how many notifications it holds.
    window: Option<(Instant, usize)>,
    /// Whether the share of the window is spent, so only the focus of a window of
    /// Horizon ends the silence.
    silenced: bool,
}

impl Bounds {
    /// Records one change that the person did not see.
    pub fn note(&mut self, change: Change, now: Instant) {
        if self.silenced {
            return;
        }
        self.held_since.get_or_insert(now);
        self.pending.push(change);
    }

    /// The notice that is due at `now`, or `None` while the changes wait.
    ///
    /// A change leaves at the end of its group, and never sooner than
    /// [`SPACING`] after the notification before it. The share of the window
    /// becomes the one line of [`SILENCE`] and then silence.
    pub fn due(&mut self, several_workspaces: bool, now: Instant) -> Option<Notice> {
        if self.silenced {
            return None;
        }
        if now < self.due_instant()? {
            return None;
        }
        let notice = if self.spends_share(now) {
            self.pending.clear();
            Notice::new(SILENCE)
        } else {
            Notice::new(body(&self.pending, several_workspaces))
        };
        self.pending.clear();
        self.held_since = None;
        self.sent_at = Some(now);
        Some(notice)
    }

    /// When the next notification is due, for a frame that has to wake for it, or
    /// `None` while no change waits and while the silence holds.
    #[must_use]
    pub fn due_at(&self) -> Option<Instant> {
        if self.silenced {
            return None;
        }
        self.due_instant()
    }

    /// The moment that the pending changes leave: the end of their group, and
    /// never sooner than [`SPACING`] after the notification before them.
    fn due_instant(&self) -> Option<Instant> {
        let first = self.held_since?;
        let due = first + GROUP;
        Some(self.sent_at.map_or(due, |sent| due.max(sent + SPACING)))
    }

    /// Whether the share of the window is spent.
    #[must_use]
    pub fn silenced(&self) -> bool {
        self.silenced
    }

    /// The person is in front of a window of Horizon again: the changes that
    /// waited are seen in the sidebar, so they go, and the silence ends. The
    /// share of the window starts again with the person, because the share
    /// protects a person who is away from a flood of notifications.
    pub fn note_front(&mut self) {
        self.pending.clear();
        self.held_since = None;
        self.silenced = false;
        self.window = None;
    }

    /// Counts the notification that is due now in the window, and answers whether
    /// it spends the share of the window.
    fn spends_share(&mut self, now: Instant) -> bool {
        let (start, count) = match self.window {
            Some((start, count)) if now.duration_since(start) < WINDOW => (start, count),
            _ => (now, 0),
        };
        self.window = Some((start, count.saturating_add(1)));
        if count >= CAPACITY {
            self.silenced = true;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Bounds, CAPACITY, GROUP, SPACING, WINDOW};
    use crate::notify::{Change, ChangeKind, Notice, SILENCE};

    fn change(panel: &str) -> Change {
        Change {
            panel: panel.to_owned(),
            workspace: None,
            kind: ChangeKind::NeedsYou,
        }
    }

    fn body(notice: Option<&Notice>) -> String {
        notice.map(|notice| notice.body.clone()).unwrap_or_default()
    }

    #[test]
    fn a_change_leaves_at_the_end_of_its_group() {
        let start = Instant::now();
        let mut bounds = Bounds::default();
        bounds.note(change("Fix the sync"), start);
        assert!(bounds.due_at().is_some());
        assert_eq!(bounds.due_at(), Some(start + GROUP));
        assert!(
            bounds.due(false, start + GROUP / 2).is_none(),
            "the change still collects others"
        );
        let notice = bounds.due(false, start + GROUP);
        assert_eq!(body(notice.as_ref()), "Fix the sync needs you");
        assert!(bounds.due_at().is_none(), "the change left once");
        assert!(bounds.due(false, start + GROUP + Duration::from_secs(60)).is_none());
    }

    #[test]
    fn changes_of_one_group_become_one_notification() {
        let start = Instant::now();
        let mut bounds = Bounds::default();
        for (index, name) in ["a", "b", "c"].into_iter().enumerate() {
            let step = u64::try_from(index).expect("small index") * 500;
            bounds.note(change(name), start + Duration::from_millis(step));
        }
        let notice = bounds.due(false, start + GROUP);
        assert_eq!(
            body(notice.as_ref()),
            "3 agents need you",
            "one notification for the three"
        );
    }

    #[test]
    fn a_second_group_waits_for_the_spacing_of_the_notification_before_it() {
        let start = Instant::now();
        let mut bounds = Bounds::default();
        bounds.note(change("a"), start);
        let first = bounds.due(false, start + GROUP);
        assert_eq!(body(first.as_ref()), "a needs you");

        let after = start + GROUP;
        bounds.note(change("b"), after);
        assert!(
            bounds.due(false, after + Duration::from_millis(500)).is_none(),
            "the group of the second change ends two seconds after the first notification"
        );
        let second = bounds.due(false, after + SPACING);
        assert_eq!(body(second.as_ref()), "b needs you");
    }

    #[test]
    fn a_person_who_is_in_front_again_clears_the_changes_that_wait() {
        let start = Instant::now();
        let mut bounds = Bounds::default();
        bounds.note(change("Fix the sync"), start);
        bounds.note_front();
        assert!(bounds.due_at().is_none());
        assert!(
            bounds.due(false, start + GROUP).is_none(),
            "a cleared change sends nothing"
        );
    }

    #[test]
    fn the_share_of_one_window_is_twenty_and_ends_with_one_line() {
        let mut now = Instant::now();
        let mut bounds = Bounds::default();
        for index in 0..CAPACITY {
            bounds.note(change(&format!("panel {index}")), now);
            let notice = bounds.due(false, now + GROUP).expect("a notification of this change");
            assert_eq!(notice.body, format!("panel {index} needs you"));
            now += WINDOW / u32::try_from(CAPACITY + 1).expect("a share");
        }
        assert!(!bounds.silenced());
        assert_eq!(CAPACITY, 20);

        bounds.note(change("one more"), now);
        let last = bounds.due(false, now + GROUP).expect("the line that ends the share");
        assert_eq!(last.body, SILENCE);
        assert!(bounds.silenced());
        bounds.note(change("another"), now + GROUP);
        assert!(bounds.due(false, now + GROUP + GROUP).is_none(), "the silence holds");

        bounds.note_front();
        assert!(!bounds.silenced());
        let later = now + GROUP;
        bounds.note(change("after the silence"), later);
        let notice = bounds.due(false, later + GROUP).expect("the change after the pause");
        assert_eq!(notice.body, "after the silence needs you");
        assert!(!bounds.silenced());
    }

    #[test]
    fn the_window_of_ten_minutes_starts_again() {
        let mut now = Instant::now();
        let mut bounds = Bounds::default();
        for _ in 0..CAPACITY {
            bounds.note(change("panel"), now);
            assert!(bounds.due(false, now + GROUP).is_some());
            now += SPACING;
        }
        now += WINDOW;
        bounds.note(change("later"), now);
        let notice = bounds
            .due(false, now + GROUP)
            .expect("a notification of the next window");
        assert_eq!(notice.body, "later needs you");
        assert!(!bounds.silenced());
    }
}
