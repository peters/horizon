//! The context menus of the sidebar's workspace and panel rows.
use egui::Button;
use horizon_core::{PanelId, WorkspaceLayout};

use crate::theme;

use super::super::HorizonApp;
use super::place;
use super::{SidebarActions, WorkspaceSidebarEntry};

impl HorizonApp {
    pub(super) fn show_workspace_context_menu(
        &mut self,
        response: &egui::Response,
        workspace: &WorkspaceSidebarEntry,
        actions: &mut SidebarActions,
    ) {
        // A tooltip layer, as the panel menu uses: the row lives in the sidebar's clipped
        // rectangle, so a menu drawn in the row's own layer is cut to a slice of its width.
        let popup = egui::Popup::context_menu(response)
            .kind(egui::PopupKind::Tooltip)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let popup_layer = egui::LayerId::new(egui::Order::Tooltip, popup.get_id());
        let shown = popup.show(|ui| {
            let _timing = crate::desktop_profile::menu("sidebar_workspace");
            ui.set_min_width(160.0);
            ui.label(egui::RichText::new("Arrange Panels").size(11.0).color(theme::FG_DIM()));
            if ui
                .add_enabled(
                    workspace.capabilities.can_arrange,
                    Button::new(egui::RichText::new("Default").size(12.0).color(theme::FG_SOFT())).frame(false),
                )
                .clicked()
            {
                actions.clear_layout = Some(workspace.id);
                ui.close();
            }
            for layout in WorkspaceLayout::ALL {
                let text = egui::RichText::new(layout.label()).size(12.0).color(theme::FG_SOFT());
                if ui
                    .add_enabled(workspace.capabilities.can_arrange, Button::new(text).frame(false))
                    .clicked()
                {
                    actions.arrange_layout = Some((workspace.id, layout));
                    ui.close();
                }
            }

            ui.separator();
            let detach_label = if workspace.detached {
                "Move to Main Window"
            } else {
                "Open in New Window"
            };
            if ui
                .add_enabled(
                    workspace.detached || workspace.capabilities.can_detach,
                    Button::new(egui::RichText::new(detach_label).size(12.0).color(theme::FG_SOFT())).frame(false),
                )
                .clicked()
            {
                if workspace.detached {
                    actions.reattach_workspace = Some(workspace.id);
                } else {
                    actions.detach_workspace = Some(workspace.id);
                }
                ui.close();
            }

            ui.separator();
            if let Some(chosen_place) = place::show_place_menu(ui, &workspace.place, &self.remote_hosts_catalog) {
                actions.set_workspace_place = Some((workspace.id, chosen_place));
                ui.close();
            }

            ui.separator();
            self.show_workspace_close_menu_items(ui, workspace, actions);
        });
        if shown.is_some() {
            self.maybe_start_remote_hosts_refresh(&response.ctx);
            response
                .ctx
                .memory_mut(|memory| memory.areas_mut().set_sublayer(response.layer_id, popup_layer));
        }
    }

    fn show_workspace_close_menu_items(
        &self,
        ui: &mut egui::Ui,
        workspace: &WorkspaceSidebarEntry,
        actions: &mut SidebarActions,
    ) {
        if ui
            .add_enabled(
                workspace.capabilities.can_remove_empty,
                Button::new(
                    egui::RichText::new("Remove Empty Workspace")
                        .size(12.0)
                        .color(theme::FG_SOFT()),
                )
                .frame(false),
            )
            .on_disabled_hover_text("This workspace holds a panel or a remote workspace, or it is the last one.")
            .clicked()
        {
            actions.remove_empty_workspace = Some(workspace.id);
            ui.close();
        }
        if self.sync.is_mirror_workspace(workspace.id)
            && self.template_config.sync.device_role() == horizon_core::sync::SyncDeviceRole::Full
            && ui
                .add(
                    Button::new(
                        egui::RichText::new("Close Workspace on Home")
                            .size(12.0)
                            .color(theme::PALETTE_RED()),
                    )
                    .frame(false),
                )
                .clicked()
        {
            actions.close_workspace_on_home = Some(workspace.id);
            ui.close();
        }
        if ui
            .add(
                Button::new(
                    egui::RichText::new("Close All Panels")
                        .size(12.0)
                        .color(theme::PALETTE_RED()),
                )
                .frame(false),
            )
            .clicked()
        {
            actions.close_all_in_workspace = Some(workspace.id);
            ui.close();
        }
    }

