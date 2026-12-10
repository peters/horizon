use std::collections::HashMap;

use crate::app::HorizonApp;
use crate::search_overlay::SearchAction;
use crate::search_overlay::SearchOverlay;
use crate::terminal_widget::{TerminalScrollState, scroll_terminal_to_search_match};

impl HorizonApp {
    /// Render the inline search input in the toolbar. When active, a
    /// dropdown with results appears below the input field.
    pub(in crate::app) fn render_toolbar_search(&mut self, ui: &mut egui::Ui) {
        let mut overlay = self.search_overlay.take().unwrap_or_else(SearchOverlay::new_inactive);
        let action = overlay.show_toolbar_input_filtered(ui, &self.board, |panel_id| {
            self.is_panel_visible_in_board_mode(panel_id)
        });
        self.search_overlay = Some(overlay);
        match action {
            SearchAction::None => {}
            SearchAction::FocusPanel {
                panel_id,
                line_index,
                total_lines,
            } => {
                if let Some(overlay) = &mut self.search_overlay {
                    overlay.clear();
                }
                self.board.focus(panel_id);
                scroll_to_search_match(
                    &mut self.board,
                    &mut self.panel_render_caches.terminal_scroll_state,
                    panel_id,
                    line_index,
                    total_lines,
                );
                self.reveal_selected_panel(ui.ctx(), panel_id);
            }
        }
    }
}

/// Scroll a panel's terminal so the matched line is visible, roughly centered
/// inside the visible rows through the combined vertical position.
pub(in crate::app) fn scroll_to_search_match(
    board: &mut horizon_core::Board,
    scroll_states: &mut HashMap<horizon_core::PanelId, TerminalScrollState>,
    panel_id: horizon_core::PanelId,
    line_index: usize,
    snapshot_total: usize,
) {
    let Some(panel) = board.panel_mut(panel_id) else {
        return;
    };
    let Some(terminal) = panel.terminal_mut() else {
        return;
    };
    scroll_terminal_to_search_match(terminal, scroll_states.get_mut(&panel_id), line_index, snapshot_total);
}
