use egui::Ui;
use horizon_core::{AppearanceTheme, Config, NotificationSetting, WindowCloseSetting};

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

/// Render the General settings tab: window dimensions, feature toggles,
/// and overlay sizes.  Returns `true` when any value was modified.
pub(super) fn render(ui: &mut Ui, config: &mut Config, view: GeneralView<'_>) -> bool {
    let mut changed = false;
    changed |= render_window_section(ui, config);
    changed |= render_appearance_section(ui, config);
    changed |= render_features_section(ui, config, view);
    changed |= render_overlays_section(ui, config);
    changed |= super::routes::render(ui, config);
    changed
}

fn render_window_section(ui: &mut Ui, config: &mut Config) -> bool {
    let mut changed = false;
    super::section_heading(ui, "Window");
    super::section_card(ui, |ui| {
        super::dim_label(ui, "Default window size and position on launch.");
        ui.add_space(8.0);

        egui::Grid::new("settings_window_grid")
            .num_columns(4)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label(egui::RichText::new("Width").color(theme::FG_SOFT()).size(12.0));
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut config.window.width)
                            .range(400.0..=8000.0)
                            .speed(2.0)
                            .suffix(" px"),
                    )
                    .changed();

                ui.label(egui::RichText::new("Height").color(theme::FG_SOFT()).size(12.0));
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut config.window.height)
                            .range(300.0..=5000.0)
                            .speed(2.0)
                            .suffix(" px"),
                    )
                    .changed();
                ui.end_row();

                ui.label(egui::RichText::new("X").color(theme::FG_SOFT()).size(12.0));
                changed |= optional_f32_drag(ui, &mut config.window.x, "px");

                ui.label(egui::RichText::new("Y").color(theme::FG_SOFT()).size(12.0));
                changed |= optional_f32_drag(ui, &mut config.window.y, "px");
                ui.end_row();
            });
    });
    changed
}

fn render_appearance_section(ui: &mut Ui, config: &mut Config) -> bool {
    let mut changed = false;
    super::section_heading(ui, "Appearance");
    super::section_card(ui, |ui| {
        super::dim_label(
            ui,
            "Follow the system theme by default, or force a light or dark override.",
        );
        ui.add_space(8.0);

        egui::ComboBox::from_id_salt("settings_appearance_theme")
            .selected_text(theme_label(config.appearance.theme))
            .show_ui(ui, |ui| {
                changed |= ui
                    .selectable_value(
                        &mut config.appearance.theme,
                        AppearanceTheme::Auto,
                        theme_label(AppearanceTheme::Auto),
                    )
                    .changed();
                changed |= ui
                    .selectable_value(
                        &mut config.appearance.theme,
                        AppearanceTheme::Dark,
                        theme_label(AppearanceTheme::Dark),
                    )
                    .changed();
                changed |= ui
                    .selectable_value(
                        &mut config.appearance.theme,
                        AppearanceTheme::Light,
                        theme_label(AppearanceTheme::Light),
                    )
                    .changed();
            });
    });
    changed
}

fn render_features_section(ui: &mut Ui, config: &mut Config, view: GeneralView<'_>) -> bool {
    let mut changed = false;
    super::section_heading(ui, "Features");
    super::section_card(ui, |ui| {
        changed |= ui
            .checkbox(
                &mut config.features.organize_workspaces_on_session_load,
                egui::RichText::new("Organize Workspaces on Session Load")
                    .color(theme::FG())
                    .size(12.0),
            )
            .changed();
        super::dim_label(
            ui,
            "Arrange the panels of each workspace with its layout (Grid when placed by hand) and line the workspaces up in sidebar order whenever a session loads, including at startup. Ctrl+Shift+A does the same at any time. Detached workspaces are unchanged.",
        );

        ui.add_space(10.0);
        changed |= ui
            .checkbox(
                &mut config.features.sidebar_accordion,
                egui::RichText::new("Accordion Sidebar").color(theme::FG()).size(12.0),
            )
            .changed();
        super::dim_label(
            ui,
            "Keep at most one workspace expanded in the sidebar. Expanding a workspace folds any other open workspace.",
        );

        ui.add_space(10.0);
        changed |= ui
            .checkbox(
                &mut config.features.keep_agents_through_restart,
                egui::RichText::new("Keep agent programs running when Horizon restarts")
                    .color(theme::FG())
                    .size(12.0),
            )
            .changed();
        super::dim_label(
            ui,
            "The program of an agent panel runs in a small holder process of Horizon. Close the panel to end the program.",
        );

        ui.add_space(10.0);
        changed |= ui
            .checkbox(
                &mut config.features.restart_updated_agents,
                egui::RichText::new("Restart agent panels after an agent update")
                    .color(theme::FG())
                    .size(12.0),
            )
            .changed();
        super::dim_label(
            ui,
            "When the program of an agent was updated, Horizon restarts its panel after two idle minutes. The panel continues the same conversation. Linux only.",
        );

        ui.add_space(10.0);
        changed |= render_window_close_row(ui, config, view.cannot_hide_window);

        ui.add_space(10.0);
        changed |= render_notification_row(ui, config, view);

        ui.add_space(10.0);
        changed |= ui
            .checkbox(
                &mut config.features.watch_machine_sessions,
                egui::RichText::new("Watch remote tmux sessions")
                    .color(theme::FG())
                    .size(12.0),
            )
            .changed();
        super::dim_label(
            ui,
            "Watch registered remote machines for tmux sessions and agent states in the sidebar, \
             with one-click attach and desktop notifications.",
        );
    });
    changed
}

