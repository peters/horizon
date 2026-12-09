use egui::{
    Align, Align2, Color32, Context, CornerRadius, FontId, Id, Layout, Order, Pos2, Rect, Sense, Stroke, UiBuilder,
    Vec2,
};

use crate::app::frame_stats::FrameStatsSnapshot;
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
        let sync_slots = self.sync_toolbar_visible().then(|| {
            let sync_width = self.sync_toolbar_width(ctx);
            let sim_width = self.sync_sim_badge_width(ctx);
            crate::app::sync::ui::reserve_toolbar_sync_slots_with_sim(viewport, &mut layout, sync_width, sim_width)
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
        let reading = toolbar_fps_reading(self.frame_stats.snapshot());
        let (rect, response) = ui.allocate_exact_size(Vec2::new(ROOT_TOOLBAR_FPS_WIDTH, 24.0), Sense::hover());
        let painter = ui.painter();
        let center_y = rect.center().y;
        painter.vline(
            rect.left(),
            (center_y - 8.0)..=(center_y + 8.0),
            Stroke::new(1.0_f32, theme::BORDER_SUBTLE()),
        );
        painter.circle_filled(
            Pos2::new(rect.left() + 15.0, center_y),
            3.0,
            theme::alpha(reading.accent, 230),
        );
        let number = painter.text(
            Pos2::new(rect.left() + 24.0, center_y),
            Align2::LEFT_CENTER,
            reading.value,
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
        let _ = response.on_hover_text(reading.tooltip);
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

/// Minimum continuous frame intervals required before the toolbar reports
/// extrapolated continuous render pace instead of actual paints per second.
const MIN_CONTINUOUS_FPS_SAMPLES: usize = 3;

struct ToolbarFpsReading {
    value: String,
    accent: Color32,
    tooltip: String,
}

fn toolbar_fps_reading(stats: FrameStatsSnapshot) -> ToolbarFpsReading {
    if stats.sample_count < MIN_CONTINUOUS_FPS_SAMPLES {
        let paints = stats.paints_per_sec;
        let tooltip = if paints == 0 {
            "Idle (0 paints/s). Render pace is shown during continuous rendering (panning, animation, or streaming output)."
                .to_string()
        } else {
            format!(
                "Idle ({paints} paints/s). Render pace is shown during continuous rendering (panning, animation, or streaming output)."
            )
        };
        return ToolbarFpsReading {
            value: paints.to_string(),
            accent: theme::FG_DIM(),
            tooltip,
        };
    }

    // Classify the number on screen, so "60" never shows in the below-60 color.
    let shown_fps = stats.fps.round();
    let accent = if shown_fps >= 100.0 {
        theme::PALETTE_GREEN()
    } else if shown_fps >= 60.0 {
        theme::ACCENT()
    } else {
        theme::PALETTE_RED()
    };
    let tooltip = format!(
        "{shown_fps:.0} fps render pace over {} continuous frames ({:.2} ms average, {:.1} ms slowest; {} paints/s)",
        stats.sample_count, stats.frame_time_ms, stats.slowest_frame_time_ms, stats.paints_per_sec
    );
    ToolbarFpsReading {
        value: format!("{shown_fps:.0}"),
        accent,
        tooltip,
    }
}

#[cfg(test)]
mod tests {
    use super::{FrameStatsSnapshot, toolbar_fps_reading};
    use crate::theme;

    #[test]
    fn idle_and_short_reactive_bursts_show_real_paints_per_sec_in_dim_gray() {
        let idle = toolbar_fps_reading(FrameStatsSnapshot {
            fps: 0.0,
            frame_time_ms: 0.0,
            slowest_frame_time_ms: 0.0,
            sample_count: 0,
            paints_per_sec: 1,
        });
        assert_eq!(idle.value, "1");
        assert_eq!(idle.accent, theme::FG_DIM());
        assert!(idle.tooltip.contains("1 paints/s"));

        // A 2-frame settle pair 25 ms apart must not report 40 fps in red.
        let settle = toolbar_fps_reading(FrameStatsSnapshot {
            fps: 40.0,
            frame_time_ms: 25.0,
            slowest_frame_time_ms: 25.0,
            sample_count: 1,
            paints_per_sec: 2,
        });
        assert_eq!(settle.value, "2");
        assert_eq!(settle.accent, theme::FG_DIM());
        assert!(settle.tooltip.contains("2 paints/s"));

        // Two continuous intervals are still below the 3-interval threshold.
        let short_burst = toolbar_fps_reading(FrameStatsSnapshot {
            fps: 45.0,
            frame_time_ms: 22.2,
            slowest_frame_time_ms: 24.0,
            sample_count: 2,
            paints_per_sec: 3,
        });
        assert_eq!(short_burst.value, "3");
        assert_eq!(short_burst.accent, theme::FG_DIM());
        assert!(short_burst.tooltip.contains("3 paints/s"));
    }

    #[test]
    fn continuous_rendering_shows_render_pace_and_paints_in_tooltip() {
        // Negative check: exactly 3 continuous intervals switches to render pace.
        let at_threshold = toolbar_fps_reading(FrameStatsSnapshot {
            fps: 120.0,
            frame_time_ms: 8.33,
            slowest_frame_time_ms: 9.0,
            sample_count: 3,
            paints_per_sec: 4,
        });
        assert_eq!(at_threshold.value, "120");
        assert_eq!(at_threshold.accent, theme::PALETTE_GREEN());
        assert!(at_threshold.tooltip.contains("120 fps render pace"));
        assert!(at_threshold.tooltip.contains("4 paints/s"));

        let active = toolbar_fps_reading(FrameStatsSnapshot {
            fps: 60.0,
            frame_time_ms: 16.67,
            slowest_frame_time_ms: 17.5,
            sample_count: 30,
            paints_per_sec: 60,
        });
        assert_eq!(active.value, "60");
        assert_eq!(active.accent, theme::ACCENT());
        assert!(active.tooltip.contains("60 fps render pace"));
        assert!(active.tooltip.contains("60 paints/s"));
    }
}
