mod bar;
mod developer;
mod general;
mod home;
pub(super) use home::review::TestSidebar;
mod menu;
mod presets;
mod remote_browsers;
mod remote_desktop;
pub(super) use remote_desktop::RemoteDesktop;
#[cfg(target_os = "linux")]
mod remote_devices;
mod remote_recovery;
mod remote_usage;
mod routes;
mod scope;
mod secrets;
mod shell;
mod shortcuts;
#[cfg(test)]
mod tests;
mod widgets;
mod yaml_editor;

use egui::{Pos2, Rect};
use horizon_core::{Config, PanelId, ShortcutBinding, ShortcutKey, ShortcutModifiers};

use self::menu::SettingsTab;
use super::settings_io::{SaveOrigin, SavedReply, SettingsReply};
#[cfg(test)]
use super::settings_io::{SettingsIo, SettingsWorkerGate};
use super::util;
use super::{HorizonApp, resolve_shortcuts};

pub(super) const SETTINGS_BAR_ID: &str = "settings_bar";
pub(super) const SETTINGS_BAR_HEIGHT: f32 = 48.0;
pub(super) const SETTINGS_PANEL_ID: &str = "settings_panel";

/// Minimum panel width: holds the narrow chip bar and widest controls without
/// clipping in narrow windows.
const SETTINGS_PANEL_MIN_WIDTH: f32 = 444.0;
const SETTINGS_PANEL_MAX_WIDTH: f32 = 1680.0;

pub(super) enum SettingsStatus {
    None,
    LivePreview,
    /// The write runs on the settings thread.
    Saving,
    Saved,
    Error(String),
}

pub(super) struct SettingsEditor {
    pub(super) buffer: String,
    pub(super) original: String,
    last_previewed_buffer: String,
    pending_save_request: Option<u64>,
    pub(super) status: SettingsStatus,
    pub(super) panel_rect: Option<Rect>,
    previous_focused: Option<PanelId>,
    pending_focus_clear: bool,
    active_tab: SettingsTab,
    search_query: String,
    editing_config: Option<Config>,
    credential_inputs: remote_browsers::CredentialInputs,
    portable_profile: remote_browsers::PortableProfilePanel,
    provider_usage: remote_usage::UsagePanels,
    secret_inputs: secrets::SecretInputs,
    home: home::HomePage,
    developer: developer::DeveloperPanel,
    #[cfg(target_os = "linux")]
    remote_devices: remote_devices::RemoteDevicesPanel,
}

impl SettingsEditor {
    /// Adopt config text that was just written to disk by another path, so
    /// the YAML buffer, the saved baseline and the GUI tabs' parsed snapshot
    /// all describe the file again.
    pub(super) fn adopt_saved_text(&mut self, yaml: String) {
        self.editing_config = Config::from_yaml(&yaml).ok();
        self.buffer.clone_from(&yaml);
        self.last_previewed_buffer.clone_from(&yaml);
        self.original = yaml;
        self.status = SettingsStatus::Saved;
        self.secret_inputs.scrub();
    }

    /// Adopt config text reloaded from the store while the editor has no
    /// unsaved edits, keeping the editor aligned without overriding the bar
    /// status with a save transition.
    pub(super) fn adopt_reloaded_text(&mut self, yaml: String) {
        self.editing_config = Config::from_yaml(&yaml).ok();
        self.buffer.clone_from(&yaml);
        self.last_previewed_buffer.clone_from(&yaml);
        self.original = yaml;
        self.status = SettingsStatus::None;
        self.secret_inputs.scrub();
    }

    #[cfg(test)]
    pub(super) fn editing_config(&self) -> Option<&Config> {
        self.editing_config.as_ref()
    }
}

#[derive(Clone, Copy)]
enum SettingsAction {
    None,
    Close,
    Revert,
    ResetDefaults,
    Save,
}

