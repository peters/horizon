//! Away Settings owns no local configuration. Only an acknowledged home reply changes the displayed settings.
mod connections;
pub(super) mod review;
mod routes;

use std::time::Duration;

use egui::{Align, Layout, RichText, Ui};
use horizon_core::browser::remote_usage::testing::TestAccess;
use horizon_core::mobile_build::testing::desk::Review;
use horizon_core::named_secrets::{MAX_NAME_CHARS, MAX_NAMED_SECRETS, SecretName, check_value};
use horizon_core::sync::SyncSubscriber;
use horizon_core::sync::home_settings::{
    HomeAgentOptions, HomeSecretStatus, HomeSettingsEdit as Edit, HomeSettingsError as Error, HomeSettingsOutcome,
    HomeSettingsPending, HomeSettingsSnapshot as Snapshot, HomeStreamingOptions, MAX_DEVICE_H264_FPS, MIN_DEVICE_FPS,
    app_review,
};
use horizon_core::{Config, SavedHome, SyncMode};
use zeroize::Zeroizing;

use super::{menu::SettingsTab, scope, secrets, widgets};
use crate::theme;

pub(super) fn target(config: &Config) -> Option<&SavedHome> {
    if config.sync.mode == SyncMode::Away {
        config.sync.active_home()
    } else {
        None
    }
}

pub(super) struct HomePage {
    connection: Option<connections::Form>,
    home: Option<SavedHome>,
    url: Option<String>,
    session: Option<u64>,
    snapshot: Option<Snapshot>,
    test_rows: Vec<TestAccess>,
    app_review: Result<Option<Box<Review>>, HomeSettingsOutcome>,
    pending: Option<HomeSettingsPending>,
    action: Option<Edit>,
    error: Option<Error>,
    form: Option<SecretForm>,
    routes: routes::Draft,
    writing: bool,
    routes_writing: bool,
    saved: bool,
}

impl HomePage {
    pub(super) fn new(config: &Config) -> Self {
        let home = target(config).cloned();
        Self {
            connection: None,
            url: home.as_ref().and_then(|h| h.normalized_ws_url().ok()),
            home,
            session: None,
            snapshot: None,
            test_rows: Vec::new(),
            app_review: Ok(None),
            pending: None,
            action: None,
            error: None,
            form: None,
            routes: routes::Draft::default(),
            writing: false,
            routes_writing: false,
            saved: false,
        }
    }

    pub(super) fn name(&self) -> Option<&str> {
        self.home.as_ref().map(|h| h.name.as_str())
    }

    pub(super) const fn unavailable(&self) -> bool {
        self.error.is_some()
    }