    pub(super) fn show_sidebar_panel_context_menu(
        &mut self,
        response: &egui::Response,
        workspace: &WorkspaceSidebarEntry,
        panel_id: PanelId,
        kind: horizon_core::PanelKind,
        actions: &mut SidebarActions,
    ) {
        let popup = egui::Popup::context_menu(response)
            .kind(egui::PopupKind::Tooltip)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let popup_layer = egui::LayerId::new(egui::Order::Tooltip, popup.get_id());
        let shown = popup.show(|ui| {
            let _timing = crate::desktop_profile::menu("sidebar_panel");
            ui.set_min_width(160.0);
            if let Some(destination) = self.show_workspace_destination(ui, response, panel_id, workspace.id)
                && !self.try_remote_move_panel(panel_id, Some(destination), [0.0, 0.0], [0.0, 0.0])
            {
                self.board.assign_panel_to_workspace(panel_id, destination);
                self.mark_runtime_dirty();
            }

            if kind.is_agent() {
                ui.separator();
                let idle = self
                    .board
                    .panel(panel_id)
                    .is_some_and(|panel| self.panel_attention_of(panel) == horizon_core::Attention::Idle);
                if ui
                    .add_enabled(
                        idle,
                        Button::new(egui::RichText::new("Mark as unread").size(12.0).color(theme::FG_SOFT()))
                            .frame(false),
                    )
                    .on_disabled_hover_text("This agent works, waits for you or is already unread.")
                    .on_hover_text("Shows this panel as done in the sidebar until you look at it again.")
                    .clicked()
                {
                    self.mark_panel_unread(panel_id);
                    ui.close();
                }
            }

            ui.separator();
            if (kind.is_agent() || kind == horizon_core::PanelKind::Ssh)
                && ui
                    .add(
                        Button::new(
                            egui::RichText::new(if kind == horizon_core::PanelKind::Ssh {
                                "Reconnect"
                            } else {
                                "Restart"
                            })
                            .size(12.0)
                            .color(theme::FG_SOFT()),
                        )
                        .frame(false),
                    )
                    .clicked()
            {
                self.queue_panel_restart(panel_id);
                ui.close();
            }
            if self.sync.is_mirror_panel(panel_id) && self.board.panel(panel_id).is_some_and(|p| p.terminal().is_some())
            {
                let fit_label = if self.sync.is_away_panel_fitted(panel_id) {
                    "Release fit"
                } else {
                    "Fit to this device"
                };
                if ui
                    .add(Button::new(egui::RichText::new(fit_label).size(12.0).color(theme::FG_SOFT())).frame(false))
                    .clicked()
                {
                    actions.toggle_sync_fit = Some(panel_id);
                    ui.close();
                }
            }
            if self.sync.is_mirror_panel(panel_id)
                && self.template_config.sync.device_role() == horizon_core::sync::SyncDeviceRole::Full
                && ui
                    .add(
                        Button::new(
                            egui::RichText::new("Close on home")
                                .size(12.0)
                                .color(theme::PALETTE_RED()),
                        )
                        .frame(false),
                    )
                    .clicked()
            {
                actions.close_panel_on_home = Some(panel_id);
                ui.close();
            }
            if ui
                .add(Button::new(egui::RichText::new("Close").size(12.0).color(theme::PALETTE_RED())).frame(false))
                .clicked()
            {
                actions.close_panel = Some(panel_id);
                ui.close();
            }
        });
        if shown.is_some() {
            self.maybe_start_remote_hosts_refresh(&response.ctx);
            response
                .ctx
                .memory_mut(|memory| memory.areas_mut().set_sublayer(response.layer_id, popup_layer));
        }
    }
}
