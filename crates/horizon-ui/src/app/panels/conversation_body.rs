//! Conversation-view body integration for an agent panel.
//!
//! Feeds the panel's [`horizon_core::ConversationSource`] on the shared worker,
//! renders [`crate::conversation_view::ConversationView`] above the mounted
//! [`crate::conversation_composer`] widget, keeps the underlying PTY resized,
//! and returns pure-data [`ComposerAction`]s for execution outside paint.

use std::sync::Arc;
use std::time::Instant;

use egui::{Align, Layout, PointerButton, Rect, Ui, UiBuilder, pos2};
use horizon_conversation::{ComposerAction, Question};
use horizon_core::{ConversationWorker, Panel, PanelAgentState, RepaintHook, active_question, derive_agent_state};

use crate::conversation_composer::{self, ComposerProps, ComposerWidgetState};
use crate::conversation_view::{ConversationAction, ConversationView, ConversationViewOptions};
use crate::terminal_widget::{TerminalKeyboardContext, TerminalView, open_terminal_target};

/// Default reserved height for the composer on its very first layout frame.
const INITIAL_COMPOSER_HEIGHT: f32 = 96.0;
/// Outer horizontal padding around the centered composer column.
const COMPOSER_SIDE_MARGIN: f32 = 12.0;
/// Outer bottom padding beneath the composer frame.
const COMPOSER_BOTTOM_MARGIN: f32 = 12.0;
/// Outer top gap between the conversation/status area and the composer frame.
const COMPOSER_TOP_GAP: f32 = 4.0;
/// Maximum reading/composer column width matching the design (`720 + 24`).
const COMPOSER_MAX_OUTER_WIDTH: f32 = 744.0;

/// Result of attempting to render an agent panel's conversation body.
#[derive(Clone, Debug)]
pub(super) enum ConversationBodyOutcome {
    /// No active conversation document is available; render the terminal body.
    Fallback,
    /// The conversation view and composer rendered.
    Rendered {
        clicked: bool,
        composer_actions: Vec<ComposerAction>,
        agent_state: PanelAgentState,
        active_question: Option<Question>,
    },
}

