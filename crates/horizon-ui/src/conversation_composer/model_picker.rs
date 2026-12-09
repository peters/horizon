//! Anchored model picker popup matching the shared design.
//!
//! Renders main models, an Effort sub-page, and a More models sub-page with
//! Horizon theme tokens (`crate::theme`), keyboard navigation, and pointer
//! hover states, backed by the home-driven [`SyncAgentModelCatalog`].

use egui::{
    Align, Align2, Area, Color32, CornerRadius, FontId, Id, Key, Layout, Margin, Order, PointerButton, Pos2, Rect,
    RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use horizon_core::sync::{SyncAgentModelCatalog, SyncAgentModelOption};

use super::input::consume_key_event;
use super::model_picker_rules::{
    ModelRowAction, ModelSelection, effort_choices, effort_name, main_models, more_models, option_name, row_action,
};
use crate::theme;
use crate::typeface::{Weight, format as typeface_format};

const POPUP_WIDTH: f32 = 320.0;
const POPUP_MAX_BODY_HEIGHT: f32 = 400.0;
const POPUP_RADIUS: u8 = 14;
const CARD_RADIUS: u8 = 12;
const ROW_MIN_HEIGHT: f32 = 38.0;
const LINK_CARD_HEIGHT: f32 = 40.0;
const POPUP_GAP: f32 = 6.0;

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

    pub(super) fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open = true;
            self.page = ModelPickerPage::Root;
            self.highlighted = 0;
            self.just_opened = true;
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
enum PageEntry {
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
                && let Some(current) = cat.models.iter().find(|opt| opt.id == id)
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
            let Some(option) = cat.models.iter().find(|opt| opt.id == *model_id) else {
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
/// composer text field. Returns `Some(outcome)` when the picker closes or
/// commits a selection.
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

/// Render the anchored model picker popup above `chip_rect`.
pub(super) fn show_model_picker_popup(
    ui: &Ui,
    id_salt: &str,
    chip_rect: Rect,
    state: &mut ModelPickerState,
    catalog: Option<&SyncAgentModelCatalog>,
    selection: &ModelSelection,
    is_busy: bool,
) -> Option<ModelPickerOutcome> {
    if !state.is_open() {
        return None;
    }

    let to_global = ui.ctx().layer_transform_to_global(ui.layer_id());
    let screen_chip_rect = to_global.map_or(chip_rect, |transform| transform * chip_rect);
    let screen = ui.ctx().content_rect();
    let popup_width = POPUP_WIDTH.min((screen.width() - 16.0).max(220.0));
    let min_x = screen.left() + 8.0;
    let max_x = (screen.right() - popup_width - 8.0).max(min_x);
    let anchor_x = screen_chip_rect.left().clamp(min_x, max_x);
    let open_above = screen_chip_rect.top() - POPUP_GAP >= screen.top() + 140.0;
    let (pivot, anchor_pos) = if open_above {
        (Align2::LEFT_BOTTOM, pos2(anchor_x, screen_chip_rect.top() - POPUP_GAP))
    } else {
        (Align2::LEFT_TOP, pos2(anchor_x, screen_chip_rect.bottom() + POPUP_GAP))
    };

    let entries = build_page_entries(&state.page, catalog, selection);
    if !entries.is_empty() && state.highlighted >= entries.len() {
        state.highlighted = entries.len() - 1;
    }

    let mut outcome = None;
    let mut clicked_index = None;
    let mut go_back = false;
    let mut close_clicked = false;

    let area_resp = Area::new(Id::unique((id_salt, "conversation_model_picker_popup")))
        .order(Order::Foreground)
        .pivot(pivot)
        .fixed_pos(anchor_pos)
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
                    ui.set_width(popup_width - 24.0);
                    ui.spacing_mut().item_spacing.y = 10.0;

                    show_popup_header(ui, &state.page, &mut go_back, &mut close_clicked);

                    ScrollArea::vertical()
                        .id_salt((id_salt, "model_picker_scroll"))
                        .max_height(POPUP_MAX_BODY_HEIGHT)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 10.0;
                            show_popup_body(
                                ui,
                                &state.page,
                                catalog,
                                selection,
                                &entries,
                                state.highlighted,
                                is_busy,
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
    } else if outcome.is_none() && state.is_open() {
        let clicked_outside = ui.ctx().input(|input| {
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
        });
        if clicked_outside {
            state.close();
            return Some(ModelPickerOutcome::Closed);
        }
    }

    outcome
}

fn show_popup_header(ui: &mut Ui, page: &ModelPickerPage, go_back: &mut bool, close_clicked: &mut bool) {
    let title = match page {
        ModelPickerPage::Root => "Model",
        ModelPickerPage::Effort(_) => "Effort",
        ModelPickerPage::More => "More models",
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if *page != ModelPickerPage::Root
            && paint_header_icon_button(ui, "Back", |painter, rect, color| {
                let c = rect.center();
                let stroke = Stroke::new(1.6, color);
                painter.line_segment([pos2(c.x + 2.0, c.y - 4.0), pos2(c.x - 2.0, c.y)], stroke);
                painter.line_segment([pos2(c.x - 2.0, c.y), pos2(c.x + 2.0, c.y + 4.0)], stroke);
            })
        {
            *go_back = true;
        }
        let job = egui::text::LayoutJob::single_section(
            title.to_owned(),
            typeface_format(&FontId::proportional(14.0), theme::FG(), Weight::Semibold),
        );
        ui.label(job);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if paint_header_icon_button(ui, "Close (Esc)", |painter, rect, color| {
                let c = rect.center();
                let stroke = Stroke::new(1.5, color);
                painter.line_segment([pos2(c.x - 4.0, c.y - 4.0), pos2(c.x + 4.0, c.y + 4.0)], stroke);
                painter.line_segment([pos2(c.x + 4.0, c.y - 4.0), pos2(c.x - 4.0, c.y + 4.0)], stroke);
            }) {
                *close_clicked = true;
            }
        });
    });
}

