use std::time::Instant;

use egui::text::{CCursor, CCursorRange};
use egui::{
    Align, Color32, Context, CornerRadius, Id, Layout, Margin, Order, Rect, Sense, Stroke, StrokeKind, UiBuilder, Vec2,
};

use super::chrome::{
    INPUT_HEIGHT, MAX_VISIBLE_ROWS, PickerLayout, ROW_HEIGHT, paint_picker_card, picker_layout, render_empty_state,
    render_footer, usize_to_f32,
};
use crate::theme;

pub struct PickerModalState {
    query: String,
    selected: usize,
    opened_at: Instant,
    caret_to_end: bool,
    focus_on_open: bool,
    scroll_to_selected: bool,
}

pub enum PickerModalAction {
    None,
    Cancelled,
    Submit,
    CompleteSelection,
    ClickedRow(usize),
    FooterAction,
}

pub struct PickerEmptyState<'a> {
    pub message: &'a str,
    pub color: Color32,
}

pub struct PickerModalConfig<'a> {
    pub id_source: &'a str,
    pub heading: &'a str,
    pub hint_text: &'a str,
    pub status_text: Option<&'a str>,
    pub empty_state: PickerEmptyState<'a>,
    pub footer_action_label: Option<&'a str>,
}

impl PickerModalState {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            selected: 0,
            opened_at: Instant::now(),
            caret_to_end: true,
            focus_on_open: true,
            scroll_to_selected: true,
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
        self.caret_to_end = true;
        self.selected = 0;
        self.scroll_to_selected = true;
    }

    pub fn selected_index(&self) -> usize {
        self.selected
    }

    pub fn clamp_selected(&mut self, len: usize) {
        if self.selected >= len {
            self.selected = 0;
            self.scroll_to_selected = true;
        }
    }

    pub fn show<Item>(
        &mut self,
        ctx: &Context,
        config: &PickerModalConfig<'_>,
        results: &[Item],
        mut render_row: impl FnMut(&mut egui::Ui, f32, usize, &Item, bool) -> bool,
    ) -> PickerModalAction {
        self.show_with_footer(
            ctx,
            config,
            results,
            &mut render_row,
            |ui| {
                if render_footer(ui, config.footer_action_label, !results.is_empty()) {
                    PickerModalAction::FooterAction
                } else {
                    PickerModalAction::None
                }
            },
            36.0,
        )
    }

    pub fn show_with_footer<Item>(
        &mut self,
        ctx: &Context,
        config: &PickerModalConfig<'_>,
        results: &[Item],
        mut render_row: impl FnMut(&mut egui::Ui, f32, usize, &Item, bool) -> bool,
        mut footer: impl FnMut(&mut egui::Ui) -> PickerModalAction,
        footer_height: f32,
    ) -> PickerModalAction {
        let mut layout = picker_layout(ctx.input(egui::InputState::viewport_rect));
        layout.footer_height = footer_height;
        if self.show_backdrop(ctx, layout.screen, config.id_source) {
            return PickerModalAction::Cancelled;
        }
        self.show_modal(ctx, &layout, config, results, &mut render_row, &mut footer)
    }

    fn show_backdrop(&self, ctx: &Context, screen_rect: Rect, id_source: &str) -> bool {
        let mut cancelled = false;
        egui::Area::new(Id::unique((id_source, "backdrop")))
            .fixed_pos(screen_rect.min)
            .constrain(false)
            .order(Order::Foreground)
            .interactable(true)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
                ui.painter_at(rect)
                    .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(140));
                if response.clicked() && self.opened_at.elapsed().as_millis() > 200 {
                    cancelled = true;
                }
            });
        cancelled
    }

    fn show_modal<Item>(
        &mut self,
        ctx: &Context,
        layout: &PickerLayout,
        config: &PickerModalConfig<'_>,
        results: &[Item],
        render_row: &mut impl FnMut(&mut egui::Ui, f32, usize, &Item, bool) -> bool,
        footer: &mut impl FnMut(&mut egui::Ui) -> PickerModalAction,
    ) -> PickerModalAction {
        let mut action = PickerModalAction::None;
        egui::Area::new(Id::unique((config.id_source, "modal")))
            .fixed_pos(layout.card.min)
            .constrain(true)
            .order(Order::Debug)
            .show(ctx, |ui| {
                paint_picker_card(ui, layout.card);
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(layout.inner)
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        action = self.show_modal_contents(ui, layout, config, results, render_row, footer);
                    },
                );
            });

        action
    }

    fn show_modal_contents<Item>(
        &mut self,
        ui: &mut egui::Ui,
        layout: &PickerLayout,
        config: &PickerModalConfig<'_>,
        results: &[Item],
        render_row: &mut impl FnMut(&mut egui::Ui, f32, usize, &Item, bool) -> bool,
        footer: &mut impl FnMut(&mut egui::Ui) -> PickerModalAction,
    ) -> PickerModalAction {
        ui.label(
            egui::RichText::new(config.heading)
                .color(theme::FG())
                .size(15.0)
                .strong(),
        );
        ui.add_space(10.0);

        self.render_query_input(ui, layout.inner, config);
        let keyboard_action = self.handle_keyboard(ui.ctx(), results.len());

        ui.allocate_space(Vec2::new(layout.inner.width(), INPUT_HEIGHT));
        ui.add_space(8.0);

        if let Some(status_text) = config.status_text {
            ui.label(egui::RichText::new(status_text).size(11.0).color(theme::FG_DIM()));
            ui.add_space(6.0);
        }

        let clicked = self.render_results(ui, layout, results, render_row);
        if let Some(index) = clicked {
            self.selected = index;
        }
        render_empty_state(ui, &config.empty_state, results.is_empty());
        let footer_action = footer(ui);
        if !matches!(footer_action, PickerModalAction::None) {
            return footer_action;
        }
        clicked
            .map(PickerModalAction::ClickedRow)
            .or(keyboard_action)
            .unwrap_or(PickerModalAction::None)
    }

    fn render_query_input(&mut self, ui: &mut egui::Ui, inner_rect: Rect, config: &PickerModalConfig<'_>) {
        let input_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(inner_rect.width(), INPUT_HEIGHT));
        ui.painter()
            .rect_filled(input_rect, CornerRadius::same(12), theme::BG_ELEVATED());
        ui.painter().rect_stroke(
            input_rect,
            CornerRadius::same(12),
            Stroke::new(1.0_f32, theme::alpha(theme::ACCENT(), 70)),
            StrokeKind::Inside,
        );

        let text_rect = input_rect.shrink2(Vec2::new(14.0, 6.0));
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(text_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        // The edit's cursor outlives this picker; a seeded or completed query continues at its end.
        let id = Id::unique((config.id_source, "query"));
        if std::mem::take(&mut self.caret_to_end) {
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let end = CCursor::new(self.query.chars().count());
            state.cursor.set_char_range(Some(CCursorRange::one(end)));
            state.store(ui.ctx(), id);
        }
        let response = child.add(
            egui::TextEdit::singleline(&mut self.query)
                .id(id)
                .font(egui::FontId::monospace(14.0))
                .text_color(theme::FG())
                .frame(egui::Frame::NONE)
                .desired_width(text_rect.width())
                .hint_text(egui::RichText::new(config.hint_text).color(theme::FG_DIM()).size(13.0))
                .margin(Margin::ZERO),
        );

        // Claim focus until the query holds it once, however long the first frames take.
        if self.focus_on_open {
            if response.has_focus() {
                self.focus_on_open = false;
            } else {
                response.request_focus();
            }
        }
    }

    fn handle_keyboard(&mut self, ctx: &Context, result_count: usize) -> Option<PickerModalAction> {
        let (up, down, enter, escape, tab) = ctx.input(|input| {
            (
                input.key_pressed(egui::Key::ArrowUp),
                input.key_pressed(egui::Key::ArrowDown),
                input.key_pressed(egui::Key::Enter),
                input.key_pressed(egui::Key::Escape),
                input.key_pressed(egui::Key::Tab),
            )
        });

        if escape {
            return Some(PickerModalAction::Cancelled);
        }
        if up && self.selected > 0 {
            self.selected -= 1;
            self.scroll_to_selected = true;
        }
        if down && result_count > 0 && self.selected < result_count - 1 {
            self.selected += 1;
            self.scroll_to_selected = true;
        }
        if tab && result_count > 0 {
            return Some(PickerModalAction::CompleteSelection);
        }
        if enter {
            return Some(PickerModalAction::Submit);
        }

        None
    }

    fn render_results<Item>(
        &mut self,
        ui: &mut egui::Ui,
        layout: &PickerLayout,
        results: &[Item],
        render_row: &mut impl FnMut(&mut egui::Ui, f32, usize, &Item, bool) -> bool,
    ) -> Option<usize> {
        if results.is_empty() {
            return None;
        }

        let mut clicked_row = None;
        let max_results_height = usize_to_f32(MAX_VISIBLE_ROWS) * ROW_HEIGHT;
        let scroll_height = max_results_height
            .min(layout.inner.max.y - ui.cursor().min.y - layout.footer_height - 8.0)
            .max(34.0);

        let mut scroll = egui::ScrollArea::vertical()
            .max_height(scroll_height)
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.scroll_to_selected) {
            scroll =
                scroll.vertical_scroll_offset(usize_to_f32(self.selected) * (ROW_HEIGHT + ui.spacing().item_spacing.y));
        }
        scroll.show_rows(ui, ROW_HEIGHT, results.len(), |ui, range| {
            ui.set_min_width(layout.inner.width());
            for index in range {
                if render_row(ui, layout.inner.width(), index, &results[index], self.selected == index) {
                    clicked_row = Some(index);
                }
            }
        });

        clicked_row
    }
}
