//! Shared snapshot of watched device panel picture statuses on this home.

use horizon_core::browser::manifest::device::DeviceMirror;
use horizon_core::sync::HomeDevicePicture;

use super::HorizonApp;

/// Last known list of watched device panel picture statuses on this home.
#[derive(Default)]
pub(super) struct DeviceMirrorSnapshot {
    pictures: Vec<HomeDevicePicture>,
}

impl DeviceMirrorSnapshot {
    /// Apply a non-blocking read from Device Sync.
    ///
    /// `None` means the home service lock was busy; the last snapshot stays
    /// intact and `false` is returned. Returns `true` only when the list
    /// changed, so the caller can request a repaint only then.
    pub(super) fn apply(&mut self, next: Option<Vec<HomeDevicePicture>>) -> bool {
        let Some(next) = next else {
            return false;
        };
        if self.pictures == next {
            return false;
        }
        self.pictures = next;
        true
    }

    pub(super) fn for_panel(&self, panel_local_id: &str) -> Option<&HomeDevicePicture> {
        self.pictures
            .iter()
            .find(|picture| picture.panel_id() == panel_local_id)
    }

    pub(super) fn device_mirror(&self, panel_local_id: &str) -> Option<DeviceMirror> {
        self.for_panel(panel_local_id).map(DeviceMirror::from_home_picture)
    }

    #[cfg(test)]
    pub(super) fn set_for_test(&mut self, pictures: Vec<HomeDevicePicture>) {
        self.pictures = pictures;
    }

    #[cfg(test)]
    pub(super) fn pictures(&self) -> &[HomeDevicePicture] {
        &self.pictures
    }
}

impl HorizonApp {
    /// Refresh the home's watched device panel picture snapshot without
    /// blocking. Returns `true` only when the snapshot changed.
    pub(super) fn refresh_device_mirror_status(&mut self) -> bool {
        let next = self.sync.home_device_pictures();
        self.device_mirror_status.apply(next)
    }
}

#[cfg(test)]
mod tests;
