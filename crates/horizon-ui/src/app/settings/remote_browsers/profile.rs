//! Portable remote browser profile export and import card.

use std::path::{Path, PathBuf};

use egui::{RichText, Ui, Vec2};
use horizon_core::Config;
use horizon_core::browser::remote_profile::{self, PORTABLE_PROFILE_FILE_NAME};

use super::super::widgets::{self, TextWellOptions};
use crate::theme;

const PORTABLE_NOTE: &str = "A portable profile carries providers, targets, limits and credential references so \
    another computer can use the same targets. It never contains credential values, bindings or local paths; each \
    computer enters its own credentials.";

/// The portable-profile card state: the path the user edits and the outcome of
/// the last export or import. Outcomes name counts and the path, never a value.
pub(in crate::app::settings) struct PortableProfilePanel {
    config_path: PathBuf,
    path: String,
    notice: Option<(String, bool)>,
}

impl PortableProfilePanel {
    pub(in crate::app::settings) fn new(config_path: &Path) -> Self {
        Self {
            config_path: config_path.to_path_buf(),
            path: default_portable_profile_path(config_path),
            notice: None,
        }
    }

    /// Write the shareable definition (bindings stripped) to the path. The
    /// configuration file itself is never a destination.
    fn export(&mut self, config: &Config) {
        let path = Path::new(self.path.trim());
        let outcome = remote_profile::refuse_config_path(&self.config_path, path)
            .and_then(|()| remote_profile::write_portable_profile(path, &config.browser.remote));
        self.notice = Some(match outcome {
            Ok(()) => {
                let remote = &config.browser.remote;
                (
                    format!(
                        "Exported {} provider(s) and {} target(s) to {} without credentials",
                        remote.providers.len(),
                        remote.targets.len(),
                        path.display()
                    ),
                    false,
                )
            }
            Err(error) => (format!("Export failed: {error}"), true),
        });
    }

    /// Merge the profile at the path into the editing configuration. Returns
    /// whether the configuration changed; the caller re-serialises it into
    /// the YAML buffer, and Save writes it to disk.
    fn import(&mut self, config: &mut Config) -> bool {
        let path = Path::new(self.path.trim());
        let outcome = remote_profile::refuse_config_path(&self.config_path, path)
            .and_then(|()| remote_profile::read_portable_profile(path))
            .and_then(|document| remote_profile::import_portable(&mut config.browser.remote, &document));
        match outcome {
            Ok(summary) => {
                self.notice = Some((
                    format!(
                        "Imported {}: {}. Enter this computer's credentials in each provider card, then Save.",
                        path.display(),
                        remote_profile::summary_line(&summary)
                    ),
                    false,
                ));
                true
            }
            Err(error) => {
                self.notice = Some((format!("Import failed: {error}"), true));
                false
            }
        }
    }
}

/// Where the portable profile lives unless the user types another path:
/// next to the configuration file.
pub(in crate::app::settings) fn default_portable_profile_path(config_path: &Path) -> String {
    config_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .join(PORTABLE_PROFILE_FILE_NAME)
        .display()
        .to_string()
}

