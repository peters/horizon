use egui::{Align, Frame, Layout, Margin, RichText, Stroke, Vec2};
use horizon_core::Config;
use horizon_core::named_secrets::NamedSecretWorkbench;
use horizon_core::remote_browser_credential::CredentialWorkbench;

use super::menu::{self, SettingsTab};
use super::{
    SETTINGS_PANEL_ID, SettingsAction, SettingsEditor, bar, general, panel_rect, presets, remote_browsers, scope,
    secrets, shortcuts, widgets, yaml_editor,
};
use crate::theme;

pub(super) struct PanelState<'a> {
    pub(super) desktop: &'a mut super::RemoteDesktop,
    pub(super) config_path: &'a str,
    pub(super) toggle_shortcut: &'a str,
    pub(super) is_valid: bool,
    pub(super) has_changes: bool,
    pub(super) general_view: general::GeneralView<'a>,
}

pub(super) fn render_settings_panel(
    ui: &mut egui::Ui,
    panel_state: &mut PanelState<'_>,
    editor: &mut SettingsEditor,
    credentials: &mut CredentialWorkbench,
    allocations: &mut horizon_core::browser::remote_recovery::RemoteAllocations,
    named_secrets: &mut NamedSecretWorkbench,
) -> SettingsAction {
    let rect = panel_rect(ui);
    editor.panel_rect = Some(rect);

    egui::Panel::right(SETTINGS_PANEL_ID)
        .exact_size(rect.width())
        .frame(
            Frame::NONE
                .fill(theme::BG())
                .stroke(Stroke::new(1.0_f32, theme::BORDER_SUBTLE())),
        )
        .show(ui, |ui| {
            // The panel is a fraction of the viewport, so its content draws
            // inside its own rect: wide children scroll or clip instead of
            // painting over the canvas beside it.
            ui.shrink_clip_rect(ui.max_rect());
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            let mut action = bar::render(ui, editor, panel_state.is_valid, panel_state.has_changes);

            // Settings renders before the root toolbar so egui reserves the right
            // edge first; inset below the 46 pt toolbar so the menu title and
            // content header are never covered by it.
            ui.add_space(crate::app::TOOLBAR_HEIGHT);
            let body_size = ui.available_size();
            let wide = menu::uses_wide_form(body_size.x);
            let old_tab = editor.active_tab;
            let conversation_view_enabled = editor
                .editing_config
                .as_ref()
                .is_some_and(|config| config.features.conversation_view);

            if wide {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    if let Some(picked) = menu::render_side_menu(
                        ui,
                        editor.active_tab,
                        &mut editor.search_query,
                        panel_state.toggle_shortcut,
                        body_size.y,
                        editor.home.name(),
                        conversation_view_enabled,
                    ) {
                        switch_tab(editor, old_tab, picked);
                    }
                    let main_width = (body_size.x - menu::WIDE_MENU_WIDTH).max(1.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(main_width, body_size.y),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.set_min_size(Vec2::new(main_width, body_size.y));
                            ui.set_max_size(Vec2::new(main_width, body_size.y));
                            let body_action = render_content_pane(
                                ui,
                                panel_state,
                                editor,
                                credentials,
                                allocations,
                                named_secrets,
                                true,
                            );
                            if !matches!(body_action, SettingsAction::None) {
                                action = body_action;
                            }
                        },
                    );
                });
            } else {
                if let Some(picked) = menu::render_narrow_header(
                    ui,
                    editor.active_tab,
                    &mut editor.search_query,
                    panel_state.toggle_shortcut,
                    editor.home.name(),
                    conversation_view_enabled,
                ) {
                    switch_tab(editor, old_tab, picked);
                }
                let body_action =
                    render_content_pane(ui, panel_state, editor, credentials, allocations, named_secrets, false);
                if !matches!(body_action, SettingsAction::None) {
                    action = body_action;
                }
            }

            action
        })
        .inner
}

pub(super) fn switch_tab(editor: &mut SettingsEditor, old_tab: SettingsTab, new_tab: SettingsTab) {
    if old_tab != new_tab {
        editor.secret_inputs.scrub();
        editor.home.leave_tab();
    }
    editor.active_tab = new_tab;
    if old_tab == SettingsTab::Advanced && new_tab != SettingsTab::Advanced {
        editor.editing_config = Config::from_yaml(&editor.buffer).ok();
    }
}

