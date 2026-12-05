//! The network route of a browser panel in its chrome strip and its panel
//! menu: the direct network or one of the routes that the settings name.
//!
//! A new panel shows `about:blank`, so a route chosen before the first address
//! applies from the first request. The picker is drawn only when the settings
//! name a route or the panel has one, and it reads the route lock (a registry
//! lookup) only while its popup is open.

use egui::{RichText, Ui};
use horizon_core::browser::route::{BrowserRoutes, DIRECT, PanelRoute, RouteError};
use horizon_core::browser::{BackendKind, BrowserPanelState};

use crate::theme;

const DIRECT_LABEL: &str = "Direct";

/// The route picker in the chrome strip. Returns whether the person chose
/// another route this frame.
pub(super) fn chrome_picker(
    ui: &mut Ui,
    panel_id: horizon_core::PanelId,
    browser: &mut BrowserPanelState,
    routes: &BrowserRoutes,
    enabled: bool,
) -> bool {
    if !shows_route(browser, routes) {
        return false;
    }
    let (text, color) = browser.route_name().map_or_else(
        || (DIRECT_LABEL.to_string(), theme::FG_SOFT()),
        |name| (format!("via {name}"), theme::ACCENT()),
    );
    let mut chosen = None;
    let picker = ui.add_enabled_ui(enabled, |ui| {
        egui::ComboBox::from_id_salt(("browser-route", panel_id))
            .selected_text(RichText::new(text).color(color))
            .width(84.0)
            .show_ui(ui, |ui| chosen = route_items(ui, browser, routes))
    });
    picker.inner.response.on_hover_text(hover_text(browser));
    chosen.is_some_and(|choice| apply_choice(browser, routes, &choice))
}

/// The "Network route" submenu of the panel menu. Returns whether the person
/// chose another route.
pub(crate) fn menu(ui: &mut Ui, browser: &mut BrowserPanelState, routes: &BrowserRoutes) -> bool {
    if !shows_route(browser, routes) {
        return false;
    }
    let mut chosen = None;
    ui.menu_button("Network route", |ui| {
        chosen = route_items(ui, browser, routes);
        if chosen.is_some() {
            ui.close();
        }
    })
    .response
    .on_hover_text(hover_text(browser));
    chosen.is_some_and(|choice| apply_choice(browser, routes, &choice))
}

fn shows_route(browser: &BrowserPanelState, routes: &BrowserRoutes) -> bool {
    !browser.is_remote()
        && !browser.is_remote_host()
        && !browser.is_sync_mirror()
        && (!routes.is_empty() || browser.route_name().is_some())
}

fn hover_text(browser: &BrowserPanelState) -> String {
    browser.route_name().map_or_else(
        || "Network route: this panel uses the direct network of this computer.".to_string(),
        |name| {
            format!(
                "Network route: this panel sends its traffic through the proxy of route `{name}`. A SOCKS5 route also looks up site names at the proxy."
            )
        },
    )
}

/// The items of the popup: Direct, then each configured route. A panel that
/// cannot change its route shows why instead.
fn route_items(ui: &mut Ui, browser: &BrowserPanelState, routes: &BrowserRoutes) -> Option<String> {
    if let Some(lock) = browser.route_lock() {
        ui.label(RichText::new(lock_text(&lock)).size(11.0).color(theme::FG_DIM()));
        return None;
    }
    let current = browser.route_name().unwrap_or(DIRECT);
    let mut chosen = None;
    if ui.selectable_label(current == DIRECT, DIRECT_LABEL).clicked() {
        chosen = Some(DIRECT.to_string());
    }
    for summary in routes.summaries() {
        let refusal = backend_refusal(browser.backend(), &summary.kind);
        let label = format!("{} ({})", summary.name, summary.kind);
        let response = ui
            .add_enabled(
                refusal.is_none(),
                egui::Button::selectable(current == summary.name, label),
            )
            .on_disabled_hover_text(refusal.unwrap_or_default());
        // The current name too: `switch_route` restarts the panel only when the
        // address of the route changed in the settings.
        if response.clicked() {
            chosen = Some(summary.name);
        }
    }
    chosen
}

fn backend_refusal(backend: BackendKind, kind: &str) -> Option<&'static str> {
    match backend {
        BackendKind::SafariWebDriver => Some("Safari uses the proxy of the system."),
        BackendKind::FirefoxBidi if kind == "https" => Some("Firefox reads a socks5:// or an http:// proxy."),
        _ => None,
    }
}

fn lock_text(lock: &RouteError) -> &'static str {
    match lock {
        RouteError::SharedProfile => "This panel shares its browser with other panels. Close them to change the route.",
        RouteError::TeachMode => "End teach mode to change the route.",
        _ => "This page runs on another machine; it has no route here.",
    }
}

/// Switch the panel to the chosen route. A refusal shows as the panel's
/// navigation error, and the panel keeps its route.
fn apply_choice(browser: &mut BrowserPanelState, routes: &BrowserRoutes, choice: &str) -> bool {
    let route: Result<Option<PanelRoute>, RouteError> = if choice == DIRECT {
        Ok(None)
    } else {
        routes.resolve(choice).map(Some)
    };
    match route.and_then(|route| browser.switch_route(route.as_ref())) {
        Ok(()) => true,
        Err(error) => {
            browser.navigation_error = Some(error.to_string());
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_tls_proxy_is_refused_in_firefox_and_every_route_in_safari() {
        assert_eq!(backend_refusal(BackendKind::ChromiumCdp, "https"), None);
        assert_eq!(backend_refusal(BackendKind::FirefoxBidi, "socks5"), None);
        assert_eq!(backend_refusal(BackendKind::FirefoxBidi, "http"), None);
        assert!(backend_refusal(BackendKind::FirefoxBidi, "https").is_some());
        assert!(backend_refusal(BackendKind::SafariWebDriver, "socks5").is_some());
    }
}
