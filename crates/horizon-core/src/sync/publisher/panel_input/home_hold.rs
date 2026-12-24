//! A hold of the terminal input of one panel that the home starts itself (SYNC-123).
//!
//! A `SetAgentModel` action holds the input of its panel from the moment that it enters the board action queue. When
//! the home types into an agent at a moment of its own choice, no such action is open. The UI thread then asks for a
//! hold with [`SyncPublisher::hold_panel_input`] and types only while [`PanelInputHold::state`] is
//! [`PanelInputHoldState::Active`]. The publisher gives the hold when nothing of an away device is on its way to the
//! panel, and writes nothing to the panel until the hold ends.
//!
//! The hold is a value that the UI thread owns, and its drop ends the hold. So each path that forgets the work in the
//! panel (done, failed, cancelled, panel closed, agent ended) also frees the input. An owner that keeps the value too
//! long loses the hold after [`MAX_HOLD`].

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::{ActionKey, HeldPanelInputs, MAX_HOLD};
use crate::sync::{PublisherSlot, SyncPublisher};

/// The sender part of the key of a hold of the home. No device has an empty id, so the key never meets the key of a
/// `SetAgentModel` action.
const HOME_OWNER: &str = "";
/// How long the owner of a hold may type. It ends before [`MAX_HOLD`], so an owner that looked at the state directly
/// before a write has finished that write when the publisher frees the input.
const MAX_USE: Duration = MAX_HOLD.saturating_sub(Duration::from_secs(5));

/// What the owner of a [`PanelInputHold`] may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelInputHoldState {
    /// Input of an away device can still reach the panel. Do not type yet.
    Waiting,
    /// The input of away devices waits. The home may type.
    Active,
    /// The time limit passed or the publisher stopped. Do not type any more; ask for a new hold.
    Ended,
}

#[derive(Clone, Copy)]
enum Grant {
    Waiting,
    Since(Instant),
    Ended,
}

struct HoldEntry {
    id: u64,
    panel_id: String,
    grant: Mutex<Grant>,
    is_released: AtomicBool,
}

impl HoldEntry {
    fn grant_lock(&self) -> MutexGuard<'_, Grant> {
        self.grant.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn state_at(&self, now: Instant) -> PanelInputHoldState {
        match *self.grant_lock() {
            Grant::Waiting => PanelInputHoldState::Waiting,
            Grant::Since(start) if now.saturating_duration_since(start) < MAX_USE => PanelInputHoldState::Active,
            Grant::Since(_) | Grant::Ended => PanelInputHoldState::Ended,
        }
    }

    fn key(&self) -> ActionKey {
        (HOME_OWNER.to_owned(), self.id)
    }
}

/// The holds that the UI thread asked for and did not drop, or whose end the publisher did not see yet.
#[derive(Default)]
pub(crate) struct HomeInputHolds {
    next_id: AtomicU64,
    entries: Mutex<Vec<Arc<HoldEntry>>>,
}

impl HomeInputHolds {
    fn entries_lock(&self) -> MutexGuard<'_, Vec<Arc<HoldEntry>>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn request(&self, panel_id: &str) -> Arc<HoldEntry> {
        let entry = Arc::new(HoldEntry {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            panel_id: panel_id.to_owned(),
            grant: Mutex::new(Grant::Waiting),
            is_released: AtomicBool::new(false),
        });
        self.entries_lock().push(Arc::clone(&entry));
        entry
    }
}

/// The input of away devices to one panel waits while this value lives and its state is
/// [`PanelInputHoldState::Active`]. A drop frees the input in its order of arrival.
#[must_use = "a drop ends the hold"]
pub struct PanelInputHold {
    entry: Arc<HoldEntry>,
    slot: Arc<PublisherSlot>,
}

impl PanelInputHold {
    /// Look at the state directly before each write to the panel.
    #[must_use]
    pub fn state(&self) -> PanelInputHoldState {
        if self.slot.is_stopped() {
            return PanelInputHoldState::Ended;
        }
        self.entry.state_at(Instant::now())
    }
}

impl Drop for PanelInputHold {
    fn drop(&mut self) {
        self.entry.is_released.store(true, Ordering::Release);
        self.slot.wake();
    }
}

impl SyncPublisher {
    /// Ask that the terminal input of away devices to `panel_id` waits. The publisher answers in
    /// [`PanelInputHold::state`], also while the hub is away.
    pub fn hold_panel_input(&self, panel_id: &str) -> PanelInputHold {
        let entry = self.0.home_input_holds.request(panel_id);
        self.0.wake();
        PanelInputHold {
            entry,
            slot: Arc::clone(&self.0),
        }
    }
}

impl HeldPanelInputs {
    /// End each overdue hold, then give and end the holds of the home. The freed inputs go to the release queue.
    pub(in crate::sync::publisher) fn settle_holds(&mut self, holds: &HomeInputHolds, now: Instant) {
        self.take_overdue_and_queue(now);
        let mut entries = holds.entries_lock();
        if entries.is_empty() {
            return;
        }
        self.purge_expired_pastes(now);
        entries.retain(|entry| {
            let key = entry.key();
            if entry.is_released.load(Ordering::Acquire) {
                self.finish_and_queue(&key, now);
                return false;
            }
            let mut grant = entry.grant_lock();
            match *grant {
                Grant::Waiting if self.is_panel_quiet(&entry.panel_id) => {
                    self.switches.insert(key, (entry.panel_id.clone(), now));
                    *grant = Grant::Since(now);
                }
                Grant::Since(_) if !self.switches.contains_key(&key) => *grant = Grant::Ended,
                Grant::Waiting | Grant::Since(_) | Grant::Ended => {}
            }
            true
        });
    }

    /// Nothing of an away device is on its way to `panel`: no paste without its end or its Enter, no text that waits
    /// for its Enter, no released input, and no other model change.
    fn is_panel_quiet(&self, panel: &str) -> bool {
        !self.is_panel_held(panel) && !self.active_pastes.contains_key(panel) && !self.release_ready.contains_key(panel)
    }
}

#[cfg(test)]
mod tests;
