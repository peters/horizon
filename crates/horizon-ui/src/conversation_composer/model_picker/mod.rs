//! Anchored model picker popup matching the shared design.
//!
//! Renders main models, an Effort sub-page, and a More models sub-page with
//! Horizon theme tokens (`crate::theme`), keyboard navigation, and pointer
//! hover states, backed by the home-driven [`SyncAgentModelCatalog`] and
//! [`horizon_core`]'s pure model-picker rules.

mod paint;

use egui::{Align2, Area, CornerRadius, Id, Key, Margin, Order, PointerButton, Rect, ScrollArea, Stroke, Ui, pos2};
use horizon_core::sync::{SyncAgentModelCatalog, SyncAgentModelOption};
use horizon_core::{ModelRowAction, ModelSelection, effort_choices, effort_name, main_models, more_models, row_action};

use super::input::consume_key_event;
use crate::theme;

pub(super) use self::paint::{ModelChipPaintOptions, paint_model_chip, parse_fallback_chip};

const POPUP_WIDTH: f32 = 320.0;
const POPUP_MAX_BODY_HEIGHT: f32 = 400.0;
const POPUP_RADIUS: u8 = 14;
const POPUP_GAP: f32 = 6.0;
const POPUP_CHROME_HEIGHT: f32 = 58.0;
const POPUP_PREFERRED_ABOVE_HEIGHT: f32 = 220.0;

/// Active navigation page inside the model picker popup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum ModelPickerPage {
    #[default]
    Root,
    Effort(String),
    More,
}

/// Persistent UI state for one composer's anchored model picker popup.
#[derive(Clone, Debug, Default)]
pub(super) struct ModelPickerState {
    open: bool,
    page: ModelPickerPage,
    highlighted: usize,
    just_opened: bool,
    last_popup_rect: Option<Rect>,
}

impl ModelPickerState {
    pub(super) const fn new() -> Self {
        Self {
            open: false,
            page: ModelPickerPage::Root,
            highlighted: 0,
            just_opened: false,
            last_popup_rect: None,
        }
    }

    pub(super) const fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn toggle(&mut self) -> bool {
        if self.open {
            self.close();
            false
        } else {
            self.open = true;
            self.page = ModelPickerPage::Root;
            self.highlighted = 0;
            self.just_opened = true;
            true
        }
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.page = ModelPickerPage::Root;
        self.highlighted = 0;
        self.just_opened = false;
        self.last_popup_rect = None;
    }

    fn navigate_to(&mut self, page: ModelPickerPage) {
        self.page = page;
        self.highlighted = 0;
    }

    #[cfg(test)]
    pub(super) const fn page(&self) -> &ModelPickerPage {
        &self.page
    }

    #[cfg(test)]
    pub(super) const fn last_popup_rect(&self) -> Option<Rect> {
        self.last_popup_rect
    }
}

/// Action emitted by the model picker popup on this frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ModelPickerOutcome {
    Select { model_id: String, effort: String },
    Closed,
}

#[derive(Clone, Debug)]
pub(super) enum PageEntry {
    Model {
        option: Box<SyncAgentModelOption>,
        detail: String,
        action: ModelRowAction,
    },
    EffortLink {
        model_id: String,
        value: Option<String>,
    },
    MoreLink,
    EffortChoice {
        model_id: String,
        effort_id: String,
        label: String,
        badge: String,
        badge_warning: bool,
        is_current: bool,
    },
}

pub(super) fn find_catalog_option<'a>(
    catalog: &'a SyncAgentModelCatalog,
    model_id: &str,
) -> Option<&'a SyncAgentModelOption> {
    main_models(catalog)
        .into_iter()
        .chain(more_models(catalog))
        .find(|opt| opt.id == model_id)
}

fn build_page_entries(
    page: &ModelPickerPage,
    catalog: Option<&SyncAgentModelCatalog>,
    selection: &ModelSelection,
) -> Vec<PageEntry> {
    let Some(cat) = catalog.filter(|c| !c.models.is_empty()) else {
        return Vec::new();
    };
    match page {
        ModelPickerPage::Root => {
            let mut entries = Vec::new();
            for opt in main_models(cat) {
                entries.push(PageEntry::Model {
                    detail: opt.description.clone(),
                    action: row_action(opt, selection),
                    option: Box::new(opt.clone()),
                });
            }
            if let Some(id) = selection.model_id.as_deref()
                && let Some(current) = find_catalog_option(cat, id)
                && !current.efforts.is_empty()
            {
                let value = selection.effort.as_deref().map(|lvl| effort_name(lvl, Some(current)));
                entries.push(PageEntry::EffortLink {
                    model_id: current.id.clone(),
                    value,
                });
            }
            if !more_models(cat).is_empty() {
                entries.push(PageEntry::MoreLink);
            }
            entries
        }
        ModelPickerPage::Effort(model_id) => {
            let Some(option) = find_catalog_option(cat, model_id) else {
                return Vec::new();
            };
            let is_current_model = selection.model_id.as_deref() == Some(option.id.as_str());
            effort_choices(option)
                .into_iter()
                .map(|choice| {
                    let is_current = is_current_model
                        && selection
                            .effort
                            .as_deref()
                            .is_some_and(|e| e.eq_ignore_ascii_case(&choice.id));
                    PageEntry::EffortChoice {
                        model_id: option.id.clone(),
                        effort_id: choice.id,
                        label: choice.label,
                        badge: choice.badge,
                        badge_warning: choice.badge_warning,
                        is_current,
                    }
                })
                .collect()
        }
        ModelPickerPage::More => more_models(cat)
            .into_iter()
            .map(|opt| {
                let detail = if opt.notice.is_empty() {
                    opt.description.clone()
                } else {
                    opt.notice.clone()
                };
                PageEntry::Model {
                    detail,
                    action: row_action(opt, selection),
                    option: Box::new(opt.clone()),
                }
            })
            .collect(),
    }
}