impl HorizonApp {
    pub(super) fn open_test_settings(&mut self, ctx: &egui::Context, local: bool) {
        if self.settings.is_some() || self.sync.is_local_board_mode() != local {
            return;
        }
        if !local && home::target(&self.template_config).is_none() {
            self.set_welcome_notice(ctx, "Connect directly to a home to manage its test accounts.".into());
            return;
        }
        // A deferred toggle remembers no destination tab. Keep this explicit
        // request on Welcome while the settings worker replaces its snapshot.
        if self.settings_io.is_busy() {
            self.set_welcome_notice(ctx, "Settings are updating. Try again in a moment.".into());
            return;
        }
        self.toggle_settings();
        if let Some(editor) = self.settings.as_mut() {
            editor.active_tab = if local {
                SettingsTab::RemoteBrowsers
            } else {
                SettingsTab::HomeConnections
            };
        }
    }

    #[cfg(test)]
    pub(super) fn test_settings_target(&self) -> Option<bool> {
        match self.settings.as_ref()?.active_tab {
            SettingsTab::RemoteBrowsers => Some(true),
            SettingsTab::HomeConnections => Some(false),
            _ => None,
        }
    }

    pub(super) fn toggle_settings(&mut self) {
        if self.settings_io.defer_settings_toggle() {
            return;
        }
        if self.settings.is_some() {
            self.close_settings();
        } else {
            #[cfg(target_os = "linux")]
            self.casting.refresh_pairings();
            // The store is the only settings source: the editor shows the settings
            // of this run, never a YAML copy that the person exported or edited.
            let content = self.template_config_yaml();
            let editing_config = Config::from_yaml(&content).ok();
            let previous_focused = self.take_root_panel_focus();
            self.settings = Some(SettingsEditor {
                original: content.clone(),
                last_previewed_buffer: content.clone(),
                pending_save_request: None,
                buffer: content,
                status: SettingsStatus::None,
                panel_rect: None,
                previous_focused,
                pending_focus_clear: previous_focused.is_some(),
                active_tab: if !self.sync.is_local_board_mode() && home::target(&self.template_config).is_some() {
                    SettingsTab::HomeAgents
                } else {
                    SettingsTab::General
                },
                home: home::HomePage::new(&self.template_config),
                search_query: String::new(),
                editing_config,
                credential_inputs: remote_browsers::CredentialInputs::default(),
                portable_profile: remote_browsers::PortableProfilePanel::new(&self.config_path),
                provider_usage: remote_usage::UsagePanels::default(),
                secret_inputs: secrets::SecretInputs::default(),
                developer: developer::DeveloperPanel::default(),
                #[cfg(target_os = "linux")]
                remote_devices: remote_devices::RemoteDevicesPanel::default(),
            });
        }
    }

    fn template_config_yaml(&self) -> String {
        self.template_config.to_yaml().unwrap_or_else(|_| {
            Config::default()
                .to_yaml()
                .unwrap_or_else(|_| "workspaces: []\n".to_string())
        })
    }

