//! Click, action, and navigation key helpers for the conversation view body.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Event, Key, PointerButton, Rect, Ui};
use horizon_conversation::{ComposerAction, ConversationDocument, EmbedKind};
use horizon_core::conversation_assets::{ConversationImageWorker, ImageLoadFailure};
use horizon_core::{Panel, PanelId};

use super::super::super::sync::file_download::{PendingSentFileAction, find_embed, find_sent_file_embed};
use super::super::super::sync::{HomePicture, PicturePreviewRequest};
use super::images::{ConversationEmbedOpener, PanelConversationImageCache, local_panel_asset_roots};
use crate::conversation_composer::ComposerWidgetState;
use crate::conversation_composer::enter_order::OpenCard;
use crate::conversation_view::{
    ConversationAction, EmbedOpenPolicy, NavKeyContext, classify_nav_key, embed_open_disabled_reason,
};
use crate::input::{KittyFunctionalKey, TerminalInputEvent};
use crate::terminal_widget::open_terminal_target;

/// A retained page cannot authorize terminal input. The draft still owns its files.
pub(super) fn local_draft_action(action: &ComposerAction) -> bool {
    matches!(
        action,
        ComposerAction::AttachImage(_)
            | ComposerAction::RemoveAttachment { .. }
            | ComposerAction::InsertNewline
            | ComposerAction::HistoryPrev
            | ComposerAction::HistoryNext
            | ComposerAction::SwitchToTerminal
    )
}

/// The work of conversation actions that needs the application.
#[derive(Debug, Default)]
pub(super) struct ConversationActionOutput {
    pub(super) sent_files: Vec<PendingSentFileAction>,
    pub(super) picture: Option<PicturePreviewRequest>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "routes conversation view actions through link, clipboard, embed opener, and sent-file download paths"
)]
pub(super) fn handle_conversation_actions(
    ui: &Ui,
    panel: &Panel,
    actions: Vec<ConversationAction>,
    is_remote: bool,
    remote_stream_epoch: u64,
    render_doc: &ConversationDocument,
    local_node_id: Option<&str>,
    image_caches: &HashMap<PanelId, PanelConversationImageCache>,
    image_worker: &ConversationImageWorker,
    embed_opener: &ConversationEmbedOpener,
) -> ConversationActionOutput {
    let mut output = ConversationActionOutput::default();
    for action in actions {
        match action {
            ConversationAction::LinkClicked(url) => open_terminal_target(ui.ctx(), panel, &url),
            ConversationAction::CopyCode { text, .. } => ui.ctx().copy_text(text),
            ConversationAction::EmbedOpenRequested { block_id, asset } => {
                let picture = find_embed(render_doc, block_id, &asset)
                    .filter(|(_, embed)| matches!(embed.kind, EmbedKind::Image))
                    .map(|(embed_index, _)| embed_index);
                if is_remote && let Some(embed_index) = picture {
                    output.picture = Some(PicturePreviewRequest::Home(HomePicture {
                        asset,
                        stream_epoch: remote_stream_epoch,
                        revision: render_doc.revision,
                        block_id: block_id.line(),
                        embed_index,
                    }));
                } else if is_remote {
                    tracing::debug!(
                        asset = %asset.as_str(),
                        reason = embed_open_disabled_reason(EmbedOpenPolicy::RemoteHomeOnly).unwrap_or_default(),
                        "ignoring embed open on mirrored panel"
                    );
                } else {
                    let cache = image_caches.get(&panel.id).map(|state| &state.cache);
                    let roots = cache.map_or_else(
                        || local_panel_asset_roots(panel, render_doc, local_node_id),
                        |cache| cache.roots().clone(),
                    );
                    // Horizon cannot decode a picture whose card failed, but another program can.
                    let failed = cache
                        .and_then(|cache| cache.failure(&asset))
                        .is_some_and(ImageLoadFailure::allows_open);
                    if picture.is_some() && !failed {
                        output.picture = Some(PicturePreviewRequest::Local { asset, roots });
                    } else {
                        let _ = image_worker.open_asset(asset, roots, Arc::clone(embed_opener));
                    }
                }
            }
            ConversationAction::EmbedDownloadRequested { block_id, ref asset }
            | ConversationAction::EmbedDownloadCancelRequested { block_id, ref asset }
            | ConversationAction::EmbedSavedOpenRequested { block_id, ref asset }
            | ConversationAction::EmbedShowInFolderRequested { block_id, ref asset } => {
                if is_remote
                    && remote_stream_epoch > 0
                    && let Some((embed_index, embed)) = find_sent_file_embed(render_doc, block_id, asset)
                {
                    output.sent_files.push(PendingSentFileAction {
                        action,
                        stream_epoch: remote_stream_epoch,
                        revision: render_doc.revision,
                        embed_index,
                        size_text: embed.fallback.clone(),
                    });
                }
            }
            ConversationAction::ToolRunToggled { .. } | ConversationAction::QuestionOptionChosen { .. } => {}
        }
    }
    output
}