fn activate_entry(entry: &PageEntry, state: &mut ModelPickerState, is_busy: bool) -> Option<ModelPickerOutcome> {
    if is_busy {
        return None;
    }
    match entry {
        PageEntry::Model { action, .. } => match action {
            ModelRowAction::ChooseEffort(model_id) => {
                state.navigate_to(ModelPickerPage::Effort(model_id.clone()));
                None
            }
            ModelRowAction::Send {
                model_id,
                effort,
                unchanged,
            } => {
                state.close();
                if *unchanged {
                    Some(ModelPickerOutcome::Closed)
                } else {
                    Some(ModelPickerOutcome::Select {
                        model_id: model_id.clone(),
                        effort: effort.clone(),
                    })
                }
            }
        },
        PageEntry::EffortLink { model_id, .. } => {
            state.navigate_to(ModelPickerPage::Effort(model_id.clone()));
            None
        }
        PageEntry::MoreLink => {
            state.navigate_to(ModelPickerPage::More);
            None
        }
        PageEntry::EffortChoice {
            model_id,
            effort_id,
            is_current,
            ..
        } => {
            state.close();
            if *is_current {
                Some(ModelPickerOutcome::Closed)
            } else {
                Some(ModelPickerOutcome::Select {
                    model_id: model_id.clone(),
                    effort: effort_id.clone(),
                })
            }
        }
    }
}

/// Handle keyboard navigation while the model picker popup is open.
///
/// Consumes navigation and dismissal keys so they do not leak into the
/// composer text field or panel terminal. Returns `Some(outcome)` when the
/// picker closes or commits a selection.
pub(super) fn handle_model_picker_keys(
    ctx: &egui::Context,
    state: &mut ModelPickerState,
    catalog: Option<&SyncAgentModelCatalog>,
    selection: &ModelSelection,
    is_busy: bool,
) -> Option<ModelPickerOutcome> {
    if !state.is_open() {
        return None;
    }
    let entries = build_page_entries(&state.page, catalog, selection);
    if !entries.is_empty() && state.highlighted >= entries.len() {
        state.highlighted = entries.len() - 1;
    }

    let pressed = ctx.input(|input| {
        input.events.iter().find_map(|event| match event {
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } if !modifiers.ctrl && !modifiers.alt && !modifiers.command => Some(*key),
            _ => None,
        })
    });

    match pressed {
        Some(Key::Escape) => {
            consume_key_event(ctx, Key::Escape);
            state.close();
            Some(ModelPickerOutcome::Closed)
        }
        Some(Key::ArrowDown) => {
            consume_key_event(ctx, Key::ArrowDown);
            if !entries.is_empty() {
                state.highlighted = (state.highlighted + 1) % entries.len();
            }
            None
        }
        Some(Key::ArrowUp) => {
            consume_key_event(ctx, Key::ArrowUp);
            if !entries.is_empty() {
                state.highlighted = (state.highlighted + entries.len() - 1) % entries.len();
            }
            None
        }
        Some(Key::ArrowLeft | Key::Backspace) if state.page != ModelPickerPage::Root => {
            if let Some(key) = pressed {
                consume_key_event(ctx, key);
            }
            state.navigate_to(ModelPickerPage::Root);
            None
        }
        Some(Key::ArrowRight) => {
            if let Some(entry) = entries.get(state.highlighted)
                && matches!(
                    entry,
                    PageEntry::EffortLink { .. }
                        | PageEntry::MoreLink
                        | PageEntry::Model {
                            action: ModelRowAction::ChooseEffort(_),
                            ..
                        }
                )
            {
                consume_key_event(ctx, Key::ArrowRight);
                return activate_entry(entry, state, is_busy);
            }
            None
        }
        Some(Key::Enter) => {
            consume_key_event(ctx, Key::Enter);
            entries
                .get(state.highlighted)
                .and_then(|entry| activate_entry(entry, state, is_busy))
        }
        _ => None,
    }
}

struct PopupGeometry {
    screen_chip_rect: Rect,
    popup_width: f32,
    pivot: Align2,
    anchor_pos: egui::Pos2,
    scroll_max_height: f32,
}

