//! Conversation-view body integration for an agent panel.
//!
//! Feeds the panel's [`horizon_core::ConversationSource`] on the shared worker,
//! renders [`crate::conversation_view::ConversationView`] when a document is
//! ready, keeps the underlying PTY resized and receiving keyboard input, and
//! routes link clicks and code copies through the application's existing paths.

use std::sync::Arc;
use std::time::Instant;

use egui::{PointerButton, Ui};
use horizon_core::{ConversationWorker, Panel, RepaintHook};

use crate::conversation_view::{ConversationAction, ConversationView, ConversationViewOptions};
use crate::terminal_widget::{TerminalKeyboardContext, TerminalView, open_terminal_target};

/// Result of attempting to render an agent panel's conversation body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConversationBodyOutcome {
    /// No active conversation document is available; render the terminal body.
    Fallback,
    /// The conversation view rendered; `clicked` is `true` when the user
    /// pressed inside the body and the panel should receive focus.
    Rendered { clicked: bool },
}

#[expect(
    clippy::too_many_arguments,
    reason = "panel body integration receives explicit terminal, worker, and keyboard context without borrowing HorizonApp"
)]
#[profiling::function]
pub(super) fn show_conversation_body(
    ui: &mut Ui,
    panel: &mut Panel,
    is_focused: bool,
    interactive: bool,
    conversation_view: &mut ConversationView,
    worker: &ConversationWorker,
    repaint_hook: &RepaintHook,
    terminal_scrollbar_bottom_clearance: f32,
    terminal_resize_locked: bool,
    keyboard: TerminalKeyboardContext<'_>,
) -> ConversationBodyOutcome {
    panel
        .conversation_mut()
        .set_repaint_hook(Some(Arc::clone(repaint_hook)));
    panel.update_conversation(worker, true, true);
    if let Some(delay) = panel.conversation().next_rebuild_delay(Instant::now()) {
        ui.ctx().request_repaint_after(delay);
    }

    let Some(doc) = panel.conversation().current() else {
        return ConversationBodyOutcome::Fallback;
    };

    let body_rect = ui.available_rect_before_wrap();
    let preserve_copy = ui
        .ctx()
        .plugin::<egui::text_selection::LabelSelectionState>()
        .lock()
        .has_selection();

    TerminalView::new(panel, None, terminal_scrollbar_bottom_clearance)
        .with_resize_locked(terminal_resize_locked)
        .sync_for_conversation_view(ui, body_rect.size(), is_focused, interactive, preserve_copy, keyboard);

    let output = conversation_view.show(ui, &doc, ConversationViewOptions::default());

    for action in output.actions {
        match action {
            ConversationAction::LinkClicked(url) => open_terminal_target(ui.ctx(), panel, &url),
            ConversationAction::CopyCode { text, .. } => ui.ctx().copy_text(text),
            ConversationAction::ToolRunToggled { .. }
            | ConversationAction::QuestionOptionChosen { .. }
            | ConversationAction::EmbedOpenRequested { .. } => {}
        }
    }

    let clicked = interactive && primary_press_inside(ui, body_rect);
    ConversationBodyOutcome::Rendered { clicked }
}

fn primary_press_inside(ui: &Ui, rect: egui::Rect) -> bool {
    let from_global = ui.ctx().layer_transform_from_global(ui.layer_id());
    ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    ..
                } if rect.contains(from_global.map_or(*pos, |transform| transform * *pos))
            )
        })
    })
}
