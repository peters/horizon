//! The browser network routes of the settings: named proxies that a local
//! browser panel can send its traffic through.

use egui::{Align, Layout, RichText, Ui};
use horizon_core::Config;
use horizon_core::browser::route::{BrowserRoute, BrowserRoutes, DIRECT, MAX_ROUTES};

use super::widgets::{self, TextWellOptions};
use crate::theme;

pub(super) const ROUTES_SCHEME_NOTE: &str = "SOCKS5 also looks up site names at the proxy. Only Chromium supports \
    HTTPS proxies. Do not include a user name or password.";

/// Render the network routes card. Returns `true` when a route changed.
pub(super) fn render_card(ui: &mut Ui, config: &mut Config) -> bool {
    let routes = &mut config.browser_routes;
    let mut changed = false;
    let can_add = routes.0.len() < MAX_ROUTES;
    let mut add_clicked = false;
    let mut header_action = |ui: &mut Ui| {
        add_clicked = widgets::secondary_button_enabled(ui, "Add route", can_add).clicked();
    };
    let heading = if routes.is_empty() {
        "BROWSER NETWORK ROUTES".to_string()
    } else {
        format!("BROWSER NETWORK ROUTES  ·  {}", routes.0.len())
    };
    widgets::card(ui, &heading, Some(&mut header_action), |ui, scope| {
        changed = render_rows(ui, scope, routes, true);
        if let Err(error) = routes.validate() {
            scope.body_row(ui, |ui| {
                ui.add(
                    egui::Label::new(RichText::new(error.to_string()).color(theme::PALETTE_RED()).size(12.5)).wrap(),
                );
            });
        }
        scope.note_row(ui, ROUTES_SCHEME_NOTE);
    });
    if add_clicked {
        add_route(routes);
    }
    changed || add_clicked
}

pub(super) fn add_route(routes: &mut BrowserRoutes) {
    let Some(name) = (1..=MAX_ROUTES)
        .map(|index| format!("route-{index}"))
        .find(|name| !routes.0.iter().any(|route| route.name == *name))
    else {
        return;
    };
    routes.0.push(BrowserRoute {
        name,
        proxy: "socks5://127.0.0.1:1080".to_string(),
        is_default: false,
    });
}

pub(super) fn render_rows(
    ui: &mut Ui,
    scope: &mut widgets::CardScope,
    routes: &mut BrowserRoutes,
    supports_default: bool,
) -> bool {
    scope.note_row(
        ui,
        "A route sends browser traffic through a proxy. Agents see route names, never the address.",
    );
    if routes.is_empty() {
        scope.note_row(
            ui,
            "No browser routes yet. Add one to send a browser panel through a proxy.",
        );
        return false;
    }
    let mut changed = if supports_default {
        default_picker(ui, scope, routes)
    } else {
        scope.note_row(ui, "Update this home to choose a default route.");
        false
    };
    let mut remove = None;
    for (index, route) in routes.0.iter_mut().enumerate() {
        changed |= render_route_row(ui, scope, index, route, &mut remove);
    }
    if let Some(index) = remove {
        routes.0.remove(index);
        changed = true;
    }
    changed
}

fn default_picker(ui: &mut Ui, scope: &mut widgets::CardScope, routes: &mut BrowserRoutes) -> bool {
    let mut selected = None;
    let current = routes.default_name();
    scope.setting_row(
        ui,
        "Default route",
        "New local panels, including those agents open, use this route. A proxy gives each panel a separate profile. Open panels keep their route.",
        None,
        174.0,
        |ui| {
            egui::ComboBox::from_id_salt("browser-default-route")
                .selected_text(if current == DIRECT { "Direct" } else { current })
                .width(ui.available_width().min(174.0))
                .truncate()
                .show_ui(ui, |ui| {
                    if ui.selectable_label(current == DIRECT, "Direct").clicked() {
                        selected = Some(DIRECT.to_owned());
                    }
                    for route in &routes.0 {
                        if ui.selectable_label(route.is_default, &route.name).clicked() {
                            selected = Some(route.name.clone());
                        }
                    }
                });
        },
    );
    let Some(name) = selected.filter(|name| name != current) else {
        return false;
    };
    routes.select_default(&name).is_ok()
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
                    if widgets::danger_button_enabled(ui, "Delete", !route.is_default)
                        .on_disabled_hover_text("Choose another default route or Direct before you delete this route.")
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
                    if widgets::danger_button_enabled(ui, "Delete", !route.is_default)
                        .on_disabled_hover_text("Choose another default route or Direct before you delete this route.")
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
