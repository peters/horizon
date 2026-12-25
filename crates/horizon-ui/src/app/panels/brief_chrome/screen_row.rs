//! The empty space of the buttons of a screen decision, after the buttons are withdrawn.
use std::time::{Duration, Instant};

use egui::{Rect, Ui};
use horizon_core::PanelId;

use super::PanelBriefGalleyCache;

pub(super) const SCREEN_ROW_GRACE: Duration = Duration::from_millis(500);

impl PanelBriefGalleyCache {
    // A recheck withdraws the buttons immediately. Keep only the space,
    // so the terminal cannot receive a release meant for those buttons.
    pub(super) fn keep_empty_screen_row(&mut self, ui: &Ui, panel: PanelId, rect: Rect, waits: bool) {
        let Some(until) = self.screen_rows.get_mut(&panel) else {
            return;
        };
        if waits {
            *until = None;
            return;
        }
        let now = Instant::now();
        let deadline = *until.get_or_insert(now + SCREEN_ROW_GRACE);
        if deadline > now {
            ui.ctx().request_repaint_after(deadline - now);
            return;
        }
        let from_global = ui.ctx().layer_transform_from_global(ui.layer_id());
        let held = ui.input(|i| {
            i.focused
                && i.pointer.any_down()
                && i.pointer.latest_pos().is_some()
                && i.pointer
                    .press_origin()
                    .is_some_and(|p| rect.contains(from_global.map_or(p, |t| t * p)))
        });
        if !held {
            self.screen_rows.remove(&panel);
            ui.ctx().request_repaint();
        }
    }
}