    pub(super) fn footer(&mut self, ui: &mut Ui, tab: SettingsTab, local_edits: bool) {
        if self.session.is_some()
            && self.form.is_none()
            && self.connection.is_none()
            && self.pending.is_none()
            && self.action.is_none()
            && widgets::secondary_button(ui, "Reload").clicked()
        {
            self.action = Some(Edit::Inspect);
        }
        let saved_routes = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.browser_routes.as_ref());
        let routes_unsaved = tab == SettingsTab::HomeBrowserRoutes && self.routes.has_unsaved_changes(saved_routes);
        let routes_older = tab == SettingsTab::HomeBrowserRoutes && self.snapshot.is_some() && saved_routes.is_none();
        let status = if self.unavailable() {
            "Unavailable"
        } else if self.writing {
            "Saving"
        } else if self.pending.is_some() || self.snapshot.is_none() {
            "Loading"
        } else if self.form.is_some() || self.connection.is_some() {
            "Awaiting confirmation"
        } else if routes_unsaved {
            "Unsaved changes"
        } else if routes_older {
            "Update home"
        } else if tab == SettingsTab::HomeBrowserRoutes {
            "Saved on home"
        } else if self.saved {
            "Saved"
        } else if matches!(tab, SettingsTab::HomeSecrets | SettingsTab::HomeConnections) {
            "Connected"
        } else {
            "Autosave on"
        };
        let color = if self.unavailable() || routes_unsaved || routes_older {
            theme::PALETTE_YELLOW()
        } else {
            scope::accent(true)
        };
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let (dot, _) = ui.allocate_exact_size(egui::Vec2::splat(8.), egui::Sense::hover());
            ui.painter().circle_filled(dot.center(), 4., color);
            let name = self.name().unwrap_or_default();
            let text = if local_edits {
                format!("Unsaved edits on this device   ·   {status}   ·   {name}")
            } else {
                format!("{status}   ·   {name}")
            };
            ui.add(egui::Label::new(RichText::new(&text).color(theme::FG_SOFT()).size(13.)).truncate())
                .on_hover_text(text);
        });
    }

    pub(super) fn leave_tab(&mut self) {
        self.connection = None;
        self.form = None;
        self.saved = false;
    }

    fn session(&self, config: &Config, subscriber: Option<&SyncSubscriber>) -> Result<u64, Error> {
        let home = self.home.as_ref().ok_or(Error::Changed)?;
        let current = target(config).ok_or(Error::Changed)?;
        if home.id != current.id || home.name != current.name || home.address != current.address {
            return Err(Error::Changed);
        }
        let url = self.url.as_deref().ok_or(Error::Changed)?;
        subscriber.ok_or(Error::Offline)?.home_settings_session(url)
    }

    fn invalidate(&mut self, error: Option<Error>) {
        self.leave_tab();
        self.action = None;
        self.pending = None;
        self.snapshot = None;
        self.test_rows.clear();
        self.app_review = Ok(None);
        self.writing = false;
        self.routes_writing = false;
        self.error = error;
    }

    fn fail_routes_save(&mut self, error: Error) {
        self.pending = None;
        self.action = None;
        self.writing = false;
        self.routes_writing = false;
        self.routes.fail(error.to_string());
    }

    fn accept_snapshot(&mut self, snapshot: Snapshot) {
        self.test_rows = horizon_core::sync::home_settings::test_results(&snapshot).collect();
        self.app_review = app_review(&snapshot).map(|view| view.map(Box::new));
        self.routes.adopt(&snapshot);
        self.snapshot = Some(snapshot);
    }

    pub(super) fn update(
        &mut self,
        tab: SettingsTab,
        config: &Config,
        subscriber: Option<&SyncSubscriber>,
        ctx: &egui::Context,
    ) {
        if self.home.is_none() {
            return;
        }
        let session = self.session(config, subscriber);
        if self.session != session.ok() || (session.is_err() && self.error != session.err()) {
            self.routes.reset();
            self.invalidate(session.err());
            self.session = session.ok();
        }
        if let Some(pending) = &self.pending {
            match pending.poll() {
                Some(Ok(snapshot)) => {
                    self.accept_snapshot(snapshot);
                    self.pending = None;
                    self.saved = self.writing;
                    self.writing = false;
                    self.routes_writing = false;
                }
                Some(Err(error)) if self.routes_writing => self.fail_routes_save(error),
                Some(Err(error)) => self.invalidate(Some(error)),
                None => {}
            }
        }
        if self.pending.is_some() || self.connection.as_ref().is_some_and(connections::Form::reading) {
            ctx.request_repaint_after(Duration::from_millis(75));
        }
        if tab.on_home() && self.snapshot.is_none() && self.pending.is_none() && self.error.is_none() {
            self.action = Some(Edit::Inspect);
        }
    }

    pub(super) fn submit(&mut self, subscriber: Option<&SyncSubscriber>, ctx: &egui::Context) {
        let Some(edit) = self.action.take() else { return };
        let writing = !matches!(edit, Edit::Inspect | Edit::CheckTests);
        let routes_writing = matches!(edit, Edit::BrowserRoutes(_));
        if routes_writing {
            self.routes.clear_error();
        }
        let initial_read = self.snapshot.is_none() && matches!(edit, Edit::Inspect);
        self.leave_tab();
        let request = self
            .session
            .zip(subscriber)
            .ok_or(Error::Offline)
            .and_then(|(session, sub)| sub.request_home_settings(session, self.snapshot.as_ref(), edit));
        match request {
            Ok(pending) => {
                self.pending = Some(pending);
                self.error = None;
                self.writing = writing;
                self.routes_writing = routes_writing;
            }
            // The other view may have closed with one request still in
            // flight. Only an unsent initial read can wait for that slot.
            Err(Error::Busy) if initial_read => {
                self.error = None;
                ctx.request_repaint_after(Duration::from_millis(100));
                return;
            }
            Err(error) if routes_writing => self.fail_routes_save(error),
            Err(error) => self.invalidate(Some(error)),
        }
        ctx.request_repaint();
    }

    pub(super) fn render(&mut self, ui: &mut Ui, tab: SettingsTab) {
        if let Some(error) = self.error {
            widgets::card(ui, "HOME SETTINGS", None, |ui, card| {
                card.note_row(ui, &error.to_string());
            });
            return;
        }
        let Some(snapshot) = self.snapshot.as_ref() else {
            ui.label("Reading settings from home…");
            return;
        };
        let Some(home) = &self.home else {
            return;
        };
        ui.add_enabled_ui(self.pending.is_none(), |ui| {
            let edit = match tab {
                SettingsTab::HomeAgents => snapshot.agents.and_then(|a| agents(ui, a, snapshot.linux)),
                SettingsTab::HomeStreaming => snapshot.streaming.and_then(|s| streaming(ui, s)),
                SettingsTab::HomeBrowserRoutes => {
                    routes::render(ui, snapshot.browser_routes.as_ref(), &mut self.routes)
                }
                SettingsTab::HomeSecrets => secret_list(ui, &snapshot.secrets, &mut self.form, &home.name),
                _ => None,
            };
            if edit.is_some() {
                self.action = edit;
            }
        });
    }
}