    pub(super) fn render_settings(&mut self, ui: &mut egui::Ui) {
        if let Some(editor) = self.settings.as_mut()
            && std::mem::take(&mut editor.pending_focus_clear)
        {
            ui.ctx().memory_mut(|memory| {
                if let Some(id) = memory.focused() {
                    memory.surrender_focus(id);
                }
            });
        }

        // Escape does what Close does while Settings owns keyboard focus: the
        // panel closes and its draft is dropped. A dialog/overlay above the
        // canvas, an open popup/dropdown, a session picker, an active text
        // edit, an inline rename field, or a focused root canvas panel (e.g.
        // vim in a terminal or a browser page) takes Escape first.
        if self.no_window_above_the_canvas()
            && !egui::Popup::is_any_open(ui.ctx())
            && super::panels::session_picker_panel(ui.ctx()).is_none()
            && self.renaming_panel.is_none()
            && self.renaming_workspace.is_none()
            && !self.root_panel_focused()
            && !ui.ctx().text_edit_focused()
            && ui.input(|input| input.key_pressed(egui::Key::Escape))
        {
            self.close_settings();
            let escape = ShortcutBinding::new(ShortcutModifiers::NONE, ShortcutKey::Escape);
            self.consume_navigation_key(ui.ctx(), escape);
            return;
        }

        let Some((buffer, original)) = self
            .settings
            .as_ref()
            .map(|editor| (editor.buffer.clone(), editor.original.clone()))
        else {
            return;
        };

        let is_valid = self.sync_live_preview_and_status(&buffer);

        let has_changes = buffer != original;
        let config_path = self.config_path.display().to_string();
        let cannot_hide_window = !self.can_hide_main_window();
        let missing_notification_program = self.notifications.missing_program_sentence();
        let toggle_shortcut = self
            .shortcuts
            .toggle_settings
            .display_label(util::primary_shortcut_label());
        let has_away = self.has_away_sync_connection();
        let active_sim = self.away_simulated_link();
        let mut panel_state = shell::PanelState {
            desktop: &mut self.remote_desktop,
            config_path: &config_path,
            toggle_shortcut: &toggle_shortcut,
            is_valid,
            has_changes,
            general_view: general::GeneralView {
                cannot_hide_window,
                missing_notification_program: missing_notification_program.as_deref(),
            },
        };

        #[cfg(target_os = "linux")]
        if let Some(editor) = self.settings.as_mut() {
            editor.remote_devices.loading = self.casting.pairing_loading();
            editor.remote_devices.store_error = self.casting.pairing_error().map(str::to_owned);
            editor.remote_devices.devices = self
                .casting
                .paired_devices()
                .iter()
                .map(|device| remote_devices::Device {
                    id: device.id.clone(),
                    name: device.name.clone(),
                    available: self.casting.receiver_available(&device.id),
                    busy: self.casting.receiver_busy(&device.id),
                })
                .collect();
        }
        if let Some(editor) = self.settings.as_mut() {
            editor.developer.sync_runtime(has_away, active_sim);
        }
        if let Some(editor) = self.settings.as_mut() {
            editor.home.update(
                editor.active_tab,
                &self.template_config,
                self.sync.subscriber(),
                ui.ctx(),
            );
            let action = shell::render_settings_panel(
                ui,
                &mut panel_state,
                editor,
                &mut self.remote_browser_credentials,
                &mut self.browser_create_host.remote_allocations,
                &mut self.named_secrets,
            );
            if editor.active_tab != SettingsTab::RemoteDesktop {
                self.remote_desktop.leave();
            }
            editor.home.submit(self.sync.subscriber(), ui.ctx());
            // A press in the panel or bar is applied after the panel drew it.
            self.apply_settings_action(action);
        }
        self.apply_developer_action(ui.ctx());
        #[cfg(target_os = "linux")]
        self.apply_remote_device_action(ui.ctx());
    }

    fn apply_developer_action(&mut self, ctx: &egui::Context) {
        let action = self.settings.as_mut().and_then(|editor| editor.developer.action.take());
        let Some(action) = action else {
            return;
        };
        match action {
            developer::Action::Start { profile, duration } => {
                let _ = self.start_simulated_link(profile, duration);
            }
            developer::Action::Stop => {
                let _ = self.stop_simulated_link();
            }
        }
        ctx.request_repaint();
    }

    #[cfg(target_os = "linux")]
    fn apply_remote_device_action(&mut self, ctx: &egui::Context) {
        let action = self
            .settings
            .as_mut()
            .and_then(|editor| editor.remote_devices.action.take());
        let Some(action) = action else {
            return;
        };
        let error = match action {
            remote_devices::Action::Refresh => {
                self.casting.refresh_pairings();
                if let Some(workspace) = self.board.active_workspace {
                    self.cast_operation(
                        workspace,
                        &horizon_core::browser::manifest::cast::CastOperation::Discover,
                        ctx,
                    )
                    .error
                } else {
                    None
                }
            }
            remote_devices::Action::Forget(receiver_id) => self.forget_cast_pairing_for_ui(receiver_id),
        };
        if let Some(editor) = self.settings.as_mut() {
            editor.remote_devices.error = error;
        }
    }