pub(super) fn is_field_event(event: &Event) -> bool {
    matches!(
        event,
        Event::Text(_)
            | Event::Paste(_)
            | Event::PasteImage(_)
            | Event::Ime(_)
            | Event::Key {
                key: Key::Space | Key::Enter,
                ..
            }
    )
}

/// After a click in the messages the terminal widget can own focus.
/// Keep a native transfer in the field or let a card handle ordinary paste.
#[cfg(target_os = "linux")]
pub(super) fn native_field_target(ctx: &egui::Context, panel: PanelId, available: bool) {
    let target = egui::Id::unique(("native_image_paste_target", ctx.viewport_id()));
    ctx.data_mut(|data| {
        if data.get_temp::<bool>(egui::Id::unique("native_wayland_input")) != Some(true) {
            return;
        }
        if available {
            // The widget target and its draft owner share an ID but have distinct types.
            data.insert_temp(target, Some(panel));
        } else {
            data.remove::<(PanelId, egui::Id)>(target);
        }
    });
}

/// Give the existing editor the original events before it handles this frame.
/// Enter runs before the editor applies text, so an Enter after an edit waits
/// for the next frame. Never send the previous draft during focus acquisition.
/// `takes_message` is `None` while the field cannot use the keyboard.
pub(super) fn claim_field_keys(
    ui: &Ui,
    composer: &mut ComposerWidgetState,
    nav: NavKeyContext,
    takes_message: Option<bool>,
    card: OpenCard<'_>,
) -> bool {
    if nav.composer_focused {
        ui.input_mut(|input| composer.drop_idle_preedit(&mut input.events));
    }
    // A view change can leave the other view's keyboard widget focused for
    // this frame. Honor a pending field request without making a new one
    // while an unrelated widget owns the keyboard.
    let available = nav.panel_active
        && !nav.model_picker_open
        && !egui::Popup::is_any_open(ui.ctx())
        && (!nav.other_widget_focused || composer.wants_focus());
    let Some(takes_message) = takes_message.filter(|_| available) else {
        if available && nav.composer_focused && card.is_open() {
            order_field_keys(ui, composer, card);
        } else {
            composer.keep_waiting_text();
        }
        return false;
    };
    // The first text of an empty draft takes the shortcuts away from the keys after it.
    let starts_draft = !composer.waiting_for_paste() && composer.draft.is_empty_or_whitespace();
    let ordered = nav.composer_focused && !composer.waiting_for_paste();
    // With an empty draft, Enter selects an option of an open prompt.
    let ordered = ordered && (takes_message || !composer.draft.text.trim().is_empty());
    let pass = ui.ctx().cumulative_pass_nr();
    if composer.enter.is_late(pass) {
        composer.keep_waiting_text();
    }
    let (held, later) = ui.input_mut(|input| {
        composer.enter.resume(&mut input.events);
        let mut later = ordered && composer.enter.split(&mut input.events, pass);
        later |= starts_draft && composer.enter.split_after_text(&mut input.events, pass, OpenCard::NONE);
        let dropped = !nav.composer_focused && composer.enter.drop_waiting_enter();
        let mut edit = std::mem::take(&mut composer.received_native_paste);
        let mut enter = false;
        let mut handoff = false;
        let mut repeat = false;
        for event in &input.events {
            match event {
                Event::Key { pressed: false, .. } => (),
                Event::Key {
                    key: Key::Enter,
                    modifiers,
                    repeat: held,
                    ..
                } => {
                    enter |= modifiers.is_none();
                    repeat |= *held;
                    edit |= modifiers.shift;
                }
                Event::Key { key, modifiers, .. } if ComposerWidgetState::is_terminal_handoff(*key, *modifiers) => {
                    handoff = true;
                }
                _ => edit |= is_field_event(event),
            }
        }
        if !nav.composer_focused && (edit || enter || handoff) {
            composer.request_focus();
        }
        let held = enter
            && (edit
                || composer.waiting_for_paste()
                || !nav.composer_focused
                || (repeat && composer.enter.wait_for_release));
        composer.enter.wait_for_release =
            input.key_down(Key::Enter) && (held || (composer.enter.wait_for_release && !enter));
        if held {
            input.events.retain(|event| {
                !matches!(event,
                    Event::Key { key: Key::Enter, pressed: true, modifiers, .. } if modifiers.is_none()
                )
            });
        }
        (held || dropped, later)
    });
    if later {
        ui.ctx().request_repaint();
    }
    held
}

