use egui::{
    Align, Align2, Context, CornerRadius, FontId, Id, Layout, Order, Pos2, Rect, Sense, Stroke, UiBuilder, Vec2,
};

use crate::app::root_chrome::{
    ROOT_TOOLBAR_BUTTON_GAP, ROOT_TOOLBAR_CLUSTER_GAP, ROOT_TOOLBAR_FPS_WIDTH, RootToolbarLayout, ToolbarAction,
    ToolbarItem, root_toolbar_layout,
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
        let sync_slots = self.sync_toolbar_visible().then(|| {
            let sync_width = self.sync_toolbar_width(ctx);
            crate::app::sync::ui::reserve_toolbar_sync_slots_with_width(
                viewport,
                &mut layout,
                show_board_switch,
                sync_width,
            )
        });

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

                self.render_toolbar_brand(ui, &layout);
                self.render_toolbar_search_rect(ui, &layout);
                if let Some(slots) = &sync_slots {
                    self.render_sync_toolbar_control(ui, slots);
                }
                self.render_toolbar_actions(ui, &layout);
            });
        self.render_sync_popover(ctx);
    }

    fn render_toolbar_brand(&self, ui: &mut egui::Ui, layout: &RootToolbarLayout) {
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
                if layout.show_fps {
                    ui.add_space(ROOT_TOOLBAR_CLUSTER_GAP);
                    self.render_toolbar_fps_reading(ui);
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

    /// The frame rate as a quiet reading: it is a measurement, not an action, so it
    /// stands in the brand cluster without a button frame.
    fn render_toolbar_fps_reading(&self, ui: &mut egui::Ui) {
        let stats = self.frame_stats.snapshot();
        // Classify the number on screen, so "60" never shows in the below-60 color.
        let shown_fps = stats.fps.round();
        let value = if stats.sample_count == 0 {
            "0".to_string()
        } else {
            format!("{shown_fps:.0}")
        };
        let accent = if stats.sample_count == 0 {
            theme::FG_DIM()
        } else if shown_fps >= 100.0 {
            theme::PALETTE_GREEN()
        } else if shown_fps >= 60.0 {
            theme::ACCENT()
        } else {
            theme::PALETTE_RED()
        };
        let (rect, response) = ui.allocate_exact_size(Vec2::new(ROOT_TOOLBAR_FPS_WIDTH, 24.0), Sense::hover());
        let painter = ui.painter();
        let center_y = rect.center().y;
        painter.vline(
            rect.left(),
            (center_y - 8.0)..=(center_y + 8.0),
            Stroke::new(1.0_f32, theme::BORDER_SUBTLE()),
        );
        painter.circle_filled(Pos2::new(rect.left() + 15.0, center_y), 3.0, theme::alpha(accent, 230));
        let number = painter.text(
            Pos2::new(rect.left() + 24.0, center_y),
            Align2::LEFT_CENTER,
            value,
            FontId::monospace(11.5),
            theme::FG_SOFT(),
        );
        painter.text(
            Pos2::new(number.right() + 4.0, center_y),
            Align2::LEFT_CENTER,
            "fps",
            FontId::proportional(10.0),
            theme::FG_DIM(),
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