    #[cfg(target_os = "linux")]
    pub(in crate::app) fn set_remote_device_error(&mut self, error: Option<String>) {
        if let Some(editor) = self.settings.as_mut() {
            editor.remote_devices.error = error;
        }
    }

    fn sync_live_preview_and_status(&mut self, buffer: &str) -> bool {
        let parsed = Config::from_yaml(buffer);
        let is_valid = parsed.is_ok();
        let buffer_changed = self
            .settings
            .as_ref()
            .is_some_and(|editor| editor.last_previewed_buffer != buffer);
        if buffer_changed && let Ok(config) = &parsed {
            self.apply_live_preview(config);
            if let Some(editor) = self.settings.as_mut() {
                editor.last_previewed_buffer.clear();
                editor.last_previewed_buffer.push_str(buffer);
            }
        }
        if let Some(editor) = self.settings.as_mut() {
            match &parsed {
                // A save that is running or finished owns the status line: a
                // preview must not replace it on the next frame.
                Ok(_) if !matches!(editor.status, SettingsStatus::Saved | SettingsStatus::Saving) => {
                    editor.status = SettingsStatus::LivePreview;
                }
                Err(error) => {
                    editor.status = SettingsStatus::Error(error.to_string());
                }
                Ok(_) => {}
            }
        }
        is_valid
    }

    fn apply_live_preview(&mut self, config: &Config) {
        self.board.sync_workspace_metadata(config);
        self.apply_runtime_config(config);
    }

    fn close_settings(&mut self) {
        if let Some(mut editor) = self.settings.take() {
            self.remote_desktop.leave();
            editor.secret_inputs.scrub();
            if let Ok(config) = Config::from_yaml(&editor.original) {
                self.apply_live_preview(&config);
            }
            if self.board.focused.is_none()
                && let Some(panel_id) = editor.previous_focused
                && self
                    .board
                    .panel(panel_id)
                    .is_some_and(|panel| !self.workspace_is_detached(panel.workspace_id))
            {
                self.board.focus(panel_id);
            }
        }
    }

    fn apply_settings_action(&mut self, action: SettingsAction) {
        match action {
            SettingsAction::None => {}
            SettingsAction::Close => self.close_settings(),
            SettingsAction::Revert => {
                let original = self.settings.as_ref().map(|e| e.original.clone());
                if let Some(original) = original {
                    let parsed = Config::from_yaml(&original).ok();
                    if let Some(ref config) = parsed {
                        self.apply_live_preview(config);
                    }
                    if let Some(editor) = self.settings.as_mut() {
                        editor.secret_inputs.scrub();
                        editor.buffer.clone_from(&original);
                        editor.last_previewed_buffer.clone_from(&original);
                        editor.editing_config = parsed;
                        editor.status = SettingsStatus::None;
                    }
                }
            }
            SettingsAction::ResetDefaults => {
                let default_yaml = Config::default()
                    .to_yaml()
                    .unwrap_or_else(|_| "workspaces: []\n".to_string());
                if let Some(editor) = self.settings.as_mut() {
                    editor.secret_inputs.scrub();
                    editor.editing_config = Config::from_yaml(&default_yaml).ok();
                    editor.buffer = default_yaml;
                    editor.status = SettingsStatus::LivePreview;
                }
            }
            SettingsAction::Save => {
                self.save_settings();
            }
        }
    }

