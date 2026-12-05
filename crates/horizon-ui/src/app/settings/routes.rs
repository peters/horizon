//! The browser network routes of the settings: named proxies that a local
//! browser panel can send its traffic through.

use egui::{Color32, Stroke, Ui};
use horizon_core::Config;
use horizon_core::browser::route::{BrowserRoute, MAX_ROUTES};

use crate::theme;

/// Render the network routes section. Returns `true` when a route changed.
pub(super) fn render(ui: &mut Ui, config: &mut Config) -> bool {
    let mut changed = false;
    super::section_heading(ui, "Browser network routes");
    super::section_card(ui, |ui| {
        super::dim_label(
            ui,
            "A route sends one browser panel through a proxy, for example an SSH tunnel (ssh -D 1080 host) to another machine. Choose the route in the panel's toolbar or its menu. Agents see the names, never the address.",
        );
        ui.add_space(8.0);
        let mut remove = None;
        // One row per route. A grid would size its columns from the previous
        // frame and squeeze the text fields.
        for (index, route) in config.browser_routes.0.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut route.name)
                            .desired_width(120.0)
                            .hint_text("name")
                            .id_salt(("browser-route-name", index)),
                    )
                    .changed();
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut route.proxy)
                            .desired_width(220.0)
                            .hint_text("socks5://127.0.0.1:1080")
                            .font(egui::FontId::monospace(11.0))
                            .id_salt(("browser-route-proxy", index)),
                    )
                    .changed();
                let delete = egui::Button::new(egui::RichText::new("X").size(11.0).color(theme::PALETTE_RED()))
                    .fill(Color32::TRANSPARENT)
                    .corner_radius(4);
                if ui.add(delete).on_hover_text("Remove this route").clicked() {
                    remove = Some(index);
                }
            });
        }
        if let Some(index) = remove {
            config.browser_routes.0.remove(index);
            changed = true;
        }
        let add = egui::Button::new(egui::RichText::new("+ Add route").size(11.0).color(theme::ACCENT()))
            .fill(theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.08))
            .stroke(Stroke::new(
                1.0_f32,
                theme::blend(theme::BORDER_SUBTLE(), theme::ACCENT(), 0.3),
            ))
            .corner_radius(8);
        if ui
            .add_enabled(config.browser_routes.0.len() < MAX_ROUTES, add)
            .clicked()
        {
            config.browser_routes.0.push(BrowserRoute {
                name: format!("route-{}", config.browser_routes.0.len() + 1),
                proxy: "socks5://127.0.0.1:1080".to_string(),
            });
            changed = true;
        }
        if let Err(error) = config.browser_routes.validate() {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(error.to_string())
                    .color(theme::PALETTE_RED())
                    .size(11.0),
            );
        }
        ui.add_space(4.0);
        super::dim_label(
            ui,
            "socks5:// also looks up site names at the proxy. http:// and https:// (Chromium only) are HTTP proxies. A proxy address holds no user name or password.",
        );
    });
    changed
}
