//! Home-side watched browser panel picture status slot and change-only publisher tracker.

use std::sync::{Mutex, PoisonError};

use crate::sync::browser::{BrowserFrameExporter, HomeBrowserPicture};
use crate::sync::{SyncPanelRegistration, SyncPublisher};

/// Shared publisher slot holding the latest watched browser panel picture status snapshot.
#[derive(Default)]
pub(crate) struct BrowserPictureSlot {
    pictures: Mutex<Vec<HomeBrowserPicture>>,
    #[cfg(test)]
    writes: std::sync::atomic::AtomicU64,
}

impl BrowserPictureSlot {
    pub(crate) fn set(&self, pictures: Vec<HomeBrowserPicture>) {
        *self.pictures.lock().unwrap_or_else(PoisonError::into_inner) = pictures;
        #[cfg(test)]
        self.writes.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    pub(crate) fn clear(&self) {
        let mut guard = self.pictures.lock().unwrap_or_else(PoisonError::into_inner);
        if !guard.is_empty() {
            guard.clear();
            #[cfg(test)]
            self.writes.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
    }

    pub(crate) fn snapshot(&self) -> Vec<HomeBrowserPicture> {
        self.pictures.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// Tracks the last published browser picture snapshot so `PublisherSlot` is only written on change.
#[derive(Default)]
pub(super) struct BrowserPictureTracker {
    last: Vec<HomeBrowserPicture>,
}

impl BrowserPictureTracker {
    /// Publish a new browser picture snapshot to `slot` only when it differs from `last`.
    pub(super) fn sync(
        &mut self,
        exporter: &BrowserFrameExporter,
        panels: &[&SyncPanelRegistration],
        slot: &BrowserPictureSlot,
    ) {
        let title_for = |panel_id: &str| {
            panels
                .iter()
                .find(|reg| reg.summary.panel_id == panel_id)
                .map_or("", |reg| reg.summary.name.as_str())
        };
        if !exporter.has_picture_status_change(&self.last, title_for) {
            return;
        }
        let next = exporter.picture_statuses(title_for);
        self.last.clone_from(&next);
        slot.set(next);
    }

    /// Clear cached picture state on reconnect or disconnect, optionally clearing the shared slot.
    pub(super) fn clear(&mut self, slot: Option<&BrowserPictureSlot>) {
        self.last.clear();
        if let Some(slot) = slot {
            slot.clear();
        }
    }
}

impl SyncPublisher {
    /// Picture format status for each browser panel that currently has active watchers.
    /// Returns an empty list while browser H.264 status reporting is disabled, disconnected, or stopped.
    #[must_use]
    pub fn browser_pictures(&self) -> Vec<HomeBrowserPicture> {
        if self.0.is_stopped() {
            return Vec::new();
        }
        self.0.browser_pictures.snapshot()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn browser_picture_write_count(&self) -> u64 {
        self.0
            .browser_pictures
            .writes
            .load(std::sync::atomic::Ordering::Acquire)
    }
}
