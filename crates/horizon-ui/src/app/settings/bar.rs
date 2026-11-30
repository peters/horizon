use egui::{Align, Button, Color32, Layout, Margin, Stroke};

use super::SettingsAction;
use crate::app::util::{chrome_button, primary_button};
use crate::theme;

pub(super) fn render(
    ui: &mut egui::Ui,
    status_text: &str,
    status_color: Color32,
    is_valid: bool,
    has_changes: bool,
    configuration: bool,
) -> SettingsAction {
    let mut action = SettingsAction::None;

    egui::Panel::bottom(super::SETTINGS_BAR_ID)
        .exact_size(super::SETTINGS_BAR_HEIGHT)
        .frame(
            egui::Frame::default()
                .fill(theme::BG_ELEVATED())
                .inner_margin(Margin::symmetric(12, 8))
                .stroke(Stroke::new(1.0_f32, theme::alpha(theme::BORDER_SUBTLE(), 100))),
        )
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            // Place footer buttons from the right edge first so the status line
            // truncates into the remaining width instead of colliding with them.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(
                        Button::new(egui::RichText::new("Close").size(12.0).color(theme::FG_SOFT()))
                            .fill(theme::PANEL_BG_ALT())
                            .stroke(Stroke::new(1.0_f32, theme::BORDER_SUBTLE()))
                            .corner_radius(8),
                    )
                    .clicked()
                {
                    action = SettingsAction::Close;
                }
                if configuration {
                    // Revert keeps its slot while there are no unsaved edits so
                    // Save, Reset Defaults, and Close stay in fixed positions.
                    if ui.add_visible(has_changes, chrome_button("Revert")).clicked() {
                        action = SettingsAction::Revert;
                    }
                    if ui.add(chrome_button("Reset Defaults")).clicked() {
                        action = SettingsAction::ResetDefaults;
                    }
                    if ui.add(primary_button("Save")).clicked() {
                        action = SettingsAction::Save;
                    }
                }

                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let (label, color, hover) = if is_valid {
                        (status_text, status_color, status_text)
                    } else {
                        let detail = if status_text.is_empty() {
                            "Invalid config"
                        } else {
                            status_text
                        };
                        ("Invalid config", theme::PALETTE_RED(), detail)
                    };
                    if !label.is_empty() {
                        ui.add(egui::Label::new(egui::RichText::new(label).color(color).size(12.0)).truncate())
                            .on_hover_text(hover);
                    }
                });
            });
        });

    action
}