    fn save_settings(&mut self) {
        let Some(buffer) = self.settings.as_ref().map(|editor| editor.buffer.clone()) else {
            return;
        };
        // The text is checked here, in memory; the write waits on the settings
        // thread, and a reply applies the saved settings in a later frame.
        match Config::from_yaml(&buffer) {
            Ok(config) => {
                self.apply_runtime_config(&config);
                let request_id = self.settings_io.save_text(self.config_path.clone(), buffer.clone());
                if let Some(editor) = self.settings.as_mut() {
                    editor.last_previewed_buffer = buffer;
                    editor.pending_save_request = Some(request_id);
                    editor.status = SettingsStatus::Saving;
                }
            }
            Err(error) => {
                if let Some(editor) = self.settings.as_mut() {
                    editor.status = SettingsStatus::Error(error.to_string());
                }
                tracing::error!("failed to validate config before save: {error}");
            }
        }
    }

    pub(super) fn handle_home_settings(&self, job: horizon_core::sync::home_settings::HomeSettingsJob) {
        if self.settings_io.is_busy()
            || self.named_secrets.is_busy()
            || self.is_shutting_down()
            || self
                .settings
                .as_ref()
                .is_some_and(|editor| job.is_write() || editor.buffer != editor.original)
        {
            job.finish(Err(horizon_core::sync::home_settings::HomeSettingsOutcome::Busy));
            return;
        }
        self.settings_io.home_settings(
            job.with_test_connections(&self.remote_browser_credentials, &self.template_config),
            self.config_path.clone(),
            self.template_config.clone(),
            std::sync::Arc::clone(self.named_secrets.vault()),
        );
    }

    /// Apply what the settings thread finished, in this frame.
    ///
    /// The settings worker wakes the UI context after queuing each reply, so no
    /// periodic poll is needed while requests are in flight.
    pub(super) fn apply_settings_io(&mut self) {
        self.named_secrets
            .apply_test_access(&mut self.remote_browser_credentials, &self.template_config);
        while self.take_settings_reply() {}
    }

    /// Apply one finished request. Returns whether there was one.
    pub(super) fn take_settings_reply(&mut self) -> bool {
        let Some(reply) = self.settings_io.poll() else {
            return false;
        };
        match reply {
            SettingsReply::Home {
                job,
                result,
                generation,
            } => {
                let result = *result;
                if job.is_write() {
                    let adoption = self.settings_io.adopt_home_write(&self.template_config);
                    if let Some(config) = adoption.config {
                        // Later saves in this generation already carry the same changes.
                        self.apply_runtime_config_inner(&config, false);
                    }
                    if let Some(approved) = job.finish_with_test_connections(
                        result,
                        &mut self.remote_browser_credentials,
                        &self.template_config,
                    ) {
                        if self.is_shutting_down() {
                            approved.finish(Err(horizon_core::sync::home_settings::HomeSettingsOutcome::Busy));
                        } else {
                            self.settings_io.home_settings(
                                approved,
                                self.config_path.clone(),
                                self.template_config.clone(),
                                std::sync::Arc::clone(self.named_secrets.vault()),
                            );
                        }
                    }
                    if adoption.open_editor && !self.is_shutting_down() {
                        self.toggle_settings();
                    }
                } else if generation == self.settings_io.current_generation() {
                    if job.is_app_view() {
                        if self.is_shutting_down() {
                            job.finish(Err(horizon_core::sync::home_settings::HomeSettingsOutcome::Busy));
                        } else {
                            job.finish_app_view(
                                result,
                                &self.template_config,
                                &self.remote_browser_credentials,
                                &mut self.browser_create_host.provider_usage.app_tests,
                                &self.board,
                            );
                        }
                    } else if job.is_test_check() {
                        let closing = self.is_shutting_down();
                        let slot = &mut self.browser_create_host.provider_usage.home_check;
                        if slot.is_some() || closing {
                            job.finish(Err(horizon_core::sync::home_settings::HomeSettingsOutcome::Busy));
                        } else {
                            *slot =
                                job.begin_test_check(result, &self.template_config, &self.remote_browser_credentials);
                        }
                    } else {
                        let _ = job.finish_with_test_connections(
                            result,
                            &mut self.remote_browser_credentials,
                            &self.template_config,
                        );
                    }
                } else {
                    job.finish(Err(horizon_core::sync::home_settings::HomeSettingsOutcome::Stale));
                }
            }
            SettingsReply::Saved(saved) => {
                self.apply_saved_reply(saved);
            }
            SettingsReply::Reloaded {
                request_id,
                generation,
                path,
                config,
            } => {
                self.apply_reloaded_reply(request_id, generation, &path, config.as_deref());
            }
            SettingsReply::Failed {
                request_id,
                what,
                error,
            } => {
                self.apply_failed_reply(request_id, what, &error);
            }
        }
        true
    }