fn paint_header_icon_button(ui: &mut Ui, tooltip: &str, draw: impl FnOnce(&egui::Painter, Rect, Color32)) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
    if ui.is_rect_visible(rect) {
        if response.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), theme::alpha(theme::PANEL_BG_ALT(), 200));
        }
        let color = if response.hovered() {
            theme::FG()
        } else {
            theme::FG_SOFT()
        };
        draw(ui.painter(), rect, color);
    }
    let clicked = response.clicked();
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip);
    clicked
}

#[expect(
    clippy::too_many_arguments,
    reason = "body renderer displays the active page card, link cards, descriptions, and footer note"
)]
fn show_popup_body(
    ui: &mut Ui,
    page: &ModelPickerPage,
    catalog: Option<&SyncAgentModelCatalog>,
    selection: &ModelSelection,
    entries: &[PageEntry],
    highlighted: usize,
    is_busy: bool,
    clicked_index: &mut Option<usize>,
) {
    let Some(cat) = catalog.filter(|c| !c.models.is_empty()) else {
        ui.label(
            RichText::new("Model choices are unavailable.")
                .size(12.5)
                .color(theme::FG_SOFT()),
        );
        return;
    };

    match page {
        ModelPickerPage::Root => show_root_page(ui, selection, entries, highlighted, is_busy, clicked_index),
        ModelPickerPage::Effort(model_id) => {
            show_effort_page(
                ui,
                cat,
                model_id,
                selection,
                entries,
                highlighted,
                is_busy,
                clicked_index,
            );
        }
        ModelPickerPage::More => show_more_page(ui, entries, highlighted, is_busy, clicked_index),
    }
}

fn show_root_page(
    ui: &mut Ui,
    selection: &ModelSelection,
    entries: &[PageEntry],
    highlighted: usize,
    is_busy: bool,
    clicked_index: &mut Option<usize>,
) {
    if selection.model_id.is_none() {
        ui.label(
            RichText::new("Current model unknown · choose a model below")
                .size(11.5)
                .color(theme::FG_SOFT()),
        );
    }
    let model_count = entries
        .iter()
        .take_while(|entry| matches!(entry, PageEntry::Model { .. }))
        .count();
    if model_count > 0 {
        show_model_card(ui, &entries[..model_count], highlighted, is_busy, clicked_index);
    }
    for (idx, entry) in entries.iter().enumerate().skip(model_count) {
        match entry {
            PageEntry::EffortLink { value, .. } => {
                if show_link_card(ui, "Effort", value.as_deref(), idx == highlighted, !is_busy) {
                    *clicked_index = Some(idx);
                }
            }
            PageEntry::MoreLink => {
                if show_link_card(ui, "More models", None, idx == highlighted, !is_busy) {
                    *clicked_index = Some(idx);
                }
            }
            PageEntry::Model { .. } | PageEntry::EffortChoice { .. } => {}
        }
    }
    show_session_only_note(ui);
}

