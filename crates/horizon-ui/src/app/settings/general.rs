use egui::{FontId, RichText, Ui};
use horizon_core::{AppearanceTheme, Config, ConversationPtyWidthMode, NotificationSetting, WindowCloseSetting};

use super::widgets::{self, SegmentOption};
use crate::theme;

/// Helper note shown under "When the window is closed" when the current window
/// cannot hide (no persistent session lease or Wayland backend).
pub(super) const CANNOT_HIDE: &str =
    "This window cannot be shown again by a new start, so it cannot keep running hidden.";

#[derive(Clone, Copy)]
pub(super) struct GeneralView<'a> {
    pub(super) cannot_hide_window: bool,
    pub(super) missing_notification_program: Option<&'a str>,
}

const THEME_OPTIONS: [SegmentOption<AppearanceTheme>; 3] = [
    SegmentOption {
        value: AppearanceTheme::Auto,
        label: "Auto",
        disabled_reason: None,
    },
    SegmentOption {
        value: AppearanceTheme::Dark,
        label: "Dark",
        disabled_reason: None,
    },
    SegmentOption {
        value: AppearanceTheme::Light,
        label: "Light",
        disabled_reason: None,
    },
];

/// Render the General section: Appearance, Notifications, and Window cards.
pub(super) fn render_general(ui: &mut Ui, config: &mut Config, view: GeneralView<'_>) -> bool {
    let mut changed = false;

    widgets::cards_grid(ui, 3, |ui, index| match index {
        0 => {
            widgets::card(ui, "APPEARANCE", None, |ui, scope| {
                scope.setting_row(ui, "Theme", "Auto follows the system theme.", None, 200.0, |ui| {
                    changed |= widgets::segmented_choice(
                        ui,
                        "settings_appearance_theme",
                        &mut config.appearance.theme,
                        &THEME_OPTIONS,
                    );
                });

                scope.setting_row(
                    ui,
                    "Readable panel text when zoomed out",
                    "Increase local terminal text and panel title bar and status line on a zoomed-out canvas. \
                     Mirrors keep their home grid and hidden Conversation terminals stay unchanged.",
                    None,
                    40.0,
                    |ui| {
                        changed |= widgets::toggle_switch(
                            ui,
                            &mut config.features.zoom_text_boost,
                            "Readable panel text when zoomed out",
                        )
                        .changed();
                    },
                );
            });
        }
        1 => {
            let options = NotificationSetting::VALUES.map(|setting| SegmentOption {
                value: setting,
                label: setting.label(),
                disabled_reason: None,
            });
            widgets::card(ui, "NOTIFICATIONS", None, |ui, scope| {
                scope.setting_row(
                    ui,
                    "Desktop notifications",
                    "One notification when an agent needs you or is done, while no Horizon window has the focus. \
                     The sidebar still shows every state.",
                    view.missing_notification_program,
                    420.0,
                    |ui| {
                        changed |= widgets::segmented_choice(
                            ui,
                            "settings_notifications",
                            &mut config.features.notifications,
                            &options,
                        );
                    },
                );
            });
        }
        _ => {
            changed |= render_window_card(ui, config, view.cannot_hide_window);
        }
    });

    changed
}

