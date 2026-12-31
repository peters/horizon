//! The browser network routes of the settings: named proxies that a local
//! browser panel can send its traffic through.

use egui::{Align, Layout, RichText, Ui};
use horizon_core::Config;
use horizon_core::browser::route::{BrowserRoute, MAX_ROUTES};

use super::widgets::{self, TextWellOptions};
use crate::theme;

const ROUTES_INTRO_NOTE: &str = "A route sends one browser panel through a proxy, for example an SSH tunnel \
    (ssh -D 1080 host) to another machine. Choose the route in the panel's toolbar or its menu. Agents see the \
    names, never the address.";

const ROUTES_SCHEME_NOTE: &str = "socks5:// also looks up site names at the proxy. http:// and https:// (Chromium \
    only) are HTTP proxies. A proxy address holds no user name or password.";

/// Render the network routes card. Returns `true` when a route changed.
pub(super) fn render_card(ui: &mut Ui, config: &mut Config) -> bool {
    let mut changed = false;
    let mut add_clicked = false;
    let can_add = config.browser_routes.0.len() < MAX_ROUTES;

    let mut header_action = |ui: &mut Ui| {
        if widgets::secondary_button_enabled(ui, "Add route", can_add).clicked() {
            add_clicked = true;
        }
    };

    let heading = if config.browser_routes.0.is_empty() {
        "BROWSER NETWORK ROUTES".to_string()
    } else {
        format!("BROWSER NETWORK ROUTES  ·  {}", config.browser_routes.0.len())
    };
    widgets::card(ui, &heading, Some(&mut header_action), |ui, scope| {
        scope.note_row(ui, ROUTES_INTRO_NOTE);

        let mut remove = None;
        for (index, route) in config.browser_routes.0.iter_mut().enumerate() {
            changed |= render_route_row(ui, scope, index, route, &mut remove);
        }

        if config.browser_routes.0.is_empty() {
            scope.note_row(
                ui,
                "No browser routes yet. Add one to send a browser panel through a proxy.",
            );
        }

        if let Some(index) = remove {
            config.browser_routes.0.remove(index);
            changed = true;
        }

        if let Err(error) = config.browser_routes.validate() {
            scope.body_row(ui, |ui| {
                ui.add(
                    egui::Label::new(RichText::new(error.to_string()).color(theme::PALETTE_RED()).size(12.5)).wrap(),
                );
            });
        }

        scope.note_row(ui, ROUTES_SCHEME_NOTE);
    });

    if add_clicked {
        config.browser_routes.0.push(BrowserRoute {
            name: format!("route-{}", config.browser_routes.0.len() + 1),
            proxy: "socks5://127.0.0.1:1080".to_string(),
        });
        changed = true;
    }

    changed
}

fn render_route_row(
    ui: &mut Ui,
    scope: &mut widgets::CardScope,
    index: usize,
    route: &mut BrowserRoute,
    remove: &mut Option<usize>,
) -> bool {
    let mut changed = false;
    scope.body_row(ui, |ui| {
        let inner_width = ui.available_width().max(1.0);
        let name_id = ui.scope_id().with(("browser-route-name", index));
        let proxy_id = ui.scope_id().with(("browser-route-proxy", index));

        if inner_width >= 420.0 {
            let name_width = (inner_width * 0.38).clamp(120.0, 260.0);
            let proxy_width = (inner_width - name_width - 88.0 - 16.0).max(120.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                changed |= widgets::text_well(
                    ui,
                    name_id,
                    &mut route.name,
                    TextWellOptions {
                        hint: "name",
                        width: name_width,
                        monospace: false,
                        invalid: false,
                        char_limit: None,
                    },
                )
                .changed();
                changed |= widgets::text_well(
                    ui,
                    proxy_id,
                    &mut route.proxy,
                    TextWellOptions {
                        hint: "socks5://127.0.0.1:1080",
                        width: proxy_width,
                        monospace: true,
                        invalid: false,
                        char_limit: None,
                    },
                )
                .changed();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::danger_button(ui, "Delete")
                        .on_hover_text("Remove this route")
                        .clicked()
                    {
                        *remove = Some(index);
                    }
                });
            });
        } else {
            let name_width = (inner_width - 88.0).max(100.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                changed |= widgets::text_well(
                    ui,
                    name_id,
                    &mut route.name,
                    TextWellOptions {
                        hint: "name",
                        width: name_width,
                        monospace: false,
                        invalid: false,
                        char_limit: None,
                    },
                )
                .changed();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::danger_button(ui, "Delete")
                        .on_hover_text("Remove this route")
                        .clicked()
                    {
                        *remove = Some(index);
                    }
                });
            });
            ui.add_space(8.0);
            changed |= widgets::text_well(
                ui,
                proxy_id,
                &mut route.proxy,
                TextWellOptions {
                    hint: "socks5://127.0.0.1:1080",
                    width: inner_width,
                    monospace: true,
                    invalid: false,
                    char_limit: None,
                },
            )
            .changed();
        }
    });
    changed
}