#[expect(
    clippy::too_many_arguments,
    reason = "effort sub-page renders the catalog option header, choices card, and description"
)]
fn show_effort_page(
    ui: &mut Ui,
    cat: &SyncAgentModelCatalog,
    model_id: &str,
    selection: &ModelSelection,
    entries: &[PageEntry],
    highlighted: usize,
    is_busy: bool,
    clicked_index: &mut Option<usize>,
) {
    let Some(option) = cat.models.iter().find(|opt| opt.id == model_id) else {
        return;
    };
    let is_current_model = selection.model_id.as_deref() == Some(option.id.as_str());
    if !is_current_model {
        ui.label(RichText::new(option_name(option)).size(12.0).color(theme::FG_SOFT()));
    }
    show_card_frame(ui, |ui| {
        for (idx, entry) in entries.iter().enumerate() {
            if let PageEntry::EffortChoice {
                label,
                badge,
                badge_warning,
                is_current,
                ..
            } = entry
                && show_choice_row(
                    ui,
                    &ChoiceRowProps {
                        title: label,
                        badge,
                        badge_warning: *badge_warning,
                        detail: "",
                        is_current: *is_current,
                        chevron: false,
                        highlighted: idx == highlighted,
                        enabled: !is_busy,
                        show_divider: idx + 1 < entries.len(),
                    },
                )
            {
                *clicked_index = Some(idx);
            }
        }
    });
    if !option.effort_description.is_empty() {
        ui.label(
            RichText::new(&option.effort_description)
                .size(11.5)
                .color(theme::FG_SOFT()),
        );
    }
    show_session_only_note(ui);
}

fn show_more_page(
    ui: &mut Ui,
    entries: &[PageEntry],
    highlighted: usize,
    is_busy: bool,
    clicked_index: &mut Option<usize>,
) {
    show_model_card(ui, entries, highlighted, is_busy, clicked_index);
    show_session_only_note(ui);
}

fn show_model_card(
    ui: &mut Ui,
    entries: &[PageEntry],
    highlighted: usize,
    is_busy: bool,
    clicked_index: &mut Option<usize>,
) {
    show_card_frame(ui, |ui| {
        for (idx, entry) in entries.iter().enumerate() {
            if let PageEntry::Model { option, detail, action } = entry {
                let is_current = matches!(action, ModelRowAction::Send { unchanged: true, .. });
                let chevron = matches!(action, ModelRowAction::ChooseEffort(_));
                if show_choice_row(
                    ui,
                    &ChoiceRowProps {
                        title: option_name(option),
                        badge: &option.badge,
                        badge_warning: option.badge_warning,
                        detail,
                        is_current,
                        chevron,
                        highlighted: idx == highlighted,
                        enabled: !is_busy,
                        show_divider: idx + 1 < entries.len(),
                    },
                ) {
                    *clicked_index = Some(idx);
                }
            }
        }
    });
}

fn show_session_only_note(ui: &mut Ui) {
    ui.label(
        RichText::new("Applies to this session only.")
            .size(11.0)
            .color(theme::FG_DIM()),
    );
}

fn show_card_frame(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(theme::PANEL_BG())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(Margin::symmetric(4, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            add_contents(ui);
        });
}

fn show_link_card(ui: &mut Ui, title: &str, value: Option<&str>, highlighted: bool, enabled: bool) -> bool {
    let width = ui.available_width();
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, LINK_CARD_HEIGHT), sense);
    if ui.is_rect_visible(rect) {
        let fill = if highlighted {
            theme::alpha(theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.28), 200)
        } else if enabled && response.hovered() {
            theme::blend(theme::PANEL_BG(), theme::PANEL_BG_ALT(), 0.6)
        } else {
            theme::PANEL_BG()
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(CARD_RADIUS),
            fill,
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
            StrokeKind::Inside,
        );
        let fg = if enabled { theme::FG() } else { theme::FG_DIM() };
        let title_galley = painter.layout_no_wrap(title.to_owned(), FontId::proportional(13.0), fg);
        painter.galley(
            pos2(rect.left() + 12.0, rect.center().y - title_galley.size().y * 0.5),
            title_galley,
            fg,
        );

        let chevron_x = rect.right() - 14.0;
        paint_right_chevron(painter, pos2(chevron_x, rect.center().y), theme::FG_SOFT());

        if let Some(val) = value.filter(|v| !v.is_empty()) {
            let val_galley = painter.layout_no_wrap(val.to_owned(), FontId::proportional(12.5), theme::FG_SOFT());
            painter.galley(
                pos2(
                    chevron_x - 10.0 - val_galley.size().x,
                    rect.center().y - val_galley.size().y * 0.5,
                ),
                val_galley,
                theme::FG_SOFT(),
            );
        }
    }
    let clicked = enabled && response.clicked();
    if enabled {
        let _ = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    clicked
}