fn render_window_card(ui: &mut Ui, config: &mut Config, cannot_hide_window: bool) -> bool {
    let window = &mut config.window;
    let mut changed = false;
    let close_options = WindowCloseSetting::VALUES.map(|setting| SegmentOption {
        value: setting,
        label: setting.label(),
        disabled_reason: (cannot_hide_window && setting == WindowCloseSetting::KeepRunning).then_some(CANNOT_HIDE),
    });
    widgets::card(ui, "WINDOW", None, |ui, scope| {
        scope.setting_row(
            ui,
            "When the window is closed",
            "Ask shows a question while a local program runs. Keep Horizon running hides the window, and \
             starting Horizon again shows it. Quit Horizon ends all local programs.",
            cannot_hide_window.then_some(CANNOT_HIDE),
            330.0,
            |ui| {
                changed |= widgets::segmented_choice(
                    ui,
                    "settings_window_close",
                    &mut config.features.when_window_closes,
                    &close_options,
                );
            },
        );

        scope.setting_row(
            ui,
            "Start maximized",
            "Open the main window maximized on the next launch. Choose automatic layout in Workspaces.",
            None,
            40.0,
            |ui| {
                changed |=
                    widgets::toggle_switch(ui, &mut config.features.start_maximized, "Start maximized").changed();
            },
        );

        scope.setting_row(
            ui,
            "Size on launch",
            "Normal size for a new session. Saved sessions keep their own size.",
            None,
            190.0,
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(RichText::new("W").size(12.0).color(theme::FG_SOFT()));
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut window.width)
                                .range(400.0..=8000.0)
                                .speed(2.0)
                                .suffix(" px"),
                        )
                        .changed();
                    ui.add_space(4.0);
                    ui.label(RichText::new("H").size(12.0).color(theme::FG_SOFT()));
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut window.height)
                                .range(300.0..=5000.0)
                                .speed(2.0)
                                .suffix(" px"),
                        )
                        .changed();
                });
            },
        );

        scope.setting_row(
            ui,
            "Position on launch",
            "Normal position for a new session. Leave empty for automatic placement.",
            None,
            230.0,
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(RichText::new("X").size(12.0).color(theme::FG_SOFT()));
                    changed |= optional_f32_drag(ui, "window_x", &mut window.x, "px");
                    ui.add_space(6.0);
                    ui.label(RichText::new("Y").size(12.0).color(theme::FG_SOFT()));
                    changed |= optional_f32_drag(ui, "window_y", &mut window.y, "px");
                });
            },
        );
    });
    changed
}

/// Render the Workspaces section: Layout and Minimap cards.
pub(super) fn render_workspaces(ui: &mut Ui, config: &mut Config) -> bool {
    let mut changed = false;

    widgets::cards_grid(ui, 2, |ui, index| match index {
        0 => {
            widgets::card(ui, "LAYOUT", None, |ui, scope| {
                scope.setting_row(
                    ui,
                    "Organize workspaces on session load",
                    "Run Tidy Workspaces (Ctrl+Shift+A by default) after the window settles. A maximized start \
                     shows the active workspace. Only local workspaces in the main window move.",
                    None,
                    40.0,
                    |ui| {
                        changed |= widgets::toggle_switch(
                            ui,
                            &mut config.features.organize_workspaces_on_session_load,
                            "Organize workspaces on session load",
                        )
                        .changed();
                    },
                );

                scope.setting_row(
                    ui,
                    "Accordion sidebar",
                    "Keep at most one workspace expanded in the sidebar. Expanding a workspace folds any other open \
                     workspace.",
                    None,
                    40.0,
                    |ui| {
                        changed |=
                            widgets::toggle_switch(ui, &mut config.features.sidebar_accordion, "Accordion sidebar")
                                .changed();
                    },
                );
            });
        }
        _ => {
            widgets::card(ui, "MINIMAP", None, |ui, scope| {
                scope.setting_row(
                    ui,
                    "Size",
                    "Dimensions of the map overlay on the canvas.",
                    None,
                    190.0,
                    |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.label(RichText::new("W").size(12.0).color(theme::FG_SOFT()));
                            changed |= ui
                                .add(
                                    egui::DragValue::new(&mut config.overlays.minimap_width)
                                        .range(80.0..=600.0)
                                        .speed(1.0)
                                        .suffix(" px"),
                                )
                                .changed();
                            ui.add_space(4.0);
                            ui.label(RichText::new("H").size(12.0).color(theme::FG_SOFT()));
                            changed |= ui
                                .add(
                                    egui::DragValue::new(&mut config.overlays.minimap_height)
                                        .range(60.0..=500.0)
                                        .speed(1.0)
                                        .suffix(" px"),
                                )
                                .changed();
                        });
                    },
                );
            });
        }
    });

    changed
}

/// Render the Agents section: Local agents and Remote machines cards.
pub(super) fn render_agents(ui: &mut Ui, config: &mut Config) -> bool {
    let mut changed = false;

    widgets::cards_grid(ui, 2, |ui, index| match index {
        0 => changed |= render_local_agents_card(ui, config),
        _ => {
            widgets::card(ui, "REMOTE MACHINES", None, |ui, scope| {
                scope.setting_row(
                    ui,
                    "Watch remote tmux sessions",
                    "Watch registered remote machines for tmux sessions and agent states in the sidebar, with \
                     one-click attach and desktop notifications.",
                    None,
                    40.0,
                    |ui| {
                        changed |= widgets::toggle_switch(
                            ui,
                            &mut config.features.watch_machine_sessions,
                            "Watch remote tmux sessions",
                        )
                        .changed();
                    },
                );
            });
        }
    });

    changed
}

