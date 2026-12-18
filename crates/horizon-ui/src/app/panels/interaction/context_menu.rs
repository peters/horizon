use horizon_core::{PanelId, PanelKind, WorkspaceId};

use crate::app::HorizonApp;

use super::super::{PanelCommand, PanelUiOutcome, open_session_picker};

impl HorizonApp {
    pub(in crate::app::panels) fn show_panel_context_menu(
        &mut self,
        drag_response: &egui::Response,
        panel_id: PanelId,
        current_workspace_id: WorkspaceId,
        kind: PanelKind,
        outcome: &mut PanelUiOutcome,
    ) {
        let popup =
            egui::Popup::context_menu(drag_response).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        popup.show(|ui| {
            let _timing = crate::desktop_profile::menu("panel");
            ui.set_min_width(180.0);
            if kind == PanelKind::Browser {
                self.show_browser_panel_menu_items(ui, panel_id, outcome);
            }
            if let Some(workspace) = self.show_workspace_destination(ui, drag_response, panel_id, current_workspace_id)
            {
                outcome.workspace_assignment = Some(workspace);
            }

            ui.separator();
            // Compute rebind options lazily — only when the context menu is
            // actually open instead of every frame for every panel.
            let rebind_options = self.session_rebind_options(panel_id);
            if kind.supports_session_binding() {
                let response = ui.button(format!("Resume a session ({})…", rebind_options.len()));
                if response.clicked() {
                    open_session_picker(&response, panel_id, rebind_options);
                    ui.close();
                }
                ui.separator();
            }
            if !self.sync.is_mirror_panel(panel_id) && ui.button("New Workspace").clicked() {
                outcome.command = Some(PanelCommand::CreateWorkspace);
                ui.close();
            }
            self.render_work_resume_controls(ui, panel_id);
            if kind.is_agent() {
                ui.separator();
                let idle = self
                    .board
                    .panel(panel_id)
                    .is_some_and(|panel| self.panel_attention_of(panel) == horizon_core::Attention::Idle);
                if ui
                    .add_enabled(idle, egui::Button::new("Mark as unread"))
                    .on_disabled_hover_text("This agent works, waits for you or is already unread.")
                    .on_hover_text("Shows this panel as done in the sidebar until you look at it again.")
                    .clicked()
                {
                    self.mark_panel_unread(panel_id);
                    ui.close();
                }
            }
            if kind.is_agent() || kind == PanelKind::Ssh {
                ui.separator();
                let restart_label = if kind == PanelKind::Ssh { "Reconnect" } else { "Restart" };
                if ui.button(restart_label).clicked() {
                    self.queue_panel_restart(panel_id);
                    ui.close();
                }
            }
            if kind == PanelKind::Browser {
                ui.separator();
                let safari = self
                    .board
                    .panel(panel_id)
                    .and_then(horizon_core::Panel::browser)
                    .is_some_and(|browser| browser.backend() == horizon_core::browser::BackendKind::SafariWebDriver);
                if safari {
                    ui.add_enabled(false, egui::Button::new("Teach routine"))
                        .on_hover_text("Safari cannot record Teach routines");
                } else if ui.button("Teach routine").clicked() {
                    if let Some(panel) = self.board.panel_mut(panel_id)
                        && let Some(browser) = panel.browser_mut()
                        && let Err(error) = browser.start_teach("untitled")
                    {
                        tracing::warn!(target: "browser", "teach start failed: {error}");
                    }
                    ui.close();
                }
            }
            self.show_sync_mirror_panel_menu_items(ui, panel_id, outcome);
        });
    }

    fn show_browser_panel_menu_items(&mut self, ui: &mut egui::Ui, panel_id: PanelId, outcome: &mut PanelUiOutcome) {
        let supported = self
            .board
            .panel(panel_id)
            .and_then(|panel| panel.browser())
            .is_some_and(horizon_core::browser::BrowserPanelState::can_duplicate);
        if ui
            .add_enabled(supported, egui::Button::new("Duplicate panel"))
            .on_hover_text(
                "Open the same URL in a new panel, sharing login and website storage. Works on local Chromium and Firefox, and on a page of a browser host, which shares the profile of that host.",
            )
            .clicked()
        {
            outcome.duplicate_browser = true;
            ui.close();
        }
        if !self.sync.is_mirror_panel(panel_id)
            && ui
                .button("New isolated browser")
                .on_hover_text(
                    "Open a fresh local browser panel with isolated cookies and site storage that are cleared when closed.",
                )
                .clicked()
        {
            outcome.new_isolated_browser = true;
            ui.close();
        }
        if let Some(browser) = self
            .board
            .panel_mut(panel_id)
            .and_then(horizon_core::Panel::browser_mut)
            && crate::browser_widget::route_picker::menu(ui, browser, &self.template_config.browser_routes)
        {
            ui.close();
        }
        ui.separator();
    }

    fn show_sync_mirror_panel_menu_items(&self, ui: &mut egui::Ui, panel_id: PanelId, outcome: &mut PanelUiOutcome) {
        if !self.sync.is_mirror_panel(panel_id) {
            return;
        }
        ui.separator();
        if self.board.panel(panel_id).is_some_and(|p| p.terminal().is_some()) {
            let fit_label = if self.sync.is_away_panel_fitted(panel_id) {
                "Release fit"
            } else {
                "Fit to this device"
            };
            if ui.button(fit_label).clicked() {
                outcome.command = Some(PanelCommand::ToggleSyncFit);
                ui.close();
            }
        }
        if self.template_config.sync.device_role() == horizon_core::sync::SyncDeviceRole::Full {
            let close_home = egui::RichText::new("Close on home").color(crate::theme::PALETTE_RED());
            if ui.button(close_home).clicked() {
                outcome.command = Some(PanelCommand::CloseOnHome);
                ui.close();
            }
        }
    }
}