struct ChoiceRowProps<'a> {
    title: &'a str,
    badge: &'a str,
    badge_warning: bool,
    detail: &'a str,
    is_current: bool,
    chevron: bool,
    highlighted: bool,
    enabled: bool,
    show_divider: bool,
}

fn show_choice_row(ui: &mut Ui, row: &ChoiceRowProps<'_>) -> bool {
    let width = ui.available_width();
    let content_w = (width - 44.0).max(80.0);
    let fg = if row.enabled { theme::FG() } else { theme::FG_DIM() };
    let title_galley = ui
        .painter()
        .layout_no_wrap(row.title.to_owned(), FontId::proportional(13.0), fg);
    let detail_galley = (!row.detail.is_empty()).then(|| {
        ui.painter().layout(
            row.detail.to_owned(),
            FontId::proportional(11.5),
            theme::FG_SOFT(),
            content_w,
        )
    });
    let text_h = title_galley.size().y + detail_galley.as_ref().map_or(0.0, |g| 3.0 + g.size().y);
    let row_height = (text_h + 16.0).max(ROW_MIN_HEIGHT);
    let sense = if row.enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, row_height), sense);

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if row.highlighted {
            painter.rect_filled(
                rect,
                CornerRadius::same(8),
                theme::alpha(theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.28), 200),
            );
        } else if row.enabled && response.hovered() {
            painter.rect_filled(rect, CornerRadius::same(8), theme::alpha(theme::PANEL_BG_ALT(), 160));
        }

        let top_y = rect.center().y - text_h * 0.5;
        let title_x = rect.left() + 10.0;
        let title_w = title_galley.size().x;
        let title_h = title_galley.size().y;
        painter.galley(pos2(title_x, top_y), title_galley, fg);

        if !row.badge.is_empty() {
            paint_badge(
                painter,
                pos2(title_x + title_w + 8.0, top_y + title_h * 0.5),
                row.badge,
                row.badge_warning,
            );
        }

        if let Some(detail_g) = detail_galley {
            painter.galley(pos2(title_x, top_y + title_h + 3.0), detail_g, theme::FG_SOFT());
        }

        let mark_center = pos2(rect.right() - 14.0, rect.center().y);
        if row.is_current {
            paint_checkmark(painter, mark_center, theme::ACCENT());
        } else if row.chevron {
            paint_right_chevron(painter, mark_center, theme::FG_SOFT());
        }

        if row.show_divider {
            painter.line_segment(
                [
                    pos2(rect.left() + 10.0, rect.bottom()),
                    pos2(rect.right() - 10.0, rect.bottom()),
                ],
                Stroke::new(0.5, theme::alpha(theme::BORDER_SUBTLE(), 180)),
            );
        }
    }

    let clicked = row.enabled && response.clicked();
    if row.enabled {
        let _ = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    clicked
}

fn paint_badge(painter: &egui::Painter, left_center: Pos2, text: &str, warning: bool) {
    let fg = if warning {
        theme::PALETTE_YELLOW()
    } else {
        theme::FG_SOFT()
    };
    let fill = if warning {
        theme::alpha(theme::PALETTE_YELLOW(), 36)
    } else {
        theme::PANEL_BG_ALT()
    };
    let display = if warning {
        format!("⚠ {text}")
    } else {
        text.to_owned()
    };
    let galley = painter.layout_no_wrap(display, FontId::proportional(10.5), fg);
    let pad_x = 7.0;
    let h = 18.0;
    let w = galley.size().x + pad_x * 2.0;
    let pill = Rect::from_min_size(pos2(left_center.x, left_center.y - h * 0.5), vec2(w, h));
    painter.rect_filled(pill, CornerRadius::same(9), fill);
    painter.galley(
        pos2(pill.left() + pad_x, pill.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
}

fn paint_checkmark(painter: &egui::Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.8, color);
    painter.line_segment(
        [
            pos2(center.x - 4.5, center.y + 0.5),
            pos2(center.x - 1.0, center.y + 4.0),
        ],
        stroke,
    );
    painter.line_segment(
        [
            pos2(center.x - 1.0, center.y + 4.0),
            pos2(center.x + 5.0, center.y - 3.5),
        ],
        stroke,
    );
}

fn paint_right_chevron(painter: &egui::Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    painter.line_segment(
        [pos2(center.x - 2.0, center.y - 3.5), pos2(center.x + 2.0, center.y)],
        stroke,
    );
    painter.line_segment(
        [pos2(center.x + 2.0, center.y), pos2(center.x - 2.0, center.y + 3.5)],
        stroke,
    );
}
