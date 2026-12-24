//! Which widget holds the keyboard for a panel, across a change of view.
//!
//! The Terminal view and the Conversation view give the keyboard to different
//! widgets of the same panel. In the first frame after a change of view, the
//! widget of the other view can still hold keyboard focus. That is not a
//! focus change for the agent, so the panel must not report it as one.

use horizon_core::PanelId;

fn target_key(panel_id: PanelId) -> egui::Id {
    egui::Id::unique(("terminal_keyboard_target", panel_id.0))
}

/// Records `own_id` as the keyboard widget of the panel in this frame.
///
/// Returns `true` when a widget outside the panel holds keyboard focus: one
/// that is not `own_id` and not the keyboard widget that the panel recorded
/// in the frame before.
pub(super) fn focus_is_outside_panel(ui: &egui::Ui, panel_id: PanelId, own_id: egui::Id) -> bool {
    let key = target_key(panel_id);
    let previous = ui.data(|data| data.get_temp::<egui::Id>(key));
    if previous != Some(own_id) {
        ui.data_mut(|data| data.insert_temp(key, own_id));
    }
    ui.memory(egui::Memory::focused)
        .is_some_and(|focused| focused != own_id && Some(focused) != previous)
}

/// Returns `true` when the terminal of the panel holds keyboard focus, or takes
/// it in the next frame of the active panel because no widget holds it.
pub(crate) fn terminal_can_take_keys(ui: &egui::Ui, panel_id: PanelId) -> bool {
    let recorded = ui.data(|data| data.get_temp::<egui::Id>(target_key(panel_id)));
    ui.memory(egui::Memory::focused)
        .is_none_or(|focused| Some(focused) == recorded)
}
