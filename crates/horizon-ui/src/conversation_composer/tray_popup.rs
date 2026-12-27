//! The attachment tiles as a top-layer popup, for a panel that is too short
//! to open the tray in place. The popup shows each tile with its remove
//! control and its name. It does not take the keyboard focus: typed keys go
//! to the draft.

use egui::{
    Align, Area, CornerRadius, Event, Frame, Id, Key, Layout, Margin, Order, PointerButton, ScrollArea, Stroke, Ui,
    vec2,
};

use super::attachments::{AttachmentTrayResult, show_attachment_tile};
use super::input::{consume_key_event, return_focus_to_composer};
use super::paint::{TILE_GAP, TILE_SIZE};
use super::popup_place::{POPUP_WINDOW_MARGIN, place_popup};
use super::space_order::TrayMode;
use super::{AttachmentTileCacheState, ComposerAction, ComposerOutput, ComposerProps, ComposerWidgetState};
use crate::theme;

const POPUP_WIDTH: f32 = 280.0;
const POPUP_PAD: i8 = 8;

impl ComposerWidgetState {
    /// True while the popup with the attachment tiles is open.
    #[must_use]
    pub(crate) fn tray_popup_open(&self) -> bool {
        self.tray_open_request
            && matches!(self.tray_mode, TrayMode::Line | TrayMode::Count)
            && !self.draft.attachments.is_empty()
    }
}

/// Who gets `Escape` while the popup is open. `Some` when the press is for
/// the popup: the panel has the keys (`panel_has_keys`: it is the active
/// panel and the model picker is closed) and the keyboard focus is in the
/// composer or in no widget. Thus another panel, a dialog and the command
/// palette keep their own `Escape`. The value says if the draft gets the
/// focus back.
pub(super) fn tray_popup_keys(
    ctx: &egui::Context,
    text_edit_id: Id,
    panel_has_keys: bool,
    enabled: bool,
) -> Option<bool> {
    let focus_is_elsewhere = ctx.memory(|mem| mem.focused().is_some_and(|id| id != text_edit_id));
    (panel_has_keys && !focus_is_elsewhere).then_some(enabled)
}

/// Escape closes the popup and does nothing else on that press. Returns true
/// when it closed the popup. `return_focus` is `None` when the press is not
/// for this popup: the model picker has the keys, the panel is not the
/// active panel, or the keyboard focus is in another widget.
pub(super) fn close_tray_popup_on_escape(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    text_edit_id: Id,
    return_focus: Option<bool>,
) -> bool {
    let Some(return_focus) = return_focus else {
        return false;
    };
    if !state.tray_popup_open() || !ctx.input(|input| input.key_pressed(Key::Escape)) {
        return false;
    }
    consume_key_event(ctx, Key::Escape);
    state.tray_open_request = false;
    if return_focus {
        return_focus_to_composer(ctx, state, text_edit_id);
    }
    true
}

pub(super) fn primary_press_pos(ctx: &egui::Context) -> Option<egui::Pos2> {
    ctx.input(|input| {
        input.events.iter().find_map(|event| match event {
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                ..
            } => Some(*pos),
            _ => None,
        })
    })
}

/// Show the popup when it is open. The draft gets the keyboard focus back
/// after a click in the popup and when the popup closes.
pub(super) fn show_tray_popup(
    ui: &Ui,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    text_edit_id: Id,
    enabled: bool,
    output: &mut ComposerOutput,
) {
    #[cfg(test)]
    {
        state.last_tray_popup_screen_rect = None;
    }
    if !state.tray_popup_open() || state.card_owned_body {
        return;
    }
    let Some(anchor) = state.tray_anchor_rect else {
        return;
    };
    let return_focus = enabled && props.active;
    let thumbs = props.attachment_thumbs;
    let actions = &mut output.actions;
    let mut result = AttachmentTrayResult::default();
    let ctx = ui.ctx();
    let anchor = ctx
        .layer_transform_to_global(ui.layer_id())
        .map_or(anchor, |transform| transform * anchor);
    let window = ctx.content_rect();
    let count = u16::try_from(state.draft.attachments.len()).unwrap_or(u16::MAX);
    let pad = f32::from(POPUP_PAD);
    let width = POPUP_WIDTH.min((window.width() - 2.0 * POPUP_WINDOW_MARGIN).max(TILE_SIZE + 2.0 * pad));
    let rows_height = f32::from(count) * TILE_SIZE + f32::from(count.saturating_sub(1)) * TILE_GAP;
    // Two points for the border of the popup.
    let place = place_popup(anchor, vec2(width, rows_height + 2.0 * pad + 2.0), window);

    let popup = Area::new(Id::unique((props.id_salt, "composer_tray_popup")))
        .order(Order::Tooltip)
        .fixed_pos(place.pos)
        .interactable(true)
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme::PANEL_BG())
                .stroke(Stroke::new(1.0, theme::BORDER_STRONG()))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(POPUP_PAD))
                .show(ui, |ui| {
                    ui.set_width(width - 2.0 * pad - 2.0);
                    ScrollArea::vertical()
                        .id_salt("composer_tray_popup_rows")
                        .max_height((place.height - 2.0 * pad - 2.0).max(0.0))
                        .min_scrolled_height(0.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            show_rows(ui, state, thumbs, enabled, actions, &mut result);
                        });
                });
        });
    let popup_rect = popup.response.rect;
    #[cfg(test)]
    {
        state.last_tray_popup_screen_rect = Some(popup_rect);
    }

    // The popup does not take the keys: a press on a tile, on the control or
    // outside the popup leaves the focus in the draft.
    let press = primary_press_pos(ctx);
    if press.is_some_and(|pos| !popup_rect.contains(pos) && !anchor.contains(pos)) {
        state.tray_open_request = false;
    }
    let focus_lost = ctx.memory(|mem| mem.focused().is_none());
    if return_focus && (press.is_some() || focus_lost) {
        return_focus_to_composer(ctx, state, text_edit_id);
    }
    if let Some(preview_index) = result.preview_index {
        output.preview_attachment = state.draft.attachments.get(preview_index).cloned();
    }
    #[cfg(test)]
    {
        // The popup is in a top layer: its rectangles are window coordinates.
        state.last_attachment_tile_screen_rects = result.tile_rects;
        state.last_attachment_remove_screen_rects = result.remove_rects;
    }
}

fn show_rows(
    ui: &mut Ui,
    state: &ComposerWidgetState,
    thumbs: &[AttachmentTileCacheState],
    enabled: bool,
    actions: &mut Vec<ComposerAction>,
    result: &mut AttachmentTrayResult,
) {
    ui.spacing_mut().item_spacing = vec2(TILE_GAP, TILE_GAP);
    for (index, item) in state.draft.attachments.iter().enumerate() {
        ui.horizontal(|ui| {
            let cache_state = if item.is_image {
                thumbs.get(index).copied().unwrap_or(AttachmentTileCacheState::Loading)
            } else {
                AttachmentTileCacheState::NotImage
            };
            let tile = show_attachment_tile(ui, index, item, cache_state, enabled);
            #[cfg(test)]
            {
                result.tile_rects.push(tile.tile_rect);
                result.remove_rects.push(tile.remove_rect);
            }
            if tile.removed {
                actions.push(ComposerAction::RemoveAttachment { index });
            } else if tile.preview_clicked && result.preview_index.is_none() {
                result.preview_index = Some(index);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(&item.name).size(12.0).color(theme::FG()))
                        .truncate()
                        .selectable(false),
                );
            });
        });
    }
}