#[expect(
    clippy::too_many_arguments,
    reason = "panel body integration receives explicit terminal, worker, composer, and keyboard context without borrowing HorizonApp"
)]
#[profiling::function]
pub(super) fn show_conversation_body(
    ui: &mut Ui,
    panel: &mut Panel,
    is_focused: bool,
    interactive: bool,
    conversation_view: &mut ConversationView,
    composer: &mut ComposerWidgetState,
    file_drop_hovered: bool,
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
        if composer.has_focus(ui.ctx()) {
            composer.release_focus(ui.ctx());
        }
        return ConversationBodyOutcome::Fallback;
    };

    let body_rect = ui.available_rect_before_wrap();
    let clicked = interactive && primary_press_inside(ui, body_rect);

    let agent_state = derive_agent_state(
        Some(&doc),
        panel.conversation().is_process_alive(),
        panel.conversation().is_alternate_screen(),
    );
    let question = active_question(Some(&doc)).cloned();

    if (!is_focused || !interactive) && composer.has_focus(ui.ctx()) {
        composer.release_focus(ui.ctx());
    }

    let prev_composer_h = composer.last_drop_rect().map_or(INITIAL_COMPOSER_HEIGHT, |rect| {
        rect.height() + COMPOSER_TOP_GAP + COMPOSER_BOTTOM_MARGIN
    });
    let max_composer_h = (body_rect.height() * 0.72).max(INITIAL_COMPOSER_HEIGHT);
    let reserved_h = prev_composer_h.clamp(72.0, max_composer_h).min(body_rect.height());
    let split_y = (body_rect.max.y - reserved_h).max(body_rect.min.y);

    let conv_rect = Rect::from_min_max(body_rect.min, pos2(body_rect.max.x, split_y));
    let composer_outer_rect = Rect::from_min_max(pos2(body_rect.min.x, split_y), body_rect.max);
    let clicked_composer = is_focused && interactive && primary_press_inside(ui, composer_outer_rect);
    if clicked_composer {
        composer.request_focus();
    }

    let conv_output = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(conv_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                conversation_view.show(
                    ui,
                    &doc,
                    ConversationViewOptions {
                        hide_trailing_question: question.is_some(),
                        ..ConversationViewOptions::default()
                    },
                )
            },
        )
        .inner;

    for action in conv_output.actions {
        match action {
            ConversationAction::LinkClicked(url) => open_terminal_target(ui.ctx(), panel, &url),
            ConversationAction::CopyCode { text, .. } => ui.ctx().copy_text(text),
            ConversationAction::ToolRunToggled { .. }
            | ConversationAction::QuestionOptionChosen { .. }
            | ConversationAction::EmbedOpenRequested { .. } => {}
        }
    }

    let id_salt = format!("panel_{}", panel.id.0);
    let composer_kbd_id = ui.make_persistent_id((&id_salt, "conversation_composer_input"));
    let composer_wanted_focus = composer.wants_focus();
    let composer_props = ComposerProps {
        id_salt: &id_salt,
        agent_state: agent_state.composer_agent_state(),
        live_agent: agent_state.is_live(),
        active: is_focused && interactive,
        placeholder: None,
        model_label: None,
        question: question.as_ref(),
        pasted_image: None,
        file_drop_hovered,
    };

    let composer_col_width = (composer_outer_rect.width() - COMPOSER_SIDE_MARGIN * 2.0)
        .clamp(120.0, COMPOSER_MAX_OUTER_WIDTH - COMPOSER_SIDE_MARGIN * 2.0);
    let side_pad = ((composer_outer_rect.width() - composer_col_width) * 0.5).max(COMPOSER_SIDE_MARGIN);
    let composer_inner_rect = Rect::from_min_max(
        pos2(
            composer_outer_rect.min.x + side_pad,
            composer_outer_rect.min.y + COMPOSER_TOP_GAP,
        ),
        pos2(
            (composer_outer_rect.max.x - side_pad).max(composer_outer_rect.min.x + side_pad + 40.0),
            (composer_outer_rect.max.y - COMPOSER_BOTTOM_MARGIN).max(composer_outer_rect.min.y + COMPOSER_TOP_GAP),
        ),
    );

    let composer_output = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(composer_inner_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(composer_outer_rect));
                conversation_composer::show(ui, composer, &composer_props)
            },
        )
        .inner;

    if clicked_composer && agent_state.is_live() && !composer_output.has_focus {
        ui.memory_mut(|mem| mem.request_focus(composer_kbd_id));
    }

    if let Some(actual_rect) = composer_output.drop_rect {
        let actual_reserved = (actual_rect.height() + COMPOSER_TOP_GAP + COMPOSER_BOTTOM_MARGIN)
            .clamp(72.0, max_composer_h)
            .min(body_rect.height());
        if (actual_reserved - reserved_h).abs() > 1.0 {
            ui.ctx().request_repaint();
        }
    }

    let preserve_copy = ui
        .ctx()
        .plugin::<egui::text_selection::LabelSelectionState>()
        .lock()
        .has_selection();

    let composer_claims_focus = composer_output.has_focus
        || composer_output.focus_released
        || clicked_composer
        || (is_focused && interactive && agent_state.is_live() && composer_wanted_focus);
    let terminal_active = is_focused && !composer_claims_focus;
    let terminal_interactive = interactive && terminal_active;
    TerminalView::new(panel, None, terminal_scrollbar_bottom_clearance)
        .with_resize_locked(terminal_resize_locked)
        .sync_for_conversation_view(
            ui,
            body_rect.size(),
            terminal_active,
            terminal_interactive,
            preserve_copy,
            keyboard,
        );

    if is_focused && (composer_output.has_focus || composer_claims_focus) {
        panel.set_focused(true);
        let target_id = egui::Id::unique(("native_image_paste_target", ui.ctx().viewport_id()));
        ui.ctx()
            .data_mut(|data| data.insert_temp(target_id, (panel.id, composer_kbd_id)));
    }

    ConversationBodyOutcome::Rendered {
        clicked,
        composer_actions: composer_output.actions,
        agent_state,
        active_question: question,
    }
}

fn primary_press_inside(ui: &Ui, rect: Rect) -> bool {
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