fn render_local_agents_card(ui: &mut Ui, config: &mut Config) -> bool {
    let mut changed = false;
    widgets::card(ui, "LOCAL AGENTS", None, |ui, scope| {
        scope.setting_row(
            ui,
            "Keep agent programs running when Horizon restarts",
            "The program of an agent panel runs in a small holder process of Horizon. Close the panel to end \
             the program.",
            None,
            40.0,
            |ui| {
                changed |= widgets::toggle_switch(
                    ui,
                    &mut config.features.keep_agents_through_restart,
                    "Keep agent programs running when Horizon restarts",
                )
                .changed();
            },
        );

        scope.setting_row(
            ui,
            "Restart agent panels after an agent update",
            "When the program of an agent was updated, Horizon restarts its panel after two idle minutes. \
             The panel continues the same conversation. Linux only.",
            None,
            40.0,
            |ui| {
                changed |= widgets::toggle_switch(
                    ui,
                    &mut config.features.restart_updated_agents,
                    "Restart agent panels after an agent update",
                )
                .changed();
            },
        );

        scope.setting_row(
            ui,
            "Conversation view for agent panels",
            "Show agent panels as a conversation by default, with a switch to the terminal in the title bar.",
            None,
            40.0,
            |ui| {
                changed |= widgets::toggle_switch(
                    ui,
                    &mut config.features.conversation_view,
                    "Conversation view for agent panels",
                )
                .changed();
            },
        );

        if config.features.conversation_view {
            changed |= render_conversation_view_sub_rows(ui, scope, config);
        }
    });
    changed
}

fn render_conversation_view_sub_rows(ui: &mut Ui, scope: &mut widgets::CardScope, config: &mut Config) -> bool {
    let mut changed = false;
    scope.setting_row(
        ui,
        "Keep a wide terminal in agent panels",
        "An agent panel keeps a terminal of at least 120 columns and 30 rows. A narrow panel shows \
         the terminal smaller and scrolls sideways when the text would get too small. Turn this off \
         to resize the terminal with the panel.",
        None,
        40.0,
        |ui| {
            let mut keep_wide = config.features.conversation_pty_width == ConversationPtyWidthMode::Fixed;
            if widgets::toggle_switch(ui, &mut keep_wide, "Keep a wide terminal in agent panels").changed() {
                config.features.conversation_pty_width = if keep_wide {
                    ConversationPtyWidthMode::Fixed
                } else {
                    ConversationPtyWidthMode::FollowPanel
                };
                changed = true;
            }
        },
    );

    scope.setting_row(
        ui,
        "Show why strip",
        "Show the session why strip above the conversation in agent panels.",
        None,
        40.0,
        |ui| {
            changed |=
                widgets::toggle_switch(ui, &mut config.features.conversation_why_strip, "Show why strip").changed();
        },
    );

    scope.setting_row(
        ui,
        "Save sent files automatically",
        "Save files that an agent sends to Downloads/Horizon while the conversation is open. Pictures and \
         files above 25 MB are not saved automatically.",
        None,
        40.0,
        |ui| {
            changed |= widgets::toggle_switch(
                ui,
                &mut config.features.conversation_auto_save_files,
                "Save sent files automatically",
            )
            .changed();
        },
    );
    changed
}

/// Render a checkbox and value field for an `Option<f32>`.
/// When `None`, the field shows dim `"auto"` and is disabled.
fn optional_f32_drag(ui: &mut Ui, id_salt: &str, value: &mut Option<f32>, suffix: &str) -> bool {
    let mut changed = false;
    ui.push_id(id_salt, |ui| {
        let mut enabled = value.is_some();
        if ui.checkbox(&mut enabled, "").changed() {
            *value = if enabled { Some(0.0) } else { None };
            changed = true;
        }
        if let Some(v) = value.as_mut() {
            changed |= ui
                .add(
                    egui::DragValue::new(v)
                        .range(-10000.0..=10000.0)
                        .speed(1.0)
                        .suffix(format!(" {suffix}")),
                )
                .changed();
        } else {
            let mut auto_text = "auto";
            ui.add_enabled(
                false,
                egui::TextEdit::singleline(&mut auto_text)
                    .desired_width(52.0)
                    .font(FontId::monospace(12.0))
                    .text_color(theme::FG_DIM()),
            );
        }
    });
    changed
}
