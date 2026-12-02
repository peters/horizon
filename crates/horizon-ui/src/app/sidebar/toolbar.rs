use egui::{
    Align, Align2, Context, CornerRadius, FontId, Id, Layout, Order, Pos2, Rect, Sense, Stroke, UiBuilder, Vec2,
};

use crate::app::root_chrome::{
    ROOT_TOOLBAR_BUTTON_GAP, ROOT_TOOLBAR_FPS_WIDTH, RootToolbarLayout, ToolbarAction, ToolbarItem, root_toolbar_layout,
};
use crate::app::util;
use crate::app::{HorizonApp, TOOLBAR_HEIGHT};
use crate::{branding, theme};

mod buttons;

impl HorizonApp {
    pub(in crate::app) fn render_toolbar(&mut self, ctx: &Context) {
        let viewport = util::viewport_local_rect(ctx);
        let mut layout = root_toolbar_layout(viewport);
        let show_board_switch = self.sync_board_switcher_visible();
        let sync_slots = self
            .sync_toolbar_visible()
            .then(|| crate::app::sync::ui::reserve_toolbar_sync_slots(viewport, &mut layout, show_board_switch));

        egui::Area::new(Id::unique("toolbar"))
            .fixed_pos(viewport.min)
            .constrain(false)
            .order(Order::Tooltip)
            .show(ctx, |ui| {
                ui.set_min_size(Vec2::new(viewport.width(), TOOLBAR_HEIGHT));
                ui.set_max_size(Vec2::new(viewport.width(), TOOLBAR_HEIGHT));
                ui.painter().rect_filled(
                    Rect::from_min_size(viewport.min, Vec2::new(viewport.width(), TOOLBAR_HEIGHT)),
                    CornerRadius::ZERO,
                    theme::TITLEBAR_BG(),
                );
                ui.painter().line_segment(
                    [
                        Pos2::new(viewport.min.x, viewport.min.y + TOOLBAR_HEIGHT),
                        Pos2::new(viewport.max.x, viewport.min.y + TOOLBAR_HEIGHT),
                    ],
                    Stroke::new(1.0_f32, theme::alpha(theme::BORDER_SUBTLE(), 170)),
                );

                Self::render_toolbar_brand(ui, &layout);
                self.render_toolbar_search_rect(ui, &layout);
                if let Some(slots) = &sync_slots {
                    if let Some(switch_rect) = slots.board_switch_rect {
                        self.render_toolbar_board_switcher(ui, switch_rect);
                    }
                    self.render_toolbar_sync_item(ui, slots.sync_rect);
                }
                self.render_toolbar_actions(ui, &layout);
            });
        self.render_sync_popover(ctx);
    }

    fn render_toolbar_brand(ui: &mut egui::Ui, layout: &RootToolbarLayout) {
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(layout.brand_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.label(
                    egui::RichText::new(branding::APP_NAME)
                        .color(theme::FG())
                        .size(14.0)
                        .strong(),
                );
                if layout.show_tagline {
                    ui.add_space(ROOT_TOOLBAR_BUTTON_GAP);
                    ui.label(
                        egui::RichText::new(branding::APP_TAGLINE)
                            .color(theme::FG_DIM())
                            .size(10.5),
                    );
                }
            },
        );
    }

    fn render_toolbar_search_rect(&mut self, ui: &mut egui::Ui, layout: &RootToolbarLayout) {
        let mut search_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(layout.search_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        self.render_toolbar_search(&mut search_ui);
    }

    fn render_toolbar_actions(&mut self, ui: &mut egui::Ui, layout: &RootToolbarLayout) {
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(layout.actions_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = ROOT_TOOLBAR_BUTTON_GAP;

                for item in &layout.visible_items {
                    match *item {
                        ToolbarItem::FpsMeter => self.render_toolbar_fps_meter(ui),
                        // Casting is Linux-only, so no other build lists this item.
                        #[cfg(target_os = "linux")]
                        ToolbarItem::Cast => self.render_toolbar_cast(ui),
                        #[cfg(not(target_os = "linux"))]
                        ToolbarItem::Cast => {}
                        ToolbarItem::Menu => self.render_toolbar_menu(ui),
                    }
                }
            },
        );
    }

    fn render_toolbar_fps_meter(&self, ui: &mut egui::Ui) {
        let stats = self.frame_stats.snapshot();
        // Classify the number on screen, so "60" never shows in the below-60 color.
        let shown_fps = stats.fps.round();
        let value = if stats.sample_count == 0 {
            "0".to_string()
        } else {
            format!("{shown_fps:.0}")
        };
        let accent = if stats.sample_count == 0 {
            theme::BORDER_SUBTLE()
        } else if shown_fps >= 100.0 {
            theme::PALETTE_GREEN()
        } else if shown_fps >= 60.0 {
            theme::ACCENT()
        } else {
            theme::PALETTE_RED()
        };
        let (rect, response) = ui.allocate_exact_size(Vec2::new(fps_meter_width(), 24.0), Sense::hover());
        let painter = ui.painter();
        let stroke_color = theme::alpha(theme::blend(theme::BORDER_SUBTLE(), accent, 0.36), 220);
        let fill_color = theme::alpha(theme::blend(theme::PANEL_BG_ALT(), accent, 0.10), 232);
        let dot_center = Pos2::new(rect.min.x + 10.0, rect.center().y);

        painter.rect_filled(rect, CornerRadius::same(10), fill_color);
        painter.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0_f32, stroke_color),
            egui::StrokeKind::Outside,
        );
        painter.circle_filled(dot_center, 3.0, theme::alpha(accent, 230));
        painter.text(
            Pos2::new(rect.min.x + 18.0, rect.center().y),
            Align2::LEFT_CENTER,
            value,
            FontId::monospace(11.5),
            theme::FG(),
        );
        painter.text(
            Pos2::new(rect.max.x - 8.0, rect.center().y),
            Align2::RIGHT_CENTER,
            "fps",
            FontId::proportional(8.5),
            theme::alpha(theme::FG_DIM(), 220),
        );

        let tooltip = if stats.sample_count == 0 {
            "Idle. The meter measures while Horizon renders continuously, such as during panning, animation or streaming output.".to_string()
        } else {
            format!(
                "{shown_fps:.0} FPS over the last {} frames ({:.2} ms average, {:.1} ms slowest)",
                stats.sample_count, stats.frame_time_ms, stats.slowest_frame_time_ms
            )
        };
        let _ = response.on_hover_text(tooltip);
    }

    pub(in crate::app) fn perform_toolbar_action(&mut self, ctx: &Context, action: ToolbarAction) {
        match action {
            ToolbarAction::QuickNav => self.open_command_palette(),
            ToolbarAction::RemoteHosts => self.toggle_remote_hosts_overlay(ctx),
            ToolbarAction::Sessions => self.toggle_session_manager(),
            ToolbarAction::RecentSessions => self.show_recent_agent_sessions(ctx),
            ToolbarAction::Settings => self.toggle_settings(),
            ToolbarAction::Quit => self.request_quit(),
        }
    }
}

fn fps_meter_width() -> f32 {
    ROOT_TOOLBAR_FPS_WIDTH
}