/// The text of a frame comes first: Enter and the shortcut keys after it wait
/// for the next frame. So Enter never sends the draft without that text, and in
/// an open card, which shares its keys with the field, they never choose an option.
pub(super) fn order_field_keys(ui: &Ui, composer: &mut ComposerWidgetState, card: OpenCard<'_>) {
    let pass = ui.ctx().cumulative_pass_nr();
    if composer.enter.is_late(pass) {
        composer.keep_waiting_text();
    }
    let starts_draft = composer.draft.is_empty_or_whitespace();
    let later = ui.input_mut(|input| {
        composer.enter.resume(&mut input.events);
        if starts_draft {
            composer.enter.split_after_text(&mut input.events, pass, card)
        } else {
            composer.enter.split(&mut input.events, pass)
        }
    });
    if later {
        ui.ctx().request_repaint();
    }
}

fn is_conversation_nav_terminal_event(event: &TerminalInputEvent, filter_escape: bool) -> bool {
    match &event.event {
        egui::Event::Key { key, modifiers, .. } => {
            classify_nav_key(*key, *modifiers).is_some()
                || super::super::conversation_find::is_find_open_shortcut(*key, *modifiers)
                || (filter_escape && *key == egui::Key::Escape && *modifiers == egui::Modifiers::NONE)
        }
        _ => event
            .standalone_functional_key()
            .is_some_and(|(functional_key, _, _, modifiers, _)| {
                let mapped = match functional_key {
                    KittyFunctionalKey::KpPageUp => egui::Key::PageUp,
                    KittyFunctionalKey::KpPageDown => egui::Key::PageDown,
                    KittyFunctionalKey::KpHome => egui::Key::Home,
                    KittyFunctionalKey::KpEnd => egui::Key::End,
                    _ => return false,
                };
                classify_nav_key(mapped, modifiers).is_some()
            }),
    }
}

pub(super) fn filter_terminal_nav_key_events(
    events: &[TerminalInputEvent],
    filter_escape: bool,
) -> Option<Vec<TerminalInputEvent>> {
    if !events
        .iter()
        .any(|event| is_conversation_nav_terminal_event(event, filter_escape))
    {
        return None;
    }
    Some(
        events
            .iter()
            .filter(|event| !is_conversation_nav_terminal_event(event, filter_escape))
            .cloned()
            .collect(),
    )
}

pub(in crate::app::panels) fn primary_press_inside(ui: &Ui, rect: Rect) -> bool {
    let from_global = ui.ctx().layer_transform_from_global(ui.layer_id());
    let press = ui.input(|input| {
        input.events.iter().find_map(|event| match event {
            egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                ..
            } if rect.contains(from_global.map_or(*pos, |transform| transform * *pos)) => Some(*pos),
            _ => None,
        })
    });
    // Raw presses also include clicks on a popup over the draft.
    press.is_some_and(|pos| ui.ctx().layer_id_at(pos) == Some(ui.layer_id()))
}

/// True when a press starts in `rect`, or when a click ends there while the field has the keyboard. egui takes the
/// keyboard from a field in the frame in which a click ends beside it.
pub(super) fn click_claims_field(ui: &Ui, rect: Rect, field_has_keyboard: bool) -> bool {
    if primary_press_inside(ui, rect) {
        return true;
    }
    let click = ui.input(|input| {
        input
            .pointer
            .any_click()
            .then(|| input.pointer.interact_pos())
            .flatten()
    });
    field_has_keyboard
        && click.is_some_and(|pos| {
            let from_global = ui.ctx().layer_transform_from_global(ui.layer_id());
            rect.contains(from_global.map_or(pos, |transform| transform * pos))
                && ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
        })
}