fn save_label(home: &str, width: f32) -> String {
    if width > 360. && home.chars().count() <= 22 {
        format!("Save on {home}")
    } else {
        "Save on home".into()
    }
}

fn agents(ui: &mut Ui, mut options: HomeAgentOptions, linux: bool) -> Option<Edit> {
    let mut changed = false;
    widgets::card(ui, "AGENT SESSIONS", None, |ui, card| {
        let mut toggle = |label, description, value: &mut bool| {
            card.setting_row(ui, label, description, None, 40., |ui| {
                changed |= widgets::toggle_switch(ui, value, label).changed();
            });
        };
        toggle(
            "Keep agents running",
            "Keep new agent programs alive when Horizon restarts.",
            &mut options.keep_running,
        );
        if linux {
            toggle(
                "Restart after updates",
                "Restart updated agents after two idle minutes and continue the conversation.",
                &mut options.restart_updated,
            );
        }
        toggle(
            "Watch remote sessions",
            "Show tmux sessions and agent states from machines registered on this home.",
            &mut options.watch_machines,
        );
    });
    changed.then_some(Edit::Agents(options))
}

fn streaming(ui: &mut Ui, mut options: HomeStreamingOptions) -> Option<Edit> {
    let mut changed = false;
    widgets::card(ui, "DEVICE STREAMING", None, |ui, card| {
        card.setting_row(
            ui,
            "Use JPEG only",
            "Leave off to use H.264 when available. JPEG is limited to 15 fps.",
            Some("OpenH264 Video Codec provided by Cisco Systems, Inc."),
            40.,
            |ui| {
                changed |= widgets::toggle_switch(ui, &mut options.jpeg_only, "Use JPEG only").changed();
            },
        );
        card.setting_row(
            ui,
            "Frame rate limit",
            "Lower the limit to use less bandwidth on all connected devices.",
            None,
            110.,
            |ui| {
                egui::ComboBox::from_id_salt("home-fps")
                    .selected_text(format!("{} fps", options.max_fps))
                    .show_ui(ui, |ui| {
                        for rate in MIN_DEVICE_FPS..=MAX_DEVICE_H264_FPS {
                            changed |= ui
                                .selectable_value(&mut options.max_fps, rate, format!("{rate} fps"))
                                .changed();
                        }
                    });
            },
        );
    });
    changed.then_some(Edit::Streaming(options))
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Intent {
    #[default]
    Add,
    Replace,
    Remove,
}

#[derive(Default)]
struct SecretForm {
    intent: Intent,
    name: String,
    value: Zeroizing<String>,
}

fn secret_list(ui: &mut Ui, entries: &[HomeSecretStatus], form: &mut Option<SecretForm>, home: &str) -> Option<Edit> {
    let mut edit = None;
    if let Some(fields) = form.as_mut() {
        let mut cancel = false;
        let heading = match fields.intent {
            Intent::Add => "ADD A SECRET",
            Intent::Replace => "REPLACE VALUE",
            Intent::Remove => "REMOVE SECRET",
        };
        widgets::card(ui, heading, None, |ui, card| {
            card.body_row(ui, |ui| {
                edit = fields.render(ui, entries, home, &mut cancel);
            });
        });
        if cancel || edit.is_some() {
            *form = None;
        }
        ui.add_space(widgets::GRID_GAP);
    }

    let mut add = false;
    let mut reveal_form = false;
    let enabled = form.is_none() && edit.is_none();
    let mut add_button = |ui: &mut Ui| {
        add = widgets::primary_button(ui, "+ Add secret", enabled && entries.len() < MAX_NAMED_SECRETS).clicked();
    };
    let heading = format!("ENVIRONMENT  ·  {}", entries.len());
    widgets::card(ui, &heading, Some(&mut add_button), |ui, card| {
        if entries.is_empty() {
            card.note_row(
                ui,
                "No secrets on this home. Add one for the next agent you start here.",
            );
        }
        for item in entries {
            card.body_row(ui, |ui| {
                let narrow = ui.available_width() < 370.;
                let mut actions = |ui: &mut Ui| {
                    ui.spacing_mut().item_spacing.x = 8.;
                    let mut controls = [(Intent::Replace, "Replace"), (Intent::Remove, "Remove")];
                    if !narrow {
                        controls.reverse();
                    }
                    for (intent, label) in controls {
                        let clicked = if intent == Intent::Remove {
                            widgets::danger_button_enabled(ui, label, enabled).clicked()
                        } else {
                            widgets::secondary_button_enabled(ui, label, enabled).clicked()
                        };
                        if clicked {
                            reveal_form = true;
                            *form = Some(SecretForm {
                                intent,
                                name: item.name.clone(),
                                ..SecretForm::default()
                            });
                        }
                    }
                };
                if narrow {
                    secret_status(ui, item);
                    ui.add_space(8.);
                    ui.horizontal(&mut actions);
                } else {
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width() - 186., 0.),
                            Layout::top_down(Align::Min),
                            |ui| {
                                secret_status(ui, item);
                            },
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), &mut actions);
                    });
                }
            });
        }
        if !entries.is_empty() {
            card.note_row(
                ui,
                "Running agents keep their current values. New agent panels use the latest values.",
            );
        }
    });
    if add {
        *form = Some(SecretForm::default());
    }
    if add || reveal_form {
        ui.scroll_to_rect(
            egui::Rect::from_min_size(ui.min_rect().min, egui::Vec2::splat(1.)),
            Some(Align::Min),
        );
        ui.ctx().request_repaint();
    }
    edit
}