    fn apply_saved_reply(&mut self, saved: SavedReply) {
        let SavedReply {
            request_id,
            generation,
            origin,
            path,
            text,
            config,
            mtime,
        } = saved;
        if path == self.config_path
            && let Some(saved_mtime) = mtime
        {
            self.config_last_mtime = Some(saved_mtime);
        }
        let is_current_runtime = generation == self.settings_io.current_generation();
        match origin {
            SaveOrigin::Editor => {
                if let Some(editor) = self.settings.as_mut() {
                    if editor.pending_save_request == Some(request_id) {
                        editor.pending_save_request = None;
                        let buffer_matches_save =
                            Config::from_yaml(&editor.buffer).ok().as_ref() == Some(config.as_ref());
                        if is_current_runtime && buffer_matches_save {
                            editor.adopt_saved_text(text);
                        } else {
                            // A newer runtime change or further edit happened while saving:
                            // still acknowledge the store baseline and leave Saving so Save
                            // is usable again without clobbering the newer buffer.
                            editor.original = text;
                            editor.status = if editor.buffer == editor.original {
                                SettingsStatus::Saved
                            } else {
                                SettingsStatus::LivePreview
                            };
                            editor.secret_inputs.scrub();
                        }
                    } else {
                        // Superseded by a newer editor save: record what landed in the store
                        // without clearing the newer save's Saving state or editing buffer.
                        editor.original = text;
                    }
                }
            }
            SaveOrigin::Config => {
                if let Some(editor) = self.settings.as_mut()
                    && editor.pending_save_request.is_none()
                {
                    if editor.buffer == editor.original && is_current_runtime {
                        editor.adopt_saved_text(text);
                    } else {
                        editor.original = text;
                    }
                }
            }
        }
        if is_current_runtime {
            self.apply_runtime_config_inner(&config, false);
            // Another window may have reloaded the presets meanwhile.
            self.board.sync_workspace_metadata(&self.template_config);
            tracing::info!(path = %path.display(), "settings saved");
        } else {
            tracing::debug!(
                path = %path.display(),
                request_id,
                reply_generation = generation,
                current_generation = self.settings_io.current_generation(),
                "applied settings save acknowledgement without replacing newer runtime config"
            );
        }
    }

    fn apply_reloaded_reply(
        &mut self,
        request_id: u64,
        generation: u64,
        path: &std::path::Path,
        config: Option<&Config>,
    ) {
        if self.pending_reload_request == Some(request_id) {
            self.pending_reload_request = None;
        }
        let is_current_runtime = generation == self.settings_io.current_generation();
        if !is_current_runtime {
            tracing::debug!(
                path = %path.display(),
                request_id,
                reply_generation = generation,
                current_generation = self.settings_io.current_generation(),
                "ignoring stale settings reload reply"
            );
            return;
        }
        let Some(config) = config else {
            return;
        };
        let editor_owns_draft = self
            .settings
            .as_ref()
            .is_some_and(|editor| editor.buffer != editor.original || editor.pending_save_request.is_some());
        if editor_owns_draft {
            if let Some(editor) = self.settings.as_mut()
                && editor.pending_save_request.is_none()
                && let Ok(yaml) = config.to_yaml()
            {
                editor.original = yaml;
            }
            tracing::debug!(
                path = %path.display(),
                request_id,
                "settings store changed on disk while editor has unsaved edits; keeping draft"
            );
            return;
        }
        tracing::info!(path = %path.display(), "settings changed, reloading presets");
        self.apply_runtime_config(config);
        self.board.sync_workspace_metadata(config);
        if let Some(editor) = self.settings.as_mut()
            && let Ok(yaml) = config.to_yaml()
        {
            editor.adopt_reloaded_text(yaml);
        }
    }