pub(super) fn render_portable_card(ui: &mut Ui, config: &mut Config, portable: &mut PortableProfilePanel) -> bool {
    let mut changed = false;
    widgets::card(ui, "PORTABLE PROFILE", None, |ui, scope| {
        scope.body_row(ui, |ui| {
            let inner_width = ui.available_width().max(1.0);
            let has_path = !portable.path.trim().is_empty();
            let has_remote = !config.browser.remote.is_empty();
            let path_id = ui.scope_id().with("portable-profile-path");

            if inner_width >= 380.0 {
                let field_width = (inner_width - 156.0).max(120.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let _ = widgets::text_well(
                        ui,
                        path_id,
                        &mut portable.path,
                        TextWellOptions {
                            hint: "Profile file",
                            width: field_width,
                            monospace: true,
                            invalid: false,
                            char_limit: None,
                        },
                    );
                    if widgets::secondary_button_enabled(ui, "Export", has_path && has_remote).clicked() {
                        portable.export(config);
                    }
                    if widgets::secondary_button_enabled(ui, "Import", has_path).clicked() {
                        changed = portable.import(config);
                    }
                });
            } else {
                let _ = widgets::text_well(
                    ui,
                    path_id,
                    &mut portable.path,
                    TextWellOptions {
                        hint: "Profile file",
                        width: inner_width,
                        monospace: true,
                        invalid: false,
                        char_limit: None,
                    },
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    if widgets::secondary_button_enabled(ui, "Export", has_path && has_remote).clicked() {
                        portable.export(config);
                    }
                    if widgets::secondary_button_enabled(ui, "Import", has_path).clicked() {
                        changed = portable.import(config);
                    }
                });
            }

            if let Some((text, is_error)) = &portable.notice {
                ui.add_space(6.0);
                let color = if *is_error {
                    theme::PALETTE_RED()
                } else {
                    theme::PALETTE_GREEN()
                };
                ui.add(egui::Label::new(RichText::new(text).color(color).size(12.0)).wrap());
            }
        });
        scope.note_row(ui, PORTABLE_NOTE);
    });
    changed
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use horizon_core::browser::remote::{
        ControlEndpoint, CredentialBinding, CredentialReference, CredentialStoreKind, RemoteAdapterKind,
        RemoteAuthentication, RemoteProviderProfile, RemoteSessionLimits,
    };

    use super::*;

    fn profile(endpoint: &str, slot: &str) -> RemoteProviderProfile {
        let mut bindings = BTreeMap::new();
        bindings.insert(
            CredentialReference::from("key"),
            CredentialBinding {
                store: CredentialStoreKind::OsKeychain,
                slot: Some(slot.to_string()),
            },
        );
        RemoteProviderProfile {
            adapter: RemoteAdapterKind::Webdriver,
            endpoint: ControlEndpoint::parse(endpoint).expect("endpoint"),
            authentication: RemoteAuthentication::Bearer {
                token_ref: CredentialReference::from("key"),
            },
            credential_bindings: bindings,
            limits: RemoteSessionLimits::default(),
        }
    }

    fn remote_with(provider_name: &str, endpoint: &str) -> horizon_core::browser::remote::RemoteBrowserConfig {
        let mut providers = BTreeMap::new();
        providers.insert(provider_name.to_string(), profile(endpoint, "remote-browser/grid/key"));
        horizon_core::browser::remote::RemoteBrowserConfig {
            providers,
            targets: BTreeMap::new(),
        }
    }

    #[test]
    fn the_portable_panel_imports_into_the_editing_config_and_exports_without_bindings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config_path = dir.path().join("config.yaml");
        let mut panel = PortableProfilePanel::new(&config_path);
        assert_eq!(
            panel.path,
            dir.path().join(PORTABLE_PROFILE_FILE_NAME).display().to_string()
        );

        // Export from the first computer's editing config.
        let mut first = Config::default();
        first.browser.remote = remote_with("grid", "https://grid.example.net/wd/hub");
        panel.export(&first);
        let (notice, is_error) = panel.notice.clone().expect("notice");
        assert!(!is_error, "{notice}");
        assert!(
            notice.starts_with("Exported 1 provider(s) and 0 target(s) to "),
            "{notice}"
        );
        let document = std::fs::read_to_string(&panel.path).expect("profile");
        assert!(!document.contains("credential_bindings"), "{document}");

        // Import on the second computer: the config changes, the notice
        // names counts, and no binding arrives.
        let mut second = Config::default();
        assert!(panel.import(&mut second));
        let (notice, is_error) = panel.notice.clone().expect("notice");
        assert!(!is_error, "{notice}");
        assert!(notice.contains("added 1 provider(s) and 0 target(s)"), "{notice}");
        assert!(second.browser.remote.providers["grid"].credential_bindings.is_empty());

        // A conflicting import changes nothing and reports the provider only.
        let mut trusted = Config::default();
        trusted.browser.remote = remote_with("grid", "https://elsewhere.example.net/wd/hub");
        let before = trusted.browser.remote.clone();
        assert!(!panel.import(&mut trusted));
        let (notice, is_error) = panel.notice.clone().expect("notice");
        assert!(is_error, "{notice}");
        assert!(notice.contains("different endpoint"), "{notice}");
        assert!(!notice.contains("elsewhere.example.net"), "{notice}");
        assert_eq!(trusted.browser.remote, before);

        // A missing file is an error that names the path, not a panic.
        panel.path = dir.path().join("absent.yaml").display().to_string();
        assert!(!panel.import(&mut second));
        let (notice, is_error) = panel.notice.clone().expect("notice");
        assert!(is_error && notice.contains("absent.yaml"), "{notice}");

        // The configuration file is never exported over or imported from.
        std::fs::write(&config_path, first.to_yaml().expect("yaml")).expect("config");
        let saved = std::fs::read_to_string(&config_path).expect("read");
        panel.path = config_path.display().to_string();
        panel.export(&first);
        let (notice, is_error) = panel.notice.clone().expect("notice");
        assert!(is_error && notice.contains("is the configuration file"), "{notice}");
        assert!(!panel.import(&mut second));
        assert_eq!(std::fs::read_to_string(&config_path).expect("read"), saved);
    }

    #[test]
    fn the_portable_section_renders_for_an_empty_configuration() {
        use crate::test_egui::DiscardTextures;

        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PortableProfilePanel::new(&dir.path().join("config.yaml"));
        let mut config = Config::default();
        let ctx = egui::Context::default();
        let mut changed = None;
        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    changed = Some(render_portable_card(ui, &mut config, &mut panel));
                });
            })
            .discard_textures();
        assert_eq!(changed, Some(false));
        assert!(panel.notice.is_none());
    }
}