fn secret_status(ui: &mut Ui, item: &HomeSecretStatus) {
    secrets::cut_label(ui, &item.name, 14., theme::FG(), true);
    ui.add_space(4.);
    let (label, color) = if item.present {
        ("Configured", scope::accent(true))
    } else {
        ("Missing value", theme::PALETTE_YELLOW())
    };
    ui.label(RichText::new(label).size(12.).color(color));
}

impl SecretForm {
    fn render(&mut self, ui: &mut Ui, entries: &[HomeSecretStatus], home: &str, cancel: &mut bool) -> Option<Edit> {
        ui.spacing_mut().item_spacing.y = 8.;
        let name_key = ui.scope_id().with("home-secret-name");
        let width = ui.available_width();
        if self.intent == Intent::Add {
            let _ = widgets::text_well(
                ui,
                name_key,
                &mut self.name,
                widgets::TextWellOptions {
                    hint: "EXAMPLE_AGENT_TOKEN",
                    width,
                    monospace: true,
                    invalid: false,
                    char_limit: Some(MAX_NAME_CHARS + 1),
                },
            );
        } else {
            secrets::cut_label(ui, &self.name, 14., theme::FG(), true);
        }
        let remove = self.intent == Intent::Remove;
        if remove {
            ui.label(format!("Remove this secret from {home} for all new agents?"));
        } else {
            secrets::value_field(ui, &mut self.value, "home-secret-value", width);
        }
        let parsed = SecretName::parse(&self.name);
        let duplicate = self.intent == Intent::Add && entries.iter().any(|e| e.name == self.name);
        let valid = parsed
            .as_ref()
            .is_ok_and(|n| remove || check_value(n, self.value.as_bytes()).is_ok());
        let error = if duplicate {
            Some("Already configured here. Use Replace to change the value.")
        } else if parsed.is_err() && !self.name.is_empty() {
            Some("Use up to 64 uppercase letters, digits or underscores. Start with a letter and avoid reserved names.")
        } else if parsed.is_ok() && !valid && !self.value.is_empty() {
            Some("Enter one line of text, up to 16 KiB.")
        } else {
            None
        };
        if let Some(error) = error {
            ui.colored_label(theme::PALETTE_RED(), error);
        }
        let mut submit = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.;
            submit = if remove {
                widgets::danger_button_enabled(ui, "Confirm removal", valid).clicked()
            } else {
                widgets::primary_button(ui, &save_label(home, width), valid && !duplicate).clicked()
            };
            *cancel = widgets::secondary_button(ui, "Cancel").clicked();
        });
        if !submit {
            return None;
        }
        let name = parsed.ok()?;
        if remove {
            Some(Edit::Remove(name))
        } else {
            Some(Edit::Store {
                name,
                replace: self.intent == Intent::Replace,
                value: Zeroizing::new(self.value.as_bytes().to_vec()),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_egui::DiscardTextures as _;
    use horizon_core::SyncRole;

    fn paired() -> Config {
        let mut config = Config::default();
        config.sync.homes.push(SavedHome {
            id: "home-test".into(),
            name: "Studio".into(),
            address: "127.0.0.1:9080".into(),
            role: SyncRole::Full,
            paired_at_ms: 0,
            last_used_ms: 0,
        });
        config.sync.active_home_id = Some("home-test".into());
        config.sync.mode = SyncMode::Away;
        config
    }

    #[test]
    fn sync_home_settings_clear_draft_and_metadata_on_disconnect_or_change_of_home() {
        let mut config = paired();
        let mut page = HomePage::new(&config);
        let ctx = egui::Context::default();
        assert_eq!(page.name(), Some("Studio"));
        page.session = Some(15);
        page.connection = Some(connections::Form::default());
        page.accept_snapshot(Snapshot {
            app_review: vec![0],
            ..Default::default()
        });
        assert!(page.app_review.is_err());
        page.test_rows.push(TestAccess {
            product: horizon_core::browser::remote_usage::testing::Product::AppAutomate,
            profile: None,
            capacity: None,
            access: horizon_core::browser::remote_usage::testing::Access::NotConnected,
            web_targets: 0,
        });
        page.form = Some(SecretForm {
            value: Zeroizing::new("synthetic input".to_owned()),
            ..SecretForm::default()
        });
        page.update(SettingsTab::HomeSecrets, &config, None, &ctx);
        assert_eq!(page.error, Some(Error::Offline));
        assert!(page.form.is_none() && page.snapshot.is_none() && page.action.is_none());
        assert!(page.test_rows.is_empty());
        assert_eq!(page.app_review, Ok(None));
        assert!(page.connection.is_none());
        config.sync.homes[0].address = "127.0.0.1:9081".into();
        page.update(SettingsTab::HomeSecrets, &config, None, &ctx);
        assert_eq!(page.error, Some(Error::Changed));
        config.sync.mode = SyncMode::Home;
        assert!(HomePage::new(&config).name().is_none());
        assert!(HomePage::new(&Config::default()).name().is_none());
    }

    #[test]
    fn sync_home_settings_show_codec_credit_in_both_layouts_and_modes() {
        let ctx = egui::Context::default();
        for width in [300., 750.] {
            for jpeg_only in [false, true] {
                let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 550.));
                let raw = egui::RawInput {
                    screen_rect: Some(viewport),
                    ..Default::default()
                };
                let options = HomeStreamingOptions { jpeg_only, max_fps: 30 };
                let out = ctx
                    .run_ui(raw, |ui| assert!(streaming(ui, options).is_none()))
                    .discard_textures();
                for label in [
                    "Use JPEG only",
                    "OpenH264 Video Codec provided by Cisco Systems, Inc.",
                    "Frame rate limit",
                ] {
                    assert!(
                        out.shapes.iter().any(|shape| {
                            let egui::Shape::Text(text) = &shape.shape else {
                                return false;
                            };
                            let bounds = text.galley.rect.translate(text.pos.to_vec2());
                            text.galley.text() == label && shape.clip_rect.intersect(viewport).contains_rect(bounds)
                        }),
                        "{label} at {width} points (JPEG only: {jpeg_only})"
                    );
                }
            }
        }
    }

    #[test]
    fn sync_home_settings_hide_value_and_show_destination_in_both_layouts() {
        let config = paired();
        let ctx = egui::Context::default();
        let mut page = HomePage::new(&config);
        page.snapshot = Some(Snapshot::default());
        let marker = "synthetic-never-display";
        page.form = Some(SecretForm {
            value: Zeroizing::new(marker.to_owned()),
            name: "DEMO_TOKEN".to_string(),
            ..SecretForm::default()
        });
        let tab = SettingsTab::HomeSecrets;
        for width in [340., 750.] {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 780.))),
                ..Default::default()
            };
            let out = ctx
                .run_ui(raw, |ui| {
                    scope::banner(ui, tab, &page);
                    page.render(ui, tab);
                })
                .discard_textures();
            let text: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|s| {
                    if let egui::Shape::Text(t) = &s.shape {
                        Some(t.galley.text())
                    } else {
                        None
                    }
                })
                .collect();
            assert!(text.contains(&"Stored only on Studio"), "{text:?}");
            assert!(text.iter().any(|label| label.starts_with("Save on ")));
            assert!(!text.iter().any(|label| label.contains(marker)));
            assert!(page.action.is_none());
        }
        page.leave_tab();
        assert!(page.form.is_none());
    }
}
