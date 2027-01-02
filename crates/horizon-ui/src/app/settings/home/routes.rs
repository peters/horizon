//! Browser network routes on the selected home. The home owns the list and
//! saves it on request, so the editor keeps one draft until the save succeeds.

use egui::{RichText, Ui};
use horizon_core::browser::route::{BrowserRoutes, MAX_ROUTES};
use horizon_core::sync::home_settings::{HomeBrowserRoutes, HomeSettingsEdit as Edit};

use super::super::{routes, widgets};
use crate::theme;

#[derive(Default)]
pub(super) struct Draft {
    routes: BrowserRoutes,
    dirty: bool,
    error: Option<String>,
    baseline: Option<HomeBrowserRoutes>,
}

impl Draft {
    pub(super) fn adopt(&mut self, snapshot: &super::Snapshot) {
        let Some(saved) = &snapshot.browser_routes else {
            self.reset();
            return;
        };
        if !self.dirty || self.routes.matches_home(saved) {
            self.routes = BrowserRoutes::from_home(saved);
            self.dirty = false;
            self.error = None;
            self.baseline = None;
        }
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn fail(&mut self, error: String) {
        self.error = Some(error);
    }

    pub(super) fn clear_error(&mut self) {
        self.error = None;
    }

    pub(super) fn has_unsaved_changes(&self, saved: Option<&HomeBrowserRoutes>) -> bool {
        saved.is_some_and(|saved| self.dirty && !self.routes.matches_home(saved))
    }

    fn conflicts_with(&self, snapshot: &HomeBrowserRoutes) -> bool {
        self.baseline.as_ref().is_some_and(|baseline| baseline != snapshot)
    }

    fn edit(&self, snapshot: &HomeBrowserRoutes) -> Edit {
        let mut edit = HomeBrowserRoutes::from(&self.routes);
        if snapshot.default_route.is_none() {
            edit.default_route = None;
        }
        Edit::BrowserRoutes(edit)
    }
}

/// Render the home browser routes card. Send one validated list and its selection.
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
    let can_add = draft.routes.0.len() < MAX_ROUTES;
    let mut add_clicked = false;
    let mut header_action = |ui: &mut Ui| {
        add_clicked = widgets::secondary_button_enabled(ui, "Add route", can_add).clicked();
    };
    let heading = format!("BROWSER NETWORK ROUTES  ·  {}", draft.routes.0.len());
    widgets::card(ui, &heading, Some(&mut header_action), |ui, scope| {
        if routes::render_rows(ui, scope, &mut draft.routes, snapshot.default_route.is_some()) {
            draft.baseline.get_or_insert_with(|| snapshot.clone());
            draft.dirty = !draft.routes.matches_home(snapshot);
            if !draft.dirty {
                draft.baseline = None;
            }
            draft.error = None;
        }
        let valid = draft.routes.validate();
        let unsaved = draft.has_unsaved_changes(Some(snapshot));
        let conflict = draft.conflicts_with(snapshot);
        if conflict {
            scope.note_row(
                ui,
                "The routes changed on the home. Load the new list before you edit it.",
            );
            scope.body_row(ui, |ui| {
                if widgets::secondary_button(ui, "Discard draft and load home routes").clicked() {
                    draft.reset();
                    draft.routes = BrowserRoutes::from_home(snapshot);
                }
            });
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
            let label = if unsaved { "Save on home" } else { "Saved on home" };
            save = widgets::primary_button(ui, label, unsaved && valid.is_ok() && !conflict).clicked();
            if unsaved {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Unsaved changes on this draft.")
                        .color(theme::FG_DIM())
                        .size(12.0),
                );
            }
        });
        scope.note_row(ui, routes::ROUTES_SCHEME_NOTE);
    });
    if add_clicked {
        draft.baseline.get_or_insert_with(|| snapshot.clone());
        routes::add_route(&mut draft.routes);
        draft.dirty = true;
        draft.error = None;
    }
    save.then(|| draft.edit(snapshot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::sync::home_settings::HomeBrowserRoute;

    #[test]
    fn draft_adopts_saved_routes_without_dropping_unsaved_edits() {
        let snapshot = super::super::Snapshot {
            browser_routes: Some(HomeBrowserRoutes {
                default_route: Some("direct".into()),
                routes: vec![HomeBrowserRoute {
                    name: "fintermac".into(),
                    proxy: "socks5://127.0.0.1:1080".into(),
                }],
            }),
            ..Default::default()
        };
        let mut draft = Draft::default();
        draft.adopt(&snapshot);
        assert_eq!(draft.routes.0.len(), 1);
        assert!(!draft.dirty);
        draft.routes.0[0].name = "draft".into();
        draft.dirty = true;
        draft.adopt(&snapshot);
        assert_eq!(draft.routes.0[0].name, "draft");
        draft.dirty = false;
        draft.adopt(&snapshot);
        assert_eq!(draft.routes.0[0].name, "fintermac");
    }
    #[test]
    fn draft_reports_unsaved_changes_against_the_saved_routes() {
        let snapshot = HomeBrowserRoutes {
            default_route: Some("direct".into()),
            routes: vec![HomeBrowserRoute {
                name: "fintermac".into(),
                proxy: "socks5://127.0.0.1:1080".into(),
            }],
        };
        let mut draft = Draft {
            routes: BrowserRoutes::from_home(&snapshot),
            ..Default::default()
        };
        assert!(!draft.has_unsaved_changes(Some(&snapshot)));
        draft.dirty = true;
        assert!(!draft.has_unsaved_changes(Some(&snapshot)));
        draft.routes.0[0].name = "changed".into();
        assert!(draft.has_unsaved_changes(Some(&snapshot)));
        assert!(!draft.has_unsaved_changes(None));
        draft.fail("The routes changed on the home. Reload before saving.".into());
        draft.adopt(&super::super::Snapshot {
            browser_routes: Some(HomeBrowserRoutes {
                default_route: Some("direct".into()),
                routes: vec![HomeBrowserRoute {
                    name: "saved".into(),
                    proxy: "socks5://127.0.0.1:1080".into(),
                }],
            }),
            ..Default::default()
        });
        assert_eq!(draft.routes.0[0].name, "changed");
        assert!(
            draft.error.is_some(),
            "a refresh must keep the failed save error while the draft is dirty"
        );
    }

    #[test]
    fn sync_home_settings_default_route_is_a_draft_until_the_home_accepts_it() {
        let saved = HomeBrowserRoutes {
            routes: vec![HomeBrowserRoute {
                name: "office".into(),
                proxy: "http://proxy.test:8080".into(),
            }],
            default_route: Some("direct".into()),
        };
        let mut snapshot = super::super::Snapshot {
            browser_routes: Some(saved.clone()),
            ..Default::default()
        };
        let mut draft = Draft::default();
        draft.adopt(&snapshot);
        draft.routes.select_default("office").expect("select office");
        draft.baseline = Some(saved.clone());
        draft.dirty = true;
        draft.adopt(&snapshot);
        assert!(draft.has_unsaved_changes(Some(&saved)));
        let edit = draft.edit(&saved);
        let Edit::BrowserRoutes(write) = edit else {
            panic!("routes edit")
        };
        assert_eq!(write.default_route.as_deref(), Some("office"));
        assert!(!draft.conflicts_with(&saved));
        let mut concurrent = saved.clone();
        concurrent.routes[0].proxy = "http://other.test:8080".into();
        snapshot.browser_routes = Some(concurrent.clone());
        draft.adopt(&snapshot);
        assert!(draft.conflicts_with(&concurrent));
        assert_eq!(draft.routes.default_name(), "office");
        assert_eq!(draft.routes.0[0].proxy, saved.routes[0].proxy);
        snapshot.browser_routes = Some(write);
        draft.adopt(&snapshot);
        assert!(!draft.dirty);
        assert_eq!(draft.routes.default_name(), "office");
        let legacy = HomeBrowserRoutes {
            default_route: None,
            ..saved
        };
        let Edit::BrowserRoutes(write) = draft.edit(&legacy) else {
            panic!("legacy edit")
        };
        assert_eq!(write.default_route, None);
    }

    #[test]
    fn routes_card_renders_rows_and_shows_the_proxy_error() {
        use crate::test_egui::DiscardTextures as _;
        let ctx = egui::Context::default();
        let snapshot = HomeBrowserRoutes {
            default_route: Some("direct".into()),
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
        let render_texts = |saved: &HomeBrowserRoutes, draft: &mut Draft| {
            let out = ctx
                .run_ui(raw.clone(), |ui| {
                    assert!(render(ui, Some(saved), draft).is_none());
                })
                .discard_textures();
            out.shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let texts = render_texts(&snapshot, &mut draft);
        assert!(
            texts.iter().any(|text| text.contains("BROWSER NETWORK ROUTES")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text == "Default route"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "Direct"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "fintermac"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "socks5://127.0.0.1:1080"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "Saved on home"), "{texts:?}");

        let legacy = HomeBrowserRoutes {
            default_route: None,
            ..snapshot.clone()
        };
        let texts = render_texts(&legacy, &mut draft);
        assert!(
            texts
                .iter()
                .any(|text| text == "Update this home to choose a default route."),
            "{texts:?}"
        );
        assert!(!texts.iter().any(|text| text == "Default route"), "{texts:?}");

        draft.routes.0[0].proxy = "not-a-proxy".into();
        draft.dirty = true;
        let texts = render_texts(&snapshot, &mut draft);
        assert!(
            texts.iter().any(|text| text.contains("an egress proxy starts with")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text == "Save on home"), "{texts:?}");

        draft.fail("The routes changed on the home. Reload before saving.".into());
        let texts = render_texts(&snapshot, &mut draft);
        assert!(
            texts
                .iter()
                .any(|text| text == "The routes changed on the home. Reload before saving."),
            "{texts:?}"
        );
    }
}
