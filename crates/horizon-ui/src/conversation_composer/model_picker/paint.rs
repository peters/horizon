//! Painting helpers for the composer model chip and anchored model picker popup.

mod access;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Color32, CornerRadius, FontId, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2,
    vec2,
};
use horizon_core::sync::SyncAgentModelCatalog;
use horizon_core::{MAX_CATALOG_LABEL_CHARS, ModelChipState, ModelRowAction, ModelSelection, option_name};

use super::{ComposerProps, ModelPickerPage, ModelPickerState, PageEntry, find_catalog_option};
use crate::theme;
use crate::typeface::{Weight, format as typeface_format};

const CARD_RADIUS: u8 = 12;
const ROW_MIN_HEIGHT: f32 = 38.0;
const LINK_CARD_HEIGHT: f32 = 40.0;
const CHIP_HEIGHT: f32 = 28.0;
const CHIP_RADIUS: u8 = 8;

fn single_line_job(max_width: f32) -> LayoutJob {
    LayoutJob {
        break_on_newline: false,
        wrap: TextWrapping {
            max_width: max_width.max(0.0),
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('\u{2026}'),
        },
        ..Default::default()
    }
}

fn single_line_label_job(text: &str, font: &FontId, color: Color32, max_width: f32) -> LayoutJob {
    let mut job = single_line_job(max_width);
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: font.clone(),
            color,
            ..Default::default()
        },
    );
    job
}

fn prefix_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => text.get(..end).unwrap_or(text),
        None => text,
    }
}

/// Secondary text of the row for a running model that the model list does
/// not hold.
pub(crate) const RUNNING_MODEL_DETAIL_TEXT: &str = "Running now · not in the list";
/// Shown above the model list when the agent reports no model name.
pub(crate) const MODEL_NOT_REPORTED_TEXT: &str = "Model not reported";

pub(in crate::conversation_composer) fn parse_fallback_chip(label: &str) -> ModelChipState {
    if let Some((model, effort)) = label.rsplit_once(" · ") {
        let model = prefix_chars(model.trim(), MAX_CATALOG_LABEL_CHARS);
        let effort = prefix_chars(effort.trim(), MAX_CATALOG_LABEL_CHARS);
        ModelChipState {
            model: model.to_owned(),
            effort: (!effort.is_empty()).then(|| effort.to_owned()),
            is_pending: false,
            is_failed: false,
        }
    } else {
        ModelChipState {
            model: prefix_chars(label.trim(), MAX_CATALOG_LABEL_CHARS).to_owned(),
            effort: None,
            is_pending: false,
            is_failed: false,
        }
    }
}

fn build_model_chip_job(
    chip: Option<&ModelChipState>,
    enabled: bool,
    muted: bool,
    max_text_width: f32,
) -> (egui::text::LayoutJob, Color32, Color32) {
    let is_neutral = chip.is_none();
    let model_text = chip.map_or("Model", |c| prefix_chars(c.model.as_str(), MAX_CATALOG_LABEL_CHARS));
    let effort_text = chip
        .and_then(|c| c.effort.as_deref())
        .map(|e| prefix_chars(e, MAX_CATALOG_LABEL_CHARS))
        .filter(|e| !e.is_empty());
    let is_pending = chip.is_some_and(|c| c.is_pending);
    let is_failed = chip.is_some_and(|c| c.is_failed);

    let model_color = if !enabled || muted {
        theme::FG_DIM()
    } else if is_failed {
        theme::PALETTE_RED()
    } else if is_neutral {
        theme::FG_SOFT()
    } else {
        theme::FG()
    };
    let effort_color = if enabled && !muted {
        theme::FG_SOFT()
    } else {
        theme::FG_DIM()
    };

    let mut job = single_line_job(max_text_width);
    job.append(
        model_text,
        0.0,
        typeface_format(
            &FontId::proportional(12.0),
            model_color,
            if is_neutral { Weight::Regular } else { Weight::Medium },
        ),
    );
    if let Some(effort) = effort_text {
        job.append(
            &format!("  {effort}"),
            0.0,
            typeface_format(&FontId::proportional(12.0), effort_color, Weight::Regular),
        );
    }
    if is_pending {
        job.append(
            " …",
            0.0,
            typeface_format(&FontId::proportional(12.0), theme::ACCENT(), Weight::Regular),
        );
    }
    (job, model_color, effort_color)
}

