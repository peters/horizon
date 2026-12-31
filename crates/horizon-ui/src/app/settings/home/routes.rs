//! Browser network routes on the selected home. The home owns the list and
//! saves it on request, so the editor keeps one draft until the save succeeds.

use egui::{Align, Layout, RichText, Ui};
use horizon_core::browser::route::{BrowserRoute, BrowserRoutes, MAX_ROUTES};
use horizon_core::sync::home_settings::{HomeBrowserRoute, HomeBrowserRoutes, HomeSettingsEdit as Edit};

use super::super::widgets::{self, TextWellOptions};
use crate::theme;

const INTRO_NOTE: &str = "A route sends one browser panel on this home through a proxy, for example an SSH tunnel \
    (ssh -D 1080 host) to another machine. Choose the route in the panel's toolbar or its menu. Agents see the \
    names, never the address.";

const SCHEME_NOTE: &str = "socks5:// also looks up site names at the proxy. http:// and https:// (Chromium only) \
    are HTTP proxies. A proxy address holds no user name or password.";

#[derive(Default)]
pub(super) struct Draft {
    routes: Vec<HomeBrowserRoute>,
    dirty: bool,
    error: Option<String>,
}

impl Draft {
    pub(super) fn adopt(&mut self, snapshot: &super::Snapshot) {
        let saved = snapshot
            .browser_routes
            .as_ref()
            .map_or(&[][..], |routes| routes.routes.as_slice());
        if !self.dirty || same_routes(&self.routes, saved) {
            self.routes = saved.to_vec();
            self.dirty = false;
            self.error = None;
        }
    }

    pub(super) fn reset(&mut self) {
        self.routes.clear();
        self.dirty = false;
        self.error = None;
    }

    pub(super) fn fail(&mut self, error: String) {
        self.error = Some(error);
    }

    pub(super) fn clear_error(&mut self) {
        self.error = None;
    }

    pub(super) fn has_unsaved_changes(&self, saved: Option<&HomeBrowserRoutes>) -> bool {
        saved.is_some_and(|saved| self.dirty && !same_routes(&self.routes, &saved.routes))
    }

    fn to_browser_routes(&self) -> BrowserRoutes {
        BrowserRoutes(
            self.routes
                .iter()
                .map(|route| BrowserRoute {
                    name: route.name.clone(),
                    proxy: route.proxy.clone(),
                })
                .collect(),
        )
    }
}

fn same_routes(a: &[HomeBrowserRoute], b: &[HomeBrowserRoute]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(left, right)| left.name == right.name && left.proxy == right.proxy)
}

/// Render the home browser routes card. Returns an edit to send when the
/// person saves a valid, changed list.
pub(super) fn render(ui: &mut Ui, snapshot: Option<&HomeBrowserRoutes>, draft: &mut Draft) -> Option<Edit> {
    let Some(snapshot) = snapshot else {
        widgets::card(ui, "BROWSER NETWORK ROUTES", None, |ui, scope| {
            scope.note_row(
                ui,
                "This home does not offer browser routes. Update the home and connect again.",
            );
        });
        return None;
    };
    let mut save = false;
    let can_add = draft.routes.len() < MAX_ROUTES;
    let mut add_clicked = false;
    let mut header_action = |ui: &mut Ui| {
        if widgets::secondary_button_enabled(ui, "Add route", can_add).clicked() {
            add_clicked = true;
        }
    };
    let valid = draft.to_browser_routes().validate();
    let saved = same_routes(&draft.routes, &snapshot.routes);
    let heading = format!("BROWSER NETWORK ROUTES  ·  {}", draft.routes.len());

    widgets::card(ui, &heading, Some(&mut header_action), |ui, scope| {
        scope.note_row(ui, INTRO_NOTE);
        let mut remove = None;
        let mut changed = false;
        for index in 0..draft.routes.len() {
            changed |= render_route_row(ui, scope, index, &mut draft.routes[index], &mut remove);
        }
        if let Some(index) = remove {
            draft.routes.remove(index);
            draft.dirty = true;
        }
        if changed || remove.is_some() {
            draft.error = None;
        }
        draft.dirty |= changed;
        if draft.routes.is_empty() {
            scope.note_row(
                ui,
                "No browser routes yet. Add one to send a browser panel through a proxy.",
            );
        }
        if let Some(error) = &draft.error {
            scope.body_row(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(error).color(theme::PALETTE_RED()).size(12.0)).wrap());
            });
        }
        if let Err(error) = &valid {
            scope.body_row(ui, |ui| {
                ui.add(
                    egui::Label::new(RichText::new(error.to_string()).color(theme::PALETTE_RED()).size(12.0)).wrap(),
                );
            });
        }
        scope.body_row(ui, |ui| {
            let label = if saved { "Saved on home" } else { "Save on home" };
            let enabled = draft.dirty && !saved && valid.is_ok();
            if widgets::primary_button(ui, label, enabled).clicked() {
                save = true;
            }
            if draft.dirty && !saved {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Unsaved changes on this draft.")
                        .color(theme::FG_DIM())
                        .size(12.0),
                );
            }
        });
        scope.note_row(ui, SCHEME_NOTE);
    });

    if add_clicked {
        let used = draft.routes.len() + 1;
        draft.routes.push(HomeBrowserRoute {
            name: format!("route-{used}"),
            proxy: "socks5://127.0.0.1:1080".to_string(),
        });
        draft.dirty = true;
        draft.error = None;
    }
    (save && valid.is_ok() && draft.dirty).then(|| Edit::BrowserRoutes(draft.to_browser_routes()))
}