fn compute_popup_geometry(ui: &Ui, chip_rect: Rect) -> PopupGeometry {
    let to_global = ui.ctx().layer_transform_to_global(ui.layer_id());
    let screen_chip_rect = to_global.map_or(chip_rect, |transform| transform * chip_rect);
    let screen = ui.ctx().content_rect();
    let popup_width = POPUP_WIDTH.min((screen.width() - 16.0).max(200.0));
    let min_x = screen.left() + 8.0;
    let max_x = (screen.right() - popup_width - 8.0).max(min_x);
    let anchor_x = screen_chip_rect.left().clamp(min_x, max_x);

    let available_above = (screen_chip_rect.top() - POPUP_GAP - (screen.top() + 8.0)).max(0.0);
    let available_below = (screen.bottom() - 8.0 - (screen_chip_rect.bottom() + POPUP_GAP)).max(0.0);
    let open_above = available_above >= POPUP_PREFERRED_ABOVE_HEIGHT || available_above >= available_below;
    let (pivot, anchor_pos, available_h) = if open_above {
        (
            Align2::LEFT_BOTTOM,
            pos2(anchor_x, screen_chip_rect.top() - POPUP_GAP),
            available_above,
        )
    } else {
        (
            Align2::LEFT_TOP,
            pos2(anchor_x, screen_chip_rect.bottom() + POPUP_GAP),
            available_below,
        )
    };
    PopupGeometry {
        screen_chip_rect,
        popup_width,
        pivot,
        anchor_pos,
        scroll_max_height: (available_h - POPUP_CHROME_HEIGHT).clamp(80.0, POPUP_MAX_BODY_HEIGHT),
    }
}

fn pointer_pressed_outside(ctx: &egui::Context, popup_rect: Rect, screen_chip_rect: Rect) -> bool {
    ctx.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    ..
                } if !popup_rect.contains(*pos) && !screen_chip_rect.contains(*pos)
            )
        })
    })
}

/// Render the anchored model picker popup near `chip_rect`, clamped inside the
/// viewport so it remains usable on narrow panels and near window edges.
#[expect(
    clippy::too_many_arguments,
    reason = "anchored popup takes chip geometry, picker state, catalog, selection, busy flag, and optional block notice"
)]
pub(super) fn show_model_picker_popup(
    ui: &Ui,
    id_salt: &str,
    chip_rect: Rect,
    state: &mut ModelPickerState,
    catalog: Option<&SyncAgentModelCatalog>,
    selection: &ModelSelection,
    is_busy: bool,
    block_notice: Option<&str>,
) -> Option<ModelPickerOutcome> {
    if !state.is_open() {
        return None;
    }

    let geom = compute_popup_geometry(ui, chip_rect);
    let entries = build_page_entries(&state.page, catalog, selection);
    if !entries.is_empty() && state.highlighted >= entries.len() {
        state.highlighted = entries.len() - 1;
    }

    let mut outcome = None;
    let mut clicked_index = None;
    let mut go_back = false;
    let mut close_clicked = false;

    let area_resp = Area::new(Id::unique((id_salt, "conversation_model_picker_popup")))
        .order(Order::Tooltip)
        .pivot(geom.pivot)
        .fixed_pos(geom.anchor_pos)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            let shadow = ui.style().visuals.popup_shadow;
            egui::Frame::new()
                .fill(theme::BG_ELEVATED())
                .stroke(Stroke::new(1.0, theme::BORDER_STRONG()))
                .corner_radius(CornerRadius::same(POPUP_RADIUS))
                .inner_margin(Margin::same(12))
                .shadow(shadow)
                .show(ui, |ui| {
                    ui.set_width((geom.popup_width - 24.0).max(160.0));
                    ui.spacing_mut().item_spacing.y = 10.0;

                    paint::show_popup_header(ui, &state.page, &mut go_back, &mut close_clicked);

                    ScrollArea::vertical()
                        .id_salt((id_salt, "model_picker_scroll"))
                        .max_height(geom.scroll_max_height)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 10.0;
                            paint::show_popup_body(
                                ui,
                                &state.page,
                                catalog,
                                selection,
                                &entries,
                                state.highlighted,
                                is_busy,
                                block_notice,
                                &mut clicked_index,
                            );
                        });
                });
        });

    let popup_rect = area_resp.response.rect;
    state.last_popup_rect = Some(popup_rect);

    if close_clicked {
        state.close();
        return Some(ModelPickerOutcome::Closed);
    }
    if go_back {
        state.navigate_to(ModelPickerPage::Root);
        return None;
    }
    if let Some(idx) = clicked_index
        && let Some(entry) = entries.get(idx)
    {
        outcome = activate_entry(entry, state, is_busy);
    }

    if state.just_opened {
        state.just_opened = false;
    } else if outcome.is_none()
        && state.is_open()
        && pointer_pressed_outside(ui.ctx(), popup_rect, geom.screen_chip_rect)
    {
        state.close();
        return Some(ModelPickerOutcome::Closed);
    }

    outcome
}