/// Display options for [`paint_model_chip`].
pub(in crate::conversation_composer) struct ModelChipPaintOptions<'a> {
    pub(in crate::conversation_composer) chip: Option<&'a ModelChipState>,
    pub(in crate::conversation_composer) clickable: bool,
    pub(in crate::conversation_composer) enabled: bool,
    pub(in crate::conversation_composer) muted: bool,
    pub(in crate::conversation_composer) disabled_reason: Option<&'a str>,
    pub(in crate::conversation_composer) max_width: f32,
}

pub(in crate::conversation_composer) fn paint_model_chip(
    ui: &mut Ui,
    opts: &ModelChipPaintOptions<'_>,
) -> (bool, Rect) {
    let clickable = opts.clickable;
    let enabled = opts.enabled;
    let interactive = clickable && enabled;

    let extra_w = if clickable { 30.0 } else { 18.0 };
    let max_chip_w = opts.max_width;
    let max_text_w = (max_chip_w - extra_w).max(12.0);
    let (job, model_color, effort_color) = build_model_chip_job(opts.chip, enabled, opts.muted, max_text_w);
    let galley = ui.painter().layout_job(job);
    let arrow_only = clickable && max_chip_w < extra_w + 12.0;
    let width = if arrow_only {
        CHIP_HEIGHT
    } else {
        (galley.size().x + extra_w).min(max_chip_w)
    };
    let sense = if interactive { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, CHIP_HEIGHT), sense);
    if ui.is_rect_visible(rect) {
        let fill = if interactive && response.hovered() {
            theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.06)
        } else {
            theme::PANEL_BG_ALT()
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(CHIP_RADIUS),
            fill,
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
            StrokeKind::Inside,
        );
        if !arrow_only {
            let text_right = rect.right() - if clickable { 20.0 } else { 8.0 };
            let text_clip = Rect::from_min_max(
                pos2(rect.left() + 8.0, rect.top()),
                pos2(text_right.max(rect.left() + 8.0), rect.bottom()),
            );
            painter.with_clip_rect(ui.clip_rect().intersect(text_clip)).galley(
                pos2(rect.left() + 9.0, rect.center().y - galley.size().y * 0.5),
                galley,
                model_color,
            );
        }
        if clickable {
            let center = if arrow_only {
                rect.center()
            } else {
                pos2(rect.right() - 12.0, rect.center().y)
            };
            paint_down_chevron(painter, center, effort_color);
        }
    }
    let clicked = interactive && response.clicked();
    let tooltip = if interactive {
        "Choose model and effort"
    } else if let Some(reason) = opts.disabled_reason {
        reason
    } else if clickable {
        "Choose model and effort"
    } else {
        "Current model (use Terminal view to change)"
    };
    let response = if interactive {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    response.on_hover_text(tooltip);
    (clicked, rect)
}

