use std::collections::HashMap;

use crate::app::HorizonApp;
use crate::input::TerminalInputEvent;
use crate::search_overlay::{SearchAction, SearchOverlay};
use crate::terminal_widget::{
    FindTarget, TerminalScrollState, scroll_terminal_to_rows_from_bottom, scroll_terminal_to_search_match,
};

impl HorizonApp {
    /// Render the inline search input in the toolbar. When active, a
    /// dropdown with results appears below the input field.
    pub(in crate::app) fn render_toolbar_search(&mut self, ui: &mut egui::Ui) {
        let mut overlay = self.search_overlay.take().unwrap_or_else(SearchOverlay::new_inactive);
        let action = overlay.show_toolbar_input_filtered(ui, &self.board, |panel_id| {
            self.is_panel_visible_in_board_mode(panel_id)
        });
        if overlay.owned_keyboard() {
            // The canvas collects the keys for the panels before the toolbar
            // draws. A key of the search field must not also go to the program
            // in the active panel, which holds the keyboard as soon as the
            // field releases it (`Enter` and `Esc` do that in the same frame).
            drop_search_field_keys(&mut self.terminal_keyboard_events);
        }
        self.search_overlay = Some(overlay);
        match action {
            SearchAction::None => {}
            SearchAction::EnterFind(target) => {
                if let Some(saved_scroll) = current_terminal_scroll_rows(
                    &self.board,
                    &self.panel_render_caches.terminal_scroll_state,
                    target.panel_id,
                ) && let Some(overlay) = &mut self.search_overlay
                {
                    overlay.set_find_saved_scroll_if_unset(target.panel_id, saved_scroll);
                }
                self.board.focus(target.panel_id);
                self.scroll_to_find_target(ui.ctx(), target);
            }
            SearchAction::StepFind(target) => self.scroll_to_find_target(ui.ctx(), target),
            SearchAction::ExitFind {
                panel_id,
                restore_scroll,
            } => {
                if let Some(rows_from_bottom) = restore_scroll {
                    restore_terminal_scroll(
                        &mut self.board,
                        &mut self.panel_render_caches.terminal_scroll_state,
                        panel_id,
                        rows_from_bottom,
                    );
                }
                self.board.focus(panel_id);
            }
        }
    }

    fn scroll_to_find_target(&mut self, ctx: &egui::Context, target: FindTarget) {
        scroll_to_search_match(
            &mut self.board,
            &mut self.panel_render_caches.terminal_scroll_state,
            target.panel_id,
            target.line_index,
            target.total_lines,
        );
        self.reveal_selected_panel(ctx, target.panel_id);
    }
}

/// Remove the keys that the search field uses from the keys that the panels
/// receive in this frame.
fn drop_search_field_keys(events: &mut Vec<TerminalInputEvent>) {
    use egui::Key;

    events.retain(|entry| {
        !matches!(
            entry.event,
            egui::Event::Key {
                key: Key::Enter | Key::Escape | Key::ArrowUp | Key::ArrowDown,
                ..
            }
        )
    });
}

fn current_terminal_scroll_rows(
    board: &horizon_core::Board,
    scroll_states: &HashMap<horizon_core::PanelId, TerminalScrollState>,
    panel_id: horizon_core::PanelId,
) -> Option<usize> {
    let terminal = board.panel(panel_id)?.terminal()?;
    let display_offset = terminal.scrollback();
    let history = terminal.history_size();
    Some(scroll_states.get(&panel_id).map_or_else(
        || display_offset.min(history),
        |state| state.combined_vertical_position(display_offset, history),
    ))
}

fn restore_terminal_scroll(
    board: &mut horizon_core::Board,
    scroll_states: &mut HashMap<horizon_core::PanelId, TerminalScrollState>,
    panel_id: horizon_core::PanelId,
    rows_from_bottom: usize,
) {
    let Some(panel) = board.panel_mut(panel_id) else {
        return;
    };
    let Some(terminal) = panel.terminal_mut() else {
        return;
    };
    scroll_terminal_to_rows_from_bottom(terminal, scroll_states.get_mut(&panel_id), rows_from_bottom);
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

#[cfg(test)]
mod tests {
    use egui::{Event, Key, Modifiers};

    use super::drop_search_field_keys;
    use crate::input::TerminalInputEvent;

    fn key_event(key: Key) -> TerminalInputEvent {
        TerminalInputEvent {
            event: Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            key_without_modifiers_text: None,
            observed_key: None,
        }
    }

    #[test]
    fn search_field_keys_do_not_reach_the_panels_and_other_keys_do() {
        let mut events = vec![
            key_event(Key::Escape),
            key_event(Key::Enter),
            key_event(Key::ArrowUp),
            key_event(Key::ArrowDown),
            key_event(Key::A),
            TerminalInputEvent {
                event: Event::Text("a".to_string()),
                key_without_modifiers_text: None,
                observed_key: None,
            },
        ];

        drop_search_field_keys(&mut events);

        assert_eq!(events.len(), 2);
        assert!(matches!(events[0].event, Event::Key { key: Key::A, .. }));
        assert!(matches!(events[1].event, Event::Text(_)));
    }
}