fn render_route_row(
    ui: &mut Ui,
    scope: &mut widgets::CardScope,
    index: usize,
    route: &mut HomeBrowserRoute,
    remove: &mut Option<usize>,
) -> bool {
    let mut changed = false;
    scope.body_row(ui, |ui| {
        let inner_width = ui.available_width().max(1.0);
        let name_id = ui.scope_id().with(("home-browser-route-name", index));
        let proxy_id = ui.scope_id().with(("home-browser-route-proxy", index));
        if inner_width >= 420.0 {
            let name_width = (inner_width * 0.38).clamp(120.0, 260.0);
            let proxy_width = (inner_width - name_width - 88.0 - 16.0).max(120.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                changed |= route_name_well(ui, name_id, &mut route.name, name_width);
                changed |= route_proxy_well(ui, proxy_id, &mut route.proxy, proxy_width);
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
                changed |= route_name_well(ui, name_id, &mut route.name, name_width);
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
            changed |= route_proxy_well(ui, proxy_id, &mut route.proxy, inner_width);
        }
    });
    changed
}

fn route_name_well(ui: &mut Ui, id: egui::Id, value: &mut String, width: f32) -> bool {
    widgets::text_well(
        ui,
        id,
        value,
        TextWellOptions {
            hint: "name",
            width,
            monospace: false,
            invalid: false,
            char_limit: None,
        },
    )
    .changed()
}

fn route_proxy_well(ui: &mut Ui, id: egui::Id, value: &mut String, width: f32) -> bool {
    widgets::text_well(
        ui,
        id,
        value,
        TextWellOptions {
            hint: "socks5://127.0.0.1:1080",
            width,
            monospace: true,
            invalid: false,
            char_limit: None,
        },
    )
    .changed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_adopts_saved_routes_without_dropping_unsaved_edits() {
        let snapshot = super::super::Snapshot {
            browser_routes: Some(HomeBrowserRoutes {
                routes: vec![HomeBrowserRoute {
                    name: "fintermac".into(),
                    proxy: "socks5://127.0.0.1:1080".into(),
                }],
            }),
            ..Default::default()
        };
        let mut draft = Draft::default();
        draft.adopt(&snapshot);
        assert_eq!(draft.routes.len(), 1);
        assert!(!draft.dirty);
        draft.routes[0].name = "draft".into();
        draft.dirty = true;
        draft.adopt(&snapshot);
        assert_eq!(draft.routes[0].name, "draft");
        draft.dirty = false;
        draft.adopt(&snapshot);
        assert_eq!(draft.routes[0].name, "fintermac");
    }
    #[test]
    fn draft_reports_unsaved_changes_against_the_saved_routes() {
        let snapshot = HomeBrowserRoutes {
            routes: vec![HomeBrowserRoute {
                name: "fintermac".into(),
                proxy: "socks5://127.0.0.1:1080".into(),
            }],
        };
        let mut draft = Draft {
            routes: snapshot.routes.clone(),
            ..Default::default()
        };
        assert!(!draft.has_unsaved_changes(Some(&snapshot)));
        draft.dirty = true;
        assert!(!draft.has_unsaved_changes(Some(&snapshot)));
        draft.routes[0].name = "changed".into();
        assert!(draft.has_unsaved_changes(Some(&snapshot)));
        assert!(!draft.has_unsaved_changes(None));
        draft.fail("The routes changed on the home. Reload before saving.".into());
        draft.adopt(&super::super::Snapshot {
            browser_routes: Some(HomeBrowserRoutes {
                routes: vec![HomeBrowserRoute {
                    name: "saved".into(),
                    proxy: "socks5://127.0.0.1:1080".into(),
                }],
            }),
            ..Default::default()
        });
        assert_eq!(draft.routes[0].name, "changed");
        assert!(
            draft.error.is_some(),
            "a refresh must keep the failed save error while the draft is dirty"
        );
    }

    #[test]
    fn routes_card_renders_rows_and_shows_the_proxy_error() {
        use crate::test_egui::DiscardTextures as _;
        let ctx = egui::Context::default();
        let snapshot = HomeBrowserRoutes {
            routes: vec![HomeBrowserRoute {
                name: "fintermac".into(),
                proxy: "socks5://127.0.0.1:1080".into(),
            }],
        };
        let mut draft = Draft::default();
        draft.adopt(&super::super::Snapshot {
            browser_routes: Some(snapshot.clone()),
            ..Default::default()
        });
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720., 600.))),
            ..Default::default()
        };
        let out = ctx
            .run_ui(raw.clone(), |ui| {
                assert!(render(ui, Some(&snapshot), &mut draft).is_none());
            })
            .discard_textures();
        let texts: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|text| text.contains("BROWSER NETWORK ROUTES")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text == "fintermac"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "socks5://127.0.0.1:1080"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "Saved on home"), "{texts:?}");

        draft.routes[0].proxy = "not-a-proxy".into();
        draft.dirty = true;
        let out = ctx
            .run_ui(raw.clone(), |ui| {
                assert!(render(ui, Some(&snapshot), &mut draft).is_none());
            })
            .discard_textures();
        let texts: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|text| text.contains("an egress proxy starts with")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text == "Save on home"), "{texts:?}");

        draft.fail("The routes changed on the home. Reload before saving.".into());
        let out = ctx
            .run_ui(raw, |ui| {
                assert!(render(ui, Some(&snapshot), &mut draft).is_none());
            })
            .discard_textures();
        let texts: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts
                .iter()
                .any(|text| text == "The routes changed on the home. Reload before saving."),
            "{texts:?}"
        );
    }
}