    fn apply_failed_reply(&mut self, request_id: u64, what: &'static str, error: &str) {
        if what == "reload" && self.pending_reload_request == Some(request_id) {
            self.pending_reload_request = None;
        }
        if let Some(editor) = self.settings.as_mut() {
            if what == "save" {
                if editor.pending_save_request == Some(request_id) {
                    editor.pending_save_request = None;
                    editor.status = SettingsStatus::Error(error.to_string());
                } else if editor.pending_save_request.is_none() {
                    editor.status = SettingsStatus::Error(error.to_string());
                }
            } else if editor.pending_save_request.is_none() {
                editor.status = SettingsStatus::Error(error.to_string());
            }
        }
        tracing::error!(request = what, request_id, "settings request failed: {error}");
    }

    /// Replace the settings worker with a channel-gated real worker for
    /// deterministic tests without wall-clock sleeps.
    #[cfg(test)]
    pub(super) fn use_gated_settings_io(&mut self) -> SettingsWorkerGate {
        let (io, gate) = SettingsIo::new_gated(self.settings_io.wake_callback());
        self.settings_io = io;
        self.pending_reload_request = None;
        gate
    }

    /// Wait for every queued settings request, for a test that reads the files
    /// that a save writes.
    #[cfg(test)]
    pub(super) fn wait_for_settings_io(&mut self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while self.settings_io.is_busy() {
            assert!(
                std::time::Instant::now() < deadline,
                "the settings thread answered nothing"
            );
            self.take_settings_reply();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    pub(super) fn apply_runtime_config(&mut self, config: &Config) {
        self.apply_runtime_config_inner(config, true);
    }

    fn apply_runtime_config_inner(&mut self, config: &Config, bump_on_change: bool) {
        self.remote_browser_credentials
            .update_test_bindings(&self.template_config, config);
        if bump_on_change && self.template_config != *config {
            self.settings_io.bump_generation();
        }
        if self.template_config.browser.remote != config.browser.remote {
            self.remote_browser_credentials
                .load_environment_bindings(&config.browser.remote);
            self.remote_browser_credentials
                .track_remote_config(&config.browser.remote);
        }
        if self.template_config.secrets != config.secrets {
            self.named_secrets.sync_names(&config.secrets.secret_names());
        }
        self.template_config = config.clone();
        self.shortcuts = resolve_shortcuts(config);
        self.action_commands_cache = crate::command_registry::action_commands(
            &self.shortcuts,
            util::primary_shortcut_label(),
            config.features.conversation_view,
        );
        self.presets = config.resolved_presets();
        if self.appearance_theme != config.appearance.theme {
            self.appearance_theme = config.appearance.theme;
            self.theme_applied = false;
        }
    }
}

pub(super) fn settings_panel_default_width(viewport_width: f32) -> f32 {
    (viewport_width * 0.6).clamp(SETTINGS_PANEL_MIN_WIDTH, SETTINGS_PANEL_MAX_WIDTH)
}

/// The rectangle that the Settings panel reserves from `ui`, before any section
/// draws. Both the panel and the canvas use this rectangle so no section can widen
/// the panel or shift the edge between the panel and the canvas.
pub(super) fn panel_rect(ui: &egui::Ui) -> Rect {
    let available = ui.available_rect_before_wrap();
    let width = settings_panel_default_width(util::viewport_local_rect(ui).width()).min(available.width());
    Rect::from_min_max(Pos2::new(available.max.x - width, available.min.y), available.max)
}
