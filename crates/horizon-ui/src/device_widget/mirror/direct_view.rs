//! The choice to show a direct desktop on this device. Only one device can show it at a time.
use std::borrow::Cow;

use egui::{Button, Ui};
use horizon_core::sync::SyncDeviceRole;
use horizon_core::{DirectView, SyncDeviceMirrorHandle};

use super::DeviceUiState;

pub(super) fn direct_view_text(view: &DirectView) -> Cow<'static, str> {
    match view {
        DirectView::Open | DirectView::TakeOver => "Opening the direct connection…".into(),
        DirectView::Ended(Some(viewer)) => format!("Open on {viewer}. Only one device can show it at a time.").into(),
        DirectView::Ended(None) => {
            "This desktop is not open here now. The connection ended, or another device has the desktop open.".into()
        }
        DirectView::Closed | DirectView::Relayed => {
            "Open here to see this desktop. Only one device can show it at a time.".into()
        }
    }
}

impl DeviceUiState {
    pub(super) fn direct_view_row(&mut self, ui: &mut Ui, mirror: &SyncDeviceMirrorHandle, interactive: bool) {
        let clicked = |ui: &mut Ui, label| ui.add_enabled(interactive, Button::new(label)).clicked();
        let changed = match mirror.direct_view() {
            DirectView::Relayed => false,
            DirectView::Open | DirectView::TakeOver => {
                let close = clicked(ui, "Close here");
                if close {
                    self.release_mirror_input(mirror);
                    let _ = mirror.set_interactive(false);
                    mirror.close_direct_view();
                }
                close
            }
            // The home gives a name only when it can also end the view of that device.
            DirectView::Ended(Some(_)) if mirror.role() == SyncDeviceRole::Full => {
                let take_over = clicked(ui, "Take over");
                if take_over {
                    mirror.take_over_direct_view();
                }
                take_over
            }
            DirectView::Closed | DirectView::Ended(_) => {
                let open = clicked(ui, "Open here");
                if open {
                    mirror.open_direct_view();
                }
                open
            }
        };
        if changed {
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synced_direct_desktop_names_the_device_that_shows_it() {
        let named = direct_view_text(&DirectView::Ended(Some("Office laptop".into())));
        assert_eq!(named, "Open on Office laptop. Only one device can show it at a time.");
        assert_ne!(named, direct_view_text(&DirectView::Ended(None)));
    }
}