fn render_content_pane(
    ui: &mut egui::Ui,
    panel_state: &mut PanelState<'_>,
    editor: &mut SettingsEditor,
    credentials: &mut CredentialWorkbench,
    allocations: &mut horizon_core::browser::remote_recovery::RemoteAllocations,
    named_secrets: &mut NamedSecretWorkbench,
    wide: bool,
) -> SettingsAction {
    let mut action = SettingsAction::None;
    let margin = if wide {
        Margin {
            left: 32,
            right: 32,
            top: 28,
            bottom: 24,
        }
    } else {
        Margin {
            left: 14,
            right: 14,
            top: 18,
            bottom: 18,
        }
    };

    Frame::NONE.inner_margin(margin).show(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        let meta = editor.active_tab.meta();

        ui.horizontal_top(|ui| {
            let header_text_width = (ui.available_width() - 48.0).max(1.0);
            ui.allocate_ui_with_layout(Vec2::new(header_text_width, 0.0), Layout::top_down(Align::LEFT), |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.label(RichText::new(meta.label).color(theme::FG()).size(22.0).strong());
                if editor.home.name().is_none() && editor.active_tab != SettingsTab::Secrets {
                    ui.add(egui::Label::new(RichText::new(meta.lead).color(theme::FG_SOFT()).size(13.0)).wrap());
                }
            });
            ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                if widgets::close_button(ui).clicked() {
                    action = SettingsAction::Close;
                }
            });
        });

        if editor.home.name().is_some() || editor.active_tab == SettingsTab::Secrets {
            scope::banner(ui, editor.active_tab, &editor.home);
            ui.add_space(10.0);
        } else {
            ui.add_space(20.0);
        }
        let available_height = ui.available_height().max(1.0);

        egui::ScrollArea::vertical()
            .id_salt(("settings_content_scroll", editor.active_tab as u8))
            .max_height(available_height)
            .auto_shrink([false, false])
            .show(ui, |ui| match editor.active_tab {
                SettingsTab::HomeConnections => editor.home.render_connections(
                    ui,
                    editor
                        .editing_config
                        .as_ref()
                        .filter(|_| editor.buffer == editor.original),
                    credentials,
                    named_secrets,
                ),
                tab if tab.on_home() => editor.home.render(ui, tab),
                SettingsTab::Advanced => {
                    if yaml_editor::render(
                        ui,
                        panel_state.config_path,
                        &mut editor.buffer,
                        panel_state.is_valid,
                        available_height,
                    ) {
                        action = SettingsAction::ResetDefaults;
                    }
                }
                SettingsTab::RemoteDesktop => panel_state.desktop.render(ui),
                SettingsTab::RemoteDevices => {
                    #[cfg(target_os = "linux")]
                    editor.remote_devices.render(ui);
                    #[cfg(not(target_os = "linux"))]
                    render_non_linux_devices_card(ui);
                }
                SettingsTab::Developer => {
                    editor.developer.render(ui);
                }
                tab => render_gui_tab(
                    ui,
                    tab,
                    editor,
                    credentials,
                    allocations,
                    named_secrets,
                    panel_state.general_view,
                ),
            });
    });

    action
}

fn render_gui_tab(
    ui: &mut egui::Ui,
    tab: SettingsTab,
    editor: &mut SettingsEditor,
    credentials: &mut CredentialWorkbench,
    allocations: &mut horizon_core::browser::remote_recovery::RemoteAllocations,
    named_secrets: &mut NamedSecretWorkbench,
    general_view: general::GeneralView<'_>,
) {
    let SettingsEditor {
        editing_config,
        credential_inputs,
        portable_profile,
        provider_usage,
        secret_inputs,
        buffer,
        ..
    } = editor;
    let Some(config) = editing_config else {
        ui.label(
            RichText::new("Unable to parse current configuration")
                .color(theme::PALETTE_RED())
                .size(12.5),
        );
        return;
    };

    let changed = match tab {
        SettingsTab::General => general::render_general(ui, config, general_view),
        SettingsTab::Workspaces => general::render_workspaces(ui, config),
        SettingsTab::Agents => general::render_agents(ui, config),
        SettingsTab::Shortcuts => shortcuts::render(ui, config),
        SettingsTab::Presets => presets::render(ui, config),
        SettingsTab::RemoteBrowsers => remote_browsers::render(
            ui,
            config,
            credentials,
            credential_inputs,
            portable_profile,
            provider_usage,
            allocations,
        ),
        SettingsTab::Secrets => secrets::render(ui, config, named_secrets, secret_inputs),
        SettingsTab::Advanced
        | SettingsTab::Developer
        | SettingsTab::RemoteDesktop
        | SettingsTab::RemoteDevices
        | SettingsTab::HomeAgents
        | SettingsTab::HomeSecrets
        | SettingsTab::HomeConnections
        | SettingsTab::HomeBrowserRoutes
        | SettingsTab::HomeStreaming => return,
    };
    if changed && let Ok(yaml) = config.to_yaml() {
        *buffer = yaml;
    }
}

#[cfg(not(target_os = "linux"))]
fn render_non_linux_devices_card(ui: &mut egui::Ui) {
    let content_width = ui.available_width().clamp(1.0, 760.0);
    ui.allocate_ui_with_layout(Vec2::new(content_width, 0.0), Layout::top_down(Align::LEFT), |ui| {
        ui.set_width(content_width);
        widgets::card(ui, "PAIRED DEVICES", None, |ui, scope| {
            scope.note_row(ui, "Apple TV casting is currently available on Linux.");
        });
    });
}