fn render_window_close_row(ui: &mut Ui, config: &mut Config, cannot_hide: bool) -> bool {
    let mut changed = false;
    ui.label(
        egui::RichText::new("When the window is closed")
            .color(theme::FG_SOFT())
            .size(12.0),
    );
    for setting in WindowCloseSetting::VALUES {
        let label = egui::RichText::new(setting.label()).color(theme::FG()).size(12.0);
        let chosen = &mut config.features.when_window_closes;
        if cannot_hide && setting == WindowCloseSetting::KeepRunning {
            ui.add_enabled(false, egui::RadioButton::new(*chosen == setting, label));
        } else {
            changed |= ui.radio_value(chosen, setting, label).changed();
        }
    }
    super::dim_label(
        ui,
        "Ask shows a question while a local program runs. Keep Horizon running hides the window, and starting Horizon again shows it. Quit Horizon ends all local programs.",
    );
    if cannot_hide {
        super::dim_label(ui, CANNOT_HIDE);
    }
    changed
}

fn render_notification_row(ui: &mut Ui, config: &mut Config, view: GeneralView<'_>) -> bool {
    let mut changed = false;
    ui.label(
        egui::RichText::new("Desktop notifications")
            .color(theme::FG_SOFT())
            .size(12.0),
    );
    for setting in NotificationSetting::VALUES {
        changed |= ui
            .radio_value(
                &mut config.features.notifications,
                setting,
                egui::RichText::new(setting.label()).color(theme::FG()).size(12.0),
            )
            .changed();
    }
    super::dim_label(
        ui,
        "One notification when an agent needs you or is done, while no Horizon window has the focus. \
         The sidebar still shows every state.",
    );
    if let Some(sentence) = view.missing_notification_program {
        super::dim_label(ui, sentence);
    }
    changed
}

fn render_overlays_section(ui: &mut Ui, config: &mut Config) -> bool {
    let mut changed = false;
    super::section_heading(ui, "Overlays");
    super::section_card(ui, |ui| {
        super::dim_label(ui, "Dimensions of overlay widgets on the canvas.");
        ui.add_space(8.0);

        egui::Grid::new("settings_overlays_grid")
            .num_columns(4)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label(egui::RichText::new("Map Width").color(theme::FG_SOFT()).size(12.0));
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut config.overlays.minimap_width)
                            .range(80.0..=600.0)
                            .speed(1.0)
                            .suffix(" px"),
                    )
                    .changed();

                ui.label(egui::RichText::new("Map Height").color(theme::FG_SOFT()).size(12.0));
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut config.overlays.minimap_height)
                            .range(60.0..=500.0)
                            .speed(1.0)
                            .suffix(" px"),
                    )
                    .changed();
                ui.end_row();
            });
    });
    changed
}

/// Render a `DragValue` for an `Option<f32>`.  An unchecked checkbox
/// clears the value to `None`.
fn optional_f32_drag(ui: &mut Ui, value: &mut Option<f32>, suffix: &str) -> bool {
    let mut changed = false;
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
    }

    changed
}

fn theme_label(theme: AppearanceTheme) -> &'static str {
    match theme {
        AppearanceTheme::Auto => "Auto (system)",
        AppearanceTheme::Dark => "Dark",
        AppearanceTheme::Light => "Light",
    }
}
