mod bar;
mod general;
mod menu;
mod presets;
mod remote_browsers;
#[cfg(target_os = "linux")]
mod remote_devices;
mod remote_recovery;
mod remote_usage;
mod routes;
mod secrets;
mod shell;
mod shortcuts;
#[cfg(test)]
mod tests;
mod widgets;
mod yaml_editor;

use egui::{Align, Frame, Layout, Margin, Pos2, Rect, RichText, Stroke};
use horizon_core::{Config, PanelId, ShortcutBinding, ShortcutKey, ShortcutModifiers};

use self::menu::SettingsTab;
use super::settings_io::SettingsReply;
use super::util;
use super::{HorizonApp, resolve_shortcuts};
use crate::theme;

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
        self.original = yaml;
        self.status = SettingsStatus::Saved;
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
    pub(super) fn toggle_settings(&mut self) {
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
                buffer: content,
                status: SettingsStatus::None,
                panel_rect: None,
                previous_focused,
                pending_focus_clear: previous_focused.is_some(),
                active_tab: SettingsTab::General,
                search_query: String::new(),
                editing_config,
                credential_inputs: remote_browsers::CredentialInputs::default(),
                portable_profile: remote_browsers::PortableProfilePanel::new(&self.config_path),
                provider_usage: remote_usage::UsagePanels::default(),
                secret_inputs: secrets::SecretInputs::default(),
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

        let parsed = Config::from_yaml(&buffer);
        let is_valid = parsed.is_ok();
        if let Ok(config) = &parsed {
            self.apply_live_preview(config);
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

        let has_changes = buffer != original;
        let config_path = self.config_path.display().to_string();
        let cannot_hide_window = !self.can_hide_main_window();
        let missing_notification_program = self.notifications.missing_program_sentence();
        let toggle_shortcut = self
            .shortcuts
            .toggle_settings
            .display_label(util::primary_shortcut_label());
        let panel_state = shell::PanelState {
            config_path: &config_path,
            toggle_shortcut: &toggle_shortcut,
            is_valid,
            has_changes,
            configuration: true,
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
            let action = shell::render_settings_panel(
                ui,
                panel_state,
                editor,
                &mut self.remote_browser_credentials,
                &mut self.browser_create_host.remote_allocations,
                &mut self.named_secrets,
            );
            // A press in the panel or bar is applied after the panel drew it.
            self.apply_settings_action(action);
        }
        #[cfg(target_os = "linux")]
        self.apply_remote_device_action(ui.ctx());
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

    fn apply_live_preview(&mut self, config: &Config) {
        self.board.sync_workspace_metadata(config);
        self.apply_runtime_config(config);
    }

    fn close_settings(&mut self) {
        if let Some(mut editor) = self.settings.take() {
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
                self.settings_io.save_text(self.config_path.clone(), buffer);
                if let Some(editor) = self.settings.as_mut() {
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

    /// Apply what the settings thread finished, in this frame.
    pub(super) fn apply_settings_io(&mut self, ctx: &egui::Context) {
        while self.take_settings_reply() {}
        if self.settings_io.is_busy() {
            // An answer arrives off the UI thread; keep frames coming until it
            // reaches this window.
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    /// Apply one finished request. Returns whether there was one.
    pub(super) fn take_settings_reply(&mut self) -> bool {
        let Some(reply) = self.settings_io.poll() else {
            return false;
        };
        match reply {
            SettingsReply::Saved { path, text, config } => {
                self.template_config = *config;
                if let Some(editor) = self.settings.as_mut() {
                    editor.adopt_saved_text(text);
                }
                // Another window may have reloaded the presets meanwhile.
                self.board.sync_workspace_metadata(&self.template_config);
                tracing::info!(path = %path.display(), "settings saved");
            }
            SettingsReply::Reloaded { path, config } => {
                self.settings_reload_pending = false;
                if let Some(config) = config {
                    tracing::info!(path = %path.display(), "settings changed, reloading presets");
                    self.apply_runtime_config(&config);
                    self.board.sync_workspace_metadata(&config);
                }
            }
            SettingsReply::Failed { what, error } => {
                if what == "reload" {
                    self.settings_reload_pending = false;
                }
                if let Some(editor) = self.settings.as_mut() {
                    editor.status = SettingsStatus::Error(error.clone());
                }
                tracing::error!(request = what, "settings request failed: {error}");
            }
        }
        true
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
        if self.template_config.browser.remote != config.browser.remote {
            self.remote_browser_credentials
                .load_environment_bindings(&config.browser.remote);
        }
        if self.template_config.secrets != config.secrets {
            self.named_secrets.sync_names(&config.secrets.secret_names());
        }
        self.template_config = config.clone();
        self.shortcuts = resolve_shortcuts(config);
        self.action_commands_cache =
            crate::command_registry::action_commands(&self.shortcuts, util::primary_shortcut_label());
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

// -- Shared section helpers used by legacy tab modules -------------------

fn section_heading(ui: &mut egui::Ui, title: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(title).color(theme::FG_SOFT()).size(13.0).strong());
    ui.add_space(6.0);
}

fn section_card<R>(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let result = Frame::default()
        .fill(theme::PANEL_BG())
        .stroke(Stroke::new(1.0_f32, theme::BORDER_SUBTLE()))
        .corner_radius(10)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            content(ui)
        })
        .inner;
    ui.add_space(12.0);
    result
}

fn dim_label(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).color(theme::FG_DIM()).size(11.0)).wrap());
}

fn action_row(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui), actions: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal_wrapped(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            actions(ui);
            ui.with_layout(Layout::left_to_right(Align::Center), content);
        });
    });
}