pub(super) fn show_popup_header(ui: &mut Ui, page: &ModelPickerPage, go_back: &mut bool, close_clicked: &mut bool) {
    let title = match page {
        ModelPickerPage::Root => "Model",
        ModelPickerPage::Effort(_) => "Effort",
        ModelPickerPage::Access => "Agent access",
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

pub(super) fn show_popup_body(
    ui: &mut Ui,
    state: &ModelPickerState,
    props: &ComposerProps<'_>,
    selection: &ModelSelection,
    entries: &[PageEntry],
    block_notice: Option<&str>,
    clicked_index: &mut Option<usize>,
) {
    let highlighted = Highlight {
        index: state.highlighted,
        reveal: state.reveal_highlighted,
    };
    let is_busy = props.model_change_pending;
    let catalog = props.model_catalog;
    if let Some(reason) = block_notice {
        ui.label(RichText::new(reason).size(11.5).color(theme::PALETTE_YELLOW()));
    }
    let Some(cat) = catalog.filter(|c| !c.models.is_empty()) else {
        ui.label(
            RichText::new("Model choices are unavailable.")
                .size(12.5)
                .color(theme::FG_SOFT()),
        );
        return;
    };

    match &state.page {
        ModelPickerPage::Access => {
            if access::show(ui, props) {
                *clicked_index = Some(0);
            }
        }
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

/// The highlighted entry, and whether the list must scroll to it in this frame.
#[derive(Clone, Copy)]
struct Highlight {
    index: usize,
    reveal: bool,
}

impl Highlight {
    fn row(self, index: usize) -> RowHighlight {
        match (index == self.index, self.reveal) {
            (false, _) => RowHighlight::Off,
            (true, false) => RowHighlight::On,
            (true, true) => RowHighlight::Reveal,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowHighlight {
    Off,
    On,
    Reveal,
}

impl RowHighlight {
    fn is_on(self) -> bool {
        self != Self::Off
    }

    fn reveal(self, ui: &Ui, rect: Rect) {
        if self == Self::Reveal {
            ui.scroll_to_rect(rect, None);
        }
    }
}

fn show_root_page(
    ui: &mut Ui,
    selection: &ModelSelection,
    entries: &[PageEntry],
    highlighted: Highlight,
    is_busy: bool,
    clicked_index: &mut Option<usize>,
) {
    let running_shown = matches!(entries.first(), Some(PageEntry::Running { .. }));
    if selection.model_id.is_none() && !running_shown {
        ui.label(
            RichText::new(MODEL_NOT_REPORTED_TEXT)
                .size(11.5)
                .color(theme::FG_SOFT()),
        );
    }
    let model_count = entries
        .iter()
        .take_while(|entry| matches!(entry, PageEntry::Running { .. } | PageEntry::Model { .. }))
        .count();
    if model_count > 0 {
        show_model_card(ui, &entries[..model_count], highlighted, is_busy, clicked_index);
    }
    for (idx, entry) in entries.iter().enumerate().skip(model_count) {
        match entry {
            PageEntry::EffortLink { value, .. } => {
                if show_link_card(ui, "Effort", value.as_deref(), highlighted.row(idx), !is_busy) {
                    *clicked_index = Some(idx);
                }
            }
            PageEntry::AccessLink => {
                if show_link_card(ui, "Agent access", None, highlighted.row(idx), !is_busy) {
                    *clicked_index = Some(idx);
                }
            }
            PageEntry::MoreLink => {
                if show_link_card(ui, "More models", None, highlighted.row(idx), !is_busy) {
                    *clicked_index = Some(idx);
                }
            }
            PageEntry::Running { .. }
            | PageEntry::Model { .. }
            | PageEntry::OpenTerminal
            | PageEntry::EffortChoice { .. } => {}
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
    highlighted: Highlight,
    is_busy: bool,
    clicked_index: &mut Option<usize>,
) {
    let Some(option) = find_catalog_option(cat, model_id) else {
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
                        highlight: highlighted.row(idx),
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
    highlighted: Highlight,
    is_busy: bool,
    clicked_index: &mut Option<usize>,
) {
    show_model_card(ui, entries, highlighted, is_busy, clicked_index);
    show_session_only_note(ui);
}

fn show_model_card(
    ui: &mut Ui,
    entries: &[PageEntry],
    highlighted: Highlight,
    is_busy: bool,
    clicked_index: &mut Option<usize>,
) {
    show_card_frame(ui, |ui| {
        for (idx, entry) in entries.iter().enumerate() {
            if let PageEntry::Running { name } = entry
                && show_choice_row(
                    ui,
                    &ChoiceRowProps {
                        title: name,
                        badge: "",
                        badge_warning: false,
                        detail: RUNNING_MODEL_DETAIL_TEXT,
                        is_current: true,
                        chevron: false,
                        highlight: highlighted.row(idx),
                        enabled: !is_busy,
                        show_divider: idx + 1 < entries.len(),
                    },
                )
            {
                *clicked_index = Some(idx);
            }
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
                        highlight: highlighted.row(idx),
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
        RichText::new("Model and effort apply to this session only.")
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

fn show_link_card(ui: &mut Ui, title: &str, value: Option<&str>, highlight: RowHighlight, enabled: bool) -> bool {
    let width = ui.available_width();
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, LINK_CARD_HEIGHT), sense);
    highlight.reveal(ui, rect);
    if ui.is_rect_visible(rect) {
        let fill = if highlight.is_on() {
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
        let title_right = rect.left() + 12.0 + title_galley.size().x;
        painter.galley(
            pos2(rect.left() + 12.0, rect.center().y - title_galley.size().y * 0.5),
            title_galley,
            fg,
        );

        let chevron_x = rect.right() - 14.0;
        paint_right_chevron(painter, pos2(chevron_x, rect.center().y), theme::FG_SOFT());

        if let Some(val) = value.filter(|v| !v.is_empty()) {
            let val_left_bound = title_right + 12.0;
            let val_right_bound = chevron_x - 10.0;
            let val_max_w = (val_right_bound - val_left_bound).max(16.0);
            let val_galley = painter.layout_job(single_line_label_job(
                prefix_chars(val, MAX_CATALOG_LABEL_CHARS),
                &FontId::proportional(12.5),
                theme::FG_SOFT(),
                val_max_w,
            ));
            let val_x = (val_right_bound - val_galley.size().x).max(val_left_bound);
            let val_clip = Rect::from_min_max(
                pos2(val_left_bound.min(val_right_bound), rect.top()),
                pos2(val_right_bound, rect.bottom()),
            );
            painter.with_clip_rect(ui.clip_rect().intersect(val_clip)).galley(
                pos2(val_x, rect.center().y - val_galley.size().y * 0.5),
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
    highlight: RowHighlight,
    enabled: bool,
    show_divider: bool,
}

fn show_choice_row(ui: &mut Ui, row: &ChoiceRowProps<'_>) -> bool {
    let width = ui.available_width();
    let content_w = (width - 44.0).max(80.0);
    let fg = if row.enabled { theme::FG() } else { theme::FG_DIM() };
    let badge_text = prefix_chars(row.badge, MAX_CATALOG_LABEL_CHARS);
    let badge_galley = (!badge_text.is_empty()).then(|| layout_badge(ui.painter(), badge_text, row.badge_warning));
    let badge_reserve = badge_galley.as_ref().map_or(0.0, |(g, _)| g.size().x + 22.0);
    let title_budget = (width - 36.0).max(40.0);
    let title_max_w = (title_budget - badge_reserve).max(title_budget * 0.55).max(40.0);
    let title_galley = ui.painter().layout_job(single_line_label_job(
        prefix_chars(row.title, MAX_CATALOG_LABEL_CHARS),
        &FontId::proportional(13.0),
        fg,
        title_max_w,
    ));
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
    row.highlight.reveal(ui, rect);

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if row.highlight.is_on() {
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
        let text_clip = Rect::from_min_max(
            pos2(rect.left() + 8.0, rect.top()),
            pos2((rect.right() - 26.0).max(rect.left() + 8.0), rect.bottom()),
        );
        let clipped_painter = painter.with_clip_rect(ui.clip_rect().intersect(text_clip));
        clipped_painter.galley(pos2(title_x, top_y), title_galley, fg);

        if let Some((galley, badge_fg)) = badge_galley {
            paint_badge_galley(
                &clipped_painter,
                pos2(title_x + title_w + 8.0, top_y + title_h * 0.5),
                galley,
                badge_fg,
                row.badge_warning,
            );
        }

        if let Some(detail_g) = detail_galley {
            clipped_painter.galley(pos2(title_x, top_y + title_h + 3.0), detail_g, theme::FG_SOFT());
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

fn layout_badge(painter: &egui::Painter, text: &str, warning: bool) -> (std::sync::Arc<egui::Galley>, Color32) {
    let fg = if warning {
        theme::PALETTE_YELLOW()
    } else {
        theme::FG_SOFT()
    };
    let display = if warning {
        format!("⚠ {text}")
    } else {
        text.to_owned()
    };
    let galley = painter.layout_no_wrap(display, FontId::proportional(10.5), fg);
    (galley, fg)
}

fn paint_badge_galley(
    painter: &egui::Painter,
    left_center: Pos2,
    galley: std::sync::Arc<egui::Galley>,
    fg: Color32,
    warning: bool,
) {
    let fill = if warning {
        theme::alpha(theme::PALETTE_YELLOW(), 36)
    } else {
        theme::PANEL_BG_ALT()
    };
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

fn paint_down_chevron(painter: &egui::Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.4, color);
    painter.line_segment(
        [pos2(center.x - 3.2, center.y - 1.5), pos2(center.x, center.y + 1.8)],
        stroke,
    );
    painter.line_segment(
        [pos2(center.x, center.y + 1.8), pos2(center.x + 3.2, center.y - 1.5)],
        stroke,
    );
}
