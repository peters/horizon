//! The choice to show a direct desktop on this device, and the other devices that show it.
use std::borrow::Cow;

use egui::{Button, RichText, Ui};
use horizon_core::{DirectView, MAX_DIRECT_DESKTOP_VIEWERS, SyncDeviceMirrorHandle};

use super::DeviceUiState;
use crate::theme;

pub(super) fn direct_view_text(view: DirectView, others: &[String]) -> Cow<'static, str> {
    match view {
        DirectView::Open => "Opening the direct connection…".into(),
        // The names are from the refusal and can be old.
        DirectView::Ended if others.len() >= MAX_DIRECT_DESKTOP_VIEWERS => format!(
            "This desktop is not open here now. {MAX_DIRECT_DESKTOP_VIEWERS} devices had it open, and it accepts no more."
        )
        .into(),
        // The reply has no reason, so do not state one as a fact.
        DirectView::Ended if !others.is_empty() => format!(
            "This desktop is not open here now. The connection ended or was refused while {} had it open. \
             Try again. If this continues, update the desktop helper: an older one accepts only one device.",
            others.join(", ")
        )
        .into(),
        DirectView::Ended => "This desktop is not open here now. The connection ended or was refused.".into(),
        DirectView::Closed | DirectView::Relayed => {
            "Open here to see this desktop. Several devices can show it at the same time.".into()
        }
    }
}

impl DeviceUiState {
    pub(super) fn direct_view_row(&mut self, ui: &mut Ui, mirror: &SyncDeviceMirrorHandle, interactive: bool) {
        let view = mirror.direct_view();
        if view == DirectView::Relayed {
            return;
        }
        let open = view == DirectView::Open;
        ui.horizontal_wrapped(|ui| {
            let label = if open { "Close here" } else { "Open here" };
            if ui.add_enabled(interactive, Button::new(label)).clicked() {
                if open {
                    self.release_mirror_input(mirror);
                    let _ = mirror.set_interactive(false);
                    mirror.close_direct_view();
                } else {
                    mirror.open_direct_view();
                }
                ui.ctx().request_repaint();
            }
            let others = mirror.direct_viewers();
            if open && !others.is_empty() {
                let text = format!("Also connected: {}", others.join(", "));
                ui.label(RichText::new(text).size(12.0).color(theme::FG_SOFT()));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synced_direct_desktop_explains_a_refusal_when_another_device_is_connected() {
        let alone = direct_view_text(DirectView::Ended, &[]);
        let other = direct_view_text(DirectView::Ended, &["Office laptop".into()]);
        assert!(other.contains("while Office laptop had it open"));
        assert!(other.contains("If this continues, update the desktop helper"));
        assert_ne!(alone, other);

        let full = vec!["Office laptop".to_owned(); MAX_DIRECT_DESKTOP_VIEWERS];
        let full = direct_view_text(DirectView::Ended, &full);
        assert!(full.contains("accepts no more"));
        assert!(!full.contains("helper"), "a current helper is not the cause");
    }
}
